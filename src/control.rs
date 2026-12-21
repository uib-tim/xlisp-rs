//! Special forms (C: xlcont.c, DEFVAR & co. from xlsys.c).
//!
//! Each special form gets its unevaluated argument list, which stays rooted
//! because the whole form is on the GC stack while it runs.

use crate::eval::unwind_values;
use crate::interp::{Ctx, Interp};
use crate::value::{LResult, Unwind, Value, error, fail};

// --- argument helpers (C xlgetarg & co.) ---

/// Next argument, or "too few arguments".
fn arg(it: &Interp, args: &mut Value) -> LResult {
    if !it.is_cons(*args) {
        return fail("too few arguments");
    }
    let a = it.car(*args);
    *args = it.cdr(*args);
    Ok(a)
}

/// C `xllastarg`.
fn last(it: &Interp, args: Value) -> LResult<()> {
    if it.is_cons(args) {
        return fail("too many arguments");
    }
    Ok(())
}

fn more(it: &Interp, args: Value) -> bool {
    it.is_cons(args)
}

/// C `xlgasymbol`.
fn sym_arg(it: &Interp, args: &mut Value) -> LResult {
    let a = arg(it, args)?;
    if !it.is_symbol(a) {
        return error("bad argument type", a);
    }
    Ok(a)
}

/// C `xlgalist`.
fn list_arg(it: &Interp, args: &mut Value) -> LResult {
    let a = arg(it, args)?;
    if !it.is_list(a) {
        return error("bad argument type", a);
    }
    Ok(a)
}

/// Optional evaluated argument, NIL when absent.
fn opt_eval(it: &mut Interp, args: &mut Value) -> LResult {
    if more(it, *args) {
        let a = arg(it, args)?;
        it.eval(a)
    } else {
        Ok(Value::Nil)
    }
}

// --- quoting and functions ---

pub fn quote(it: &mut Interp, mut args: Value) -> LResult {
    let v = arg(it, &mut args)?;
    last(it, args)?;
    Ok(v)
}

pub fn function(it: &mut Interp, mut args: Value) -> LResult {
    let v = arg(it, &mut args)?;
    last(it, args)?;
    if it.is_cons(v) && it.car(v) == it.s.lambda && it.is_cons(it.cdr(v)) {
        let rest = it.cdr(v);
        let (fargs, body) = (it.car(rest), it.cdr(rest));
        it.make_closure(Value::Nil, false, fargs, body, it.env, it.fenv)
    } else if it.is_symbol(v) {
        it.get_fun(v)
    } else {
        error("not a function", v)
    }
}

pub fn lambda(it: &mut Interp, mut args: Value) -> LResult {
    let fargs = list_arg(it, &mut args)?;
    it.make_closure(Value::Nil, false, fargs, args, it.env, it.fenv)
}

pub fn defun(it: &mut Interp, mut args: Value) -> LResult {
    let sym = sym_arg(it, &mut args)?;
    let fargs = list_arg(it, &mut args)?;
    let f = it.make_closure(sym, false, fargs, args, it.env, it.fenv)?;
    it.set_function(sym, f);
    Ok(sym)
}

pub fn defmacro(it: &mut Interp, mut args: Value) -> LResult {
    let sym = sym_arg(it, &mut args)?;
    let fargs = list_arg(it, &mut args)?;
    let f = it.make_closure(sym, true, fargs, args, Value::Nil, Value::Nil)?;
    it.set_function(sym, f);
    Ok(sym)
}

pub fn backquote(it: &mut Interp, mut args: Value) -> LResult {
    let expr = arg(it, &mut args)?;
    last(it, args)?;
    let sp = it.stack.len();
    let r = bquote(it, expr);
    it.stack.truncate(sp);
    r
}

/// C `bquote1`. Partial results are pushed on the stack.
fn bquote(it: &mut Interp, expr: Value) -> LResult {
    if !it.is_cons(expr) {
        return Ok(expr);
    }
    let head = it.car(expr);
    if head == it.s.comma {
        let rest = it.cdr(expr);
        if !it.is_cons(rest) {
            return fail("bad comma expression");
        }
        return it.eval(it.car(rest));
    }
    if it.is_cons(head) && it.car(head) == it.s.comma_at {
        let rest = it.cdr(head);
        if !it.is_cons(rest) {
            return fail("bad comma-at expression");
        }
        let spliced = it.eval(it.car(rest))?;
        if !it.is_list(spliced) {
            return error("not a list", spliced);
        }
        it.stack.push(spliced);
        let tail = bquote(it, it.cdr(expr))?;
        let items = it.list_items(spliced);
        return Ok(items.iter().rev().fold(tail, |acc, &x| it.cons(x, acc)));
    }
    let a = bquote(it, head)?;
    it.stack.push(a);
    let d = bquote(it, it.cdr(expr))?;
    Ok(it.cons(a, d))
}

