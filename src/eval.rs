//! The evaluator (C: xleval.c, variable lookup from xlsym.c, xljump.c).
//!
//! Environments use the C layout: `env` is a list of frames, each frame a
//! list of `(symbol . value)`. BLOCK and TAGBODY put `(id . name)` /
//! `(id . (tags))` entries there too, so RETURN-FROM and GO only see
//! lexically visible targets (C `LEXBIND`). Special variables use shallow
//! binding through `denv`.

use std::rc::Rc;

use crate::builtins::{Kind, TABLE};
use crate::interp::{Ctx, Interp};
use crate::value::{Closure, KeyParam, LResult, Obj, Params, Unwind, Value, error, fail};

/// Maximum EVAL nesting (C `EDEPTH`), reported as "evaluation stack overflow".
pub const MAX_DEPTH: usize = 120_000;

/// Stack of the interpreter thread: MAX_DEPTH must be reached before the OS stack runs out.
pub const STACK_SIZE: usize = 1024 * 1024 * 1024;

impl Interp {
    /// C `xleval`.
    pub fn eval(&mut self, form: Value) -> LResult {
        match self.heap.get(form) {
            Some(Obj::Cons(..)) => self.eval_form(form),
            Some(Obj::Symbol(_)) => self.get_var(form),
            _ => Ok(form),
        }
    }

    /// Evaluate each form of a (rooted) list, returning the last value (PROGN).
    pub fn eval_body(&mut self, mut body: Value) -> LResult {
        let mut val = Value::Nil;
        while self.is_cons(body) {
            val = self.eval(self.car(body))?;
            body = self.cdr(body);
        }
        Ok(val)
    }

    /// Run `f` and then restore env, fenv, dynamic bindings, stack and contexts.
    pub fn scoped(&mut self, f: impl FnOnce(&mut Self) -> LResult) -> LResult {
        let saved = self.save();
        let r = f(self);
        self.restore(saved);
        r
    }

    /// C `evform`.
    fn eval_form(&mut self, form: Value) -> LResult {
        if self.depth >= MAX_DEPTH {
            return fail("evaluation stack overflow");
        }
        let sp = self.stack.len();
        self.stack.push(form);
        self.safe_point();
        self.depth += 1;
        let r = self.eval_form_inner(form);
        self.depth -= 1;
        self.stack.truncate(sp);
        r
    }

    fn eval_form_inner(&mut self, form: Value) -> LResult {
        let (head, args) = (self.car(form), self.cdr(form));
        let mut fun = if self.is_symbol(head) {
            self.get_fun(head)?
        } else {
            head
        };
        if self.is_cons(fun) {
            // ((lambda (x) ...) args)
            let rest = self.cdr(fun);
            if self.car(fun) != self.s.lambda || !self.is_cons(rest) {
                return error("bad function", fun);
            }
            let (fargs, body) = (self.car(rest), self.cdr(rest));
            fun = self.make_closure(Value::Nil, false, fargs, body, self.env, self.fenv)?;
        }
        // The function cell could be redefined while the arguments are evaluated.
        self.stack.push(fun);
        match self.heap.get(fun) {
            Some(Obj::Subr(id)) => match TABLE[*id as usize].kind {
                Kind::FSubr(f) => f(self, args),
                Kind::Subr(f) => {
                    let argv = self.eval_args(args)?;
                    f(self, &argv)
                }
            },
            Some(Obj::Closure(c)) if c.is_macro => {
                let items = self.list_items(args);
                let expansion = self.call_closure(fun, &items)?;
                self.stack.push(expansion);
                self.eval(expansion)
            }
            Some(Obj::Closure(_)) => {
                let argv = self.eval_args(args)?;
                self.call_closure(fun, &argv)
            }
            _ => error("bad function", fun),
        }
    }

    /// Evaluate arguments, leaving them on the stack (rooted) and returning a copy.
    fn eval_args(&mut self, mut args: Value) -> LResult<Vec<Value>> {
        let base = self.stack.len();
        while self.is_cons(args) {
            let v = self.eval(self.car(args))?;
            self.stack.push(v);
            args = self.cdr(args);
        }
        Ok(self.stack[base..].to_vec())
    }

