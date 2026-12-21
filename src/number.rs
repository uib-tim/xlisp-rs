//! Arithmetic (C: xlmath.c, xlmath2.c, xlmath3.c).
//!
//! ponytail: fixnums and flonums only. Overflow, ratios and complex results
//! are errors until milestone 5 brings bignums, ratios and complex numbers.

use std::cell::Cell;
use std::cmp::Ordering;

use crate::builtins::{Args, bad, bool_val, fixnum_arg, one, too_few};
use crate::interp::Interp;
use crate::value::{LResult, Value, fail};

#[derive(Clone, Copy)]
enum Num {
    Fix(i64),
    Flo(f64),
}

fn num(v: Value) -> LResult<Num> {
    match v {
        Value::Fixnum(n) => Ok(Num::Fix(n)),
        Value::Flonum(f) => Ok(Num::Flo(f)),
        _ => bad(v),
    }
}

fn to_f(n: Num) -> f64 {
    match n {
        Num::Fix(i) => i as f64,
        Num::Flo(f) => f,
    }
}

fn val(n: Num) -> Value {
    match n {
        Num::Fix(i) => Value::Fixnum(i),
        Num::Flo(f) => Value::Flonum(f),
    }
}

fn overflow<T>() -> LResult<T> {
    fail("bignums not supported yet")
}

fn zero<T>() -> LResult<T> {
    fail("illegal zero argument")
}

type FixOp = fn(i64, i64) -> LResult<Num>;
type FloOp = fn(f64, f64) -> LResult<f64>;

fn arith(a: Num, b: Num, fix: FixOp, flo: FloOp) -> LResult<Num> {
    match (a, b) {
        (Num::Fix(x), Num::Fix(y)) => fix(x, y),
        _ => Ok(Num::Flo(flo(to_f(a), to_f(b))?)),
    }
}

fn checked(r: Option<i64>) -> LResult<Num> {
    r.map_or_else(overflow, |n| Ok(Num::Fix(n)))
}

fn add2(a: Num, b: Num) -> LResult<Num> {
    arith(a, b, |x, y| checked(x.checked_add(y)), |x, y| Ok(x + y))
}

fn sub2(a: Num, b: Num) -> LResult<Num> {
    arith(a, b, |x, y| checked(x.checked_sub(y)), |x, y| Ok(x - y))
}

fn mul2(a: Num, b: Num) -> LResult<Num> {
    arith(a, b, |x, y| checked(x.checked_mul(y)), |x, y| Ok(x * y))
}

fn div2(a: Num, b: Num) -> LResult<Num> {
    arith(
        a,
        b,
        |x, y| match y {
            0 => zero(),
            _ if x % y == 0 => checked(x.checked_div(y)),
            _ => fail("ratios not supported yet"),
        },
        |x, y| if y == 0.0 { zero() } else { Ok(x / y) },
    )
}

/// Fold the arguments left to right; a single argument is combined with `unit` first.
fn fold(args: &[Value], unit: i64, op: fn(Num, Num) -> LResult<Num>) -> LResult {
    let (first, rest) = args.split_first().ok_or_else(too_few)?;
    let mut acc = num(*first)?;
    if rest.is_empty() {
        return Ok(val(op(Num::Fix(unit), acc)?));
    }
    for &a in rest {
        acc = op(acc, num(a)?)?;
    }
    Ok(val(acc))
}

pub fn add(_: &mut Interp, args: &[Value]) -> LResult {
    if args.is_empty() {
        return Ok(Value::Fixnum(0));
    }
    fold(args, 0, add2)
}

pub fn mul(_: &mut Interp, args: &[Value]) -> LResult {
    if args.is_empty() {
        return Ok(Value::Fixnum(1));
    }
    fold(args, 1, mul2)
}

pub fn sub(_: &mut Interp, args: &[Value]) -> LResult {
    fold(args, 0, sub2)
}

pub fn div(_: &mut Interp, args: &[Value]) -> LResult {
    fold(args, 1, div2)
}

pub fn one_plus(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(val(add2(num(one(args)?)?, Num::Fix(1))?))
}

pub fn one_minus(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(val(sub2(num(one(args)?)?, Num::Fix(1))?))
}

fn two_nums(args: &[Value]) -> LResult<(Num, Num)> {
    let (a, b) = crate::builtins::two(args)?;
    Ok((num(a)?, num(b)?))
}

/// REM: sign of the dividend.
pub fn rem(_: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two_nums(args)?;
    let r = arith(
        a,
        b,
        |x, y| {
            if y == 0 {
                zero()
            } else {
                Ok(Num::Fix(x.wrapping_rem(y)))
            }
        },
        |x, y| if y == 0.0 { zero() } else { Ok(x % y) },
    )?;
    Ok(val(r))
}