// --- assignment and definitions ---

pub fn setq(it: &mut Interp, mut args: Value) -> LResult {
    let mut val = Value::Nil;
    while more(it, args) {
        let sym = sym_arg(it, &mut args)?;
        let form = arg(it, &mut args)?;
        val = it.eval(form)?;
        it.set_var(sym, val)?;
    }
    Ok(val)
}

pub fn psetq(it: &mut Interp, mut args: Value) -> LResult {
    let sp = it.stack.len();
    let mut pairs = Vec::new();
    while more(it, args) {
        let sym = sym_arg(it, &mut args)?;
        let form = arg(it, &mut args)?;
        let val = it.eval(form)?;
        it.stack.push(val);
        pairs.push((sym, val));
    }
    // C sets them in reverse order.
    for &(sym, val) in pairs.iter().rev() {
        it.set_var(sym, val)?;
    }
    it.stack.truncate(sp);
    Ok(Value::Nil)
}

/// Optional documentation string at the end of DEFVAR & co. (ignored, as in C).
fn skip_doc(it: &Interp, mut args: Value) -> LResult<()> {
    if more(it, args) {
        arg(it, &mut args)?;
        last(it, args)?;
    }
    Ok(())
}

pub fn defvar(it: &mut Interp, mut args: Value) -> LResult {
    let sym = sym_arg(it, &mut args)?;
    let form = if more(it, args) {
        arg(it, &mut args)?
    } else {
        Value::Nil
    };
    skip_doc(it, args)?;
    if it.is_constant(sym) {
        return error("can't assign/bind to constant", sym);
    }
    if matches!(it.value(sym), Value::Unbound) {
        let v = it.eval(form)?;
        it.set_value(sym, v);
    }
    it.symbol_mut(sym).unwrap().special = true;
    Ok(sym)
}

pub fn defparameter(it: &mut Interp, mut args: Value) -> LResult {
    let sym = sym_arg(it, &mut args)?;
    let form = arg(it, &mut args)?;
    skip_doc(it, args)?;
    if it.is_constant(sym) {
        return error("can't assign/bind to constant", sym);
    }
    let v = it.eval(form)?;
    it.set_value(sym, v);
    it.symbol_mut(sym).unwrap().special = true;
    Ok(sym)
}

pub fn defconstant(it: &mut Interp, mut args: Value) -> LResult {
    let sym = sym_arg(it, &mut args)?;
    let form = arg(it, &mut args)?;
    skip_doc(it, args)?;
    let v = it.eval(form)?;
    if sym.is_nil() {
        return fail("can't redefine NIL");
    }
    if it.is_special(sym) {
        if !it.is_constant(sym) {
            return error("can't make special variable into a constant", sym);
        }
        if !it.eql(it.value(sym), v) {
            let err = it.std_stream("*ERROR-OUTPUT*");
            it.put(err, b"WARNING-- redefinition of constant ");
            it.print_to(err, sym, true)?;
            it.put(err, b"\n");
        }
    }
    it.set_value(sym, v);
    let s = it.symbol_mut(sym).unwrap();
    s.special = true;
    s.constant = true;
    Ok(sym)
}

// --- conditionals ---

pub fn cond(it: &mut Interp, mut args: Value) -> LResult {
    while more(it, args) {
        let clause = arg(it, &mut args)?;
        if !it.is_cons(clause) {
            return error("bad cond clause", clause);
        }
        let test = it.eval(it.car(clause))?;
        if !test.is_nil() {
            let body = it.cdr(clause);
            return if it.is_cons(body) {
                it.eval_body(body)
            } else {
                it.results = None;
                Ok(test)
            };
        }
    }
    Ok(Value::Nil)
}

pub fn when(it: &mut Interp, mut args: Value) -> LResult {
    let test = arg(it, &mut args)?;
    if it.eval(test)?.is_nil() {
        Ok(Value::Nil)
    } else {
        it.eval_body(args)
    }
}

pub fn unless(it: &mut Interp, mut args: Value) -> LResult {
    let test = arg(it, &mut args)?;
    if it.eval(test)?.is_nil() {
        it.eval_body(args)
    } else {
        Ok(Value::Nil)
    }
}

