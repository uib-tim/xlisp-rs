//! Arithmetic (C: xlmath3.c, xlbignum.c).
//!
//! Lisp numbers are converted to `Num`, combined, and turned back into
//! Values with `Interp::mk`. Results are normalized like C: bignums that fit
//! become fixnums, ratios with denominator 1 become integers, and a rational
//! complex with imaginary part 0 becomes its real part (C `newcomplex`).

use std::cmp::Ordering;
use std::f64::consts::PI;

use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{FromPrimitive, One, Signed, ToPrimitive, Zero};

use crate::builtins::{Args, bad, bool_val, fixnum_arg, one, too_few, two};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, error, fail};

#[derive(Clone, Debug)]
pub enum Num {
    Fix(i64),
    Big(BigInt),
    Rat(BigRational),
    Flo(f64),
    /// Real and imaginary parts: both rational or both flonums.
    Cpx(Box<(Num, Num)>),
}
use Num::*;

/// A complex number as two doubles (C `dcomplex`).
type Z = (f64, f64);

/// Normalize an integer.
pub fn int(b: BigInt) -> Num {
    match b.to_i64() {
        Some(i) => Fix(i),
        None => Big(b),
    }
}

/// Normalize a ratio (C `cvbratio`).
fn rat(r: BigRational) -> Num {
    if r.is_integer() {
        int(r.to_integer())
    } else {
        Rat(r)
    }
}

/// C `newcomplex`: a non-rational part makes both parts floats; an exact zero
/// imaginary part gives the real part.
pub fn cpx(r: Num, i: Num) -> Num {
    let (r, i) = if r.is_rational() && i.is_rational() {
        (r, i)
    } else {
        (Flo(r.to_f()), Flo(i.to_f()))
    };
    if matches!(i, Fix(0)) {
        r
    } else {
        Cpx(Box::new((r, i)))
    }
}

/// C `newdcomplex`: always a complex, even with imaginary part 0.0.
fn dcpx((r, i): Z) -> Num {
    Cpx(Box::new((Flo(r), Flo(i))))
}

fn zero<T>() -> LResult<T> {
    fail("illegal zero argument")
}

impl Num {
    /// C `commontype` rank of a real: IN < BG < RT < FL.
    fn level(&self) -> u8 {
        match self {
            Fix(_) => 0,
            Big(_) => 1,
            Rat(_) => 2,
            Flo(_) => 3,
            Cpx(_) => 4,
        }
    }

    pub fn is_rational(&self) -> bool {
        self.level() <= 2
    }

    pub fn is_integer(&self) -> bool {
        self.level() <= 1
    }

    /// Rational, or a complex with rational parts.
    fn is_exact(&self) -> bool {
        match self {
            Cpx(p) => p.0.is_rational(),
            n => n.is_rational(),
        }
    }

    fn is_float_cpx(&self) -> bool {
        matches!(self, Cpx(p) if matches!(p.0, Flo(_)))
    }

    /// C `makefloat`. A complex gives its real part (callers check first).
    pub fn to_f(&self) -> f64 {
        match self {
            Fix(i) => *i as f64,
            Big(b) => b.to_f64().unwrap_or(f64::NAN),
            Rat(r) => r.to_f64().unwrap_or(f64::NAN),
            Flo(f) => *f,
            Cpx(p) => p.0.to_f(),
        }
    }

    fn to_big(&self) -> BigInt {
        match self {
            Fix(i) => BigInt::from(*i),
            Big(b) => b.clone(),
            _ => unreachable!("to_big on a non-integer"),
        }
    }

    fn to_rat(&self) -> BigRational {
        match self {
            Rat(r) => r.clone(),
            n => BigRational::from_integer(n.to_big()),
        }
    }

    fn parts(&self) -> (Num, Num) {
        match self {
            Cpx(p) => (p.0.clone(), p.1.clone()),
            n => (n.clone(), Fix(0)),
        }
    }

    /// C `makecomplex`.
    fn z(&self) -> Z {
        match self {
            Cpx(p) => (p.0.to_f(), p.1.to_f()),
            n => (n.to_f(), 0.0),
        }
    }

    pub fn zerop(&self) -> bool {
        match self {
            Fix(i) => *i == 0,
            Big(b) => b.is_zero(),
            Rat(_) => false,
            Flo(f) => *f == 0.0,
            Cpx(p) => p.0.zerop() && p.1.zerop(),
        }
    }

    pub fn plusp(&self) -> bool {
        match self {
            Fix(i) => *i > 0,
            Big(b) => b.is_positive(),
            Rat(r) => r.is_positive(),
            Flo(f) => *f > 0.0,
            Cpx(_) => false,
        }
    }

    pub fn minusp(&self) -> bool {
        match self {
            Fix(i) => *i < 0,
            Big(b) => b.is_negative(),
            Rat(r) => r.is_negative(),
            Flo(f) => *f < 0.0,
            Cpx(_) => false,
        }
    }

    fn oddp(&self) -> bool {
        match self {
            Fix(i) => i % 2 != 0,
            Big(b) => b.is_odd(),
            _ => false,
        }
    }
}

/// Float arithmetic is used when either side is a float complex, or one is a
/// complex and the other a flonum (C `CF`).
fn is_cf(a: &Num, b: &Num) -> bool {
    a.is_float_cpx() || b.is_float_cpx() || matches!(a, Flo(_)) || matches!(b, Flo(_))
}

type BigOp = fn(BigInt, BigInt) -> Num;
type RatOp = fn(BigRational, BigRational) -> Num;
type FloOp = fn(f64, f64) -> Num;

/// Real arithmetic on the common type of `a` and `b`.
fn real_op(a: &Num, b: &Num, big: BigOp, rt: RatOp, flo: FloOp) -> Num {
    match a.level().max(b.level()) {
        0 | 1 => big(a.to_big(), b.to_big()),
        2 => rt(a.to_rat(), b.to_rat()),
        _ => flo(a.to_f(), b.to_f()),
    }
}

