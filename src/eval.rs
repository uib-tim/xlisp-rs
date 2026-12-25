//! The evaluator (C: xleval.c, variable lookup from xlsym.c, xljump.c).
//!
//! Environments use the C layout: `env` is a list of frames, each frame a
//! list of `(symbol . value)`. BLOCK and TAGBODY put `(id . name)` /
//! `(id . (tags))` entries there too, so RETURN-FROM and GO only see
//! lexically visible targets (C `LEXBIND`). Special variables use shallow
//! binding through `denv`.

use std::rc::Rc;

use crate::builtins::{Kind, TABLE};
use crate::debug::Frame;
use crate::interp::{Ctx, Interp};
use crate::object::Slot;
use crate::value::{Closure, KeyParam, LResult, Obj, Params, Unwind, Value, error, fail};

/// Maximum EVAL nesting (C `EDEPTH`), reported as "evaluation stack overflow".
#[cfg(not(target_family = "wasm"))]
pub const MAX_DEPTH: usize = 120_000;
/// In the browser (`playground/`) wasm frames live on the engine's native stack
/// (under 1 MiB in a Chrome Worker), which no build flag can grow: stop before the
/// engine does (measured: ~165 levels of a simple recursive DEFUN).
#[cfg(target_family = "wasm")]
pub const MAX_DEPTH: usize = 500;

/// Stack of the interpreter thread: MAX_DEPTH must be reached before the OS stack runs out.
#[cfg(not(target_family = "wasm"))]
pub const STACK_SIZE: usize = 1024 * 1024 * 1024;

impl Interp {
    /// C `xleval`: calls `*EVALHOOK*` when it is set.
    pub fn eval(&mut self, form: Value) -> LResult {
        let hook = self.value(self.s.evalhook);
        if !matches!(hook, Value::Nil | Value::Unbound) {
            return self.eval_hook(hook, form);
        }
        self.eval_nohook(form)
    }

    /// C `xlxeval`: evaluate without `*EVALHOOK*`.
    pub fn eval_nohook(&mut self, form: Value) -> LResult {
        match self.heap.get(form) {
            Some(Obj::Cons(..)) => self.eval_form(form),
            Some(Obj::Symbol(_)) => {
                self.results = None;
                self.get_var(form)
            }
            _ => {
                self.results = None;
                Ok(form)
            }
        }
    }