pub fn if_(it: &mut Interp, mut args: Value) -> LResult {
    let test = arg(it, &mut args)?;
    let then = arg(it, &mut args)?;
    let other = if more(it, args) {
        arg(it, &mut args)?
    } else {
        Value::Nil
    };
    last(it, args)?;
    let branch = if it.eval(test)?.is_nil() { other } else { then };
    it.eval(branch)
}

pub fn case(it: &mut Interp, mut args: Value) -> LResult {
    let form = arg(it, &mut args)?;
    let key = it.eval(form)?;
    let sp = it.stack.len();
    it.stack.push(key);
    let mut r = Ok(Value::Nil);
    while more(it, args) {
        let clause = arg(it, &mut args)?;
        if !it.is_cons(clause) {
            r = error("bad case clause", clause);
            break;
        }
        let keys = it.car(clause);
        let hit = (keys == it.s.t && !more(it, args))
            || (it.is_list(keys) && it.list_items(keys).iter().any(|&k| it.eql(k, key)))
            || it.eql(key, keys);
        if hit {
            r = it.eval_body(it.cdr(clause));
            break;
        }
    }
    it.stack.truncate(sp);
    r
}

pub fn and(it: &mut Interp, mut args: Value) -> LResult {
    let mut val = it.s.t;
    while more(it, args) {
        let form = arg(it, &mut args)?;
        val = it.eval(form)?;
        if val.is_nil() {
            break;
        }
    }
    if more(it, args) {
        // C: only the last form passes on its values.
        it.results = None;
    }
    Ok(val)
}

pub fn or(it: &mut Interp, mut args: Value) -> LResult {
    let mut val = Value::Nil;
    while more(it, args) {
        let form = arg(it, &mut args)?;
        val = it.eval(form)?;
        if !val.is_nil() {
            break;
        }
    }
    if more(it, args) {
        it.results = None;
    }
    Ok(val)
}

// --- sequencing ---

pub fn progn(it: &mut Interp, args: Value) -> LResult {
    it.eval_body(args)
}

/// C `progx`: value of the n-th form.
fn progx(it: &mut Interp, mut args: Value, n: usize) -> LResult {
    let sp = it.stack.len();
    let mut val = Value::Nil;
    let mut i = 0;
    while more(it, args) {
        let form = arg(it, &mut args)?;
        let v = it.eval(form)?;
        i += 1;
        if i <= n {
            val = v;
            it.stack.push(val);
        }
    }
    it.stack.truncate(sp);
    Ok(val)
}

pub fn prog1(it: &mut Interp, args: Value) -> LResult {
    progx(it, args, 1)
}

pub fn prog2(it: &mut Interp, args: Value) -> LResult {
    progx(it, args, 2)
}

// --- binding forms ---

/// C `dobindings`: bind `(var init)` entries into the frame `env`. Parallel
/// bindings (`seq` false) evaluate every init first and bind specials last.
fn do_bindings(it: &mut Interp, list: Value, env: Value, seq: bool) -> LResult<()> {
    let mut deferred = Vec::new();
    for bnd in it.list_items(list) {
        let (sym, val) = if it.is_symbol(bnd) {
            (bnd, Value::Nil)
        } else if it.is_cons(bnd) {
            let sym = it.car(bnd);
            if !it.is_symbol(sym) {
                return error("bad argument type", sym);
            }
            let rest = it.cdr(bnd);
            let val = if it.is_cons(rest) {
                it.eval(it.car(rest))?
            } else {
                Value::Nil
            };
            (sym, val)
        } else {
            return fail("bad binding");
        };
        if it.is_constant(sym) {
            return error("can't assign/bind to constant", sym);
        }
        if !it.is_special(sym) {
            it.lex_bind(sym, val, env);
        } else if seq {
            it.dyn_bind(sym, val);
        } else {
            it.stack.push(val);
            deferred.push((sym, val));
        }
    }
    for &(sym, val) in deferred.iter().rev() {
        it.dyn_bind(sym, val);
    }
    Ok(())
}

/// Shared by LET/LET*, PROG/PROG* and DO/DO*: a new frame with the bindings.
fn bind_frame(it: &mut Interp, bindings: Value, parallel: bool) -> LResult<()> {
    let frame = it.cons(Value::Nil, it.env);
    it.stack.push(frame);
    if !parallel {
        it.env = frame;
    }
    do_bindings(it, bindings, frame, !parallel)?;
    it.env = frame;
    Ok(())
}

fn let_(it: &mut Interp, mut args: Value, parallel: bool) -> LResult {
    let bindings = list_arg(it, &mut args)?;
    it.scoped(|it| {
        bind_frame(it, bindings, parallel)?;
        it.eval_body(args)
    })
}

