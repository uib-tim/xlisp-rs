//! FORMAT (C: `xformat` and `xlformat1` in xlfio.c).
//!
//! Directives: ~A ~S ~D ~B ~O ~X ~R ~E ~F ~G ~% ~& ~| ~~ ~T ~* ~P ~?
//! ~newline ~( ~) ~[ ~; ~] ~{ ~} ~^, as in XLISP-PLUS 3.05.

use crate::builtins::{Args, bad, string_arg, too_few};
use num_traits::Signed;

use crate::interp::Interp;
use crate::io::Stream;
use crate::number::Num;
use crate::printer::fmt_g;
use crate::value::{LResult, Obj, Value, error};

/// Undefined prefix parameter (C uses -1).
const NONE: i64 = -1;

/// Output buffered per FORMAT call; flushed before anything needs the column.
struct Out {
    stream: Value,
    buf: Vec<u8>,
    /// C `abort_iteration` for `~:^`: 0 outside `~:{`, -1 when more
    /// sublists follow, 1 on the last one.
    abort: i8,
}

impl Out {
    fn flush(&mut self, it: &mut Interp) {
        if !self.buf.is_empty() {
            it.put(self.stream, &self.buf);
            self.buf.clear();
        }
    }

    fn column(&mut self, it: &mut Interp) -> usize {
        self.flush(it);
        it.column(self.stream)
    }

    fn pad(&mut self, c: u8, n: i64) {
        self.buf.extend(std::iter::repeat_n(c, n.max(0) as usize));
    }
}

/// Arguments of one (sub)format: C `xlargv`/`xlargc`; `base` is where the
/// current full recursion started (C `oldargc`), the limit of `~:*` and `~@*`.
struct FArgs<'a> {
    v: &'a [Value],
    pos: usize,
    base: usize,
}

impl<'a> FArgs<'a> {
    fn new(v: &'a [Value]) -> Self {
        FArgs { v, pos: 0, base: 0 }
    }

    fn next(&mut self) -> LResult {
        let a = *self.v.get(self.pos).ok_or_else(too_few)?;
        self.pos += 1;
        Ok(a)
    }

    fn left(&self) -> usize {
        self.v.len() - self.pos
    }
}

struct Directive {
    pp: [i64; 7],
    npp: usize,
    colon: bool,
    atsign: bool,
    ch: u8,
}

/// `(format stream fmt &rest args)`: NIL returns a string, T is `*STANDARD-OUTPUT*`.
pub fn format(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let dest = a.next()?;
    let to_string = dest.is_nil();
    let stream = if to_string {
        it.make_ustream(b"")
    } else if dest == it.s.t {
        it.std_stream("*STANDARD-OUTPUT*")
    } else {
        match it.heap.get(dest) {
            Some(Obj::Stream(Stream::Closed)) => return crate::value::fail("file not open"),
            Some(Obj::Stream(_)) => dest,
            _ => return bad(dest),
        }
    };
    let fmt = string_arg(it, a.next()?)?;
    let sp = it.stack.len();
    it.stack.push(stream);
    let mut out = Out {
        stream,
        buf: Vec::new(),
        abort: 0,
    };
    let r = run(it, &mut out, &fmt, &mut FArgs::new(a.rest()));
    out.flush(it);
    it.stack.truncate(sp);
    r?;
    if to_string {
        let s = it.ustream_take(stream);
        return Ok(it.make_string(&s));
    }
    Ok(Value::Nil)
}

