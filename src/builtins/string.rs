//! String and character built-ins (C: xlstr.c, CONCATENATE/SUBSEQ from xlseq.c).
//!
//! ponytail: case tests and conversions are ASCII only; the C Linux/macOS
//! builds used ISO Latin-1 tables (ASCII8 + ANSI8) for codes 192..=255.

use super::{Args, bad, bool_val, char_arg, fixnum_arg, one};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, error, fail};

/// C `xlgastrorsym`: the bytes of a string, or of a symbol's name.
fn str_or_sym(it: &Interp, v: Value) -> LResult<Vec<u8>> {
    match it.heap.get(v) {
        Some(Obj::Str(s)) => Ok(s.clone()),
        _ if it.is_symbol(v) => Ok(it.symbol_name(v).to_vec()),
        _ => bad(v),
    }
}

/// C `getbounds`: `:start`/`:end` style keyword bounds within `len`.
fn bounds(start: Option<Value>, end: Option<Value>, len: usize) -> LResult<(usize, usize)> {
    let idx = |v: Value| -> LResult<usize> {
        match fixnum_arg(v)? {
            n if n < 0 || n as usize > len => error("string index out of bounds", v),
            n => Ok(n as usize),
        }
    };
    let s = start.map_or(Ok(0), idx)?;
    let e = end.filter(|e| !e.is_nil()).map_or(Ok(len), idx)?;
    if s > e {
        return error("starting index error", Value::Fixnum(s as i64));
    }
    Ok((s, e))
}

pub fn string(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    match v {
        Value::Char(c) => Ok(it.make_string(&[c])),
        Value::Fixnum(n) => Ok(it.make_string(&[n as u8])),
        _ if matches!(it.heap.get(v), Some(Obj::Str(_))) => Ok(v),
        _ if it.is_symbol(v) => {
            let name = it.symbol_name(v).to_vec();
            Ok(it.make_string(&name))
        }
        _ => bad(v),
    }
}

pub fn char(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let s = a.next()?;
    let num = a.next()?;
    a.done()?;
    let Some(Obj::Str(bytes)) = it.heap.get(s) else {
        return bad(s);
    };
    match usize::try_from(fixnum_arg(num)?)
        .ok()
        .and_then(|i| bytes.get(i))
    {
        Some(&c) => Ok(Value::Char(c)),
        None => error("index out of range", num),
    }
}

/// Elements of a list, vector or string (as characters).
pub fn seq_items(it: &Interp, v: Value) -> LResult<Vec<Value>> {
    match it.heap.get(v) {
        _ if v.is_nil() => Ok(Vec::new()),
        Some(Obj::Cons(..)) => Ok(it.list_items(v)),
        Some(Obj::Vector(items)) => Ok(items.clone()),
        Some(Obj::Str(s)) => Ok(s.iter().map(|&c| Value::Char(c)).collect()),
        _ => bad(v),
    }
}

/// `(concatenate type &rest sequences)` with type LIST/CONS, STRING or ARRAY/VECTOR.
pub fn concatenate(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let ty = a.next()?;
    let mut items = Vec::new();
    for &s in a.rest() {
        items.extend(seq_items(it, s)?);
    }
    let name = if it.is_symbol(ty) {
        it.symbol_name(ty).to_vec()
    } else {
        Vec::new()
    };
    match &name[..] {
        b"LIST" | b"CONS" => Ok(it.list(&items)),
        b"ARRAY" | b"VECTOR" => Ok(it.make_vector(items)),
        b"STRING" => {
            let bytes = items
                .into_iter()
                .map(char_arg)
                .collect::<LResult<Vec<u8>>>()?;
            Ok(it.make_string(&bytes))
        }
        _ => error("invalid result type", ty),
    }
}

/// C `xsubseq`: `(subseq seq start [end])`.
pub fn subseq(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let src = a.next()?;
    let items = seq_items(it, src)?;
    let len = items.len();
    let sv = a.next()?;
    let start = match fixnum_arg(sv)? {
        n if n < 0 || n as usize > len => return error("sequence index out of bounds", sv),
        n => n as usize,
    };
    let end = match a.opt() {
        None | Some(Value::Nil) => len,
        Some(ev) => match fixnum_arg(ev)? {
            n if n < start as i64 || n as usize > len => {
                return error("sequence index out of bounds", ev);
            }
            n => n as usize,
        },
    };
    a.done()?;
    let part = &items[start..end];
    match it.heap.get(src) {
        Some(Obj::Str(s)) => {
            let bytes = s[start..end].to_vec();
            Ok(it.make_string(&bytes))
        }
        Some(Obj::Vector(_)) => Ok(it.make_vector(part.to_vec())),
        _ => Ok(it.list(part)),
    }
}

// --- string comparison (C `strcompare`) ---