    /// C `xlapply`: call a function object or a symbol's global function.
    /// The caller keeps `args` rooted.
    pub fn apply(&mut self, fun: Value, args: &[Value]) -> LResult {
        let fun = if self.is_symbol(fun) {
            match self.function(fun) {
                Value::Unbound => return error("unbound function", fun),
                f => f,
            }
        } else {
            fun
        };
        match self.heap.get(fun) {
            Some(Obj::Subr(id)) => match TABLE[*id as usize].kind {
                Kind::Subr(f) => {
                    let sp = self.stack.len();
                    self.stack.push(fun);
                    let r = f(self, args);
                    self.stack.truncate(sp);
                    r
                }
                Kind::FSubr(_) => error("bad function", fun),
            },
            Some(Obj::Closure(c)) if !c.is_macro => self.call_closure(fun, args),
            _ => error("bad function", fun),
        }
    }

    /// C `evfun`: bind the parameters in a new frame and run the body.
    pub fn call_closure(&mut self, fun: Value, args: &[Value]) -> LResult {
        let Some(Obj::Closure(c)) = self.heap.get(fun) else {
            unreachable!("call_closure on a non-closure")
        };
        let (name, params, body, env, fenv) = (c.name, c.params.clone(), c.body, c.env, c.fenv);
        self.scoped(|it| {
            it.stack.push(fun);
            it.env = it.cons(Value::Nil, env);
            it.fenv = fenv;
            it.bind_args(&params, args)?;
            if name.is_nil() {
                it.eval_body(body)
            } else {
                it.in_block(name, |it| it.eval_body(body))
            }
        })
    }

    /// C `xlclose`: build a closure, parsing the lambda list.
    pub fn make_closure(
        &mut self,
        name: Value,
        is_macro: bool,
        lambda: Value,
        body: Value,
        env: Value,
        fenv: Value,
    ) -> LResult {
        let params = Rc::new(self.parse_lambda_list(lambda)?);
        Ok(self.heap.alloc(Obj::Closure(Box::new(Closure {
            name,
            is_macro,
            lambda,
            body,
            env,
            fenv,
            params,
        }))))
    }

    fn is_lambda_keyword(&self, v: Value) -> bool {
        let s = &self.s;
        [
            s.lk_optional,
            s.lk_rest,
            s.lk_key,
            s.lk_allow_other_keys,
            s.lk_aux,
        ]
        .contains(&v)
    }

    /// Next ordinary entry of a lambda list (not NIL, not a lambda keyword).
    fn plain_param(&self, fargs: Value) -> Option<Value> {
        let arg = self.car(fargs);
        (self.is_cons(fargs) && !arg.is_nil() && !self.is_lambda_keyword(arg)).then_some(arg)
    }

    /// `(var default svar)` of &optional and &key entries.
    fn parse_default(&self, arg: Value) -> LResult<(Value, Value, Value)> {
        if !self.is_cons(arg) {
            return Ok((arg, Value::Nil, Value::Nil));
        }
        let (mut default, mut svar) = (Value::Nil, Value::Nil);
        let d = self.cdr(arg);
        if !d.is_nil() {
            if !self.is_cons(d) {
                return bad_arglist();
            }
            let sv = self.cdr(d);
            if !sv.is_nil() {
                if !self.is_cons(sv) || !self.is_symbol(self.car(sv)) {
                    return bad_arglist();
                }
                svar = self.car(sv);
            }
            default = self.car(d);
        }
        Ok((self.car(arg), default, svar))
    }