pub fn add2(a: &Num, b: &Num) -> Num {
    match (a, b) {
        (Fix(0), _) => b.clone(),
        (_, Fix(0)) => a.clone(),
        (Fix(x), Fix(y)) => x
            .checked_add(*y)
            .map_or_else(|| Big(BigInt::from(*x) + *y), Fix),
        (Cpx(_), _) | (_, Cpx(_)) if is_cf(a, b) => {
            let ((ar, ai), (br, bi)) = (a.z(), b.z());
            dcpx((ar + br, ai + bi))
        }
        (Cpx(_), _) | (_, Cpx(_)) => {
            let ((ar, ai), (br, bi)) = (a.parts(), b.parts());
            cpx(add2(&ar, &br), add2(&ai, &bi))
        }
        _ => real_op(
            a,
            b,
            |x, y| int(x + y),
            |x, y| rat(x + y),
            |x, y| Flo(x + y),
        ),
    }
}

pub fn sub2(a: &Num, b: &Num) -> Num {
    match (a, b) {
        (_, Fix(0)) => a.clone(),
        (Fix(0), _) => neg(b),
        (Fix(x), Fix(y)) => x
            .checked_sub(*y)
            .map_or_else(|| Big(BigInt::from(*x) - *y), Fix),
        (Cpx(_), _) | (_, Cpx(_)) if is_cf(a, b) => {
            let ((ar, ai), (br, bi)) = (a.z(), b.z());
            dcpx((ar - br, ai - bi))
        }
        (Cpx(_), _) | (_, Cpx(_)) => {
            let ((ar, ai), (br, bi)) = (a.parts(), b.parts());
            cpx(sub2(&ar, &br), sub2(&ai, &bi))
        }
        _ => real_op(
            a,
            b,
            |x, y| int(x - y),
            |x, y| rat(x - y),
            |x, y| Flo(x - y),
        ),
    }
}

pub fn mul2(a: &Num, b: &Num) -> Num {
    match (a, b) {
        (Fix(1), _) => b.clone(),
        (_, Fix(1)) => a.clone(),
        (Fix(0), y) | (y, Fix(0)) if y.is_exact() => Fix(0),
        (Fix(x), Fix(y)) => x
            .checked_mul(*y)
            .map_or_else(|| Big(BigInt::from(*x) * *y), Fix),
        (Cpx(_), _) | (_, Cpx(_)) if is_cf(a, b) => {
            let ((ar, ai), (br, bi)) = (a.z(), b.z());
            dcpx((ar * br - ai * bi, ai * br + ar * bi))
        }
        (Cpx(_), _) | (_, Cpx(_)) => {
            let ((ar, ai), (br, bi)) = (a.parts(), b.parts());
            let re = sub2(&mul2(&ar, &br), &mul2(&ai, &bi));
            let im = add2(&mul2(&ai, &br), &mul2(&ar, &bi));
            cpx(re, im)
        }
        _ => real_op(
            a,
            b,
            |x, y| int(x * y),
            |x, y| rat(x * y),
            |x, y| Flo(x * y),
        ),
    }
}

pub fn div2(a: &Num, b: &Num) -> LResult<Num> {
    if b.zerop() {
        return zero();
    }
    Ok(match (a, b) {
        (_, Fix(1)) => a.clone(),
        (Fix(0), y) if y.is_exact() => Fix(0),
        (Cpx(_), _) | (_, Cpx(_)) if is_cf(a, b) => dcpx(z_div(a.z(), b.z())?),
        (Cpx(_), _) | (_, Cpx(_)) => {
            let ((ar, ai), (br, bi)) = (a.parts(), b.parts());
            let d = add2(&mul2(&br, &br), &mul2(&bi, &bi));
            let re = div2(&add2(&mul2(&ar, &br), &mul2(&ai, &bi)), &d)?;
            let im = div2(&sub2(&mul2(&ai, &br), &mul2(&ar, &bi)), &d)?;
            cpx(re, im)
        }
        _ if a.level().max(b.level()) <= 2 => rat(a.to_rat() / b.to_rat()),
        _ => Flo(a.to_f() / b.to_f()),
    })
}

pub fn neg(a: &Num) -> Num {
    match a {
        Fix(x) => x.checked_neg().map_or_else(|| Big(-BigInt::from(*x)), Fix),
        Big(b) => int(-b),
        Rat(r) => Rat(-r),
        Flo(f) => Flo(-f),
        Cpx(p) if matches!(p.0, Flo(_)) => dcpx((-p.0.to_f(), -p.1.to_f())),
        Cpx(p) => cpx(neg(&p.0), neg(&p.1)),
    }
}

/// C `compare2`; `None` when either is complex (callers raise the error).
pub fn compare(a: &Num, b: &Num) -> Option<Ordering> {
    Some(match (a, b) {
        (Cpx(_), _) | (_, Cpx(_)) => return None,
        (Fix(x), Fix(y)) => x.cmp(y),
        _ => match a.level().max(b.level()) {
            1 => a.to_big().cmp(&b.to_big()),
            2 => a.to_rat().cmp(&b.to_rat()),
            // C: NaN compares equal.
            _ => a.to_f().partial_cmp(&b.to_f()).unwrap_or(Ordering::Equal),
        },
    })
}

/// C `equ2`.
pub fn equ(a: &Num, b: &Num) -> bool {
    match (a, b) {
        (Cpx(_), _) | (_, Cpx(_)) if is_cf(a, b) => a.z() == b.z(),
        (Cpx(_), _) | (_, Cpx(_)) => {
            let ((ar, ai), (br, bi)) = (a.parts(), b.parts());
            equ(&ar, &br) && equ(&ai, &bi)
        }
        _ => compare(a, b) == Some(Ordering::Equal),
    }
}

#[derive(Clone, Copy)]
enum Round {
    Trunc,
    Ceil,
    Floor,
    Nearest,
}

/// Correction to the truncated quotient for `w`, given the signs of the
/// (non-zero) remainder and divisor, |r| compared with |y|/2, and whether the
/// quotient is odd. C `idiv2`; ROUND rounds halves to even.
fn step(w: Round, r_pos: bool, y_pos: bool, half: Ordering, odd: bool) -> i8 {
    let away = if r_pos == y_pos { 1 } else { -1 };
    match w {
        Round::Trunc => 0,
        Round::Ceil if r_pos == y_pos => 1,
        Round::Floor if r_pos != y_pos => -1,
        Round::Nearest if half.is_gt() || (half.is_eq() && odd) => away,
        _ => 0,
    }
}

