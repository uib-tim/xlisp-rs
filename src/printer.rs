//! The printer (C: xlprin.c).

use crate::builtins::{Kind, TABLE};
use crate::interp::Interp;
use crate::io::Stream;
use crate::reader::{is_lower, is_upper};
use crate::symbol::Found;
use crate::value::{LResult, Obj, Value, address};

/// Readtable case modes (C `RUP`, `RDWN`, `RPRE`, `RINV`).
#[derive(Clone, Copy, PartialEq)]
enum Case {
    Up,
    Down,
    Preserve,
    Invert,
}

/// `*PRINT-LEVEL*` / `*PRINT-LENGTH*`: a fixnum in 0..=32767, otherwise "unlimited".
fn clamp(v: Value) -> i64 {
    match v {
        Value::Fixnum(n @ 0..=32767) => n,
        _ => 32767,
    }
}

impl Interp {
    /// C `xlprint`: `escape` true is PRIN1 style, false is PRINC style.
    pub fn print(&self, v: Value, escape: bool, out: &mut Vec<u8>) {
        let mut level = clamp(self.value(self.s.print_level));
        let length = clamp(self.value(self.s.print_length));
        self.print_l(v, escape, out, &mut level, length);
    }

    /// Print to a new byte vector. Objects with their own `:PRIN1` method
    /// (C `putobj`) are sent the message with an unnamed stream, whose
    /// contents are inserted where the object goes.
    pub fn print_to_vec(&mut self, v: Value, escape: bool) -> LResult<Vec<u8>> {
        let mut out = Vec::new();
        self.print(v, escape, &mut out);
        let pending = self.print_pending.take();
        if pending.is_empty() {
            return Ok(out);
        }
        let base = self.stack.len();
        self.stack.push(v);
        let mut shift = 0;
        let mut r = Ok(());
        for (pos, obj, level) in pending {
            let s = self.make_ustream(b"");
            self.stack.push(s);
            let res = if self.is_object(obj) {
                let cls = self.class_of(obj);
                self.send_msg(obj, cls, self.s.k_prin1, &[s])
            } else {
                // C `xlprstruct`: (print-function struct stream level).
                let ty = self.elems_of(obj)[0];
                let name = self.get_prop(ty, self.s.prntfunc);
                self.get_fun(name)
                    .and_then(|f| self.apply(f, &[obj, s, Value::Fixnum(level)]))
            };
            if let Err(e) = res {
                r = Err(e);
                break;
            }
            let bytes = self.ustream_take(s);
            let n = bytes.len();
            out.splice(pos + shift..pos + shift, bytes);
            shift += n;
        }
        self.stack.truncate(base);
        r.map(|_| out)
    }