pub fn let_par(it: &mut Interp, args: Value) -> LResult {
    let_(it, args, true)
}

pub fn let_seq(it: &mut Interp, args: Value) -> LResult {
    let_(it, args, false)
}

pub fn progv(it: &mut Interp, mut args: Value) -> LResult {
    let vars_form = arg(it, &mut args)?;
    let vals_form = arg(it, &mut args)?;
    it.scoped(|it| {
        let vars = it.eval(vars_form)?;
        if !it.is_list(vars) {
            return error("bad argument type", vars);
        }
        it.stack.push(vars);
        let vals = it.eval(vals_form)?;
        if !it.is_list(vals) {
            return error("bad argument type", vals);
        }
        it.stack.push(vals);
        let mut vals = it.list_items(vals).into_iter();
        for var in it.list_items(vars) {
            if !it.is_symbol(var) {
                return error("expecting a symbol", var);
            }
            if it.is_constant(var) {
                return error("can't assign/bind to constant", var);
            }
            it.dyn_bind(var, vals.next().unwrap_or(Value::Unbound));
        }
        it.eval_body(args)
    })
}

/// FLET, LABELS and MACROLET (C `flet`).
fn flet_(it: &mut Interp, mut args: Value, is_macro: bool, labels: bool) -> LResult {
    let bindings = list_arg(it, &mut args)?;
    it.scoped(|it| {
        it.fenv = it.cons(Value::Nil, it.fenv);
        for mut bnd in it.list_items(bindings) {
            let sym = sym_arg(it, &mut bnd)?;
            let fargs = list_arg(it, &mut bnd)?;
            let fenv = if labels { it.fenv } else { it.cdr(it.fenv) };
            let f = it.make_closure(sym, is_macro, fargs, bnd, it.env, fenv)?;
            it.lex_bind(sym, f, it.fenv);
        }
        it.eval_body(args)
    })
}

pub fn flet(it: &mut Interp, args: Value) -> LResult {
    flet_(it, args, false, false)
}

pub fn labels(it: &mut Interp, args: Value) -> LResult {
    flet_(it, args, false, true)
}

pub fn macrolet(it: &mut Interp, args: Value) -> LResult {
    flet_(it, args, true, false)
}

// --- blocks, tags, loops ---

pub fn block(it: &mut Interp, mut args: Value) -> LResult {
    let name = arg(it, &mut args)?;
    if !it.is_symbol(name) {
        return error("bad argument type", name);
    }
    it.in_block(name, |it| it.eval_body(args))
}

pub fn return_(it: &mut Interp, mut args: Value) -> LResult {
    let val = opt_eval(it, &mut args)?;
    last(it, args)?;
    it.return_from(Value::Nil, val)
}

pub fn return_from(it: &mut Interp, mut args: Value) -> LResult {
    let name = sym_arg(it, &mut args)?;
    let val = opt_eval(it, &mut args)?;
    last(it, args)?;
    it.return_from(name, val)
}

pub fn tagbody(it: &mut Interp, args: Value) -> LResult {
    it.tagbody(args)?;
    Ok(Value::Nil)
}

pub fn go(it: &mut Interp, mut args: Value) -> LResult {
    let tag = arg(it, &mut args)?;
    last(it, args)?;
    it.go(tag)
}

fn prog_(it: &mut Interp, mut args: Value, parallel: bool) -> LResult {
    let bindings = list_arg(it, &mut args)?;
    it.in_block(Value::Nil, |it| {
        it.scoped(|it| {
            bind_frame(it, bindings, parallel)?;
            it.tagbody(args)?;
            Ok(Value::Nil)
        })
    })
}

pub fn prog(it: &mut Interp, args: Value) -> LResult {
    prog_(it, args, true)
}

pub fn prog_star(it: &mut Interp, args: Value) -> LResult {
    prog_(it, args, false)
}

pub fn loop_(it: &mut Interp, args: Value) -> LResult {
    let forms = it.list_items(args);
    it.in_block(Value::Nil, |it| {
        loop {
            for &f in &forms {
                if it.is_cons(f) {
                    it.eval(f)?;
                }
            }
        }
    })
}