    fn parse_lambda_list(&mut self, mut fargs: Value) -> LResult<Params> {
        let mut p = Params::default();
        while let Some(arg) = self.plain_param(fargs) {
            if !self.is_symbol(arg) {
                return bad_arglist();
            }
            p.required.push(arg);
            fargs = self.cdr(fargs);
        }
        if self.is_cons(fargs) && self.car(fargs) == self.s.lk_optional {
            fargs = self.cdr(fargs);
            while let Some(arg) = self.plain_param(fargs) {
                let (var, default, svar) = self.parse_default(arg)?;
                if !self.is_symbol(var) {
                    return bad_arglist();
                }
                p.optional.push((var, default, svar));
                fargs = self.cdr(fargs);
            }
        }
        if self.is_cons(fargs) && self.car(fargs) == self.s.lk_rest {
            fargs = self.cdr(fargs);
            match self.plain_param(fargs) {
                Some(arg) if self.is_symbol(arg) => p.rest = arg,
                _ => return bad_arglist(),
            }
            fargs = self.cdr(fargs);
        }
        if self.is_cons(fargs) && self.car(fargs) == self.s.lk_key {
            fargs = self.cdr(fargs);
            let mut keys = Vec::new();
            while let Some(arg) = self.plain_param(fargs) {
                let (spec, default, svar) = self.parse_default(arg)?;
                let (key, var) = if self.is_cons(spec) {
                    let key = self.car(spec);
                    if !self.is_symbol(key) || !self.is_keyword(key) {
                        return bad_arglist();
                    }
                    let rest = self.cdr(spec);
                    if !rest.is_nil() && !self.is_cons(rest) {
                        return bad_arglist();
                    }
                    (key, self.car(rest))
                } else if self.is_symbol(spec) {
                    let name = self.symbol_name(spec).to_vec();
                    (self.intern(&name, self.keyword_pack), spec)
                } else {
                    return bad_arglist();
                };
                if !self.is_symbol(var) {
                    return bad_arglist();
                }
                keys.push(KeyParam {
                    key,
                    var,
                    default,
                    svar,
                });
                fargs = self.cdr(fargs);
            }
            p.keys = Some(keys);
        }
        if self.is_cons(fargs) && self.car(fargs) == self.s.lk_allow_other_keys {
            // C also turns on keyword processing when &key is missing.
            p.keys.get_or_insert_with(Vec::new);
            p.allow_other_keys = true;
            fargs = self.cdr(fargs);
        }
        if self.is_cons(fargs) && self.car(fargs) == self.s.lk_aux {
            fargs = self.cdr(fargs);
            while let Some(arg) = self.plain_param(fargs) {
                let (var, init) = if self.is_cons(arg) {
                    let d = self.cdr(arg);
                    if !d.is_nil() && !self.is_cons(d) {
                        return bad_arglist();
                    }
                    (self.car(arg), self.car(d))
                } else {
                    (arg, Value::Nil)
                };
                if !self.is_symbol(var) {
                    return bad_arglist();
                }
                p.aux.push((var, init));
                fargs = self.cdr(fargs);
            }
        }
        if !fargs.is_nil() {
            return bad_arglist();
        }
        Ok(p)
    }

    /// C `xlabind`: bind actual arguments (rooted by the caller) to the parameters.
    fn bind_args(&mut self, p: &Params, args: &[Value]) -> LResult<()> {
        let mut i = 0;
        for &var in &p.required {
            if i >= args.len() {
                return fail("too few arguments");
            }
            self.bind_param(var, args[i])?;
            i += 1;
        }
        for &(var, default, svar) in &p.optional {
            if i < args.len() {
                self.bind_param(var, args[i])?;
                i += 1;
                self.bind_svar(svar, true)?;
            } else {
                let v = self.eval(default)?;
                self.bind_param(var, v)?;
                self.bind_svar(svar, false)?;
            }
        }
        let rest = &args[i..];
        if !p.rest.is_nil() {
            let list = self.list(rest);
            self.bind_param(p.rest, list)?;
        }
        if let Some(keys) = &p.keys {
            if rest.len() % 2 == 1 {
                return fail("keyword value missing");
            }
            let mut unmatched = if p.allow_other_keys {
                0
            } else {
                rest.len().div_ceil(2) as isize
            };
            for k in keys {
                let mut positions = (0..rest.len()).step_by(2).filter(|&j| rest[j] == k.key);
                if let Some(j) = positions.next() {
                    unmatched -= 1 + positions.count() as isize;
                    self.bind_param(k.var, rest[j + 1])?;
                    self.bind_svar(k.svar, true)?;
                } else {
                    let v = self.eval(k.default)?;
                    self.bind_param(k.var, v)?;
                    self.bind_svar(k.svar, false)?;
                }
            }
            let aok = self.s.k_allow_other_keys;
            let allowed = rest.chunks(2).any(|kv| kv[0] == aok && !kv[1].is_nil());
            if unmatched > 0 && !allowed {
                return fail("too many arguments");
            }
        }
        for &(var, init) in &p.aux {
            let v = self.eval(init)?;
            self.bind_param(var, v)?;
        }
        if p.keys.is_none() && p.rest.is_nil() && !rest.is_empty() {
            return fail("too many arguments");
        }
        Ok(())
    }