    fn print_l(&self, v: Value, esc: bool, out: &mut Vec<u8>, level: &mut i64, length: i64) {
        let obj = match v {
            Value::Nil => return self.put_pack_sym(v, esc, out),
            Value::Unbound => return out.extend_from_slice(b"#<Unbound>"),
            Value::Fixnum(n) => return self.put_int(&n.into(), out),
            Value::Flonum(f) => return out.extend_from_slice(fmt_flonum(f).as_bytes()),
            Value::Char(c) => return put_char(c, esc, out),
            Value::Obj(_) => self.heap.get(v).unwrap(),
        };
        match obj {
            Obj::Cons(..) => {
                if *level == 0 {
                    return out.push(b'#');
                }
                *level -= 1;
                out.push(b'(');
                let (mut node, mut left) = (v, length);
                loop {
                    if left == 0 {
                        out.extend_from_slice(b"... ");
                        break;
                    }
                    left -= 1;
                    self.print_l(self.car(node), esc, out, level, length);
                    let next = self.cdr(node);
                    if next.is_nil() {
                        break;
                    }
                    if !self.is_cons(next) {
                        out.extend_from_slice(b" . ");
                        self.print_l(next, esc, out, level, length);
                        break;
                    }
                    out.push(b' ');
                    node = next;
                }
                out.push(b')');
                *level += 1;
            }
            Obj::Vector(items) => {
                if *level == 0 {
                    return out.push(b'#');
                }
                *level -= 1;
                out.extend_from_slice(b"#(");
                let mut left = length;
                for (i, &item) in items.iter().enumerate() {
                    if left == 0 {
                        out.extend_from_slice(b"... ");
                        break;
                    }
                    left -= 1;
                    self.print_l(item, esc, out, level, length);
                    if i + 1 < items.len() {
                        out.push(b' ');
                    }
                }
                out.push(b')');
                *level += 1;
            }
            Obj::Symbol(_) => self.put_pack_sym(v, esc, out),
            Obj::Str(s) if esc => put_qstring(s, out),
            Obj::Str(s) => out.extend_from_slice(s),
            Obj::Package(p) => match p.names.first() {
                Some(name) => {
                    out.extend_from_slice(b"#<Package ");
                    out.extend_from_slice(name);
                    out.push(b'>');
                }
                None => {
                    out.extend_from_slice(format!("#<Package ???: #{:x}>", address(v)).as_bytes())
                }
            },
            // C `putsubr`: the built-in read macros have no name.
            Obj::Subr(id) => {
                let b = &TABLE[*id as usize];
                let tag = match b.kind {
                    Kind::Subr(_) => "Subr",
                    Kind::FSubr(_) => "FSubr",
                };
                let s = match b.name {
                    Some(name) => format!("#<{tag}-{name}: #{:x}>", address(v)),
                    None => format!("#<{tag}: #{:x}>", address(v)),
                };
                out.extend_from_slice(s.as_bytes());
            }
            // C `putclosure`: the name is printed raw.
            Obj::Closure(c) => {
                out.extend_from_slice(b"#<Closure");
                if !c.name.is_nil() {
                    out.push(b'-');
                    out.extend_from_slice(self.symbol_name(c.name));
                }
                out.extend_from_slice(format!(": #{:x}>", address(v)).as_bytes());
            }
            Obj::Stream(st) => {
                let tag = match st {
                    Stream::Closed => return out.extend_from_slice(b"#<Closed-Stream>"),
                    Stream::Console => "Terminal-Stream",
                    Stream::Stdin => "Stdin-Stream",
                    Stream::Stdout { .. } => "Stdout-Stream",
                    Stream::File(_) => "Input-Stream",
                    Stream::Unnamed(_) => "Unnamed-Stream",
                    Stream::Pipe(p) => {
                        let dir = if p.input.is_some() { "Input" } else { "Output" };
                        let s = format!("#<Character-{dir}-Stream 3:\"{}\">", p.name);
                        return out.extend_from_slice(s.as_bytes());
                    }
                    // C FILETABLE format; ponytail: slot number is always 3 (C: filetab index + 1).
                    Stream::Disk(d) => {
                        let dir = match (d.read, d.write) {
                            (true, false) => "Input-Stream",
                            (false, true) => "Output-Stream",
                            _ => "IO-Stream",
                        };
                        let kind = match (d.bsiz, d.unsigned) {
                            (0, _) => "Character".to_string(),
                            (n, u) => {
                                format!("{}-Byte-{}", if u { "Unsigned" } else { "Signed" }, n * 8)
                            }
                        };
                        let s = format!("#<{kind}-{dir} 3:\"{}\">", d.name);
                        return out.extend_from_slice(s.as_bytes());
                    }
                };
                out.extend_from_slice(format!("#<{tag}: #{:x}>", address(v)).as_bytes());
            }
            Obj::Bignum(b) => self.put_int(b, out),
            Obj::Ratio(r) => {
                self.put_int(r.numer(), out);
                out.push(b'/');
                self.put_int(r.denom(), out);
            }
            Obj::Complex(r, i) => {
                out.extend_from_slice(b"#C(");
                self.print_l(*r, esc, out, level, length);
                out.push(b' ');
                self.print_l(*i, esc, out, level, length);
                out.push(b')');
            }
            Obj::Struct(items) if items[0] == self.s.hash_table => {
                out.extend_from_slice(format!("#<Hash-table: #{:x}>", address(v)).as_bytes());
            }
            Obj::Struct(items) if !self.get_prop(items[0], self.s.prntfunc).is_nil() => {
                self.print_pending.borrow_mut().push((out.len(), v, *level));
            }
            // C `xlprstruct`: #S(type slot value ...); parts print with a fresh level.
            Obj::Struct(items) => {
                out.extend_from_slice(b"#S(");
                self.print(items[0], esc, out);
                let mut slots = self.get_prop(items[0], self.s.sslots);
                for &item in &items[1..] {
                    if !self.is_cons(slots) {
                        break;
                    }
                    let desc = self.car(slots);
                    if self.is_cons(desc) {
                        out.push(b' ');
                        self.print(self.car(desc), esc, out);
                        out.push(b' ');
                        self.print(item, esc, out);
                    }
                    slots = self.cdr(slots);
                }
                out.push(b')');
            }
            Obj::Object(_) if self.default_prin1(v) => self.put_object(v, out),
            Obj::Object(_) => self.print_pending.borrow_mut().push((out.len(), v, *level)),
            Obj::Free => out.extend_from_slice(format!("#<Free: #{:x}>", address(v)).as_bytes()),
        }
    }

