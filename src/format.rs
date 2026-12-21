//! FORMAT (C: `xformat` and `xlformat1` in xlfio.c).
//!
//! ponytail: directives ~A ~S ~D ~B ~O ~X ~E ~F ~G ~% ~& ~| ~~ ~T ~* ~P
//! ~newline ~{ ~} ~^ are done; ~( ~[ ~? ~R come with formattest (milestone 4).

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

/// Arguments of one (sub)format: C `xlargv`/`xlargc` plus `oldargc` for `~:*`.
struct FArgs<'a> {
    v: &'a [Value],
    pos: usize,
}

impl FArgs<'_> {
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
    };
    let r = run(
        it,
        &mut out,
        &fmt,
        &mut FArgs {
            v: a.rest(),
            pos: 0,
        },
    );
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
            b'D' | b'B' | b'O' | b'X' => {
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
                let total = args.v.len();
                if d.atsign {
                    let n = p0.max(0) as usize;
                    if n > total {
                        return Err(too_few());
                    }
                    args.pos = n;
                } else if d.colon {
                    let n = if p0 < 0 { 1 } else { p0 as usize };
                    args.pos -= n.min(args.pos);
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
                    if args.pos == 0 {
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
                i = match skip_past(fmt, i, b'}', false) {
                    Some(j) => j,
                    None => {
                        let s = it.make_string(fmt);
                        return error("incomplete ~{ directive", s);
                    }
                };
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
    if d.colon {
        // Each element is the argument list of one iteration.
        for item in items {
            if count == 0 {
                break;
            }
            once = false;
            let sub = it.list_items(item);
            run(it, out, body, &mut FArgs { v: &sub, pos: 0 })?;
            count -= 1;
        }
        if once {
            run(it, out, body, &mut FArgs { v: &[], pos: 0 })?;
        }
    } else {
        let mut fa = FArgs { v: &items, pos: 0 };
        while (fa.left() > 0 || once) && count != 0 {
            once = false;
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
    let fill = if d.pp[1] < 0 { b' ' } else { d.pp[1] as u8 };
    let radix = match d.ch {
        b'D' => 10,
        b'B' => 2,
        b'O' => 8,
        _ => 16,
    };
    let mut digits = n.magnitude().to_str_radix(radix);
    if !matches!(v, Value::Fixnum(_)) {
        // C prints bignum digits with cvtbignumstr, in upper case.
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