/// C `decode_pp`: prefix parameters and modifiers; returns the directive and the index after it.
fn decode(fmt: &[u8], mut i: usize, args: &mut FArgs) -> LResult<(Directive, usize)> {
    let at = |i: usize| fmt.get(i).copied().unwrap_or(0);
    let mut d = Directive {
        pp: [NONE; 7],
        npp: 0,
        colon: false,
        atsign: false,
        ch: 0,
    };
    let mut got = false;
    loop {
        match at(i) {
            b'\'' => {
                d.pp[d.npp] = at(i + 1).into();
                i += 2;
            }
            b'v' | b'V' => {
                d.pp[d.npp] = match args.next()? {
                    Value::Fixnum(n) => n,
                    v => return bad(v),
                };
                i += 1;
            }
            b'#' => {
                d.pp[d.npp] = args.left() as i64;
                i += 1;
            }
            c if c == b'-' || c.is_ascii_digit() => {
                let neg = c == b'-';
                i += neg as usize;
                let mut n: i64 = 0;
                while at(i).is_ascii_digit() {
                    n = n.saturating_mul(10).saturating_add((at(i) - b'0').into());
                    i += 1;
                }
                d.pp[d.npp] = if neg { -n } else { n };
            }
            b',' => {}
            _ => break,
        }
        got = true;
        if at(i) != b',' {
            break;
        }
        d.npp += 1;
        i += 1;
        if d.npp >= d.pp.len() {
            let s = String::from_utf8_lossy(fmt).into_owned();
            return crate::value::fail(&format!("too many prefix parameters in format: {s}"));
        }
    }
    d.npp += got as usize;
    loop {
        match at(i) {
            b':' => d.colon = true,
            b'@' => d.atsign = true,
            _ => break,
        }
        i += 1;
    }
    d.ch = at(i).to_ascii_uppercase();
    if d.ch != b'^' && d.pp.iter().any(|&p| p > 255 || (p < 0 && p != NONE)) {
        return crate::value::fail("prefix parameters must be in range 0 through 255");
    }
    Ok((d, i + 1))
}

/// C `skip_past_directive`: index just after the matching `~tch`.
fn skip_past(fmt: &[u8], mut i: usize, tch: u8, want_colon: bool) -> Option<usize> {
    let mut nesting = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != b'~' {
            continue;
        }
        let mut colon = false;
        while i < fmt.len() && (b"0123456789,#vV:@-".contains(&fmt[i]) || fmt[i] == b'\'') {
            if fmt[i] == b'\'' {
                i += 1;
            }
            colon |= fmt[i] == b':';
            i += 1;
        }
        let ch = fmt.get(i).copied()?;
        i += 1;
        if nesting == 0 && (!want_colon || colon) && ch == tch {
            return Some(i);
        }
        match ch {
            b'[' | b'(' | b'{' => nesting += 1,
            b']' | b')' | b'}' => nesting -= 1,
            _ => {}
        }
        if nesting < 0 {
            return None;
        }
    }
    None
}