    fn readtable_case(&self, v: Value) -> Case {
        let s = &self.s;
        if v.eq(s.k_invert) {
            Case::Invert
        } else if v.eq(s.k_downcase) {
            Case::Down
        } else if v.eq(s.k_preserve) {
            Case::Preserve
        } else {
            Case::Up
        }
    }

    /// C `putpacksym`: add a package prefix when the symbol isn't accessible.
    fn put_pack_sym(&self, sym: Value, esc: bool, out: &mut Vec<u8>) {
        let name = self.symbol_name(sym);
        let mut rcase = self.readtable_case(self.value(self.s.readtable_case));
        let Some(pack) = self.current_package() else {
            return self.put_symbol(name, esc, rcase, out);
        };
        if self.is_keyword(sym) {
            out.push(b':');
            return self.put_symbol(name, esc, rcase, out);
        }
        let home = self.symbol_package(sym);
        if !home.is_nil()
            && self
                .find_symbol(name, pack)
                .symbol()
                .is_some_and(|s| s.eq(sym))
        {
            return self.put_symbol(name, esc, rcase, out);
        }
        if self.package(home).is_some() {
            let pname = self.package_name(home);
            if rcase == Case::Invert {
                let both = pname.iter().chain(name);
                let mixed =
                    both.clone().any(|&c| is_upper(c)) && both.into_iter().any(|&c| is_lower(c));
                if mixed {
                    rcase = Case::Preserve;
                }
            }
            self.put_symbol(pname, esc, rcase, out);
            match self.find_symbol(name, home) {
                Found::External(_) => out.push(b':'),
                _ => out.extend_from_slice(b"::"),
            }
        } else if esc {
            out.extend_from_slice(b"#:");
        }
        self.put_symbol(name, esc, rcase, out);
    }