fn str_compare(it: &mut Interp, args: &[Value], op: u8, icase: bool) -> LResult {
    let mut a = Args::new(args);
    let s1 = str_or_sym(it, a.next()?)?;
    let s2 = str_or_sym(it, a.next()?)?;
    let [st1, en1, st2, en2] = a.keys(it, [":START1", ":END1", ":START2", ":END2"])?;
    let (mut i1, e1) = bounds(st1, en1, s1.len())?;
    let (mut i2, e2) = bounds(st2, en2, s2.len())?;
    let fix = |i: usize| Value::Fixnum(i as i64);
    while i1 < e1 && i2 < e2 {
        let (mut c1, mut c2) = (s1[i1], s2[i2]);
        if icase {
            c1 = c1.to_ascii_lowercase();
            c2 = c2.to_ascii_lowercase();
        }
        if c1 != c2 {
            let ok = match op {
                b'<' => c1 < c2,
                b'L' => c1 <= c2,
                b'=' => false,
                b'#' => true,
                b'G' => c1 >= c2,
                _ => c1 > c2,
            };
            return Ok(if ok { fix(i1) } else { Value::Nil });
        }
        i1 += 1;
        i2 += 1;
    }
    let (end1, end2) = (i1 >= e1, i2 >= e2);
    Ok(match op {
        b'<' if end1 && !end2 => fix(i1),
        b'L' if end1 => fix(i1),
        b'=' if end1 && end2 => it.s.t,
        b'#' if !(end1 && end2) => fix(i1),
        b'G' if end2 => fix(i1),
        b'>' if end2 && !end1 => fix(i1),
        _ => Value::Nil,
    })
}

macro_rules! str_cmps {
    ($($name:ident $op:literal $icase:literal)*) => {$(
        pub fn $name(it: &mut Interp, args: &[Value]) -> LResult {
            str_compare(it, args, $op, $icase)
        }
    )*};
}

str_cmps! {
    str_lt b'<' false str_le b'L' false str_eq b'=' false
    str_ne b'#' false str_ge b'G' false str_gt b'>' false
    stri_lt b'<' true stri_le b'L' true stri_eq b'=' true
    stri_ne b'#' true stri_ge b'G' true stri_gt b'>' true
}

// --- case conversion and trimming ---

/// C `changecase` / FORMAT `case_convert_print`: `U`p, `D`own, `C`apitalize
/// every word, or `S` (FORMAT ~@( ): capitalize the first word only.
/// Digits end a word for `C`, as in C.
pub fn convert_case(s: &mut [u8], fcn: u8) {
    let mut lastspace = true;
    for c in s {
        match fcn {
            b'U' => c.make_ascii_uppercase(),
            b'D' => c.make_ascii_lowercase(),
            _ => {
                if lastspace && c.is_ascii_lowercase() {
                    c.make_ascii_uppercase();
                } else if !lastspace && c.is_ascii_uppercase() {
                    c.make_ascii_lowercase();
                }
                if fcn == b'C' {
                    lastspace = !c.is_ascii_alphabetic();
                } else if c.is_ascii_uppercase() {
                    lastspace = false;
                }
            }
        }
    }
}

fn change_case(it: &mut Interp, args: &[Value], fcn: u8, destructive: bool) -> LResult {
    let mut a = Args::new(args);
    let src = a.next()?;
    let mut s = if destructive {
        super::string_arg(it, src)?
    } else {
        str_or_sym(it, src)?
    };
    let [start, end] = a.keys(it, [":START", ":END"])?;
    let (st, en) = bounds(start, end, s.len())?;
    convert_case(&mut s[st..en], fcn);
    if destructive {
        if let Some(Obj::Str(old)) = it.heap.get_mut(src) {
            *old = s;
        }
        Ok(src)
    } else {
        Ok(it.make_string(&s))
    }
}

pub fn string_upcase(it: &mut Interp, args: &[Value]) -> LResult {
    change_case(it, args, b'U', false)
}

pub fn string_downcase(it: &mut Interp, args: &[Value]) -> LResult {
    change_case(it, args, b'D', false)
}

pub fn string_capitalize(it: &mut Interp, args: &[Value]) -> LResult {
    change_case(it, args, b'C', false)
}

pub fn nstring_upcase(it: &mut Interp, args: &[Value]) -> LResult {
    change_case(it, args, b'U', true)
}

pub fn nstring_downcase(it: &mut Interp, args: &[Value]) -> LResult {
    change_case(it, args, b'D', true)
}

pub fn nstring_capitalize(it: &mut Interp, args: &[Value]) -> LResult {
    change_case(it, args, b'C', true)
}