    /// Evaluate each form of a (rooted) list, returning the last value (PROGN).
    pub fn eval_body(&mut self, mut body: Value) -> LResult {
        let mut val = Value::Nil;
        while let Some((form, rest)) = self.pair(body) {
            val = self.eval(form)?;
            body = rest;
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

    /// C `evalhook`: `(hook form (env . fenv))` with both hooks bound to NIL.
    fn eval_hook(&mut self, hook: Value, form: Value) -> LResult {
        self.scoped(|it| {
            it.stack.extend([hook, form]);
            let env = it.cons(it.env, it.fenv);
            it.stack.push(env);
            it.dyn_bind(it.s.evalhook, Value::Nil);
            it.dyn_bind(it.s.applyhook, Value::Nil);
            it.apply(hook, &[form, env])
        })
    }

    /// C `applyhook`: `(hook fun evaluated-args)` with both hooks bound to NIL.
    /// The arguments are evaluated with the hooks still in place.
    fn apply_hook(&mut self, hook: Value, fun: Value, args: Value) -> LResult {
        self.scoped(|it| {
            it.stack.push(hook);
            let argv = it.eval_args(args)?;
            let list = it.list(&argv);
            it.stack.push(list);
            it.dyn_bind(it.s.evalhook, Value::Nil);
            it.dyn_bind(it.s.applyhook, Value::Nil);
            it.apply(hook, &[fun, list])
        })
    }

    /// C `evform`. An error is signalled here (see debug.rs), while the
    /// environment and the call frames of the failing form are still in place.
    fn eval_form(&mut self, form: Value) -> LResult {
        if self.depth >= MAX_DEPTH {
            return fail("evaluation stack overflow");
        }
        let sp = self.stack.len();
        let fl = self.frames.len();
        self.stack.push(form);
        if let Err(e) = self.safe_point() {
            self.stack.truncate(sp);
            return Err(e);
        }
        self.depth += 1;
        let r = match self.eval_form_inner(form) {
            Err(e @ Unwind::Error { .. }) => Err(self.signal(e)),
            r => r,
        };
        self.depth -= 1;
        self.frames.truncate(fl);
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
        // C: a call through a symbol on *TRACELIST* is traced (subrs and functions).
        let traced = self.is_symbol(head) && self.is_traced(head);
        // The function cell could be redefined while the arguments are evaluated.
        self.stack.push(fun);
        let ahook = self.value(self.s.applyhook);
        let ahook = (!matches!(ahook, Value::Nil | Value::Unbound)).then_some(ahook);
        match self.heap.get(fun) {
            Some(Obj::Subr(id)) => {
                let b = &TABLE[*id as usize];
                let r = match b.kind {
                    Kind::FSubr(f) => {
                        // C: forms like PROGN start with one NIL result.
                        self.results = None;
                        self.frames.push(Frame::List { fun, args });
                        f(self, args)
                    }
                    Kind::Subr(_) if ahook.is_some() => {
                        return self.apply_hook(ahook.unwrap(), fun, args);
                    }
                    Kind::Subr(f) => {
                        let mv = b.mv;
                        let argv = self.eval_args(args)?;
                        self.push_frame(fun, argv.len());
                        if traced {
                            self.trace_enter(head, &argv)?;
                        }
                        let r = f(self, &argv);
                        if !mv && r.is_ok() {
                            self.results = None;
                        }
                        return match r {
                            Ok(v) if traced => self.trace_exit(head, v),
                            r => r,
                        };
                    }
                };
                // C: a non-local exit (RETURN, THROW) keeps the values it carries.
                if !b.mv && r.is_ok() {
                    self.results = None;
                }
                r
            }
            Some(Obj::Closure(c)) if c.is_macro => {
                let items = self.list_items(args);
                let expansion = self.call_closure(fun, &items)?;
                self.stack.push(expansion);
                if !self.value(self.s.displace_macros).is_nil() && self.is_cons(expansion) {
                    // Replace the macro call in the source by its expansion.
                    self.set_car(form, self.car(expansion));
                    self.set_cdr(form, self.cdr(expansion));
                }
                self.eval(expansion)
            }
            Some(Obj::Closure(_)) if ahook.is_some() => self.apply_hook(ahook.unwrap(), fun, args),
            Some(Obj::Closure(_)) => {
                let argv = self.eval_args(args)?;
                self.push_frame(fun, argv.len());
                if traced {
                    self.trace_enter(head, &argv)?;
                    let v = self.call_closure(fun, &argv)?;
                    return self.trace_exit(head, v);
                }
                self.call_closure(fun, &argv)
            }
            _ => error("bad function", fun),
        }
    }

    fn is_traced(&self, sym: Value) -> bool {
        let mut l = self.value(self.s.tracelist);
        while self.is_cons(l) {
            if self.car(l) == sym {
                return true;
            }
            l = self.cdr(l);
        }
        false
    }

    /// Write trace text to `*TRACE-OUTPUT*` with `*TRACELIST*` bound to NIL
    /// (C `trcputstr`/`trcprin1` inside `doenter`/`doexit`).
    fn trace_print(&mut self, head: &[u8], vals: &[Value], tail: &[u8]) -> LResult<()> {
        let tl = self.s.tracelist;
        let saved = self.value(tl);
        self.set_value(tl, Value::Nil);
        let mut text = head.to_vec();
        let mut r = Ok(());
        for (i, &v) in vals.iter().enumerate() {
            if i > 0 {
                text.push(b' ');
            }
            match self.print_to_vec(v, true) {
                Ok(b) => text.extend_from_slice(&b),
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
        }
        self.set_value(tl, saved);
        r?;
        text.extend_from_slice(tail);
        let out = self.value(self.s.trace_output);
        self.put(out, &text);
        Ok(())
    }

    /// C `doenter`. `args` are rooted by the caller.
    fn trace_enter(&mut self, sym: Value, args: &[Value]) -> LResult<()> {
        let mut head = vec![b' '; self.trace_indent];
        self.trace_indent += 1;
        head.extend_from_slice(b"Entering: ");
        head.extend_from_slice(self.symbol_name(sym));
        head.extend_from_slice(b", Argument list: (");
        self.trace_print(&head, args, b")\n")
    }

    /// C `doexit`: shows every value; keeps them as the result.
    fn trace_exit(&mut self, sym: Value, v: Value) -> LResult {
        self.trace_indent = self.trace_indent.saturating_sub(1);
        let saved = self.results.clone();
        let vals = self.values_of(v);
        let sp = self.stack.len();
        self.stack.extend_from_slice(&vals);
        let mut head = vec![b' '; self.trace_indent];
        head.extend_from_slice(b"Exiting: ");
        head.extend_from_slice(self.symbol_name(sym));
        head.extend_from_slice(match vals.len() {
            0 => b", No values. ".as_slice(),
            1 => b", Value: ",
            _ => b", Values: ",
        });
        let r = self.trace_print(&head, &vals, b"\n");
        self.stack.truncate(sp);
        r?;
        self.results = saved;
        Ok(v)
    }

    /// Record a call whose `argc` arguments are the top of the stack.
    fn push_frame(&mut self, fun: Value, argc: usize) {
        let base = self.stack.len() - argc;
        self.frames.push(Frame::Args { fun, base, argc });
    }

    /// Evaluate arguments, leaving them on the stack (rooted) and returning a copy.
    fn eval_args(&mut self, mut args: Value) -> LResult<Vec<Value>> {
        let base = self.stack.len();
        while let Some((form, rest)) = self.pair(args) {
            let v = self.eval(form)?;
            self.stack.push(v);
            args = rest;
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
            Some(&Obj::Subr(id)) => match TABLE[id as usize].kind {
                Kind::Subr(f) => {
                    let id = id as usize;
                    let (sp, fl) = (self.stack.len(), self.frames.len());
                    self.stack.push(fun);
                    self.stack.extend_from_slice(args);
                    self.push_frame(fun, args.len());
                    let r = f(self, args);
                    self.frames.truncate(fl);
                    self.stack.truncate(sp);
                    if !TABLE[id].mv && r.is_ok() {
                        self.results = None;
                    }
                    r
                }
                Kind::FSubr(_) => error("bad function", fun),
            },
            Some(Obj::Closure(c)) if !c.is_macro => {
                let (sp, fl) = (self.stack.len(), self.frames.len());
                self.stack.push(fun);
                self.stack.extend_from_slice(args);
                self.push_frame(fun, args.len());
                let r = self.call_closure(fun, args);
                self.frames.truncate(fl);
                self.stack.truncate(sp);
                r
            }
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
            it.results = None;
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

    pub(crate) fn parse_lambda_list(&mut self, mut fargs: Value) -> LResult<Params> {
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
    pub(crate) fn bind_args(&mut self, p: &Params, args: &[Value]) -> LResult<()> {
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
        while let Some((mut frame, next)) = self.pair(env) {
            while let Some((b, rest)) = self.pair(frame) {
                if self.pair(b).is_some_and(|(s, _)| s == sym) {
                    return Some(b);
                }
                frame = rest;
            }
            env = next;
        }
        None
    }

    /// C `xlxgetvalue` search: a lexical binding cell, or an instance or class
    /// variable when a method's `(object . class)` frame comes first.
    pub fn lookup_var(&self, sym: Value) -> Option<Slot> {
        let mut env = self.env;
        while let Some((mut frame, next)) = self.pair(env) {
            match self.pair(frame) {
                Some((first, _)) if self.is_object(first) => {
                    if let Some(slot) = self.object_slot(frame, sym) {
                        return Some(slot);
                    }
                }
                _ => {
                    while let Some((b, rest)) = self.pair(frame) {
                        if self.pair(b).is_some_and(|(s, _)| s == sym) {
                            return Some(Slot::Cell(b));
                        }
                        frame = rest;
                    }
                }
            }
            env = next;
        }
        None
    }

    /// C `xlgetvalue`.
    pub fn get_var(&self, sym: Value) -> LResult {
        let v = match self.lookup_var(sym) {
            Some(slot) => self.get_slot(slot),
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
        match self.lookup_var(sym) {
            Some(slot) => self.set_slot(slot, val),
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

    /// C `xlxgetfunction`: like `get_fun` but `Unbound` instead of an error.
    pub fn lookup_fun(&self, sym: Value) -> Value {
        match self.lookup(sym, self.fenv) {
            Some(b) => self.cdr(b),
            None => self.function(sym),
        }
    }

    /// C `macroexpand` on a form: the expansion, or `None` if it isn't a macro call.
    pub fn macroexpand_1(&mut self, form: Value) -> LResult<Option<Value>> {
        if !self.is_cons(form) || !self.is_symbol(self.car(form)) {
            return Ok(None);
        }
        let fun = self.lookup_fun(self.car(form));
        if !matches!(self.heap.get(fun), Some(Obj::Closure(c)) if c.is_macro) {
            return Ok(None);
        }
        let sp = self.stack.len();
        self.stack.extend([form, fun]);
        let args = self.list_items(self.cdr(form));
        let r = self.call_closure(fun, &args);
        self.stack.truncate(sp);
        r.map(Some)
    }

    /// C `xlexpandmacros`: expand until the form isn't a macro call.
    pub fn macroexpand(&mut self, mut form: Value) -> LResult {
        let sp = self.stack.len();
        let r = loop {
            match self.macroexpand_1(form) {
                Ok(Some(f)) => {
                    form = f;
                    self.stack.push(f);
                }
                Ok(None) => break Ok(form),
                Err(e) => break Err(e),
            }
        };
        self.stack.truncate(sp);
        r
    }

    /// C `eql`: EQ, or numbers of the same type and value.
    pub fn eql(&self, a: Value, b: Value) -> bool {
        match (a, b) {
            (Value::Flonum(x), Value::Flonum(y)) => x == y,
            (Value::Obj(_), Value::Obj(_)) => a == b || self.num_eql(a, b),
            _ => a == b,
        }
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
        Unwind::TopLevel | Unwind::CleanUp | Unwind::Continue | Unwind::BrkLevel => Vec::new(),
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
        // Rooted as *STANDARD-INPUT*: the stack is reset after each error.
        let inp = it.make_ustream(src.as_bytes());
        let stdin = it.enter("*STANDARD-INPUT*");
        it.set_value(stdin, inp);
        let mut out = Vec::new();
        loop {
            let r = match it.read(inp) {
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
        // Addresses differ under GC stress, so these are checked per mode.
        for stress in [false, true] {
            assert!(run_with("(lambda (x) x)", stress).starts_with("#<Closure: #"));
            assert!(run_with("#'car", stress).starts_with("#<Subr-CAR: #"));
            assert!(run_with("(defun named () 1) #'named", stress).contains("#<Closure-NAMED: #"));
        }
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

    #[test]
    fn list_builtins() {
        assert_eq!(
            run("(cadr '(1 2 3)) (list* 1 2 '(3)) (append '(1) '(2) 3) (reverse \"abc\")"),
            "2 (1 2 3) (1 2 . 3) \"cba\""
        );
        assert_eq!(
            run(
                "(nth 1 '(a b)) (nthcdr 5 '(a)) (last '(1 2 3)) (butlast '(1 2 3)) (length #(1 2))"
            ),
            "B NIL (3) (1 2) 2"
        );
        assert_eq!(
            run(
                "(member 2 '(1 2 3)) (member \"b\" '(\"a\" \"b\") :test #'equal) \
                 (assoc 'b '((a . 1) (b . 2))) (assoc 2 '((1 . a) (3 . b)) :key #'1+)"
            ),
            "(2 3) (\"b\") (B . 2) (1 . A)"
        );
        assert_eq!(
            run("(mapcar #'+ '(1 2 3) '(10 20)) (mapcan #'list '(1 2)) \
                 (maplist #'identity '(1 2)) (mapc #'1+ '(1))"),
            "(11 22) (1 2) ((1 2) (2)) (1)"
        );
        assert_eq!(
            run(
                "(nconc (list 1) nil (list 2)) (nreverse (list 1 2 3)) (equal '(1 \"a\") '(1 \"a\"))"
            ),
            "(1 2) (3 2 1) T"
        );
    }

    #[test]
    fn setf_places() {
        assert_eq!(
            run("(setq l (list 1 2 3) v (make-array 2) s (string \"ab\")) \
                 (setf (car l) 'a (nth 2 l) 'c) l (setf (aref v 1) 'x) v \
                 (setf (aref s 0) #\\z) s (setf (get 'p 'k) 5) (get 'p 'k) (symbol-plist 'p)"),
            "\"ab\" C (A 2 C) X #(NIL X) #\\z \"zb\" 5 5 (K 5)"
        );
        assert_eq!(
            run(
                "(defun set-first (l v) (rplaca l v) v) (putprop 'first2 'set-first '*setf*) \
                 (defmacro first2 (l) `(car ,l)) (setq m (list 1 2)) (setf (first2 m) 9) m"
            ),
            "SET-FIRST SET-FIRST FIRST2 (1 2) 9 (9 2)"
        );
    }

    #[test]
    fn symbols_and_strings() {
        assert_eq!(
            run(
                "(symbol-name 'abc) (boundp 'nope) (fboundp 'car) (gensym) (gensym \"X\") \
                 (intern \"FOO\" \"KEYWORD\") (string-upcase \"aBc\" :start 1)"
            ),
            "\"ABC\" NIL T #:G1 #:X2 :FOO \"aBC\""
        );
        assert_eq!(
            run(
                "(concatenate 'string \"ab\" '(#\\c)) (subseq '(1 2 3) 1) (string< \"abc\" \"abd\") \
                 (string= \"a\" \"a\") (string-trim \" \" \" x \") (char \"abc\" 2) (char-int #\\A) \
                 (alphanumericp #\\M-C-@) (digit-char-p #\\7)"
            ),
            "\"abc\" (2 3) 2 T \"x\" #\\c 65 NIL 7"
        );
    }

    #[test]
    fn format_and_streams() {
        assert_eq!(
            run(
                "(format nil \"~a ~s ~5d|~2,'0d|~:d\" \"a\" \"a\" 42 7 1234567) \
                 (format nil \"~{~a~^, ~}~%~&x~10tY\" '(1 2 3)) (format nil \"~@{<~a>~}\" 1 2) \
                 (format nil \"~:{~a=~a ~}\" '((a 1) (b 2))) (format nil \"~d item~:p\" 2)"
            ),
            "\"a \\\"a\\\"    42|07|1,234,567\" \"1, 2, 3\nx         Y\" \"<1><2>\" \"A=1 B=2 \" \"2 items\""
        );
        assert_eq!(
            run(
                "(progn (setq s (make-string-input-stream \"(a b) 12 xy\nz\")) t) (read s) (read s) \
                 (read-char s) (read-line s) (read s) (read s nil 'eof) \
                 (let ((o (make-string-output-stream))) (prin1 \"q\" o) (princ 5 o) (get-output-stream-string o))"
            ),
            "T (A B) 12 #\\x \"y\" Z EOF \"\\\"q\\\"5\""
        );
    }

    #[test]
    fn number_tower() {
        assert_eq!(
            run(
                "(* 99999999999 99999999999) (- (expt 2 64) (expt 2 64)) (/ 6 -4) #b101/11 #C(1 2) \
                 (* #C(0 1) #C(0 1)) (sqrt -4) (abs #C(3 4)) (floor -5 2) (round 7/2) (gcd 12 18) \
                 (eql (expt 2 70) (expt 2 70)) (let ((l (list 1/2 #C(1.5 2)))) (gc) l) \
                 (let ((*print-base* 16)) (format nil \"~a ~x\" 255 (expt 2 70)))"
            ),
            "9999999999800000000001 0 -3/2 5/3 #C(1 2) -1 #C(0.0 2.0) 5.0 -3 4 6 T (1/2 #C(1.5 2.0)) \"FF 400000000000000000\""
        );
    }

    #[test]
    fn multiple_values() {
        assert_eq!(
            run("(defun f () (values 1 2)) (defun l (&rest x) x) \
                 (multiple-value-call #'l (f) (values) (floor -5 2)) \
                 (multiple-value-call #'l (block b (return-from b (f)))) \
                 (multiple-value-call #'l (unwind-protect (f) (values 3 4))) \
                 (multiple-value-call #'l (or (f) 3) (progn) (list (f))) \
                 (multiple-value-call #'l (multiple-value-prog1 (f) (values 5 6))) \
                 (nth-value 1 (f)) (multiple-value-call #'l (catch 'x (throw 'x (f))))"),
            "F L (1 2 -3 1) (1 2) (1 2) (1 NIL (1)) (1 2) 2 (1 2)"
        );
    }

    #[test]
    fn sequences() {
        assert_eq!(
            run(
                "(remove 'b '(a b c b) :count 1 :from-end t) (delete-if #'oddp (list 1 2 3 4)) \
                 (substitute #\\x #\\a \"banana\") (position #\\n \"banana\" :from-end t) \
                 (find 3 #((1) (3 x)) :key #'car) (search '(c d) \"abcd\" :test #'eql) \
                 (reduce #'+ #(1 2 3) :initial-value 10) (remove-duplicates '(a b a c b)) \
                 (map 'string #'char-upcase \"abc\") (every #'numberp '(1 2)) \
                 (sort (list 3 1 2) #'<) (sort \"cab\" #'char<) (union '(a b) '(b c)) \
                 (subst 'x 'a '(a (b a))) (sublis '((a . 1)) '(a b)) (coerce \"ab\" 'list) \
                 (funcall (complement #'oddp) 2) (let ((v (vector 1 2))) (setf (elt v 1) 5) v)"
            ),
            "(A B C) (2 4) \"bxnxnx\" 4 (3 X) NIL 16 (A C B) \"ABC\" T (1 2 3) \"abc\" \
             (C A B) (X (B X)) (1 B) (#\\a #\\b) T #(1 5)"
        );
    }

    #[test]
    fn hash_tables_and_packages() {
        assert_eq!(
            run(
                "(progn (setq h (make-hash-table :test #'equal)) nil) (setf (gethash \"a\" h) 1) \
                 (nth-value 1 (gethash \"a\" h)) (gethash \"b\" h 0) \
                 (remhash \"a\" h) (hash-table-count h) (type-of h) (hash 'abc 199) \
                 (package-name (make-package \"P\" :use '(\"XLISP\"))) (export (intern \"S\" \"P\") \"P\") \
                 (find-symbol \"S\" \"P\") (use-package \"P\") \
                 (eq 's (find-symbol \"S\" \"P\")) (nth-value 1 (find-symbol \"S\")) \
                 (unuse-package \"P\") (delete-package \"P\") (find-package \"P\")"
            ),
            "NIL 1 T 0 T 0 HASH-TABLE 53 \"P\" T P:S T T :INHERITED T T NIL"
        );
    }

    #[test]
    fn objects() {
        assert_eq!(
            run("(progn (setq c1 (send class :new '(a) '(k))) nil) \
                 (progn (setq c2 (send class :new '(b) nil c1)) nil) \
                 (progn (send c1 :answer :isnew '(x) '((setq a x k 7) self)) nil) \
                 (progn (send c1 :answer :get '() '((list a k))) nil) \
                 (progn (send c2 :answer :get '() '((cons b (send-super :get)))) nil) \
                 (progn (send c2 :answer :prin1 '(&optional s) '((princ \"<c2>\" s))) nil) \
                 (progn (setq o (send c2 :new 1)) nil) (send o :get) (objectp o) (type-of o) \
                 (format nil \"[~a]\" (list o)) (send (send c1 :new 2) :get)"),
            "NIL NIL NIL NIL NIL NIL NIL (NIL 1 7) T OBJECT \"[(<c2>)]\" (2 7)"
        );
    }

    #[test]
    fn structs_typep_and_format() {
        assert_eq!(
            run(
                "(defstruct pt x (y (+ 1 2))) (setq p (make-pt :x 1)) (setf (pt-x p) 5) \
                 (list (pt-x p) (pt-y p) (pt-p p) (pt-p 3)) (copy-pt #s(pt x 2)) \
                 (typep 3 'integer) (typep p 'pt) (typep \"a\" '(or integer string)) \
                 (format nil \"~R ~:R ~@R ~(~A~) ~:@(~A~)\" 21 2 14 \"AB\" \"cd\") \
                 (format nil \"~[a~;b~:;z~] ~:[n~;y~] ~? ~3,4,'0R\" 5 t \"~A\" '(q) 5) \
                 (string-capitalize \"hello WORLD 1st\")"
            ),
            "PT #S(PT X 1 Y 3) 5 (5 3 T NIL) #S(PT X 2 Y 3) T T T \
             \"twenty-one second XIV ab CD\" \"z y Q 0012\" \"Hello World 1St\""
        );
    }

    #[test]
    fn getf_psetf_random_generic() {
        assert_eq!(
            run(
                "(setq pl (list :a 1)) (setf (getf pl :b) 2) (getf pl :b) (getf pl :c 0) \
                 (setq a 1 b 2) (psetf a b b a) (list a b) (random 100) (random 100) \
                 (random 1000 (make-random-state :data 7)) \
                 (random 8 (make-random-state :data 1798134475760)) (generic '(1 . 2)) \
                 (trace f) (untrace f) (errset (continue) nil)"
            ),
            "(:A 1) 2 2 0 2 NIL (2 1) 7 49 649 0 (1 . 2) (F) NIL NIL"
        );
    }

    #[test]
    fn read_preserving_whitespace_and_streams() {
        assert_eq!(
            run("(progn (setq s (make-string-input-stream \"ab cd\")) nil) \
                 (read-preserving-whitespace s) (read-char s) (input-stream-p s) \
                 (close s) (open-stream-p s) (file-position *terminal-io*)"),
            "NIL AB #\\Space T T NIL NIL"
        );
    }

    #[test]
    fn hooks_and_pprint() {
        assert_eq!(
            run(
                "(defun eh (f e) (setq seen (cons f seen)) (evalhook f #'eh nil e)) \
                 (setq seen nil) (evalhook '(+ 1 (* 2 3)) #'eh nil) (reverse seen) \
                 (defun ah (f a) (setq seen (cons a seen)) (apply f a)) \
                 (setq seen nil) (let ((*applyhook* #'ah)) (+ 1 (* 2 3))) seen \
                 (applyhook #'+ '(1 2) nil nil) \
                 (progn (setq s (make-string-output-stream)) nil) \
                 (pprint '(defun f (x) (if (zerop x) 0 (+ x (f (- x 1)))) (list x x x x)) s) \
                 (get-output-stream-string s)"
            ),
            "EH NIL 7 (1 (* 2 3) 2 3) AH NIL 7 ((1 6) (2 3)) 3 NIL NIL \
             \"(DEFUN F\n       (X)\n       (IF (ZEROP X) 0 (+ X (F (- X 1))))\n       (LIST X X X X))\n\""
        );
    }

    #[test]
    fn errset_macroexpand_and_displacement() {
        assert_eq!(
            run(
                "(errset (car 1) nil) (errset 5) (defmacro m (x) `(+ ,x 1)) (macroexpand '(m 2)) \
                 (setq *displace-macros* t) (setq f '(m 3)) (eval f) f"
            ),
            "NIL (5) M (+ 2 1) T (M 3) 4 (+ 3 1)"
        );
        assert_eq!(run("(error \"boom\" 7) (+ 1 1)"), "<boom> 2");
    }
    #[test]
    fn latin1_characters() {
        use crate::io::{latin1, utf8};
        use crate::reader::{to_lower, to_upper};
        assert_eq!(latin1("això €".as_bytes()), b"aix\xf2 ?");
        assert_eq!(latin1(b"\xe0 Latin-1 file"), b"\xe0 Latin-1 file");
        assert_eq!(utf8(b"\xc9s"), "És");
        assert_eq!((to_upper(0xe0), to_lower(0xc9)), (0xc0, 0xe9));
        assert_eq!(
            (to_upper(0xf7), to_upper(0xdf), to_lower(0xd7)),
            (0xf7, 0xdf, 0xd7)
        );
        let mut s = latin1("ÀNGEL més".as_bytes());
        crate::builtins::string::convert_case(&mut s, b'C');
        assert_eq!(utf8(&s), "Àngel Més");
    }
}