    /// C `putsymbol`: escapes and `*PRINT-CASE*` handling.
    fn put_symbol(&self, name: &[u8], esc: bool, mut rcase: Case, out: &mut Vec<u8>) {
        if esc {
            let needs_bars = name.iter().any(|&c| {
                (rcase == Case::Up && is_lower(c))
                    || (rcase == Case::Down && is_upper(c))
                    || !self.is_constituent(c)
            });
            if needs_bars {
                out.push(b'|');
                for &c in name {
                    if c == b'\\' || c == b'|' {
                        out.push(b'\\');
                    }
                    out.push(c);
                }
                return out.push(b'|');
            }
            if name.first() == Some(&b'#') || self.looks_like_number(name) {
                out.push(b'\\');
            }
        }
        let pcase = self.value(self.s.print_case);
        let downcase = pcase.eq(self.s.k_downcase);
        let capitalize = matches!(rcase, Case::Up | Case::Down) && pcase.eq(self.s.k_capitalize);
        if rcase == Case::Invert
            && name.iter().any(|&c| is_upper(c))
            && name.iter().any(|&c| is_lower(c))
        {
            rcase = Case::Preserve;
        }
        let low = rcase == Case::Invert || (rcase == Case::Up && (downcase || capitalize));
        let up = rcase == Case::Invert || (rcase == Case::Down && !downcase);
        let mut word_start = true;
        for &c in name {
            if esc && matches!(c, b'\\' | b'|' | b':') {
                out.push(b'\\');
            }
            out.push(if capitalize {
                let r = if word_start {
                    if is_lower(c) && up {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                } else if is_upper(c) && low {
                    c.to_ascii_lowercase()
                } else {
                    c
                };
                word_start = !is_lower(c) && !is_upper(c);
                r
            } else if is_upper(c) && low {
                c.to_ascii_lowercase()
            } else if is_lower(c) && up {
                c.to_ascii_uppercase()
            } else {
                c
            });
        }
    }
}

/// C `putqstring`.
fn put_qstring(s: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &c in s {
        if (c < 0o40 && c != b'\n') || c == b'\\' || c == b'"' || (c & 0o177) == 0o177 {
            out.push(b'\\');
            match c {
                b'\t' => out.push(b't'),
                0x0c => out.push(b'f'),
                b'\r' => out.push(b'r'),
                b'\\' | b'"' => out.push(c),
                _ => out.extend_from_slice(format!("{c:03o}").as_bytes()),
            }
        } else {
            out.push(c);
        }
    }
    out.push(b'"');
}

/// C `putchcode`.
fn put_char(c: u8, esc: bool, out: &mut Vec<u8>) {
    if !esc {
        return out.push(c);
    }
    out.extend_from_slice(b"#\\");
    match c {
        b'\n' => out.extend_from_slice(b"Newline"),
        b' ' => out.extend_from_slice(b"Space"),
        127 => out.extend_from_slice(b"Rubout"),
        // C also prints the raw byte after this (missing `break`); fixed here.
        255 => out.extend_from_slice(b"M-Rubout"),
        0..32 => {
            out.extend_from_slice(b"C-");
            out.push(c + b'@');
        }
        _ => out.push(c),
    }
}

impl Interp {
    /// C `putfixnum`/`putbignum`: in `*PRINT-BASE*` (2..36, else 10), with
    /// upper case digits.
    fn put_int(&self, n: &num_bigint::BigInt, out: &mut Vec<u8>) {
        let radix = match self.value(self.s.print_base) {
            Value::Fixnum(r @ 2..=36) => r as u32,
            _ => 10,
        };
        out.extend_from_slice(n.to_str_radix(radix).to_ascii_uppercase().as_bytes());
    }
}

/// C `putflonum`: `%g`, plus ".0" when the result would read back as an integer.
pub fn fmt_flonum(f: f64) -> String {
    if f.is_infinite() {
        return if f < 0.0 { "-INF" } else { "+INF" }.into();
    }
    if f.is_nan() {
        return "NaN".into();
    }
    let mut s = fmt_g(f, 6);
    if !s.contains(['.', 'e', 'E']) {
        s.push_str(".0");
    }
    s
}

/// C `printf("%.*g")`: `prec` significant digits, trailing zeros removed.
pub fn fmt_g(f: f64, prec: usize) -> String {
    let p = prec.max(1) as i32;
    if f == 0.0 {
        return if f.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let sci = format!("{:.*e}", (p - 1) as usize, f);
    let (mant, exp) = sci.split_once('e').unwrap();
    let x: i32 = exp.parse().unwrap();
    if !(-4..p).contains(&x) {
        let sign = if x < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip_zeros(mant), x.abs())
    } else {
        strip_zeros(&format!("{:.*}", (p - 1 - x) as usize, f)).to_string()
    }
}

fn strip_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

// --- PPRINT (C xlpp.c) ---

/// State of C `xpp`: remaining print level and length, output column
/// (`pplevel`), indentation (`ppmargin`).
struct Pp {
    level: i64,
    length: i64,
    col: usize,
    margin: usize,
    out: Vec<u8>,
}

impl Interp {
    /// C `xlprintl`: print with the remaining level of the pretty printer.
    fn pp_print(&mut self, p: &mut Pp, v: Value) -> LResult<()> {
        let pl = self.s.print_level;
        let old = self.value(pl);
        if p.level < 32767 {
            self.set_value(pl, Value::Fixnum(p.level));
        }
        let r = self.print_to_vec(v, true);
        self.set_value(pl, old);
        let b = r?;
        p.col += b.len();
        p.out.extend(b);
        Ok(())
    }