/// C `doupdates`: apply the step forms of DO/DO*.
fn do_updates(it: &mut Interp, list: Value, parallel: bool) -> LResult<()> {
    let sp = it.stack.len();
    let mut pending = Vec::new();
    for bnd in it.list_items(list) {
        if !it.is_cons(bnd) {
            continue;
        }
        let sym = it.car(bnd);
        if !it.is_symbol(sym) {
            return error("bad argument type", sym);
        }
        let rest = it.cdr(bnd);
        let step = if it.is_cons(rest) {
            it.cdr(rest)
        } else {
            Value::Nil
        };
        if it.is_cons(step) {
            let val = it.eval(it.car(step))?;
            if parallel {
                it.stack.push(val);
                pending.push((sym, val));
            } else {
                it.set_var(sym, val)?;
            }
        }
    }
    for &(sym, val) in pending.iter().rev() {
        it.set_var(sym, val)?;
    }
    it.stack.truncate(sp);
    Ok(())
}

fn do_(it: &mut Interp, mut args: Value, parallel: bool) -> LResult {
    let bindings = list_arg(it, &mut args)?;
    let clause = list_arg(it, &mut args)?;
    let test = it.car(clause);
    it.in_block(Value::Nil, |it| {
        it.scoped(|it| {
            bind_frame(it, bindings, parallel)?;
            while it.eval(test)?.is_nil() {
                it.tagbody(args)?;
                do_updates(it, bindings, parallel)?;
            }
            it.eval_body(it.cdr(clause))
        })
    })
}

pub fn do_par(it: &mut Interp, args: Value) -> LResult {
    do_(it, args, true)
}

pub fn do_seq(it: &mut Interp, args: Value) -> LResult {
    do_(it, args, false)
}

pub fn dolist(it: &mut Interp, mut args: Value) -> LResult {
    let mut clause = list_arg(it, &mut args)?;
    let sym = sym_arg(it, &mut clause)?;
    it.scoped(|it| {
        it.env = it.cons(Value::Nil, it.env);
        it.in_block(Value::Nil, |it| {
            let form = arg(it, &mut clause)?;
            let list = it.eval(form)?;
            if !it.is_list(list) {
                return error("bad argument type", list);
            }
            it.stack.push(list);
            it.bind(sym, Value::Nil);
            for x in it.list_items(list) {
                it.set_var(sym, x)?;
                it.tagbody(args)?;
            }
            it.set_var(sym, Value::Nil)?;
            opt_eval(it, &mut clause)
        })
    })
}

pub fn dotimes(it: &mut Interp, mut args: Value) -> LResult {
    let mut clause = list_arg(it, &mut args)?;
    let sym = sym_arg(it, &mut clause)?;
    it.scoped(|it| {
        it.env = it.cons(Value::Nil, it.env);
        it.in_block(Value::Nil, |it| {
            let form = arg(it, &mut clause)?;
            let n = match it.eval(form)? {
                Value::Fixnum(n) => n,
                v => return error("bad argument type", v),
            };
            it.bind(sym, Value::Nil);
            for i in 0..n {
                it.set_var(sym, Value::Fixnum(i))?;
                it.tagbody(args)?;
            }
            it.set_var(sym, Value::Fixnum(n))?;
            opt_eval(it, &mut clause)
        })
    })
}

// --- CATCH / THROW / UNWIND-PROTECT ---

pub fn catch(it: &mut Interp, mut args: Value) -> LResult {
    let form = arg(it, &mut args)?;
    let tag = it.eval(form)?;
    let r = it.scoped(|it| {
        it.stack.push(tag);
        it.contexts.push(Ctx::Catch(tag));
        it.eval_body(args)
    });
    match r {
        Err(Unwind::Throw { tag: t, val }) if t == tag => Ok(val),
        r => r,
    }
}

pub fn throw(it: &mut Interp, mut args: Value) -> LResult {
    let form = arg(it, &mut args)?;
    let tag = it.eval(form)?;
    let sp = it.stack.len();
    it.stack.push(tag);
    let val = opt_eval(it, &mut args);
    it.stack.truncate(sp);
    let val = val?;
    last(it, args)?;
    it.throw(tag, val)
}

pub fn unwind_protect(it: &mut Interp, mut args: Value) -> LResult {
    let form = arg(it, &mut args)?;
    let r = it.eval(form);
    let sp = it.stack.len();
    match &r {
        Ok(v) => it.stack.push(*v),
        Err(u) => it.stack.extend(unwind_values(u)),
    }
    // C saves the values of the protected form while cleaning up.
    let results = it.results.take();
    it.stack.extend(results.iter().flatten());
    let cleanup = it.eval_body(args);
    it.stack.truncate(sp);
    cleanup?;
    it.results = results;
    r
}

// --- multiple values (C xvalues, xmulvalcall, xmulvalprog1, xnthvalue) ---

/// C MULVALLIMIT.
const MAX_VALUES: usize = 128;

pub fn values(it: &mut Interp, args: &[Value]) -> LResult {
    if args.len() > MAX_VALUES {
        return fail("too many values ");
    }
    Ok(it.set_values(args.to_vec()))
}