/// C `idiv2` on reals: quotient and remainder.
fn idiv(x: &Num, y: &Num, w: Round) -> LResult<(Num, Num)> {
    if let (Fix(xi), Fix(yi)) = (x, y) {
        // NOTE: the C fixnum path rounds with a cut of (y+1)/2, so
        // (round 8 3) gives 2 there. The cut used here is the exact y/2 of
        // the C rational path.
        let (xi, yi) = (i128::from(*xi), i128::from(*yi));
        if yi == 0 {
            return zero();
        }
        let (mut n, mut r) = (xi / yi, xi % yi);
        if r != 0 {
            let half = (2 * r.abs()).cmp(&yi.abs());
            let s = i128::from(step(w, r > 0, yi > 0, half, n % 2 != 0));
            n += s;
            r -= s * yi;
        }
        return Ok((int(BigInt::from(n)), Fix(r as i64)));
    }
    if x.is_integer() && y.is_integer() {
        // Integer division without building a ratio (its gcd is quadratic on bignums).
        let (xb, yb) = (x.to_big(), y.to_big());
        if yb.is_zero() {
            return zero();
        }
        let (mut n, mut r) = xb.div_rem(&yb);
        if !r.is_zero() {
            let half = (r.abs() * BigInt::from(2)).cmp(&yb.abs());
            let s = step(w, r.is_positive(), yb.is_positive(), half, n.is_odd());
            n += s;
            r -= yb * BigInt::from(s);
        }
        return Ok((int(n), int(r)));
    }
    if x.is_rational() && y.is_rational() {
        if y.zerop() {
            return zero();
        }
        let (xr, yr) = (x.to_rat(), y.to_rat());
        let q = (&xr / &yr).trunc();
        let mut n = q.to_integer();
        let mut r = xr - q * &yr;
        if !r.is_zero() {
            let half = (r.abs() * BigInt::from(2)).cmp(&yr.abs());
            let s = step(w, r.is_positive(), yr.is_positive(), half, n.is_odd());
            n += s;
            r -= yr * BigInt::from(s);
        }
        return Ok((int(n), rat(r)));
    }
    let (xd, yd) = (x.to_f(), y.to_f());
    if yd == 0.0 {
        return zero();
    }
    let mut nd = (xd / yd).trunc();
    let mut rd = xd - nd * yd;
    if rd != 0.0 {
        let half = rd
            .abs()
            .partial_cmp(&(0.5 * yd.abs()))
            .unwrap_or(Ordering::Less);
        let odd = (nd.abs() / 2.0).fract() >= 0.5;
        let s = f64::from(step(w, rd > 0.0, yd > 0.0, half, odd));
        nd += s;
        rd -= s * yd;
    }
    let Some(n) = BigInt::from_f64(nd) else {
        return bad(Value::Flonum(nd));
    };
    Ok((int(n), Flo(rd)))
}

// --- Complex functions on doubles (C z_* from the f2c distribution) ---

fn z_abs((r, i): Z) -> f64 {
    let (mut r, mut i) = (r.abs(), i.abs());
    if i > r {
        (r, i) = (i, r);
    }
    if r + i == r {
        return r;
    }
    let t = i / r;
    r * (1.0 + t * t).sqrt()
}

fn z_div(a: Z, b: Z) -> LResult<Z> {
    let (abr, abi) = (b.0.abs(), b.1.abs());
    Ok(if abr <= abi {
        if abi == 0.0 {
            return fail("complex division by zero");
        }
        let ratio = b.0 / b.1;
        let den = b.1 * (1.0 + ratio * ratio);
        ((a.0 * ratio + a.1) / den, (a.1 * ratio - a.0) / den)
    } else {
        let ratio = b.1 / b.0;
        let den = b.0 * (1.0 + ratio * ratio);
        ((a.0 + a.1 * ratio) / den, (a.1 - a.0 * ratio) / den)
    })
}

fn z_sqrt(z: Z) -> Z {
    let mag = z_abs(z);
    if mag == 0.0 {
        (0.0, 0.0)
    } else if z.0 > 0.0 {
        let r = (0.5 * (mag + z.0)).sqrt();
        (r, z.1 / r / 2.0)
    } else {
        let mut i = (0.5 * (mag - z.0)).sqrt();
        if z.1 < 0.0 {
            i = -i;
        }
        (z.1 / i / 2.0, i)
    }
}

fn z_phase((r, i): Z) -> f64 {
    if r == 0.0 {
        if i > 0.0 {
            PI / 2.0
        } else if i == 0.0 {
            0.0
        } else {
            -PI / 2.0
        }
    } else {
        i.atan2(r)
    }
}

fn z_exp((r, i): Z) -> Z {
    let e = r.exp();
    (e * i.cos(), e * i.sin())
}

fn z_log(z: Z) -> LResult<Z> {
    let m = z_abs(z);
    if m == 0.0 {
        return zero();
    }
    Ok((m.ln(), z.1.atan2(z.0)))
}

fn z_expt(a: Z, b: Z) -> Z {
    if b == (0.0, 0.0) {
        return (1.0, 0.0);
    }
    if a == (0.0, 0.0) {
        return (0.0, 0.0);
    }
    let (lr, li) = (z_abs(a).ln(), a.1.atan2(a.0));
    let x = (lr * b.0 - li * b.1).exp();
    let y = lr * b.1 + li * b.0;
    (x * y.cos(), x * y.sin())
}

fn z_sin((r, i): Z) -> Z {
    (r.sin() * i.cosh(), r.cos() * i.sinh())
}

fn z_cos((r, i): Z) -> Z {
    (r.cos() * i.cosh(), -r.sin() * i.sinh())
}

fn z_tan((r, i): Z) -> LResult<Z> {
    let (x2, y2) = (r * 2.0, i * 2.0);
    let den = x2.cos() + y2.cosh();
    if den == 0.0 {
        return zero();
    }
    Ok((x2.sin() / den, y2.sinh() / den))
}

fn z_asin(c: Z) -> LResult<Z> {
    let sx = z_sqrt((1.0 - c.0 * c.0 + c.1 * c.1, -2.0 * c.0 * c.1));
    let l = z_log((sx.0 - c.1, sx.1 + c.0))?;
    Ok((l.1, -l.0))
}