    fn bind_param(&mut self, var: Value, val: Value) -> LResult<()> {
        if self.is_constant(var) {
            return error("can't assign/bind to constant", var);
        }
        self.bind(var, val);
        Ok(())
    }

    fn bind_svar(&mut self, svar: Value, supplied: bool) -> LResult<()> {
        if svar.is_nil() {
            return Ok(());
        }
        let v = if supplied { self.s.t } else { Value::Nil };
        self.bind_param(svar, v)
    }

    /// C `xlbind`: dynamic for special variables, else in the current lexical frame.
    pub fn bind(&mut self, sym: Value, val: Value) {
        if self.is_special(sym) {
            self.dyn_bind(sym, val);
        } else {
            self.lex_bind(sym, val, self.env);
        }
    }

    /// C `xldbind`.
    pub fn dyn_bind(&mut self, sym: Value, val: Value) {
        let old = self.cons(sym, self.value(sym));
        self.denv = self.cons(old, self.denv);
        self.set_value(sym, val);
    }

    /// C `xlpbind`: add `(sym . val)` to the first frame of `env`.
    pub fn lex_bind(&mut self, sym: Value, val: Value, env: Value) {
        let b = self.cons(sym, val);
        let frame = self.cons(b, self.car(env));
        self.set_car(env, frame);
    }

    /// Find the `(sym . value)` cell of a lexical binding in `env`.
    fn lookup(&self, sym: Value, mut env: Value) -> Option<Value> {
        while self.is_cons(env) {
            let mut frame = self.car(env);
            while self.is_cons(frame) {
                let b = self.car(frame);
                if self.is_cons(b) && self.car(b) == sym {
                    return Some(b);
                }
                frame = self.cdr(frame);
            }
            env = self.cdr(env);
        }
        None
    }

    /// C `xlgetvalue`.
    pub fn get_var(&self, sym: Value) -> LResult {
        let v = match self.lookup(sym, self.env) {
            Some(b) => self.cdr(b),
            None => self.value(sym),
        };
        if matches!(v, Value::Unbound) {
            return error("unbound variable", sym);
        }
        Ok(v)
    }

    /// C `xlsetvalue`.
    pub fn set_var(&mut self, sym: Value, val: Value) -> LResult<()> {
        if self.is_constant(sym) {
            return error("can't assign/bind to constant", sym);
        }
        match self.lookup(sym, self.env) {
            Some(b) => self.set_cdr(b, val),
            None => self.set_value(sym, val),
        }
        Ok(())
    }

    /// C `xlgetfunction`: FLET/LABELS bindings first, then the global function.
    pub fn get_fun(&self, sym: Value) -> LResult {
        let f = match self.lookup(sym, self.fenv) {
            Some(b) => self.cdr(b),
            None => self.function(sym),
        };
        if matches!(f, Value::Unbound) {
            return error("unbound function", sym);
        }
        Ok(f)
    }

    /// C `eql` (immediates compare by value, so EQ already is EQL).
    pub fn eql(&self, a: Value, b: Value) -> bool {
        a == b
    }

    // --- BLOCK / RETURN-FROM, TAGBODY / GO, CATCH / THROW (C xljump.c) ---

    /// Run `f` inside a BLOCK named `name`.
    pub fn in_block(&mut self, name: Value, f: impl FnOnce(&mut Self) -> LResult) -> LResult {
        let id = self.new_id();
        let r = self.scoped(|it| {
            let tag = it.cons(Value::Fixnum(id), name);
            let frame = it.cons(tag, Value::Nil);
            it.env = it.cons(frame, it.env);
            it.contexts.push(Ctx::Block(id));
            f(it)
        });
        match r {
            Err(Unwind::Return { id: target, val }) if target == id => Ok(val),
            r => r,
        }
    }

    /// Find the id of the innermost lexically visible BLOCK/TAGBODY entry matching `pred`.
    fn find_tag(&self, pred: impl Fn(Value) -> bool) -> Option<i64> {
        let mut env = self.env;
        while self.is_cons(env) {
            let mut frame = self.car(env);
            while self.is_cons(frame) {
                let e = self.car(frame);
                if self.is_cons(e)
                    && let Value::Fixnum(id) = self.car(e)
                    && pred(self.cdr(e))
                {
                    return Some(id);
                }
                frame = self.cdr(frame);
            }
            env = self.cdr(env);
        }
        None
    }