    fn pp_putc(p: &mut Pp, c: u8) {
        p.out.push(c);
        p.col += 1;
    }

    fn pp_terpri(p: &mut Pp) {
        p.out.push(b'\n');
        p.out.extend(std::iter::repeat_n(b' ', p.margin));
        p.col = p.margin;
    }

    /// C `pp` and `pplist`: a list that doesn't fit in 40 columns goes one element per line.
    fn pp(&mut self, p: &mut Pp, mut v: Value) -> LResult<()> {
        if !self.is_cons(v) || self.print_to_vec(v, true)?.len() < 40 {
            return self.pp_print(p, v);
        }
        if p.level == 0 {
            Self::pp_putc(p, b'#');
            return Ok(());
        }
        p.level -= 1;
        let (n, mut llength) = (p.margin, p.length);
        Self::pp_putc(p, b'(');
        if !self.is_cons(self.car(v)) {
            self.pp_print(p, self.car(v))?;
            Self::pp_putc(p, b' ');
            v = self.cdr(v);
        }
        p.margin = p.col;
        while self.is_cons(v) {
            if llength == 0 {
                p.out.extend_from_slice(b"... )");
                p.col += 5;
                p.margin = n;
                p.level += 1;
                return Ok(());
            }
            llength -= 1;
            self.pp(p, self.car(v))?;
            v = self.cdr(v);
            if self.is_cons(v) {
                Self::pp_terpri(p);
            }
        }
        if !v.is_nil() {
            p.out.extend_from_slice(b" . ");
            p.col += 3;
            self.pp_print(p, v)?;
        }
        Self::pp_putc(p, b')');
        p.margin = n;
        p.level += 1;
        Ok(())
    }
}

/// C `xpp`: `(pprint expr [stream])`, returning no values.
pub fn pprint(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = crate::builtins::Args::new(args);
    let v = a.next()?;
    let s = crate::io::out_arg(it, &mut a)?;
    let lim = |v: Value| match v {
        Value::Fixnum(n) if (0..=32767).contains(&n) => n,
        _ => 32767,
    };
    let mut p = Pp {
        level: lim(it.value(it.s.print_level)),
        length: lim(it.value(it.s.print_length)),
        col: 0,
        margin: 0,
        out: Vec::new(),
    };
    it.pp(&mut p, v)?;
    p.out.push(b'\n');
    it.put(s, &p.out);
    Ok(it.set_values(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flonums_like_c() {
        for (f, s) in [
            (1.0, "1.0"),
            (1.5, "1.5"),
            (100.0, "100.0"),
            (0.1, "0.1"),
            (123456.0, "123456.0"),
            (1234567.0, "1.23457e+06"),
            (1e10, "1e+10"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-2.5, "-2.5"),
            (1.0 / 3.0, "0.333333"),
            (0.0, "0.0"),
            (f64::INFINITY, "+INF"),
        ] {
            assert_eq!(fmt_flonum(f), s, "{f}");
        }
    }
}