fn z_acos(c: Z) -> LResult<Z> {
    let v = z_sqrt((1.0 - c.0 * c.0 + c.1 * c.1, -2.0 * c.0 * c.1));
    let l = z_log((c.0 - v.1, c.1 + v.0))?;
    Ok((l.1, -l.0))
}

fn z_atan(c: Z) -> LResult<Z> {
    let s = z_log((1.0 - c.1, c.0))?;
    let i = z_log((1.0 + c.1, -c.0))?;
    z_div((s.0 - i.0, s.1 - i.1), (0.0, 2.0))
}

fn z_atan2(n: Z, d: Z) -> LResult<Z> {
    if z_abs(d) != 0.0 {
        z_atan(z_div(n, d)?)
    } else if z_abs(n) != 0.0 {
        Ok((
            (PI * 0.5).copysign(if n.0 >= 0.0 { 1.0 } else { -1.0 }),
            0.0,
        ))
    } else {
        Ok((0.0, 0.0))
    }
}

// --- Conversion between Values and Nums ---

impl Interp {
    pub fn num(&self, v: Value) -> Option<Num> {
        match v {
            Value::Fixnum(i) => Some(Fix(i)),
            Value::Flonum(f) => Some(Flo(f)),
            Value::Obj(_) => match self.heap.get(v)? {
                Obj::Bignum(b) => Some(Big(b.clone())),
                Obj::Ratio(r) => Some(Rat((**r).clone())),
                Obj::Complex(r, i) => Some(Cpx(Box::new((self.num(*r)?, self.num(*i)?)))),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn is_number(&self, v: Value) -> bool {
        matches!(v, Value::Fixnum(_) | Value::Flonum(_))
            || matches!(
                self.heap.get(v),
                Some(Obj::Bignum(_) | Obj::Ratio(_) | Obj::Complex(..))
            )
    }

    pub fn mk(&mut self, n: Num) -> Value {
        match n {
            Fix(i) => Value::Fixnum(i),
            Flo(f) => Value::Flonum(f),
            Big(b) => self.heap.alloc(Obj::Bignum(b)),
            Rat(r) => self.heap.alloc(Obj::Ratio(Box::new(r))),
            Cpx(p) => {
                let (r, i) = *p;
                let (r, i) = (self.mk(r), self.mk(i));
                self.heap.alloc(Obj::Complex(r, i))
            }
        }
    }

    /// EQL on numbers stored in the heap (bignums, ratios, complex).
    pub fn num_eql(&self, a: Value, b: Value) -> bool {
        match (self.heap.get(a), self.heap.get(b)) {
            (Some(Obj::Bignum(x)), Some(Obj::Bignum(y))) => x == y,
            (Some(Obj::Ratio(x)), Some(Obj::Ratio(y))) => x == y,
            (Some(Obj::Complex(r1, i1)), Some(Obj::Complex(r2, i2))) => {
                self.eql(*r1, *r2) && self.eql(*i1, *i2)
            }
            _ => false,
        }
    }
}

fn arg(it: &Interp, v: Value) -> LResult<Num> {
    it.num(v).map_or_else(|| bad(v), Ok)
}

fn real(it: &Interp, v: Value) -> LResult<Num> {
    match arg(it, v)? {
        Cpx(_) => bad(v),
        n => Ok(n),
    }
}

fn integer(it: &Interp, v: Value) -> LResult<Num> {
    match arg(it, v)? {
        n if n.is_integer() => Ok(n),
        _ => bad(v),
    }
}

// --- Arithmetic subrs ---

fn fold(it: &mut Interp, args: &[Value], op: fn(&Num, &Num) -> LResult<Num>) -> LResult {
    let mut acc = arg(it, args[0])?;
    for &a in &args[1..] {
        acc = op(&acc, &arg(it, a)?)?;
    }
    Ok(it.mk(acc))
}

pub fn add(it: &mut Interp, args: &[Value]) -> LResult {
    if args.is_empty() {
        return Ok(Value::Fixnum(0));
    }
    fold(it, args, |a, b| Ok(add2(a, b)))
}

pub fn mul(it: &mut Interp, args: &[Value]) -> LResult {
    if args.is_empty() {
        return Ok(Value::Fixnum(1));
    }
    fold(it, args, |a, b| Ok(mul2(a, b)))
}

pub fn sub(it: &mut Interp, args: &[Value]) -> LResult {
    match args {
        [] => Err(too_few()),
        [x] => {
            let n = neg(&arg(it, *x)?);
            Ok(it.mk(n))
        }
        _ => fold(it, args, |a, b| Ok(sub2(a, b))),
    }
}

pub fn div(it: &mut Interp, args: &[Value]) -> LResult {
    match args {
        [] => Err(too_few()),
        [x] => {
            let n = div2(&Fix(1), &arg(it, *x)?)?;
            Ok(it.mk(n))
        }
        _ => fold(it, args, div2),
    }
}

pub fn one_plus(it: &mut Interp, args: &[Value]) -> LResult {
    let n = add2(&arg(it, one(args)?)?, &Fix(1));
    Ok(it.mk(n))
}

pub fn one_minus(it: &mut Interp, args: &[Value]) -> LResult {
    let n = sub2(&arg(it, one(args)?)?, &Fix(1));
    Ok(it.mk(n))
}

fn idiv_args(it: &mut Interp, args: &[Value], w: Round) -> LResult<(Num, Num)> {
    let mut a = Args::new(args);
    let x = real(it, a.next()?)?;
    let y = match a.opt() {
        Some(y) => real(it, y)?,
        None => Fix(1),
    };
    a.done()?;
    idiv(&x, &y, w)
}

pub fn rem(it: &mut Interp, args: &[Value]) -> LResult {
    nargs2(args)?;
    let (_, r) = idiv_args(it, args, Round::Trunc)?;
    Ok(it.mk(r))
}

pub fn mod_(it: &mut Interp, args: &[Value]) -> LResult {
    nargs2(args)?;
    let (_, r) = idiv_args(it, args, Round::Floor)?;
    Ok(it.mk(r))
}

fn nargs2(args: &[Value]) -> LResult<()> {
    two(args).map(|_| ())
}

/// TRUNCATE, FLOOR, CEILING, ROUND: quotient and remainder.
fn idiv_subr(it: &mut Interp, args: &[Value], w: Round) -> LResult {
    let (n, r) = idiv_args(it, args, w)?;
    let vals = vec![it.mk(n), it.mk(r)];
    Ok(it.set_values(vals))
}

pub fn truncate(it: &mut Interp, args: &[Value]) -> LResult {
    idiv_subr(it, args, Round::Trunc)
}

pub fn floor(it: &mut Interp, args: &[Value]) -> LResult {
    idiv_subr(it, args, Round::Floor)
}

pub fn ceiling(it: &mut Interp, args: &[Value]) -> LResult {
    idiv_subr(it, args, Round::Ceil)
}

pub fn round(it: &mut Interp, args: &[Value]) -> LResult {
    idiv_subr(it, args, Round::Nearest)
}

/// C `min2`/`max2`: return the original argument.
fn extreme(it: &mut Interp, args: &[Value], keep: fn(Ordering) -> bool) -> LResult {
    let (&first, rest) = args.split_first().ok_or_else(too_few)?;
    let (mut best, mut bn) = (first, arg(it, first)?);
    for &v in rest {
        let n = arg(it, v)?;
        match compare(&bn, &n) {
            Some(o) if keep(o) => {}
            Some(_) => (best, bn) = (v, n),
            None => return bad(if matches!(bn, Cpx(_)) { best } else { v }),
        }
    }
    Ok(best)
}

pub fn min(it: &mut Interp, args: &[Value]) -> LResult {
    extreme(it, args, Ordering::is_le)
}

pub fn max(it: &mut Interp, args: &[Value]) -> LResult {
    extreme(it, args, Ordering::is_ge)
}

pub fn abs(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let n = arg(it, v)?;
    Ok(match n {
        Cpx(_) => Value::Flonum(z_abs(n.z())),
        n if n.minusp() => it.mk(neg(&n)),
        _ => v,
    })
}

pub fn gcd(it: &mut Interp, args: &[Value]) -> LResult {
    let Some((&first, rest)) = args.split_first() else {
        return Ok(Value::Fixnum(0));
    };
    let abs_nz = |it: &Interp, v| {
        let n = integer(it, v)?.to_big().abs();
        if n.is_zero() { zero() } else { Ok(n) }
    };
    let mut g = abs_nz(it, first)?;
    for &v in rest {
        g = g.gcd(&abs_nz(it, v)?);
    }
    Ok(it.mk(int(g)))
}

pub fn lcm(it: &mut Interp, args: &[Value]) -> LResult {
    let (&first, rest) = args.split_first().ok_or_else(too_few)?;
    let mut n = integer(it, first)?.to_big();
    for &v in rest {
        let m = integer(it, v)?.to_big();
        if n.is_zero() || m.is_zero() {
            return Ok(Value::Fixnum(0));
        }
        n = n.lcm(&m);
    }
    Ok(it.mk(int(n.abs())))
}

pub fn float(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let v = a.next()?;
    if let Some(proto) = a.opt()
        && !matches!(proto, Value::Flonum(_))
    {
        return bad(proto);
    }
    a.done()?;
    match real(it, v)? {
        Flo(_) => Ok(v),
        n => Ok(Value::Flonum(n.to_f())),
    }
}

/// C `xrational`: the exact value of a flonum.
pub fn rational(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match real(it, v)? {
        Flo(f) => {
            let r = BigRational::from_float(f).map_or_else(|| bad(v), Ok)?;
            Ok(it.mk(rat(r)))
        }
        _ => Ok(v),
    }
}

/// Real argument → flonum, complex → complex (sin, cos, tan, exp).
fn transcendental(
    it: &mut Interp,
    args: &[Value],
    f: fn(f64) -> f64,
    z: fn(Z) -> LResult<Z>,
) -> LResult {
    match arg(it, one(args)?)? {
        n @ Cpx(_) => {
            let r = dcpx(z(n.z())?);
            Ok(it.mk(r))
        }
        n => Ok(Value::Flonum(f(n.to_f()))),
    }
}

pub fn sin(it: &mut Interp, args: &[Value]) -> LResult {
    transcendental(it, args, f64::sin, |z| Ok(z_sin(z)))
}

pub fn cos(it: &mut Interp, args: &[Value]) -> LResult {
    transcendental(it, args, f64::cos, |z| Ok(z_cos(z)))
}

pub fn tan(it: &mut Interp, args: &[Value]) -> LResult {
    transcendental(it, args, f64::tan, z_tan)
}

pub fn exp(it: &mut Interp, args: &[Value]) -> LResult {
    transcendental(it, args, f64::exp, |z| Ok(z_exp(z)))
}

/// Real in the domain → flonum, otherwise the complex function (sqrt, asin, acos).
fn partial(
    it: &mut Interp,
    args: &[Value],
    ok: fn(f64) -> bool,
    f: fn(f64) -> f64,
    z: fn(Z) -> LResult<Z>,
) -> LResult {
    let n = arg(it, one(args)?)?;
    if !matches!(n, Cpx(_)) && ok(n.to_f()) {
        return Ok(Value::Flonum(f(n.to_f())));
    }
    let r = dcpx(z(n.z())?);
    Ok(it.mk(r))
}

pub fn sqrt(it: &mut Interp, args: &[Value]) -> LResult {
    // C: a negative real gives #C(0.0 sqrt(-x)), which z_sqrt also gives.
    partial(it, args, |x| x >= 0.0, f64::sqrt, |z| Ok(z_sqrt(z)))
}

pub fn asin(it: &mut Interp, args: &[Value]) -> LResult {
    partial(it, args, |x| (-1.0..=1.0).contains(&x), f64::asin, z_asin)
}

pub fn acos(it: &mut Interp, args: &[Value]) -> LResult {
    partial(it, args, |x| (-1.0..=1.0).contains(&x), f64::acos, z_acos)
}

pub fn atan(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let y = arg(it, a.next()?)?;
    let x = a.opt().map(|v| arg(it, v)).transpose()?;
    a.done()?;
    let r = match x {
        Some(x) if !matches!(x, Cpx(_)) && !matches!(y, Cpx(_)) => {
            return Ok(Value::Flonum(y.to_f().atan2(x.to_f())));
        }
        Some(x) => z_atan2(y.z(), x.z())?,
        None if !matches!(y, Cpx(_)) => return Ok(Value::Flonum(y.to_f().atan())),
        None => z_atan(y.z())?,
    };
    Ok(it.mk(dcpx(r)))
}

pub fn log(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let x = arg(it, a.next()?)?;
    let b = a.opt().map(|v| arg(it, v)).transpose()?;
    a.done()?;
    let real = |n: &Num| !matches!(n, Cpx(_));
    let r = match b {
        Some(b) if real(&x) && real(&b) && x.to_f() > 0.0 && b.to_f() > 0.0 => {
            let lb = b.to_f().ln();
            if lb == 0.0 {
                return fail("logarith to a unit base");
            }
            return Ok(Value::Flonum(x.to_f().ln() / lb));
        }
        Some(b) => z_div(z_log(x.z())?, z_log(b.z())?)?,
        None if real(&x) && x.to_f() > 0.0 => return Ok(Value::Flonum(x.to_f().ln())),
        None => z_log(x.z())?,
    };
    Ok(it.mk(dcpx(r)))
}

/// C `xexpt`.
pub fn expt(it: &mut Interp, args: &[Value]) -> LResult {
    let (bv, pv) = two(args)?;
    let (base, power) = (arg(it, bv)?, arg(it, pv)?);
    let r = expt2(base, power)?;
    Ok(it.mk(r))
}

fn expt2(mut base: Num, mut power: Num) -> LResult<Num> {
    if matches!(power, Fix(0)) {
        return Ok(match base {
            Flo(_) => Flo(1.0),
            ref b if b.is_float_cpx() => dcpx((1.0, 0.0)),
            _ => Fix(1),
        });
    }
    if base.zerop() && (power.zerop() || power.minusp()) {
        return zero();
    }
    if matches!(base, Cpx(_)) || matches!(power, Cpx(_)) {
        return Ok(dcpx(z_expt(base.z(), power.z())));
    }
    if power.is_integer() {
        if let (Flo(b), Fix(p)) = (&base, &power) {
            return Ok(Flo(b.powf(*p as f64)));
        }
        if base.zerop() {
            return Ok(Fix(0));
        }
        if power.minusp() {
            base = div2(&Fix(1), &base)?;
            power = neg(&power);
        }
        // Repeated squaring, exact for rationals.
        let mut p = power.to_big();
        let mut val = Fix(1);
        loop {
            if p.is_odd() {
                val = mul2(&val, &base);
                if p.is_one() {
                    break;
                }
            }
            p >>= 1;
            base = mul2(&base, &base);
        }
        return Ok(val);
    }
    let (mut fb, mut fp) = (base.to_f(), power.to_f());
    if fb == 0.0 && fp > 0.0 {
        return Ok(Flo(0.0));
    }
    if fb < 0.0 {
        return Ok(dcpx(z_expt(base.z(), power.z())));
    }
    if fp < 0.0 {
        fb = 1.0 / fb;
        fp = -fp;
    }
    Ok(Flo(fb.powf(fp)))
}

pub fn phase(it: &mut Interp, args: &[Value]) -> LResult {
    let n = arg(it, one(args)?)?;
    Ok(Value::Flonum(match n {
        Cpx(_) => z_phase(n.z()),
        n if n.minusp() => PI,
        _ => 0.0,
    }))
}

/// C `osrand`: Park-Miller "minimal standard" generator (Dr. Dobbs, Nov. 1985).
/// The algorithm needs a seed in 1..2^31-1. C on 64-bit Unix passes larger
/// ones (`(make-random-state t)` seeds with `HZ*time`), so RANDOM could return
/// negative numbers. Reducing the seed keeps the C sequence for valid seeds.
fn osrand(seed: i64) -> i64 {
    let mut seed = seed.rem_euclid(2147483647);
    if seed == 0 {
        seed = 1;
    }
    let k1 = seed / 127773;
    seed = 16807 * (seed - k1 * 127773) - k1 * 2836;
    if seed < 0 {
        seed += 2147483647;
    }
    seed
}

impl Interp {
    /// C `newrandom`: `#S(RANDOM-STATE DATA seed)`.
    pub fn new_random_state(&mut self, seed: i64) -> Value {
        let ty = self.enter("RANDOM-STATE");
        self.heap.alloc(Obj::Struct(vec![ty, Value::Fixnum(seed)]))
    }

    /// The seed of a random state, or a type error.
    fn random_seed(&self, state: Value) -> LResult<i64> {
        let ty = self.find_symbol(b"RANDOM-STATE", self.xlisp_pack).symbol();
        match self.heap.get(state) {
            Some(Obj::Struct(items)) if Some(items[0]) == ty && items.len() > 1 => match items[1] {
                Value::Fixnum(n) => Ok(n),
                _ => bad(state),
            },
            _ => bad(state),
        }
    }

    /// C `xlinit` part: `*RANDOM-STATE*` seeded with 1, and the slot names of
    /// RANDOM-STATE so it prints and reads as `#S(RANDOM-STATE DATA n)`.
    pub(crate) fn init_random(&mut self) {
        let ty = self.enter("RANDOM-STATE");
        let data = self.enter("DATA");
        let slot = self.list(&[data, Value::Nil]);
        let slots = self.list(&[slot]);
        self.put_prop(ty, slots, self.s.sslots);
        let state = self.new_random_state(1);
        let sym = self.enter("*RANDOM-STATE*");
        self.set_special(sym, state);
    }
}

/// `(random n [state])`.
pub fn random(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let n = a.next()?;
    match n {
        Value::Fixnum(m) if m <= 0 => return error("range error", n),
        Value::Flonum(f) if f <= 0.0 => return error("range error", n),
        Value::Fixnum(_) | Value::Flonum(_) => {}
        _ => return bad(n),
    }
    let state = match a.opt() {
        Some(s) => s,
        None => {
            let sym = it.enter("*RANDOM-STATE*");
            it.value(sym)
        }
    };
    a.done()?;
    let r = osrand(it.random_seed(state)?);
    if let Some(Obj::Struct(items)) = it.heap.get_mut(state) {
        items[1] = Value::Fixnum(r);
    }
    Ok(match n {
        Value::Fixnum(m) => Value::Fixnum(r % m),
        Value::Flonum(f) => Value::Flonum((r & 0xffffff) as f64 / 0x1000000 as f64 * f),
        _ => unreachable!(),
    })
}

/// `(make-random-state [state | t | nil])`, or `(make-random-state :data seed)`.
pub fn make_random_state(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let state = match a.opt() {
        Some(k) if k == it.enter(":DATA") => {
            let seed = crate::builtins::fixnum_arg(a.next()?)?;
            a.done()?;
            return Ok(it.new_random_state(seed));
        }
        Some(t) if t == it.s.t => {
            a.done()?;
            return Ok(it.new_random_state(crate::os::real_ticks()));
        }
        Some(s) if !s.is_nil() => s,
        _ => {
            let sym = it.enter("*RANDOM-STATE*");
            it.value(sym)
        }
    };
    a.done()?;
    let seed = it.random_seed(state)?;
    Ok(it.new_random_state(seed))
}

// --- Logical functions (C xlbignum.c: on integers of any size) ---

fn logop(
    it: &mut Interp,
    args: &[Value],
    unit: i64,
    fix: fn(i64, i64) -> i64,
    big: fn(BigInt, BigInt) -> BigInt,
) -> LResult {
    let mut acc = Fix(unit);
    for &v in args {
        acc = match (acc, integer(it, v)?) {
            (Fix(a), Fix(b)) => Fix(fix(a, b)),
            (a, b) => int(big(a.to_big(), b.to_big())),
        };
    }
    Ok(it.mk(acc))
}

pub fn logand(it: &mut Interp, args: &[Value]) -> LResult {
    logop(it, args, -1, |a, b| a & b, |a, b| a & b)
}

pub fn logior(it: &mut Interp, args: &[Value]) -> LResult {
    logop(it, args, 0, |a, b| a | b, |a, b| a | b)
}

pub fn logxor(it: &mut Interp, args: &[Value]) -> LResult {
    logop(it, args, 0, |a, b| a ^ b, |a, b| a ^ b)
}

pub fn logeqv(it: &mut Interp, args: &[Value]) -> LResult {
    logop(it, args, -1, |a, b| !(a ^ b), |a, b| !(a ^ b))
}

fn logop2(it: &mut Interp, args: &[Value], f: fn(BigInt, BigInt) -> BigInt) -> LResult {
    let (a, b) = two(args)?;
    let (a, b) = (integer(it, a)?.to_big(), integer(it, b)?.to_big());
    Ok(it.mk(int(f(a, b))))
}

pub fn lognand(it: &mut Interp, args: &[Value]) -> LResult {
    logop2(it, args, |a, b| !(a & b))
}

pub fn lognor(it: &mut Interp, args: &[Value]) -> LResult {
    logop2(it, args, |a, b| !(a | b))
}

pub fn logandc1(it: &mut Interp, args: &[Value]) -> LResult {
    logop2(it, args, |a, b| !a & b)
}

pub fn logandc2(it: &mut Interp, args: &[Value]) -> LResult {
    logop2(it, args, |a, b| a & !b)
}

pub fn logorc1(it: &mut Interp, args: &[Value]) -> LResult {
    logop2(it, args, |a, b| !a | b)
}

pub fn logorc2(it: &mut Interp, args: &[Value]) -> LResult {
    logop2(it, args, |a, b| a | !b)
}

pub fn logtest(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two(args)?;
    let (a, b) = (integer(it, a)?.to_big(), integer(it, b)?.to_big());
    Ok(bool_val(it, !(a & b).is_zero()))
}

pub fn lognot(it: &mut Interp, args: &[Value]) -> LResult {
    let n = match integer(it, one(args)?)? {
        Fix(i) => Fix(!i),
        n => int(!n.to_big()),
    };
    Ok(it.mk(n))
}

pub fn logbitp(it: &mut Interp, args: &[Value]) -> LResult {
    let (p, v) = two(args)?;
    let pos = fixnum_arg(p)?;
    if pos < 0 {
        return error("must be non-negative", p);
    }
    let n = integer(it, v)?.to_big();
    // NOTE: C tests fixnums only up to bit 31; this is exact for every bit.
    let bit = (n >> pos.min(i64::from(u32::MAX)) as usize) & BigInt::one();
    Ok(bool_val(it, !bit.is_zero()))
}

/// Bits of `n`, or of `lognot n` when negative (CL semantics, as in C).
fn magnitude_bits(n: BigInt) -> BigInt {
    if n.is_negative() { !n } else { n }
}

pub fn logcount(it: &mut Interp, args: &[Value]) -> LResult {
    let n = magnitude_bits(integer(it, one(args)?)?.to_big());
    let count: u64 = n.iter_u64_digits().map(|d| u64::from(d.count_ones())).sum();
    Ok(Value::Fixnum(count as i64))
}

pub fn integer_length(it: &mut Interp, args: &[Value]) -> LResult {
    let n = magnitude_bits(integer(it, one(args)?)?.to_big());
    Ok(Value::Fixnum(n.bits() as i64))
}

pub fn ash(it: &mut Interp, args: &[Value]) -> LResult {
    let (v, s) = two(args)?;
    let n = integer(it, v)?;
    let s = fixnum_arg(s)?;
    let r = match n {
        Fix(i) if s <= 0 => Fix(i >> (-s).min(63)),
        Fix(i) if s < 63 && (i << s) >> s == i => Fix(i << s),
        n if s <= 0 => int(n.to_big() >> (-s).min(i64::from(u32::MAX)) as usize),
        n => int(n.to_big() << s as usize),
    };
    Ok(it.mk(r))
}

// --- Predicates and comparisons ---

fn num_pred(it: &mut Interp, args: &[Value], f: fn(&Num) -> bool) -> LResult {
    let n = arg(it, one(args)?)?;
    Ok(bool_val(it, f(&n)))
}

pub fn minusp(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, Num::minusp)
}

pub fn zerop(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, Num::zerop)
}

pub fn plusp(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, Num::plusp)
}