    /// C `xlreturn`.
    pub fn return_from(&mut self, name: Value, val: Value) -> LResult {
        let id = self.find_tag(|v| v == name);
        match id {
            Some(id)
                if self
                    .contexts
                    .iter()
                    .any(|c| matches!(c, Ctx::Block(b) if *b == id)) =>
            {
                Err(Unwind::Return { id, val })
            }
            _ => error("no target for RETURN", name),
        }
    }

    /// C `tagbody`: run statements, jumping on GO to a tag in this body.
    pub fn tagbody(&mut self, body: Value) -> LResult<()> {
        let stmts = self.list_items(body);
        let tags: Vec<Value> = stmts
            .iter()
            .copied()
            .filter(|&s| !self.is_cons(s))
            .collect();
        let id = self.new_id();
        let r = self.scoped(|it| {
            let tags = it.list(&tags);
            let tags = it.cons(tags, Value::Nil);
            let entry = it.cons(Value::Fixnum(id), tags);
            let frame = it.cons(entry, Value::Nil);
            it.env = it.cons(frame, it.env);
            it.contexts.push(Ctx::Tagbody(id));
            let mut pc = 0;
            while pc < stmts.len() {
                let s = stmts[pc];
                pc += 1;
                if !it.is_cons(s) {
                    continue;
                }
                match it.eval(s) {
                    Ok(_) => {}
                    Err(Unwind::Go { id: target, tag }) if target == id => {
                        pc = stmts.iter().position(|&s| s == tag).unwrap();
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(Value::Nil)
        });
        r.map(|_| ())
    }

    /// C `xlgo`.
    pub fn go(&mut self, tag: Value) -> LResult {
        let id = self.find_tag(|v| self.is_cons(v) && self.memq(tag, self.car(v)));
        match id {
            Some(id)
                if self
                    .contexts
                    .iter()
                    .any(|c| matches!(c, Ctx::Tagbody(t) if *t == id)) =>
            {
                Err(Unwind::Go { id, tag })
            }
            _ => error("no target for GO", tag),
        }
    }

    /// C `xlthrow`: fails at the THROW if no CATCH is waiting for `tag`.
    pub fn throw(&mut self, tag: Value, val: Value) -> LResult {
        if self
            .contexts
            .iter()
            .any(|c| matches!(c, Ctx::Catch(t) if *t == tag))
        {
            Err(Unwind::Throw { tag, val })
        } else {
            fail("no target for THROW")
        }
    }
}

fn bad_arglist<T>() -> LResult<T> {
    fail("bad formal argument list")
}

/// Values carried by a non-local exit (rooted while UNWIND-PROTECT cleans up).
pub fn unwind_values(u: &Unwind) -> Vec<Value> {
    match u {
        Unwind::Error { arg, .. } => arg.iter().copied().collect(),
        Unwind::Throw { tag, val } => vec![*tag, *val],
        Unwind::Return { val, .. } => vec![*val],
        Unwind::Go { tag, .. } => vec![*tag],
    }
}

impl Interp {
    /// One REPL step: update `-` `+` `++` `+++`, evaluate, then `*` `**` `***` (C `xlrdsave`, `xlevsave`).
    pub fn eval_toplevel(&mut self, expr: Value) -> LResult {
        let (minus, [p1, p2, p3], [s1, s2, s3]) = (self.s.minus, self.s.plus, self.s.star);
        self.set_value(p3, self.value(p2));
        self.set_value(p2, self.value(p1));
        self.set_value(p1, self.value(minus));
        self.set_value(minus, expr);
        let v = self.eval(expr)?;
        self.set_value(s3, self.value(s2));
        self.set_value(s2, self.value(s1));
        self.set_value(s1, v);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;
    use crate::reader::Input;
    use crate::value::Unwind;

    /// Evaluate each form; collect printed results (errors as `<message>`).
    fn run_with(src: &str, stress: bool) -> String {
        let src = src.to_string();
        std::thread::Builder::new()
            .stack_size(super::STACK_SIZE)
            .spawn(move || run_on_this_thread(&src, stress))
            .unwrap()
            .join()
            .unwrap()
    }

    fn run_on_this_thread(src: &str, stress: bool) -> String {
        let mut it = Interp::new();
        it.gc_stress = stress;
        let mut inp = Input::from_bytes(src.as_bytes());
        let mut out = Vec::new();
        loop {
            let r = match it.read(&mut inp) {
                Ok(None) => break,
                Ok(Some(form)) => it.eval_toplevel(form),
                Err(e) => Err(e),
            };
            match r {
                Ok(v) => it.print(v, true, &mut out),
                Err(Unwind::Error { msg, .. }) => {
                    out.extend_from_slice(format!("<{msg}>").as_bytes());
                    it.reset();
                }
                Err(e) => panic!("escaped: {e:?}"),
            }
            out.push(b' ');
        }
        assert!(it.stack.is_empty() && it.denv.is_nil(), "state leaked");
        String::from_utf8_lossy(&out).trim_end().to_string()
    }

    /// Same result with and without collecting at every safe point.
    fn run(src: &str) -> String {
        let normal = run_with(src, false);
        assert_eq!(
            run_with(src, true),
            normal,
            "GC stress changed the result of {src:?}"
        );
        normal
    }

    #[test]
    fn basics() {
        assert_eq!(
            run("1 \"s\" 'x (+ 1 2.5) (car '(a b)) nil t :k"),
            "1 \"s\" X 3.5 A NIL T :K"
        );
        assert_eq!(
            run("(setq x 5) (* x x) (- 10) (- 10 1 2) (< 1 2 3) (< 1 3 2)"),
            "5 25 -10 7 T NIL"
        );
        assert_eq!(
            run("(if nil 1 2) (cond ((eq 1 2) 'a) ((eq 1 1) 'b)) (cond (5))"),
            "2 B 5"
        );
        assert_eq!(
            run("(and 1 2) (and) (or nil 3) (or) (when t 1 2) (unless t 1)"),
            "2 T 3 NIL 2 NIL"
        );
        assert_eq!(
            run("(case 3 (1 'a) ((2 3) 'b) (t 'c)) (case 9 (1 'a) (t 'c))"),
            "B C"
        );
        assert_eq!(run("(prog1 1 2 3) (prog2 1 2 3) (progn)"), "1 2 NIL");
    }

    #[test]
    fn functions_and_closures() {
        assert_eq!(
            run("(defun fact (n) (if (< n 2) 1 (* n (fact (1- n))))) (fact 10)"),
            "FACT 3628800"
        );
        assert_eq!(
            run(
                "(defun mk (n) (lambda (x) (setq n (+ n x)))) (progn (setq f (mk 10)) nil) (funcall f 1) (funcall f 5)"
            ),
            "MK NIL 11 16"
        );
        assert!(run("(lambda (x) x)").starts_with("#<Closure: #"));
        assert!(run("#'car").starts_with("#<Subr-CAR: #"));
        assert!(run("(defun named () 1) #'named").contains("#<Closure-NAMED: #"));
        assert_eq!(
            run("((lambda (a b) (cons a b)) 1 2) (apply #'+ 1 2 '(3 4))"),
            "(1 . 2) 10"
        );
        assert_eq!(
            run(
                "(flet ((f (x) (* x 2))) (f 4)) (labels ((f (n) (if (= n 0) 0 (+ n (f (1- n)))))) (f 100))"
            ),
            "8 5050"
        );
        assert_eq!(run("(undefined-fn 1)"), "<unbound function>");
        assert_eq!(run("unbound-var"), "<unbound variable>");
    }

    #[test]
    fn lambda_lists() {
        assert_eq!(
            run("(defun f (a &optional (b 2 bp) c) (list a b bp c)) (f 1) (f 1 3 4)"),
            "F (1 2 NIL NIL) (1 3 T 4)"
        );
        assert_eq!(
            run("(defun g (a &rest r) (list a r)) (g 1) (g 1 2 3)"),
            "G (1 NIL) (1 (2 3))"
        );
        assert_eq!(
            run(
                "(defun h (&key a (b 5 bp) ((:cee c) 7)) (list a b bp c)) (h) (h :b 1 :cee 3 :a 0) (h :z 1) (h :z 1 :allow-other-keys t)"
            ),
            "H (NIL 5 NIL 7) (0 1 T 3) <too many arguments> (NIL 5 NIL 7)"
        );
        assert_eq!(
            run("(defun k (&aux (x 3) y) (list x y)) (k) (k 1)"),
            "K (3 NIL) <too many arguments>"
        );
        assert_eq!(run("(defun m (a b) a) (m 1)"), "M <too few arguments>");
        assert_eq!(run("(defun bad (1) 1)"), "<bad formal argument list>");
        assert_eq!(
            run("(defun kk (&key a) a) (kk :a)"),
            "KK <keyword value missing>"
        );
    }

    #[test]
    fn macros_and_backquote() {
        assert_eq!(
            run("(setq b '(2 3)) `(a ,(car b) ,@b . z)"),
            "(2 3) (A 2 2 3 . Z)"
        );
        assert_eq!(
            run("(defmacro my-inc (v) `(setq ,v (+ ,v 1))) (setq n 1) (my-inc n) n"),
            "MY-INC 1 2 2"
        );
        assert_eq!(run("(macrolet ((two (x) `(list ,x ,x))) (two 7))"), "(7 7)");
    }

    #[test]
    fn binding() {
        assert_eq!(
            run("(setq x 1) (let ((x 2) (y x)) (list x y)) (let* ((x 2) (y x)) (list x y))"),
            "1 (2 1) (2 2)"
        );
        // Special variables are bound dynamically.
        assert_eq!(
            run(
                "(defvar *v* 1) (defun get-v () *v*) (let ((*v* 2)) (get-v)) (get-v) (defvar *v* 9) *v*"
            ),
            "*V* GET-V 2 1 *V* 1"
        );
        assert_eq!(
            run("(defparameter *p* 1) (defparameter *p* 2) *p*"),
            "*P* *P* 2"
        );
        assert_eq!(
            run("(defconstant c 3) c (setq c 4) (let ((c 1)) c) (setq t 1)"),
            "C 3 <can't assign/bind to constant> <can't assign/bind to constant> <can't assign/bind to constant>"
        );
        assert_eq!(run("(progv '(a b) '(1 2) (list a b))"), "(1 2)");
        assert_eq!(
            run("(setq a 1 b 2) (psetq a b b a) (list a b)"),
            "2 NIL (2 1)"
        );
    }

    #[test]
    fn control_flow() {
        assert_eq!(
            run("(block b (return-from b 1) 2) (block nil (return 3)) (return-from nowhere 1)"),
            "1 3 <no target for RETURN>"
        );
        assert_eq!(
            run("(let ((i 0)) (tagbody top (setq i (1+ i)) (if (< i 5) (go top))) i) (go x)"),
            "5 <no target for GO>"
        );
        assert_eq!(
            run("(catch 'tag (throw 'tag 7) 8) (throw 'nobody 1)"),
            "7 <no target for THROW>"
        );
        assert_eq!(
            run("(setq log nil) (catch 'x (unwind-protect (throw 'x 1) (setq log 'cleaned))) log"),
            "NIL 1 CLEANED"
        );
        assert_eq!(run("(defun f () (return-from f 5) 6) (f)"), "F 5");
        // A closure can't return to a block that has already exited.
        assert_eq!(
            run("(funcall (block b (lambda () (return-from b 1))))"),
            "<no target for RETURN>"
        );
        assert_eq!(run("(do ((i 0 (1+ i)) (s 0 (+ s i))) ((= i 5) s))"), "10");
        assert_eq!(run("(do* ((i 1 (1+ i)) (j i i)) ((> i 3) j))"), "4");
        assert_eq!(
            run("(let ((r nil)) (dolist (x '(1 2 3) r) (setq r (cons x r))))"),
            "(3 2 1)"
        );
        assert_eq!(
            run(
                "(let ((s 0)) (dotimes (i 5 s) (setq s (+ s i)))) (dotimes (i 3) (if (= i 1) (return i)))"
            ),
            "10 1"
        );
        assert_eq!(
            run("(let ((i 0)) (loop (setq i (1+ i)) (if (> i 9) (return i))))"),
            "10"
        );
        assert_eq!(
            run("(prog ((i 0)) top (setq i (1+ i)) (if (< i 3) (go top)) (return i))"),
            "3"
        );
    }

    #[test]
    fn deep_recursion_is_an_error() {
        assert_eq!(
            run_with("(defun r (n) (+ 1 (r n))) (r 1)", false),
            "R <evaluation stack overflow>"
        );
    }

    #[test]
    fn repl_history() {
        assert_eq!(run("(+ 1 2) * (car '(5)) ** -"), "3 3 5 3 -");
    }
}