/// `(multiple-value-call fun form...)`: apply `fun` to all values of the forms.
pub fn multiple_value_call(it: &mut Interp, mut args: Value) -> LResult {
    let sp = it.stack.len();
    let fun = arg(it, &mut args)?;
    let fun = it.eval(fun)?;
    it.stack.push(fun);
    let base = it.stack.len();
    while more(it, args) {
        let form = arg(it, &mut args)?;
        let v = it.eval(form)?;
        let vals = it.values_of(v);
        it.stack.extend(vals);
    }
    let argv = it.stack[base..].to_vec();
    let r = it.apply(fun, &argv);
    it.stack.truncate(sp);
    r
}

/// `(multiple-value-prog1 form...)`: all values of the first form.
pub fn multiple_value_prog1(it: &mut Interp, mut args: Value) -> LResult {
    if !more(it, args) {
        return Ok(Value::Nil);
    }
    let first = arg(it, &mut args)?;
    let v = it.eval(first)?;
    let vals = it.values_of(v);
    let sp = it.stack.len();
    it.stack.extend(&vals);
    let r = it.eval_body(args);
    it.stack.truncate(sp);
    r?;
    Ok(it.set_values(vals))
}

/// `(nth-value n form)`. As in C, `n` is not evaluated: it must be a fixnum.
pub fn nth_value(it: &mut Interp, mut args: Value) -> LResult {
    let n = arg(it, &mut args)?;
    let Value::Fixnum(n) = n else {
        return error("bad argument type", n);
    };
    let form = arg(it, &mut args)?;
    last(it, args)?;
    let v = it.eval(form)?;
    let vals = it.values_of(v);
    Ok(usize::try_from(n)
        .ok()
        .and_then(|n| vals.get(n).copied())
        .unwrap_or(Value::Nil))
}

/// C `xerrset`: `(errset expr [print-flag])` returns `(value)`, or NIL after an error.
/// As in C, errors are only caught when `*BREAKENABLE*` is NIL; otherwise they
/// go to the break loop. ponytail: the flag is checked after unwinding, not
/// when the error is signalled (differs only if the body rebinds *BREAKENABLE*).
pub fn errset(it: &mut Interp, mut args: Value) -> LResult {
    let expr = arg(it, &mut args)?;
    let flag = if more(it, args) {
        arg(it, &mut args)?
    } else {
        it.s.t
    };
    last(it, args)?;
    match it.scoped(|it| it.eval(expr)) {
        Ok(v) => Ok(it.cons(v, Value::Nil)),
        Err(e @ Unwind::Error { .. }) if it.value(it.s.breakenable).is_nil() => {
            if !flag.is_nil() {
                it.print_error(&e);
            }
            Ok(Value::Nil)
        }
        Err(e) => Err(e),
    }
}

// --- SETF (C xsetf, placeform) ---

pub fn setf(it: &mut Interp, mut args: Value) -> LResult {
    let mut val = Value::Nil;
    while more(it, args) {
        let place = arg(it, &mut args)?;
        let form = arg(it, &mut args)?;
        val = it.eval(form)?;
        let sp = it.stack.len();
        it.stack.push(val);
        let r = set_place(it, place, val);
        it.stack.truncate(sp);
        val = r?;
    }
    Ok(val)
}