/// C: any number is accepted; non-integers are neither even nor odd.
pub fn evenp(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, |n| n.is_integer() && !n.oddp())
}

pub fn oddp(it: &mut Interp, args: &[Value]) -> LResult {
    num_pred(it, args, Num::oddp)
}

pub fn rationalp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let r = it.num(v).is_some_and(|n| n.is_rational());
    Ok(bool_val(it, r))
}

pub fn complexp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let r = matches!(it.num(v), Some(Cpx(_)));
    Ok(bool_val(it, r))
}

/// C `DEFCMPFUN`: stops at the first pair that fails.
fn compare_subr(it: &mut Interp, args: &[Value], ok: fn(Ordering) -> bool) -> LResult {
    let (&first, rest) = args.split_first().ok_or_else(too_few)?;
    let (mut xv, mut x) = (first, arg(it, first)?);
    for &yv in rest {
        let y = arg(it, yv)?;
        match compare(&x, &y) {
            Some(o) if ok(o) => {}
            Some(_) => return Ok(Value::Nil),
            None => return bad(if matches!(x, Cpx(_)) { xv } else { yv }),
        }
        (xv, x) = (yv, y);
    }
    Ok(it.s.t)
}

pub fn num_eq(it: &mut Interp, args: &[Value]) -> LResult {
    let (&first, rest) = args.split_first().ok_or_else(too_few)?;
    let mut x = arg(it, first)?;
    for &v in rest {
        let y = arg(it, v)?;
        if !equ(&x, &y) {
            return Ok(Value::Nil);
        }
        x = y;
    }
    Ok(it.s.t)
}