/// MOD: sign of the divisor.
pub fn mod_(_: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two_nums(args)?;
    let r = arith(
        a,
        b,
        |x, y| {
            if y == 0 {
                return zero();
            }
            let r = x.wrapping_rem(y);
            Ok(Num::Fix(if r != 0 && (r < 0) != (y < 0) {
                r + y
            } else {
                r
            }))
        },
        |x, y| {
            if y == 0.0 {
                return zero();
            }
            let r = x % y;
            Ok(if r != 0.0 && (r < 0.0) != (y < 0.0) {
                r + y
            } else {
                r
            })
        },
    )?;
    Ok(val(r))
}

fn cmp(a: Num, b: Num) -> Ordering {
    match (a, b) {
        (Num::Fix(x), Num::Fix(y)) => x.cmp(&y),
        _ => to_f(a).partial_cmp(&to_f(b)).unwrap_or(Ordering::Less),
    }
}

fn extreme(args: &[Value], want: Ordering) -> LResult {
    let (first, rest) = args.split_first().ok_or_else(too_few)?;
    let mut best = num(*first)?;
    for &a in rest {
        let n = num(a)?;
        if cmp(n, best) == want {
            best = n;
        }
    }
    Ok(val(best))
}

pub fn min(_: &mut Interp, args: &[Value]) -> LResult {
    extreme(args, Ordering::Less)
}

pub fn max(_: &mut Interp, args: &[Value]) -> LResult {
    extreme(args, Ordering::Greater)
}

pub fn abs(_: &mut Interp, args: &[Value]) -> LResult {
    match num(one(args)?)? {
        Num::Fix(n) => n
            .checked_abs()
            .map_or_else(overflow, |n| Ok(Value::Fixnum(n))),
        Num::Flo(f) => Ok(Value::Flonum(f.abs())),
    }
}

pub fn gcd(_: &mut Interp, args: &[Value]) -> LResult {
    let mut g: i64 = 0;
    for &a in args {
        let mut n = fixnum_arg(a)?.unsigned_abs() as i64;
        while n != 0 {
            (g, n) = (n, g % n);
        }
    }
    Ok(Value::Fixnum(g))
}

/// `(truncate x [y])`. ponytail: the second value (remainder) comes with multiple values.
pub fn truncate(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let mut x = num(a.next()?)?;
    if let Some(y) = a.opt() {
        let y = num(y)?;
        x = arith(
            x,
            y,
            |x, y| {
                if y == 0 {
                    zero()
                } else {
                    checked(x.checked_div(y))
                }
            },
            |x, y| if y == 0.0 { zero() } else { Ok(x / y) },
        )?;
    }
    a.done()?;
    match x {
        Num::Fix(n) => Ok(Value::Fixnum(n)),
        Num::Flo(f) if f.abs() < 9.2e18 => Ok(Value::Fixnum(f.trunc() as i64)),
        Num::Flo(_) => overflow(),
    }
}

pub fn float(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(Value::Flonum(to_f(num(one(args)?)?)))
}

fn unary_f(args: &[Value], f: fn(f64) -> f64) -> LResult {
    Ok(Value::Flonum(f(to_f(num(one(args)?)?))))
}

pub fn sqrt(_: &mut Interp, args: &[Value]) -> LResult {
    let x = to_f(num(one(args)?)?);
    if x < 0.0 {
        return fail("complex numbers not supported yet");
    }
    Ok(Value::Flonum(x.sqrt()))
}

pub fn exp(_: &mut Interp, args: &[Value]) -> LResult {
    unary_f(args, f64::exp)
}

pub fn sin(_: &mut Interp, args: &[Value]) -> LResult {
    unary_f(args, f64::sin)
}

pub fn cos(_: &mut Interp, args: &[Value]) -> LResult {
    unary_f(args, f64::cos)
}

pub fn tan(_: &mut Interp, args: &[Value]) -> LResult {
    unary_f(args, f64::tan)
}

pub fn asin(_: &mut Interp, args: &[Value]) -> LResult {
    unary_f(args, f64::asin)
}

pub fn acos(_: &mut Interp, args: &[Value]) -> LResult {
    unary_f(args, f64::acos)
}

pub fn atan(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let y = to_f(num(a.next()?)?);
    let r = match a.opt() {
        Some(x) => y.atan2(to_f(num(x)?)),
        None => y.atan(),
    };
    a.done()?;
    Ok(Value::Flonum(r))
}

pub fn log(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let x = to_f(num(a.next()?)?);
    if x <= 0.0 {
        return fail("logarithm of a nonpositive number");
    }
    let r = match a.opt() {
        Some(b) => {
            let b = to_f(num(b)?);
            if b <= 0.0 {
                return fail("logarithm to a nonpositive base");
            }
            x.ln() / b.ln()
        }
        None => x.ln(),
    };
    a.done()?;
    Ok(Value::Flonum(r))
}