fn trim(it: &mut Interp, args: &[Value], left: bool, right: bool) -> LResult {
    let mut a = Args::new(args);
    let bag = str_or_sym(it, a.next()?)?;
    let s = str_or_sym(it, a.next()?)?;
    a.done()?;
    let mut t = &s[..];
    while left && t.first().is_some_and(|c| bag.contains(c)) {
        t = &t[1..];
    }
    while right && t.last().is_some_and(|c| bag.contains(c)) {
        t = &t[..t.len() - 1];
    }
    let t = t.to_vec();
    Ok(it.make_string(&t))
}

pub fn string_trim(it: &mut Interp, args: &[Value]) -> LResult {
    trim(it, args, true, true)
}

pub fn string_left_trim(it: &mut Interp, args: &[Value]) -> LResult {
    trim(it, args, true, false)
}

pub fn string_right_trim(it: &mut Interp, args: &[Value]) -> LResult {
    trim(it, args, false, true)
}

// --- characters ---

fn char1(args: &[Value]) -> LResult<u8> {
    char_arg(one(args)?)
}

pub fn char_int(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(Value::Fixnum(char1(args)?.into()))
}

/// C CHAR-CODE returns the 7-bit code.
pub fn char_code(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(Value::Fixnum((char1(args)? & 0x7f).into()))
}

pub fn code_char(_: &mut Interp, args: &[Value]) -> LResult {
    let n = fixnum_arg(one(args)?)?;
    Ok(Value::Char(n as u8))
}

pub fn char_upcase(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(Value::Char(char1(args)?.to_ascii_uppercase()))
}

pub fn char_downcase(_: &mut Interp, args: &[Value]) -> LResult {
    Ok(Value::Char(char1(args)?.to_ascii_lowercase()))
}

fn char_pred(it: &Interp, args: &[Value], f: fn(&u8) -> bool) -> LResult {
    Ok(bool_val(it, f(&char1(args)?)))
}

pub fn upper_case_p(it: &mut Interp, args: &[Value]) -> LResult {
    char_pred(it, args, u8::is_ascii_uppercase)
}

pub fn lower_case_p(it: &mut Interp, args: &[Value]) -> LResult {
    char_pred(it, args, u8::is_ascii_lowercase)
}

pub fn both_case_p(it: &mut Interp, args: &[Value]) -> LResult {
    char_pred(it, args, u8::is_ascii_alphabetic)
}

pub fn alpha_char_p(it: &mut Interp, args: &[Value]) -> LResult {
    char_pred(it, args, u8::is_ascii_alphabetic)
}

pub fn alphanumericp(it: &mut Interp, args: &[Value]) -> LResult {
    char_pred(it, args, u8::is_ascii_alphanumeric)
}

fn radix_arg(a: &mut Args) -> LResult<u32> {
    match a.opt() {
        None => Ok(10),
        Some(v) => match fixnum_arg(v)? {
            r @ 1..=36 => Ok(r as u32),
            _ => fail("radix out of range"),
        },
    }
}

pub fn digit_char_p(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let c = char_arg(a.next()?)?;
    let radix = radix_arg(&mut a)?;
    a.done()?;
    Ok(match (c as char).to_digit(36) {
        Some(d) if d < radix => Value::Fixnum(d.into()),
        _ => Value::Nil,
    })
}

pub fn digit_char(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let n = fixnum_arg(a.next()?)?;
    let radix = radix_arg(&mut a)?;
    a.done()?;
    Ok(match n {
        0..=9 if n < radix as i64 => Value::Char(b'0' + n as u8),
        10..=35 if n < radix as i64 => Value::Char(b'A' + n as u8 - 10),
        _ => Value::Nil,
    })
}

/// C `chrcompare`: each adjacent pair must satisfy the test.
fn chr_compare(it: &Interp, args: &[Value], op: u8, icase: bool) -> LResult {
    if args.is_empty() {
        return Err(super::too_few());
    }
    let mut prev = char_arg(args[0])?;
    let lower = |c: u8| if icase { c.to_ascii_lowercase() } else { c };
    prev = lower(prev);
    for &a in &args[1..] {
        let c = lower(char_arg(a)?);
        let ok = match op {
            b'<' => prev < c,
            b'L' => prev <= c,
            b'=' => prev == c,
            b'#' => prev != c,
            b'G' => prev >= c,
            _ => prev > c,
        };
        if !ok {
            return Ok(Value::Nil);
        }
        prev = c;
    }
    Ok(it.s.t)
}

macro_rules! chr_cmps {
    ($($name:ident $op:literal $icase:literal)*) => {$(
        pub fn $name(it: &mut Interp, args: &[Value]) -> LResult {
            chr_compare(it, args, $op, $icase)
        }
    )*};
}

chr_cmps! {
    char_lt b'<' false char_le b'L' false char_eq b'=' false
    char_ne b'#' false char_ge b'G' false char_gt b'>' false
    chari_lt b'<' true chari_le b'L' true chari_eq b'=' true
    chari_ne b'#' true chari_ge b'G' true chari_gt b'>' true
}