pub fn num_lt(it: &mut Interp, args: &[Value]) -> LResult {
    compare_subr(it, args, Ordering::is_lt)
}

pub fn num_gt(it: &mut Interp, args: &[Value]) -> LResult {
    compare_subr(it, args, Ordering::is_gt)
}

pub fn num_le(it: &mut Interp, args: &[Value]) -> LResult {
    compare_subr(it, args, Ordering::is_le)
}

pub fn num_ge(it: &mut Interp, args: &[Value]) -> LResult {
    compare_subr(it, args, Ordering::is_ge)
}

/// C `xneq`: every pair must differ.
pub fn num_ne(it: &mut Interp, args: &[Value]) -> LResult {
    let nums = args
        .iter()
        .map(|&a| arg(it, a))
        .collect::<LResult<Vec<_>>>()?;
    if nums.is_empty() {
        return Err(too_few());
    }
    for (i, x) in nums.iter().enumerate() {
        if nums[i + 1..].iter().any(|y| equ(x, y)) {
            return Ok(Value::Nil);
        }
    }
    Ok(it.s.t)
}

// --- Rational and complex parts ---

pub fn numerator(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match real(it, v)? {
        Rat(r) => Ok(it.mk(int(r.numer().clone()))),
        n if n.is_integer() => Ok(v),
        _ => bad(v),
    }
}

