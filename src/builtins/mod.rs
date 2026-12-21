//! Table of built-in functions (C: xlftab.c) and the functions themselves.
//!
//! A `Subr` gets its evaluated arguments (kept rooted on the stack by the
//! caller); an `FSubr` (special form) gets the unevaluated argument list.
//! ponytail: only the minimum to exercise the evaluator; milestone 3 fills
//! in the rest and moves them into files per C module.

use crate::control as c;
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, error, fail};

pub type SubrFn = fn(&mut Interp, &[Value]) -> LResult;
pub type FSubrFn = fn(&mut Interp, Value) -> LResult;

#[derive(Clone, Copy)]
pub enum Kind {
    Subr(SubrFn),
    FSubr(FSubrFn),
}

pub struct Builtin {
    /// NIL-named entries (the read macros) are not installed in a symbol.
    pub name: Option<&'static str>,
    pub kind: Kind,
}

const fn subr(name: &'static str, f: SubrFn) -> Builtin {
    Builtin {
        name: Some(name),
        kind: Kind::Subr(f),
    }
}

const fn fsubr(name: &'static str, f: FSubrFn) -> Builtin {
    Builtin {
        name: Some(name),
        kind: Kind::FSubr(f),
    }
}

/// The reader dispatches these natively (see reader.rs); their ids must stay 0..=7.
const READ_MACRO: Builtin = Builtin {
    name: None,
    kind: Kind::Subr(read_macro),
};

pub static TABLE: &[Builtin] = &[
    READ_MACRO, // #
    READ_MACRO, // '
    READ_MACRO, // "
    READ_MACRO, // `
    READ_MACRO, // ,
    READ_MACRO, // (
    READ_MACRO, // )
    READ_MACRO, // ;
    // special forms
    fsubr("QUOTE", c::quote),
    fsubr("FUNCTION", c::function),
    fsubr("BACKQUOTE", c::backquote),
    fsubr("LAMBDA", c::lambda),
    fsubr("SETQ", c::setq),
    fsubr("PSETQ", c::psetq),
    fsubr("DEFUN", c::defun),
    fsubr("DEFMACRO", c::defmacro),
    fsubr("DEFVAR", c::defvar),
    fsubr("DEFPARAMETER", c::defparameter),
    fsubr("DEFCONSTANT", c::defconstant),
    fsubr("COND", c::cond),
    fsubr("CASE", c::case),
    fsubr("AND", c::and),
    fsubr("OR", c::or),
    fsubr("IF", c::if_),
    fsubr("WHEN", c::when),
    fsubr("UNLESS", c::unless),
    fsubr("LET", c::let_par),
    fsubr("LET*", c::let_seq),
    fsubr("FLET", c::flet),
    fsubr("LABELS", c::labels),
    fsubr("MACROLET", c::macrolet),
    fsubr("PROGV", c::progv),
    fsubr("PROG", c::prog),
    fsubr("PROG*", c::prog_star),
    fsubr("PROGN", c::progn),
    fsubr("PROG1", c::prog1),
    fsubr("PROG2", c::prog2),
    fsubr("BLOCK", c::block),
    fsubr("RETURN", c::return_),
    fsubr("RETURN-FROM", c::return_from),
    fsubr("TAGBODY", c::tagbody),
    fsubr("GO", c::go),
    fsubr("LOOP", c::loop_),
    fsubr("DO", c::do_par),
    fsubr("DO*", c::do_seq),
    fsubr("DOLIST", c::dolist),
    fsubr("DOTIMES", c::dotimes),
    fsubr("CATCH", c::catch),
    fsubr("THROW", c::throw),
    fsubr("UNWIND-PROTECT", c::unwind_protect),
    // functions
    subr("EVAL", eval),
    subr("APPLY", apply),
    subr("FUNCALL", funcall),
    subr("GC", gc),
    subr("CONS", cons),
    subr("CAR", car),
    subr("CDR", cdr),
    subr("LIST", list),
    subr("RPLACA", rplaca),
    subr("RPLACD", rplacd),
    subr("EQ", eq),
    subr("EQL", eql),
    subr("NULL", null),
    subr("NOT", null),
    subr("ATOM", atom),
    subr("CONSP", consp),
    subr("SYMBOLP", symbolp),
    subr("SET", set),
    subr("SYMBOL-VALUE", symbol_value),
    subr("SYMBOL-FUNCTION", symbol_function),
    subr("+", add),
    subr("-", sub),
    subr("*", mul),
    subr("1+", one_plus),
    subr("1-", one_minus),
    subr("=", num_eq),
    subr("<", num_lt),
    subr(">", num_gt),
    subr("<=", num_le),
    subr(">=", num_ge),
];