pub fn expt(_: &mut Interp, args: &[Value]) -> LResult {
    let (b, e) = two_nums(args)?;
    match (b, e) {
        (Num::Fix(b), Num::Fix(e)) if e >= 0 => u32::try_from(e)
            .ok()
            .and_then(|e| b.checked_pow(e))
            .map_or_else(overflow, |n| Ok(Value::Fixnum(n))),
        (Num::Fix(_), Num::Fix(_)) => fail("ratios not supported yet"),
        _ => Ok(Value::Flonum(to_f(b).powf(to_f(e)))),
    }
}

thread_local! {
    static RANDOM_STATE: Cell<u64> = const { Cell::new(0x2545_F491_4F6C_DD1D) };
}

/// `(random n)`. ponytail: xorshift generator, no `*random-state*` objects yet.
pub fn random(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let n = num(a.next()?)?;
    let _state = a.opt();
    a.done()?;
    let r = RANDOM_STATE.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        x
    });
    match n {
        Num::Fix(n) if n > 0 => Ok(Value::Fixnum((r % n as u64) as i64)),
        Num::Flo(f) if f > 0.0 => Ok(Value::Flonum((r >> 11) as f64 / (1u64 << 53) as f64 * f)),
        _ => bad(val(n)),
    }
}

fn logop(args: &[Value], unit: i64, op: fn(i64, i64) -> i64) -> LResult {
    let mut acc = unit;
    for &a in args {
        acc = op(acc, fixnum_arg(a)?);
    }
    Ok(Value::Fixnum(acc))
}

pub fn logand(_: &mut Interp, args: &[Value]) -> LResult {
    logop(args, -1, |a, b| a & b)
}

pub fn logior(_: &mut Interp, args: &[Value]) -> LResult {
    logop(args, 0, |a, b| a | b)
}

pub fn logxor(_: &mut Interp, args: &[Value]) -> LResult {
    logop(args, 0, |a, b| a ^ b)
}

pub fn lognot(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(Value::Fixnum(!fixnum_arg(one(args)?)?))
}

pub fn ash(_: &mut Interp, args: &[Value]) -> LResult {
    let (n, s) = crate::builtins::two(args)?;
    let (n, s) = (fixnum_arg(n)?, fixnum_arg(s)?);
    if s <= 0 {
        return Ok(Value::Fixnum(n >> (-s).min(63)));
    }
    let r = n.checked_shl(s.min(64) as u32).filter(|r| r >> s == n);
    r.map_or_else(overflow, |r| Ok(Value::Fixnum(r)))
}

fn num_pred(it: &Interp, args: &[Value], f: fn(Num) -> bool) -> LResult {
    Ok(bool_val(it, f(num(one(args)?)?)))
}

pub fn minusp(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, |n| to_f(n) < 0.0)
}

pub fn zerop(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, |n| to_f(n) == 0.0)
}

pub fn plusp(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, |n| to_f(n) > 0.0)
}

pub fn evenp(it: &mut Interp, args: &[Value]) -> LResult {
    let n = fixnum_arg(one(args)?)?;
    Ok(bool_val(it, n % 2 == 0))
}

pub fn oddp(it: &mut Interp, args: &[Value]) -> LResult {
    let n = fixnum_arg(one(args)?)?;
    Ok(bool_val(it, n % 2 != 0))
}

/// C `DEFCMPFUN`: stops at the first pair that fails.
fn compare(it: &Interp, args: &[Value], ok: fn(Ordering) -> bool) -> LResult {
    let (first, rest) = args.split_first().ok_or_else(too_few)?;
    let mut x = num(*first)?;
    for &a in rest {
        let y = num(a)?;
        if !ok(cmp(x, y)) {
            return Ok(Value::Nil);
        }
        x = y;
    }
    Ok(it.s.t)
}

pub fn num_eq(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, Ordering::is_eq)
}

pub fn num_lt(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, Ordering::is_lt)
}

pub fn num_gt(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, Ordering::is_gt)
}

pub fn num_le(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, Ordering::is_le)
}

pub fn num_ge(it: &mut Interp, args: &[Value]) -> LResult {
    compare(it, args, Ordering::is_ge)
}

/// C `xneq`: every pair must differ.
pub fn num_ne(it: &mut Interp, args: &[Value]) -> LResult {
    let nums = args.iter().map(|&a| num(a)).collect::<LResult<Vec<_>>>()?;
    if nums.is_empty() {
        return Err(too_few());
    }
    for (i, &x) in nums.iter().enumerate() {
        if nums[i + 1..].iter().any(|&y| cmp(x, y).is_eq()) {
            return Ok(Value::Nil);
        }
    }
    Ok(it.s.t)
}