pub fn denominator(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match real(it, v)? {
        Rat(r) => Ok(it.mk(int(r.denom().clone()))),
        n if n.is_integer() => Ok(Value::Fixnum(1)),
        _ => bad(v),
    }
}

/// C `xcomplex`: `(complex 12.0)` is `#C(12.0 0.0)`.
pub fn complex(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let rv = a.next()?;
    let iv = a.opt();
    a.done()?;
    let r = real(it, rv)?;
    let n = match iv {
        Some(iv) => cpx(r, real(it, iv)?),
        None if r.is_rational() => return Ok(rv),
        None => dcpx((r.to_f(), 0.0)),
    };
    Ok(it.mk(n))
}

pub fn conjugate(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match arg(it, v)? {
        Cpx(p) => {
            let (r, i) = *p;
            Ok(it.mk(cpx(r, neg(&i))))
        }
        _ => Ok(v),
    }
}

pub fn realpart(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match arg(it, v)? {
        Cpx(p) => Ok(it.mk(p.0)),
        _ => Ok(v),
    }
}

pub fn imagpart(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match arg(it, v)? {
        Cpx(p) => Ok(it.mk(p.1)),
        Flo(_) => Ok(Value::Flonum(0.0)),
        _ => Ok(Value::Fixnum(0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big(s: &str) -> Num {
        int(s.parse().unwrap())
    }

    #[test]
    fn integer_division_like_c() {
        let q = |x: i64, y: i64, w| {
            let (n, r) = idiv(&Fix(x), &Fix(y), w).unwrap();
            (n.to_f() as i64, r.to_f() as i64)
        };
        assert_eq!(q(-5, 2, Round::Floor), (-3, 1));
        assert_eq!(q(5, -2, Round::Floor), (-3, -1));
        assert_eq!(q(5, 2, Round::Ceil), (3, -1));
        assert_eq!(q(5, 2, Round::Nearest), (2, 1));
        assert_eq!(q(7, 2, Round::Nearest), (4, -1));
        assert_eq!(q(-7, -2, Round::Nearest), (4, 1));
        assert_eq!(q(8, 3, Round::Nearest), (3, -1));
        assert_eq!(q(i64::MIN, -1, Round::Trunc).1, 0);
        assert!(matches!(
            idiv(&Fix(i64::MIN), &Fix(-1), Round::Trunc).unwrap().0,
            Big(_)
        ));
    }

    #[test]
    fn tower() {
        assert!(matches!(add2(&Fix(i64::MAX), &Fix(1)), Big(_)));
        assert!(matches!(
            sub2(&big("9223372036854775808"), &Fix(1)),
            Fix(i64::MAX)
        ));
        let half = div2(&Fix(1), &Fix(2)).unwrap();
        assert!(matches!(add2(&half, &half), Fix(1)));
        assert!(matches!(div2(&Fix(4), &Fix(-2)).unwrap(), Fix(-2)));
        let i = cpx(Fix(0), Fix(1));
        assert!(matches!(mul2(&i, &i), Fix(-1)));
        assert!(matches!(expt2(Fix(2), Fix(-2)).unwrap(), Rat(_)));
        assert_eq!(expt2(Fix(2), Fix(100)).unwrap().to_f(), 2f64.powi(100));
        assert!(compare(&half, &Flo(0.4)).unwrap().is_gt());
    }
}