impl Interp {
    /// Put every named builtin in its symbol's function cell (C `xlsubr` setup).
    pub(crate) fn init_builtins(&mut self) {
        for (id, b) in TABLE.iter().enumerate() {
            if let Some(name) = b.name {
                let sym = self.enter(name);
                let f = self.heap.alloc(Obj::Subr(id as u16));
                self.set_function(sym, f);
            }
        }
    }
}

fn read_macro(_: &mut Interp, _: &[Value]) -> LResult {
    // ponytail: calling the built-in read macros as functions needs streams, milestone 7.
    fail("read macros can't be called as functions yet")
}

// --- argument helpers ---

/// Exactly `n` arguments.
fn nargs(args: &[Value], n: usize) -> LResult<()> {
    match args.len().cmp(&n) {
        std::cmp::Ordering::Less => fail("too few arguments"),
        std::cmp::Ordering::Greater => fail("too many arguments"),
        std::cmp::Ordering::Equal => Ok(()),
    }
}

fn one(args: &[Value]) -> LResult {
    nargs(args, 1)?;
    Ok(args[0])
}

fn two(args: &[Value]) -> LResult<(Value, Value)> {
    nargs(args, 2)?;
    Ok((args[0], args[1]))
}

fn bool_val(it: &Interp, b: bool) -> Value {
    if b { it.s.t } else { Value::Nil }
}

fn list_arg(it: &Interp, v: Value) -> LResult {
    if it.is_list(v) {
        Ok(v)
    } else {
        error("bad argument type", v)
    }
}

fn symbol_arg(it: &Interp, v: Value) -> LResult {
    if it.is_symbol(v) {
        Ok(v)
    } else {
        error("bad argument type", v)
    }
}

// --- evaluation ---

/// C `xeval`: evaluate in the global environment.
fn eval(it: &mut Interp, args: &[Value]) -> LResult {
    let form = one(args)?;
    it.scoped(|it| {
        it.env = Value::Nil;
        it.fenv = Value::Nil;
        it.eval(form)
    })
}

fn apply(it: &mut Interp, args: &[Value]) -> LResult {
    if args.len() < 2 {
        return fail("too few arguments");
    }
    let lst = args[args.len() - 1];
    if !it.is_list(lst) {
        return fail("last argument must be a list");
    }
    let mut argv = args[1..args.len() - 1].to_vec();
    argv.extend(it.list_items(lst));
    it.apply(args[0], &argv)
}

fn funcall(it: &mut Interp, args: &[Value]) -> LResult {
    let Some((&f, rest)) = args.split_first() else {
        return fail("too few arguments");
    };
    it.apply(f, rest)
}

fn gc(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    it.gc();
    Ok(Value::Nil)
}

// --- lists ---

fn cons(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, d) = two(args)?;
    Ok(it.cons(a, d))
}

fn car(it: &mut Interp, args: &[Value]) -> LResult {
    let l = list_arg(it, one(args)?)?;
    Ok(it.car(l))
}

fn cdr(it: &mut Interp, args: &[Value]) -> LResult {
    let l = list_arg(it, one(args)?)?;
    Ok(it.cdr(l))
}

fn list(it: &mut Interp, args: &[Value]) -> LResult {
    Ok(it.list(args))
}

fn cons_arg(it: &Interp, v: Value) -> LResult {
    if it.is_cons(v) {
        Ok(v)
    } else {
        error("bad argument type", v)
    }
}

fn rplaca(it: &mut Interp, args: &[Value]) -> LResult {
    let (c, v) = two(args)?;
    it.set_car(cons_arg(it, c)?, v);
    Ok(c)
}

fn rplacd(it: &mut Interp, args: &[Value]) -> LResult {
    let (c, v) = two(args)?;
    it.set_cdr(cons_arg(it, c)?, v);
    Ok(c)
}

// --- predicates ---

fn eq(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two(args)?;
    Ok(bool_val(it, a == b))
}

fn eql(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two(args)?;
    Ok(bool_val(it, it.eql(a, b)))
}

fn null(it: &mut Interp, args: &[Value]) -> LResult {
    Ok(bool_val(it, one(args)?.is_nil()))
}

fn atom(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(bool_val(it, !it.is_cons(v)))
}

fn consp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(bool_val(it, it.is_cons(v)))
}