/// Store `val` (rooted by the caller) into `place`; returns SETF's value.
fn set_place(it: &mut Interp, place: Value, val: Value) -> LResult {
    let place = if it.is_cons(place) {
        it.macroexpand(place)?
    } else {
        place
    };
    if it.is_symbol(place) {
        it.set_var(place, val)?;
        return Ok(val);
    }
    if !it.is_cons(place) {
        return fail("bad place form");
    }
    it.stack.push(place);
    let (fun, mut rest) = (it.car(place), it.cdr(place));
    let s = &it.s;
    let (car, cdr, nth, aref, get) = (s.car, s.cdr, s.nth, s.aref, s.get);
    let (svalue, sfunction, splist) = (s.symbol_value, s.symbol_function, s.symbol_plist);
    if fun == get {
        let sym = eval_arg(it, &mut rest)?;
        if !it.is_symbol(sym) {
            return error("bad argument type", sym);
        }
        it.stack.push(sym);
        let prop = eval_arg(it, &mut rest)?;
        if more(it, rest) {
            rest = it.cdr(rest); // a default value is allowed and ignored
        }
        last(it, rest)?;
        it.put_prop(sym, val, prop);
    } else if fun == svalue || fun == sfunction || fun == splist {
        let sym = eval_arg(it, &mut rest)?;
        last(it, rest)?;
        if !it.is_symbol(sym) || sym.is_nil() {
            return error("bad argument type", sym);
        }
        if fun == svalue && it.is_constant(sym) {
            return error("can't assign/bind to constant", sym);
        }
        let s = it.symbol_mut(sym).unwrap();
        match () {
            _ if fun == svalue => s.value = val,
            _ if fun == sfunction => s.function = val,
            _ => s.plist = val,
        }
    } else if fun == car || fun == cdr {
        let c = eval_arg(it, &mut rest)?;
        last(it, rest)?;
        if !it.is_cons(c) {
            return error("bad argument type", c);
        }
        if fun == car {
            it.set_car(c, val);
        } else {
            it.set_cdr(c, val);
        }
    } else if fun == nth {
        let n = eval_arg(it, &mut rest)?;
        let Value::Fixnum(mut n) = n else {
            return error("bad argument type", n);
        };
        let mut l = eval_arg(it, &mut rest)?;
        last(it, rest)?;
        if !it.is_list(l) {
            return error("bad argument type", l);
        }
        while n > 0 && it.is_cons(l) {
            l = it.cdr(l);
            n -= 1;
        }
        if it.is_cons(l) {
            it.set_car(l, val);
        }
    } else if fun == it.enter("ELT") {
        let seq = eval_arg(it, &mut rest)?;
        it.stack.push(seq);
        let index = eval_arg(it, &mut rest)?;
        last(it, rest)?;
        let Value::Fixnum(mut i) = index else {
            return error("bad argument type", index);
        };
        if it.is_list(seq) {
            let mut l = seq;
            while i > 0 && it.is_cons(l) {
                l = it.cdr(l);
                i -= 1;
            }
            if !it.is_cons(l) || i < 0 {
                return error("index out of range", index);
            }
            it.set_car(l, val);
        } else {
            set_element(it, seq, i, index, val)?;
        }
    } else if fun == it.enter("GETF") {
        // (setf (getf plist-place prop [default]) val)
        let plist_place = it.car(rest);
        if !it.is_symbol(plist_place) && !it.is_cons(plist_place) {
            return error("bad place form", plist_place);
        }
        let plist = eval_arg(it, &mut rest)?;
        it.stack.push(plist);
        let prop = eval_arg(it, &mut rest)?;
        it.stack.push(prop);
        if more(it, rest) {
            rest = it.cdr(rest);
        }
        last(it, rest)?;
        match it.find_prop(plist, prop) {
            Some(cell) => it.set_car(cell, val),
            None => {
                let tail = it.cons(val, plist);
                let new = it.cons(prop, tail);
                it.stack.push(new);
                if it.is_symbol(plist_place) {
                    it.set_var(plist_place, new)?;
                } else {
                    set_place(it, plist_place, new)?;
                }
            }
        }
    } else if fun == it.s.gethash {
        let key = eval_arg(it, &mut rest)?;
        it.stack.push(key);
        let table = eval_arg(it, &mut rest)?;
        if more(it, rest) {
            rest = it.cdr(rest); // the default is ignored
        }
        last(it, rest)?;
        crate::builtins::hash::set_gethash(it, key, table, val)?;
    } else if fun == aref {
        let arr = eval_arg(it, &mut rest)?;
        it.stack.push(arr);
        let index = eval_arg(it, &mut rest)?;
        last(it, rest)?;
        let Value::Fixnum(i) = index else {
            return error("bad argument type", index);
        };
        set_element(it, arr, i, index, val)?;
    } else {
        let setf_fn = it.get_prop(fun, it.s.setf);
        if !setf_fn.is_nil() {
            // (defsetf place fn): call fn with the evaluated place arguments and the value.
            let mut argv = Vec::new();
            while more(it, rest) {
                let v = eval_arg(it, &mut rest)?;
                it.stack.push(v);
                argv.push(v);
            }
            argv.push(val);
            return it.apply(setf_fn, &argv);
        }
        let setf_lambda = it.get_prop(fun, it.s.setfl);
        if setf_lambda.is_nil() {
            return fail("bad place form");
        }
        // Lambda form of DEFSETF: it gets the unevaluated arguments and returns a form.
        let mut argv = it.list_items(rest);
        argv.push(val);
        let form = it.apply(setf_lambda, &argv)?;
        it.stack.push(form);
        return it.eval(form);
    }
    Ok(val)
}

fn eval_arg(it: &mut Interp, args: &mut Value) -> LResult {
    let a = arg(it, args)?;
    it.eval(a)
}