/// C `xlformat1`: process `fmt` until its end or a closing directive.
fn run(it: &mut Interp, out: &mut Out, fmt: &[u8], args: &mut FArgs) -> LResult<()> {
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != b'~' {
            out.buf.push(c);
            continue;
        }
        let (mut d, next) = decode(fmt, i, args)?;
        i = next;
        let p0 = d.pp[0];
        match d.ch {
            0 => {
                return error(
                    "expecting a format directive",
                    it.make_string(&fmt[i - 1..]),
                );
            }
            b'A' | b'S' => {
                let v = args.next()?;
                opt_print(it, out, v, d.ch == b'S', &d.pp, d.colon, d.atsign)?;
            }
            b'R' if d.npp == 0 => match args.next()? {
                Value::Fixnum(n) => english_or_roman(out, n, d.colon, d.atsign)?,
                v => return error("~R requires a FIXNUM value", v),
            },
            b'D' | b'B' | b'O' | b'X' | b'R' => {
                let v = args.next()?;
                num_print(it, out, v, &mut d)?;
            }
            b'E' | b'F' | b'G' => {
                let v = args.next()?;
                float_print(it, out, v, &mut d)?;
            }
            b'&' => {
                let n = if p0 < 0 { 1 } else { p0 };
                if n > 0 && out.column(it) != 0 {
                    out.buf.push(b'\n');
                }
                out.pad(b'\n', n - 1);
            }
            b'%' => out.pad(b'\n', if p0 < 0 { 1 } else { p0 }),
            b'|' => out.pad(0x0c, if p0 < 0 { 1 } else { p0 }),
            b'~' => out.pad(b'~', p0.max(1)),
            b'*' => {
                let total = args.v.len() - args.base;
                if d.atsign {
                    let n = p0.max(0) as usize;
                    if n > total {
                        return Err(too_few());
                    }
                    args.pos = args.base + n;
                } else if d.colon {
                    let n = if p0 < 0 { 1 } else { p0 as usize };
                    args.pos -= n.min(args.pos - args.base);
                } else {
                    let n = if p0 < 0 { 1 } else { p0 as usize };
                    if n > args.left() {
                        return Err(too_few());
                    }
                    args.pos += n;
                }
            }
            b'T' => {
                let pos = out.column(it) as i64;
                let column = if p0 < 0 { 1 } else { p0 };
                let mut colinc = if d.pp[1] < 0 { 1 } else { d.pp[1] };
                let count = if d.atsign {
                    if colinc == 0 {
                        colinc = 1;
                    }
                    column + (colinc - (pos + column) % colinc) % colinc
                } else if pos >= column {
                    if colinc > 0 {
                        let k = (pos + colinc - 1 - column) / colinc;
                        match column - pos + k * colinc {
                            0 => colinc,
                            n => n,
                        }
                    } else {
                        0
                    }
                } else {
                    column - pos
                };
                out.pad(b' ', count);
            }
            b'\n' => {
                if d.colon {
                    continue;
                }
                if d.atsign {
                    out.buf.push(b'\n');
                }
                while i < fmt.len() && fmt[i] != b'\n' && fmt[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
            b'P' => {
                if d.colon {
                    if args.pos == args.base {
                        return Err(too_few());
                    }
                    args.pos -= 1;
                }
                let singular = matches!(args.next()?, Value::Fixnum(1));
                match (singular, d.atsign) {
                    (true, true) => out.buf.push(b'y'),
                    (true, false) => {}
                    (false, true) => out.buf.extend_from_slice(b"ies"),
                    (false, false) => out.buf.push(b's'),
                }
            }
            b'{' => {
                iterate(it, out, &fmt[i..], args, &d)?;
                i = closing(it, fmt, i, b'}', "incomplete ~{ directive")?;
            }
            b'?' => {
                let sub_fmt = string_arg(it, args.next()?)?;
                if d.atsign {
                    run(it, out, &sub_fmt, args)?;
                } else {
                    let l = args.next()?;
                    if !it.is_list(l) {
                        return bad(l);
                    }
                    let sub = it.list_items(l);
                    run(it, out, &sub_fmt, &mut FArgs::new(&sub))?;
                }
            }
            b'(' => {
                let fcn = match (d.colon, d.atsign) {
                    (true, true) => b'U',
                    (true, false) => b'C',
                    (false, true) => b'S',
                    _ => b'D',
                };
                out.flush(it);
                let tmp = it.make_ustream(b"");
                it.stack.push(tmp);
                let mut sub = Out {
                    stream: tmp,
                    buf: Vec::new(),
                    abort: out.abort,
                };
                let r = run(it, &mut sub, &fmt[i..], args);
                sub.flush(it);
                it.stack.pop();
                r?;
                let mut text = it.ustream_take(tmp);
                crate::builtins::string::convert_case(&mut text, fcn);
                out.buf.extend_from_slice(&text);
                i = closing(it, fmt, i, b')', "incomplete ~( directive")?;
            }
            b'[' => {
                conditional(it, out, fmt, i, args, &d)?;
                i = closing(it, fmt, i, b']', "incomplete ~[ directive")?;
            }
            b'^' if d.npp == 0 && d.colon && out.abort != 0 => {
                if out.abort > 0 {
                    return Ok(());
                }
            }
            b'^' => {
                let stop = match d.npp {
                    0 => args.left() == 0,
                    1 => p0 == 0,
                    2 => p0 == d.pp[1],
                    _ => p0 <= d.pp[1] && d.pp[1] <= d.pp[2],
                };
                if stop {
                    return Ok(());
                }
            }
            b';' | b')' | b']' | b'}' => return Ok(()),
            _ => {
                let s = it.make_string(&fmt[i - 1..]);
                return error("unknown format directive", s);
            }
        }
    }
    Ok(())
}

/// The index after the `~tch` closing the directive whose text starts at `i`.
fn closing(it: &mut Interp, fmt: &[u8], i: usize, tch: u8, msg: &str) -> LResult<usize> {
    match skip_past(fmt, i, tch, false) {
        Some(j) => Ok(j),
        None => {
            let s = it.make_string(fmt);
            error(msg, s)
        }
    }
}

/// C `conditional_print`: `~[`, `~:[` and `~@[`; clauses start at `fmt[i..]`.
fn conditional(
    it: &mut Interp,
    out: &mut Out,
    fmt: &[u8],
    i: usize,
    args: &mut FArgs,
    d: &Directive,
) -> LResult<()> {
    if d.atsign {
        if !args.next()?.is_nil() {
            args.pos -= 1;
            run(it, out, &fmt[i..], args)?;
        }
        return Ok(());
    }
    if d.colon {
        let start = if args.next()?.is_nil() {
            i
        } else {
            match skip_past(fmt, i, b';', false) {
                Some(j) => j,
                None => {
                    let s = it.make_string(&fmt[i..]);
                    return error("missing 'true' clause", s);
                }
            }
        };
        return run(it, out, &fmt[start..], args);
    }
    let mut count = d.pp[0];
    if count < 0 {
        count = match args.next()? {
            Value::Fixnum(n) => n,
            v => return bad(v),
        };
    }
    let mut at = Some(i);
    while count > 0 {
        count -= 1;
        at = at.and_then(|j| skip_past(fmt, j, b';', false));
        if at.is_none() {
            break;
        }
    }
    // Out of range: the `~:;` default clause, if any.
    if let Some(j) = at.or_else(|| skip_past(fmt, i, b';', true)) {
        run(it, out, &fmt[j..], args)?;
    }
    Ok(())
}

const SINGLES: [&str; 10] = [
    "", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
];
const TEENS: [&str; 10] = [
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const ORD: [&str; 10] = [
    "", "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
];
const TENS: [&str; 10] = [
    "", "", "twent", "thirt", "fort", "fift", "sixt", "sevent", "eight", "ninet",
];

/// C `english_print`: 1..=999 in words, then `units` and an optional comma.
fn english(out: &mut Vec<u8>, mut val: u64, units: &str, ordinal: bool, comma: bool) {
    let mut put = |s: &str| out.extend_from_slice(s.as_bytes());
    if val > 99 {
        let digit = (val / 100) as usize;
        let remainder = !val.is_multiple_of(100);
        put(SINGLES[digit]);
        if ordinal && !remainder {
            put(" hundredth");
        } else {
            put(" hundred");
            if remainder {
                put(" and ");
            }
        }
        val %= 100;
    }
    let v = val as usize;
    if v > 0 {
        if v < 10 {
            put(if ordinal { ORD[v] } else { SINGLES[v] });
        } else if v <= 19 {
            put(TEENS[v - 10]);
            if ordinal {
                put("th");
            }
        } else {
            put(TENS[v / 10]);
            if !v.is_multiple_of(10) {
                put("y-");
                put(if ordinal {
                    ORD[v % 10]
                } else {
                    SINGLES[v % 10]
                });
            } else {
                put(if ordinal { "ieth" } else { "y" });
            }
        }
    }
    put(units);
    if comma {
        put(", ");
    }
}

/// C `roman_print` for one decimal digit with its (one, five, ten) letters.
fn roman(out: &mut Vec<u8>, mut val: i64, chars: &[u8; 3], oldstyle: bool) {
    if val == 9 && !oldstyle {
        out.extend_from_slice(&[chars[0], chars[2]]);
        return;
    }
    if val >= 5 {
        out.push(chars[1]);
        val -= 5;
    }
    if val == 4 && !oldstyle {
        out.extend_from_slice(&[chars[0], chars[1]]);
    } else {
        out.extend(std::iter::repeat_n(chars[0], val as usize));
    }
}

/// C `string_print`: `~R` cardinal, `~:R` ordinal, `~@R` and `~:@R` roman numerals.
fn english_or_roman(out: &mut Out, value: i64, colon: bool, atsign: bool) -> LResult<()> {
    let o = &mut out.buf;
    if atsign {
        if colon && !(1..=4999).contains(&value) {
            return crate::value::fail("~@:R format value must be within 1 through 4999");
        }
        if !colon && !(1..=3999).contains(&value) {
            return crate::value::fail("~@R format value must be within 1 through 3999");
        }
        roman(o, (value / 1000) % 10, b"M  ", colon);
        roman(o, (value / 100) % 10, b"CDM", colon);
        roman(o, (value / 10) % 10, b"XLC", colon);
        roman(o, value % 10, b"IVX", colon);
        return Ok(());
    }
    if value == 0 {
        o.extend_from_slice(if colon { b"zeroth" } else { b"zero" });
        return Ok(());
    }
    if value < 0 {
        o.extend_from_slice(b"minus ");
    }
    let mut v = value.unsigned_abs();
    // "thosandth" is the C spelling.
    for (scale, name, nth) in [
        (1_000_000_000_000_000_000, " quintillion", " quintillionth"),
        (1_000_000_000_000_000, " quadrillion", " quadrillionth"),
        (1_000_000_000_000, " trillion", " trillionth"),
        (1_000_000_000, " billion", " billionth"),
        (1_000_000, " million", " millionth"),
        (1_000, " thousand", " thosandth"),
    ] {
        let digit = v / scale;
        v -= digit * scale;
        if digit > 0 {
            english(
                o,
                digit,
                if colon && v == 0 { nth } else { name },
                false,
                v > 0,
            );
        }
    }
    english(o, v, "", colon, false);
    Ok(())
}

/// C `iterative_print`: `body` is the format text after `~{`, ending at its `~}`.
fn iterate(
    it: &mut Interp,
    out: &mut Out,
    body: &[u8],
    args: &mut FArgs,
    d: &Directive,
) -> LResult<()> {
    let mut count = d.pp[0]; // NONE means no limit
    // `~:}` closes: run the body at least once.
    let mut once = skip_past(body, 0, b'}', true).is_some();
    let sub_fmt;
    let mut body = body;
    if body.first() == Some(&b'~') && matches!(body.get(1), Some(b'}')) {
        sub_fmt = string_arg(it, args.next()?)?;
        body = &sub_fmt;
    }
    // Lists taken from a Lisp list stay reachable through `args`.
    let items: Vec<Value> = if d.atsign {
        let rest = args.v[args.pos..].to_vec();
        args.pos = args.v.len();
        rest
    } else {
        let l = args.next()?;
        if !it.is_list(l) {
            return bad(l);
        }
        it.list_items(l)
    };
    out.abort = 0;
    if d.colon {
        // Each element is the argument list of one iteration.
        let n = items.len();
        for (k, &item) in items.iter().enumerate() {
            if count == 0 {
                break;
            }
            once = false;
            let sub = it.list_items(item);
            out.abort = if k + 1 < n { -1 } else { 1 };
            run(it, out, body, &mut FArgs::new(&sub))?;
            count -= 1;
        }
        if once {
            out.abort = 1;
            run(it, out, body, &mut FArgs::new(&[]))?;
        }
    } else {
        let mut fa = FArgs::new(&items);
        while (fa.left() > 0 || once) && count != 0 {
            once = false;
            fa.base = fa.pos; // C: each pass is a full recursion
            run(it, out, body, &mut fa)?;
            count -= 1;
        }
    }
    Ok(())
}

/// C `opt_print`: ~A / ~S with mincol, colinc, minpad, padchar.
fn opt_print(
    it: &mut Interp,
    out: &mut Out,
    v: Value,
    escape: bool,
    pp: &[i64; 7],
    colon: bool,
    atsign: bool,
) -> LResult<()> {
    let colinc = pp[1].max(1);
    let minpad = pp[2].max(0);
    let padchar = if pp[3] < 0 { b' ' } else { pp[3] as u8 };
    let mincol = pp[0].max(0).max(minpad);
    let text = if colon && v.is_nil() {
        b"()".to_vec()
    } else {
        it.print_to_vec(v, escape)?
    };
    let mut size = text.len() as i64;
    let mut pad = |out: &mut Out| {
        out.pad(padchar, minpad);
        size += minpad;
        while size < mincol {
            out.pad(padchar, colinc);
            size += colinc;
        }
    };
    if mincol > 0 && atsign {
        pad(out);
    }
    out.buf.extend_from_slice(&text);
    if mincol > 0 && !atsign {
        pad(out);
    }
    Ok(())
}

/// Insert `sep` every `every` digits (after an optional sign).
fn with_commas(s: &str, sep: u8, every: usize) -> Vec<u8> {
    let (sign, digits) = s.split_at(usize::from(s.starts_with(['-', '+'])));
    let mut r = sign.as_bytes().to_vec();
    let n = digits.len();
    for (k, c) in digits.bytes().enumerate() {
        if k > 0 && (n - k) % every == 0 {
            r.push(sep);
        }
        r.push(c);
    }
    r
}

fn pad_left(out: &mut Out, text: &[u8], mincol: i64, fill: u8) {
    out.pad(fill, mincol - text.len() as i64);
    out.buf.extend_from_slice(text);
}

/// C `num_print` for ~D ~B ~O ~X: mincol, padchar, commachar, comma-interval.
fn num_print(it: &mut Interp, out: &mut Out, v: Value, d: &mut Directive) -> LResult<()> {
    let n = match it.num(v) {
        Some(Num::Fix(n)) => n.into(),
        Some(Num::Big(b)) => b,
        _ => {
            // Not an integer: printed like ~A with mincol only.
            let pp = [d.pp[0], NONE, NONE, NONE, NONE, NONE, NONE];
            return opt_print(it, out, v, false, &pp, false, false);
        }
    };
    let radix = match d.ch {
        b'D' => 10,
        b'B' => 2,
        b'O' => 8,
        b'X' => 16,
        _ => {
            // ~radix,mincol,padchar,commachar,intervalR
            let r = d.pp[0];
            if !(2..=36).contains(&r) {
                return error("bad radix specified", Value::Fixnum(r));
            }
            d.pp.copy_within(1.., 0);
            r as u32
        }
    };
    let fill = if d.pp[1] < 0 { b' ' } else { d.pp[1] as u8 };
    let mut digits = n.magnitude().to_str_radix(radix);
    if !matches!(v, Value::Fixnum(_)) || d.ch == b'R' {
        // C prints bignums (and ~R through a bignum) with cvtbignumstr, in upper case.
        digits.make_ascii_uppercase();
    }
    let sign = if n.is_negative() {
        "-"
    } else if d.atsign {
        "+"
    } else {
        ""
    };
    let s = format!("{sign}{digits}");
    let text = if d.colon {
        let sep = if d.pp[2] < 0 { b',' } else { d.pp[2] as u8 };
        let every = if d.pp[3] <= 0 { 3 } else { d.pp[3] as usize };
        with_commas(&s, sep, every)
    } else {
        s.into_bytes()
    };
    pad_left(out, &text, d.pp[0], fill);
    Ok(())
}

/// C `num_print` for ~E ~F ~G: mincol, digits after the point, padchar.
fn float_print(it: &mut Interp, out: &mut Out, v: Value, d: &mut Directive) -> LResult<()> {
    let x = match it.num(v) {
        Some(Num::Cpx(_)) | None => {
            let pp = [d.pp[0], NONE, NONE, NONE, NONE, NONE, NONE];
            return opt_print(it, out, v, false, &pp, false, false);
        }
        Some(n) => n.to_f(),
    };
    let fill = if d.pp[2] < 0 { b' ' } else { d.pp[2] as u8 };
    let prec = (d.pp[1] >= 0).then_some(d.pp[1] as usize);
    let mut ch = d.ch;
    if ch == b'F' && x.abs() > 1e100 {
        ch = b'E';
    }
    let mut s = match ch {
        b'F' => format!("{:.*}", prec.unwrap_or(6), x),
        b'E' => c_exp(x, prec.unwrap_or(6)),
        _ => fmt_g(x, prec.unwrap_or(6)),
    };
    if d.atsign && x >= 0.0 {
        s.insert(0, '+');
    }
    if !s.contains('.') && !s.contains('e') {
        s.push_str(".0");
    }
    pad_left(out, s.as_bytes(), d.pp[0], fill);
    Ok(())
}

/// C `%.*e`: mantissa and an exponent of at least two digits.
fn c_exp(x: f64, prec: usize) -> String {
    let s = format!("{x:.prec$e}");
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let (sign, digits) = match e.strip_prefix('-') {
        Some(d) => ('-', d),
        None => ('+', e),
    };
    format!("{m}e{sign}{digits:0>2}")
}