fn symbolp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(bool_val(it, it.is_symbol(v)))
}

// --- symbols ---

fn set(it: &mut Interp, args: &[Value]) -> LResult {
    let (sym, val) = two(args)?;
    symbol_arg(it, sym)?;
    if it.is_constant(sym) {
        return error("can't assign/bind to constant", sym);
    }
    it.set_value(sym, val);
    Ok(val)
}

fn symbol_value(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = symbol_arg(it, one(args)?)?;
    match it.value(sym) {
        Value::Unbound => error("unbound variable", sym),
        v => Ok(v),
    }
}

fn symbol_function(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = symbol_arg(it, one(args)?)?;
    match it.function(sym) {
        Value::Unbound => error("unbound function", sym),
        v => Ok(v),
    }
}

// --- arithmetic (ponytail: fixnum and flonum only; bignums, ratios, complex in milestone 5) ---

#[derive(Clone, Copy)]
enum Num {
    Fix(i64),
    Flo(f64),
}

fn num(v: Value) -> LResult<Num> {
    match v {
        Value::Fixnum(n) => Ok(Num::Fix(n)),
        Value::Flonum(f) => Ok(Num::Flo(f)),
        _ => error("bad argument type", v),
    }
}

fn to_f(n: Num) -> f64 {
    match n {
        Num::Fix(i) => i as f64,
        Num::Flo(f) => f,
    }
}

fn num_val(n: Num) -> Value {
    match n {
        Num::Fix(i) => Value::Fixnum(i),
        Num::Flo(f) => Value::Flonum(f),
    }
}

fn arith(
    a: Num,
    b: Num,
    fix: fn(i64, i64) -> Option<i64>,
    flo: fn(f64, f64) -> f64,
) -> LResult<Num> {
    match (a, b) {
        (Num::Fix(x), Num::Fix(y)) => match fix(x, y) {
            Some(r) => Ok(Num::Fix(r)),
            None => fail("bignums not supported yet"),
        },
        _ => Ok(Num::Flo(flo(to_f(a), to_f(b)))),
    }
}

fn fold(
    args: &[Value],
    identity: i64,
    fix: fn(i64, i64) -> Option<i64>,
    flo: fn(f64, f64) -> f64,
) -> LResult {
    let mut acc = Num::Fix(identity);
    for &a in args {
        acc = arith(acc, num(a)?, fix, flo)?;
    }
    Ok(num_val(acc))
}

fn add(_: &mut Interp, args: &[Value]) -> LResult {
    fold(args, 0, i64::checked_add, |a, b| a + b)
}

fn mul(_: &mut Interp, args: &[Value]) -> LResult {
    fold(args, 1, i64::checked_mul, |a, b| a * b)
}

fn sub(_: &mut Interp, args: &[Value]) -> LResult {
    match args {
        [] => fail("too few arguments"),
        [x] => Ok(num_val(arith(
            Num::Fix(0),
            num(*x)?,
            i64::checked_sub,
            |a, b| a - b,
        )?)),
        [x, rest @ ..] => {
            let mut acc = num(*x)?;
            for &a in rest {
                acc = arith(acc, num(a)?, i64::checked_sub, |a, b| a - b)?;
            }
            Ok(num_val(acc))
        }
    }
}

fn one_plus(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(num_val(arith(
        num(one(args)?)?,
        Num::Fix(1),
        i64::checked_add,
        |a, b| a + b,
    )?))
}

fn one_minus(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(num_val(arith(
        num(one(args)?)?,
        Num::Fix(1),
        i64::checked_sub,
        |a, b| a - b,
    )?))
}

fn compare(it: &Interp, args: &[Value], ok: fn(std::cmp::Ordering) -> bool) -> LResult {
    if args.is_empty() {
        return fail("too few arguments");
    }
    let nums = args.iter().map(|&a| num(a)).collect::<LResult<Vec<_>>>()?;
    let holds = nums.windows(2).all(|w| {
        let ord = match (w[0], w[1]) {
            (Num::Fix(a), Num::Fix(b)) => a.cmp(&b),
            (a, b) => to_f(a)
                .partial_cmp(&to_f(b))
                .unwrap_or(std::cmp::Ordering::Less),
        };
        ok(ord)
    });
    Ok(bool_val(it, holds))
}

fn num_eq(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, |o| o.is_eq())
}

fn num_lt(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, |o| o.is_lt())
}

fn num_gt(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, |o| o.is_gt())
}

fn num_le(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, |o| o.is_le())
}

fn num_ge(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, |o| o.is_ge())
}