/// `(setf (aref v i) x)` on a vector or a string.
fn set_element(it: &mut Interp, arr: Value, i: i64, index: Value, val: Value) -> LResult<()> {
    use crate::value::Obj;
    let in_range = |len: usize| usize::try_from(i).ok().filter(|&i| i < len);
    match it.heap.get_mut(arr) {
        Some(Obj::Vector(items)) => match in_range(items.len()) {
            Some(i) => items[i] = val,
            None => return error("index out of range", index),
        },
        Some(Obj::Str(s)) => {
            let Some(i) = in_range(s.len()) else {
                return error("index out of range", index);
            };
            let Value::Char(c) = val else {
                return error("strings only contain characters", val);
            };
            s[i] = c;
        }
        _ => return error("bad argument type", arr),
    }
    Ok(())
}

/// C `xpsetf`: evaluate every value, then store them (last pair first, as C).
pub fn psetf(it: &mut Interp, mut args: Value) -> LResult {
    let sp = it.stack.len();
    let mut pairs = Vec::new();
    let r = (|| {
        while more(it, args) {
            let mut place = arg(it, &mut args)?;
            if it.is_cons(place) {
                place = it.macroexpand(place)?;
            }
            if !it.is_symbol(place) && !it.is_cons(place) {
                return fail("bad place form");
            }
            it.stack.push(place);
            let v = eval_arg(it, &mut args)?;
            it.stack.push(v);
            pairs.push((place, v));
        }
        for &(place, v) in pairs.iter().rev() {
            set_place(it, place, v)?;
        }
        Ok(Value::Nil)
    })();
    it.stack.truncate(sp);
    r
}

/// C `xtrace` (special form): add the unevaluated names to `*TRACELIST*`.
pub fn trace(it: &mut Interp, mut args: Value) -> LResult {
    let tl = it.s.tracelist;
    while more(it, args) {
        let f = sym_arg(it, &mut args)?;
        let list = it.value(tl);
        if !it.list_items(list).contains(&f) {
            let l = it.cons(f, list);
            it.set_value(tl, l);
        }
    }
    Ok(it.value(tl))
}

/// C `xuntrace`: remove the names, or all of them when none is given.
pub fn untrace(it: &mut Interp, mut args: Value) -> LResult {
    let tl = it.s.tracelist;
    if !more(it, args) {
        it.set_value(tl, Value::Nil);
        return Ok(Value::Nil);
    }
    while more(it, args) {
        let f = sym_arg(it, &mut args)?;
        let kept: Vec<Value> = it
            .list_items(it.value(tl))
            .into_iter()
            .filter(|&x| x != f)
            .collect();
        let l = it.list(&kept);
        it.set_value(tl, l);
    }
    Ok(it.value(tl))
}

/// C `xtime` (special form): evaluate, then report the time on `*TRACE-OUTPUT*`.
pub fn time(it: &mut Interp, mut args: Value) -> LResult {
    let expr = arg(it, &mut args)?;
    last(it, args)?;
    let (run, real) = (crate::os::run_ticks(), crate::os::real_ticks());
    let v = it.eval(expr)?;
    let tps = crate::os::TICKS_PER_SECOND as f64;
    let user = (crate::os::run_ticks() - run) as f64 / tps;
    let real = (crate::os::real_ticks() - real).abs() as f64 / tps;
    let msg = format!("System CPU 0.00 sec., User CPU {user:.2} sec., Real {real:.2} sec.\n");
    let saved = it.results.take();
    let out = it.value(it.s.trace_output);
    it.put(out, msg.as_bytes());
    it.results = saved;
    Ok(v)
}

/// C `xtoplevel`: back to the top level.
pub fn top_level(it: &mut Interp, args: &[Value]) -> LResult {
    crate::builtins::nargs(args, 0)?;
    let dbg = it.std_stream("*DEBUG-IO*");
    it.put(dbg, b"[ back to top level ]\n");
    Err(Unwind::TopLevel)
}

/// C `xlcleanup`. ponytail: no break loops yet, so this also goes to the top level.
pub fn clean_up(it: &mut Interp, args: &[Value]) -> LResult {
    crate::builtins::nargs(args, 0)?;
    let dbg = it.std_stream("*DEBUG-IO*");
    it.put(dbg, b"[ back to previous break level ]\n");
    Err(Unwind::TopLevel)
}

/// C `xlcontinue`: only meaningful in a break loop.
pub fn continue_(_: &mut Interp, args: &[Value]) -> LResult {
    crate::builtins::nargs(args, 0)?;
    fail("not in a break loop")
}
