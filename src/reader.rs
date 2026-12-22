//! The reader (C: xlread.c).
//!
//! The readtable is a Lisp vector of 256 entries in `*READTABLE*`, as in C:
//! `:WHITE-SPACE`, `:CONSTITUENT`, `:SESCAPE`, `:MESCAPE`, or
//! `(:TMACRO . fn)` / `(:NMACRO . fn)`. The built-in read macros are subrs
//! that the reader dispatches natively.

use num_bigint::BigInt;

use crate::interp::Interp;
use crate::io::Stream;
use crate::number::{Num, cpx, div2, int};
use crate::symbol::Found;
use crate::value::{LResult, Obj, Value, error, fail};

/// C `STRMAX`: maximum token length (MAXPATHLEN in the Unix builds; 1024 on macOS).
const STRMAX: usize = 1024;

// Subr ids of the built-in read macros (C `FT_RM*`).
pub const RM_HASH: u16 = 0;
const RM_QUOTE: u16 = 1;
const RM_DQUOTE: u16 = 2;
const RM_BQUOTE: u16 = 3;
const RM_COMMA: u16 = 4;
const RM_LPAR: u16 = 5;
const RM_RPAR: u16 = 6;
pub const RM_SEMI: u16 = 7;

// Characters are ISO Latin-1 (C ASCII8 + ANSI8, `ascii8tbl`): A-Z and
// 0xC0-0xDE are upper case, a-z and 0xE0-0xFE lower case, except
// 0xD7/0xF7 (multiply/divide); 0xDF and 0xFF have no other case.
pub fn is_upper(c: u8) -> bool {
    c.is_ascii_uppercase() || ((0xC0..=0xDE).contains(&c) && c != 0xD7)
}
pub fn is_lower(c: u8) -> bool {
    c.is_ascii_lowercase() || ((0xE0..=0xFE).contains(&c) && c != 0xF7)
}
pub fn to_upper(c: u8) -> u8 {
    if is_lower(c) { c - 0x20 } else { c }
}
pub fn to_lower(c: u8) -> u8 {
    if is_upper(c) { c + 0x20 } else { c }
}

/// Readtable entry (C `tentry`).
enum Syntax {
    Illegal,
    White,
    Const,
    SEscape,
    MEscape,
    /// Terminating or non-terminating macro, with its function.
    Macro {
        nonterm: bool,
        func: Value,
    },
}

enum Read {
    Eof,
    Nothing,
    Val(Value),
}

/// What a token scans as (C `isanumber`).
enum NumScan {
    No,
    Int(u32),
    Ratio,
    Float,
}

fn digit_ok(c: u8, radix: u32) -> bool {
    (c as char).to_digit(36).is_some_and(|d| d < radix)
}

/// C `storech`: tokens are silently truncated at STRMAX.
fn store(buf: &mut Vec<u8>, c: u8) {
    if buf.len() < STRMAX {
        buf.push(c);
    }
}

fn eof<T>() -> LResult<T> {
    fail("EOF reached before expression end")
}

impl Interp {
    /// C `xlrinit`.
    pub(crate) fn init_readtable(&mut self) {
        let s = &self.s;
        let mut table = vec![Value::Nil; 256];
        for &c in b"\t \x0c\r\n" {
            table[c as usize] = s.k_wspace;
        }
        for &c in
            b"!$%&*+-./0123456789:<=>?@[]^_{}~ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
        {
            table[c as usize] = s.k_const;
        }
        for entry in &mut table[128..255] {
            *entry = s.k_const;
        }
        table[b'\\' as usize] = s.k_sescape;
        table[b'|' as usize] = s.k_mescape;
        let (nm, tm) = (s.k_nmacro, s.k_tmacro);
        for (c, kind, id) in [
            (b'#', nm, RM_HASH),
            (b'\'', tm, RM_QUOTE),
            (b'"', tm, RM_DQUOTE),
            (b'`', tm, RM_BQUOTE),
            (b',', tm, RM_COMMA),
            (b'(', tm, RM_LPAR),
            (b')', tm, RM_RPAR),
            (b';', tm, RM_SEMI),
        ] {
            let subr = self.heap.alloc(Obj::Subr(id));
            table[c as usize] = self.cons(kind, subr);
        }
        let rt = self.make_vector(table);
        self.set_value(self.s.readtable, rt);
    }

    fn tentry(&self, ch: Option<u8>) -> Syntax {
        let Some(ch) = ch else {
            return Syntax::Illegal;
        };
        let e = match self.vector_items(self.value(self.s.readtable)) {
            Some(items) if (ch as usize) < items.len() => items[ch as usize],
            _ => return Syntax::Illegal,
        };
        let s = &self.s;
        if e.eq(s.k_wspace) {
            Syntax::White
        } else if e.eq(s.k_const) {
            Syntax::Const
        } else if e.eq(s.k_sescape) {
            Syntax::SEscape
        } else if e.eq(s.k_mescape) {
            Syntax::MEscape
        } else if self.is_cons(e) {
            Syntax::Macro {
                nonterm: self.car(e).eq(s.k_nmacro),
                func: self.cdr(e),
            }
        } else {
            Syntax::Illegal
        }
    }

    /// True if `ch` can appear unescaped in a symbol (constituent or non-terminating macro).
    pub(crate) fn is_constituent(&self, ch: u8) -> bool {
        matches!(
            self.tentry(Some(ch)),
            Syntax::Const | Syntax::Macro { nonterm: true, .. }
        )
    }

    fn suppressed(&self) -> bool {
        !self.value(self.s.read_suppress).is_nil()
    }

    /// C `xlread`: read one expression; `None` at end of input.
    /// The stream is kept rooted while user read macros run.
    pub fn read(&mut self, inp: Value) -> LResult<Option<Value>> {
        let sp = self.stack.len();
        self.stack.push(inp);
        let r = loop {
            match self.read_one(inp) {
                Ok(Read::Eof) => break Ok(None),
                Ok(Read::Nothing) => {}
                Ok(Read::Val(v)) => break Ok(Some(v)),
                Err(e) => break Err(e),
            }
        };
        self.stack.truncate(sp);
        r
    }

    /// Read an expression that must be there (EOF is an error).
    fn read_required(&mut self, inp: Value) -> LResult {
        self.read(inp)?.map_or_else(eof, Ok)
    }

    /// C `readone`.
    fn read_one(&mut self, inp: Value) -> LResult<Read> {
        let Some(ch) = self.getc(inp) else {
            return Ok(Read::Eof);
        };
        match self.tentry(Some(ch)) {
            Syntax::White => Ok(Read::Nothing),
            Syntax::Const | Syntax::SEscape | Syntax::MEscape => {
                self.ungetc(inp, Some(ch));
                Ok(Read::Val(self.psymbol(inp)?))
            }
            Syntax::Macro { func, .. } => Ok(match self.call_macro(inp, ch, func)? {
                Some(v) => Read::Val(v),
                None => Read::Nothing,
            }),
            Syntax::Illegal => error("illegal character", Value::Char(ch)),
        }
    }

    /// C `callmacro`. Returns `None` when the macro read nothing (comments).
    fn call_macro(&mut self, inp: Value, ch: u8, func: Value) -> LResult<Option<Value>> {
        let id = match self.heap.get(func) {
            Some(Obj::Subr(id)) if *id <= RM_SEMI => *id,
            _ => {
                // User read macro: (fn stream char) returns a list of the value, or NIL.
                let v = self.apply(func, &[inp, Value::Char(ch)])?;
                return Ok(self.is_cons(v).then(|| self.car(v)));
            }
        };
        self.builtin_macro(inp, id)
    }

    /// The built-in read macros, also callable as functions (see builtins).
    pub(crate) fn builtin_macro(&mut self, inp: Value, id: u16) -> LResult<Option<Value>> {
        Ok(match id {
            RM_HASH => self.rm_hash(inp)?,
            RM_QUOTE => Some(self.pquote(inp, self.s.quote)?),
            RM_DQUOTE => Some(self.rm_dquote(inp)?),
            RM_BQUOTE => Some(self.pquote(inp, self.s.backquote)?),
            RM_COMMA => {
                let sym = match self.getc(inp) {
                    Some(b'@') => self.s.comma_at,
                    c => {
                        self.ungetc(inp, c);
                        self.s.comma
                    }
                };
                Some(self.pquote(inp, sym)?)
            }
            RM_LPAR => Some(self.plist(inp)?),
            RM_RPAR => return fail("misplaced close paren"),
            RM_SEMI => {
                while !matches!(self.getc(inp), None | Some(b'\n')) {}
                None
            }
            _ => unreachable!("unknown read macro {id}"),
        })
    }

    /// C `rmhash`: the `#` dispatch macro.
    fn rm_hash(&mut self, inp: Value) -> LResult<Option<Value>> {
        let Some(ch) = self.getc(inp) else {
            return eof();
        };
        Ok(Some(match ch {
            b'\'' => self.pquote(inp, self.s.function)?,
            b'(' => {
                self.ungetc(inp, Some(ch));
                let items = self.read_list(inp)?;
                self.make_vector(items)
            }
            b'b' | b'B' => self.pnumber(inp, 2)?,
            b'o' | b'O' => self.pnumber(inp, 8)?,
            b'd' | b'D' => self.pnumber(inp, 10)?,
            b'x' | b'X' => self.pnumber(inp, 16)?,
            b'\\' => self.pchar(inp)?,
            b':' => {
                let (name, _, _) = self.pname(inp)?;
                self.make_symbol(&name)
            }
            b'|' => {
                // Nested #| ... |# comment.
                let (mut depth, mut last) = (1, None);
                while depth > 0 {
                    let Some(c) = self.getc(inp) else { break };
                    let mut cur = Some(c);
                    if last == Some(b'|') && c == b'#' {
                        depth -= 1;
                        cur = None;
                    } else if last == Some(b'#') && c == b'|' {
                        depth += 1;
                        cur = None;
                    }
                    last = cur;
                }
                return Ok(None);
            }
            b'+' | b'-' => {
                let feature = self.read_required(inp)?;
                if self.check_features(feature, ch == b'+')? {
                    self.read_required(inp)?
                } else {
                    self.read_suppressed(inp)?;
                    return Ok(None);
                }
            }
            b'.' => {
                let expr = self.read_required(inp)?;
                if self.suppressed() {
                    Value::Nil
                } else {
                    self.eval(expr)?
                }
            }
            b's' | b'S' => {
                let list = self.read_required(inp)?;
                if self.suppressed() {
                    Value::Nil
                } else {
                    crate::structs::read_struct(self, list)?
                }
            }
            b'c' | b'C' => {
                let list = self.read_required(inp)?;
                if self.suppressed() {
                    Value::Nil
                } else {
                    self.read_complex(list)?
                }
            }
            b'0'..=b'9' => {
                let mut radix = u32::from(ch - b'0');
                let mut next = self.getc(inp);
                if let Some(d @ b'0'..=b'9') = next {
                    radix = radix * 10 + u32::from(d - b'0');
                    next = self.getc(inp);
                }
                if !matches!(next, Some(b'r' | b'R')) || !(2..=36).contains(&radix) {
                    return fail("bad radix specifier");
                }
                self.pnumber(inp, radix)?
            }
            _ => return error("illegal character after #", Value::Char(ch)),
        }))
    }

    /// Read and discard one expression with `*READ-SUPPRESS*` bound to T.
    fn read_suppressed(&mut self, inp: Value) -> LResult<()> {
        let rs = self.s.read_suppress;
        let old = self.value(rs);
        self.set_value(rs, self.s.t);
        let r = self.read_required(inp);
        self.set_value(rs, old);
        r.map(|_| ())
    }

    /// C `checkfeatures`: evaluate a `#+`/`#-` feature expression.
    fn check_features(&self, arg: Value, plus: bool) -> LResult<bool> {
        let has = if self.is_cons(arg) {
            let (op, mut rest) = (self.car(arg), self.cdr(arg));
            if op.eq(self.s.and) {
                let mut all = true;
                while all && self.is_cons(rest) {
                    all = self.check_features(self.car(rest), true)?;
                    rest = self.cdr(rest);
                }
                all
            } else if op.eq(self.s.or) {
                let mut any = false;
                while !any && self.is_cons(rest) {
                    any = self.check_features(self.car(rest), true)?;
                    rest = self.cdr(rest);
                }
                any
            } else if op.eq(self.s.not) && self.is_cons(rest) {
                !self.check_features(self.car(rest), true)?
            } else {
                return error("bad feature", arg);
            }
        } else {
            self.memq(arg, self.value(self.s.features))
        };
        Ok(has == plus)
    }

    /// `#\x`, `#\Newline`, `#\M-a`, `#\C-a` ...
    fn pchar(&mut self, inp: Value) -> LResult {
        let mut buf = Vec::new();
        while buf.len() < STRMAX - 1 {
            let c = self.getc(inp);
            match c {
                Some(c)
                    if buf.is_empty()
                        || c == b'\\'
                        || c == b'|'
                        || matches!(self.tentry(Some(c)), Syntax::Const) =>
                {
                    buf.push(c)
                }
                _ => {
                    self.ungetc(inp, c);
                    break;
                }
            }
        }
        if self.suppressed() {
            return Ok(Value::Nil);
        }
        let Some(&last) = buf.last() else {
            return eof();
        };
        if buf.len() == 1 {
            return Ok(Value::Char(last));
        }
        let upper = buf.to_ascii_uppercase();
        let (mut code, name) = match upper.strip_prefix(b"M-") {
            Some(rest) => (128u32, rest),
            None => (0, &upper[..]),
        };
        code += match name {
            b"NEWLINE" => u32::from(b'\n'),
            b"SPACE" => u32::from(b' '),
            b"RUBOUT" => 127,
            [_] => u32::from(last),
            [b'C', b'-', c] => u32::from(c & 31),
            _ => {
                let s = self.make_string(&buf);
                return error("unknown character name", s);
            }
        };
        Ok(Value::Char(code as u8))
    }

    /// C `rmdquote`: string literal.
    fn rm_dquote(&mut self, inp: Value) -> LResult {
        let mut s = Vec::new();
        loop {
            let mut ch = self.checkeof(inp)?;
            if ch == b'"' {
                break;
            }
            if ch == b'\\' {
                ch = match self.checkeof(inp)? {
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'f' => 0x0c,
                    b'r' => b'\r',
                    d @ b'0'..=b'7' => {
                        let (d2, d3) = (self.checkeof(inp)?, self.checkeof(inp)?);
                        if !(b'0'..=b'7').contains(&d2) || !(b'0'..=b'7').contains(&d3) {
                            return fail("invalid octal digit");
                        }
                        ((d - b'0') << 6) | ((d2 - b'0') << 3) | (d3 - b'0')
                    }
                    c => c,
                };
            }
            s.push(ch);
        }
        Ok(self.make_string(&s))
    }

    /// C `checkeof`: next byte, skipping CR (DOS line ends); EOF is an error.
    fn checkeof(&mut self, inp: Value) -> LResult<u8> {
        loop {
            match self.getc(inp) {
                None => return eof(),
                Some(b'\r') => {}
                Some(c) => return Ok(c),
            }
        }
    }

    /// C `nextch`: peek at the next non-blank byte.
    fn nextch(&mut self, inp: Value) -> Option<u8> {
        let mut c = self.getc(inp);
        while c.is_some_and(|c| c.is_ascii_whitespace() || c == 0x0b) {
            c = self.getc(inp);
        }
        self.ungetc(inp, c);
        c
    }

    /// C `pquote`: `(sym expr)`.
    fn pquote(&mut self, inp: Value, sym: Value) -> LResult {
        let expr = self.read_required(inp)?;
        Ok(self.list(&[sym, expr]))
    }

    /// C `plist`: the rest of a list after `(`.
    fn plist(&mut self, inp: Value) -> LResult {
        let start = self.lint_offset(inp);
        let line = match (self.load_pos, self.heap.get(inp)) {
            (Some((s, f)), Some(Obj::Stream(Stream::File(i)))) if s == inp => Some((f, i.lines)),
            _ => None,
        };
        // The list hangs from a rooted anchor cell: read macros may run Lisp code.
        let anchor = self.cons(Value::Nil, Value::Nil);
        let sp = self.stack.len();
        self.stack.push(anchor);
        let r = self.plist_into(inp, anchor);
        self.stack.truncate(sp);
        r?;
        let list = self.cdr(anchor);
        self.lint_mark(list, start);
        if let (Some(at), Value::Obj(r)) = (line, list) {
            self.positions.insert(r, at);
        }
        Ok(list)
    }

    fn plist_into(&mut self, inp: Value, anchor: Value) -> LResult<()> {
        let mut last = anchor;
        while self.nextch(inp) != Some(b')') {
            let expr = match self.read_one(inp)? {
                Read::Eof => return eof(),
                Read::Nothing => continue,
                Read::Val(v) => v,
            };
            if expr.eq(self.s.dot) {
                if last == anchor {
                    return fail("invalid dotted pair");
                }
                let tail = self.read_required(inp)?;
                self.set_cdr(last, tail);
                if self.nextch(inp) != Some(b')') {
                    return fail("invalid dotted pair");
                }
            } else {
                let cell = self.cons(expr, Value::Nil);
                self.set_cdr(last, cell);
                last = cell;
            }
        }
        self.getc(inp);
        Ok(())
    }

    /// C `readlist`: `( expr* )` for vectors.
    fn read_list(&mut self, inp: Value) -> LResult<Vec<Value>> {
        if self.nextch(inp) != Some(b'(') {
            return fail("expecting an open paren");
        }
        self.getc(inp);
        // Read elements are kept on the GC stack until the vector is built.
        let sp = self.stack.len();
        let r = loop {
            match self.nextch(inp) {
                None => break eof(),
                Some(b')') => break Ok(()),
                _ => {}
            }
            match self.read_one(inp) {
                Ok(Read::Eof) => break eof(),
                Ok(Read::Nothing) => {}
                Ok(Read::Val(v)) => self.stack.push(v),
                Err(e) => break Err(e),
            }
        };
        let items = self.stack.split_off(sp);
        r?;
        self.getc(inp);
        Ok(items)
    }

    /// C `pname`: accumulate a token, applying escapes and `*READTABLE-CASE*`.
    /// Returns (name, escaped, index of first unescaped ':').
    fn pname(&mut self, inp: Value) -> LResult<(Vec<u8>, bool, Option<usize>)> {
        let rtcase = self.value(self.s.readtable_case);
        let s = &self.s;
        let (downcase, preserve, invert) = (
            rtcase.eq(s.k_downcase),
            rtcase.eq(s.k_preserve),
            rtcase.eq(s.k_invert),
        );
        let (mut buf, mut esc, mut pack) = (Vec::new(), false, None);
        let (mut low, mut up) = (0, 0);
        let last = loop {
            let ch = self.getc(inp);
            match self.tentry(ch) {
                Syntax::SEscape => {
                    store(&mut buf, self.checkeof(inp)?);
                    esc = true;
                }
                Syntax::MEscape => {
                    esc = true;
                    loop {
                        let Some(c) = self.getc(inp) else {
                            return eof();
                        };
                        match self.tentry(Some(c)) {
                            Syntax::SEscape => store(&mut buf, self.checkeof(inp)?),
                            Syntax::MEscape => break,
                            _ => store(&mut buf, c),
                        }
                    }
                }
                Syntax::Const | Syntax::Macro { nonterm: true, .. } => {
                    let c = ch.unwrap();
                    if c == b':' {
                        pack.get_or_insert(buf.len());
                        store(&mut buf, c);
                    } else if preserve {
                        store(&mut buf, c);
                    } else if downcase {
                        store(&mut buf, to_lower(c));
                    } else if invert {
                        if is_lower(c) {
                            low += 1;
                        } else if is_upper(c) {
                            up += 1;
                        }
                        let flipped = if is_lower(c) {
                            to_upper(c)
                        } else {
                            to_lower(c)
                        };
                        store(&mut buf, flipped);
                    } else {
                        store(&mut buf, to_upper(c));
                    }
                }
                _ => break ch,
            }
        };
        if invert && low != 0 && up != 0 {
            // Mixed case under :INVERT: undo the inversion (C quirk, documented in the manual).
            for c in &mut buf {
                *c = if is_upper(*c) {
                    to_lower(*c)
                } else {
                    to_upper(*c)
                };
            }
        }
        if buf.is_empty() {
            return fail("zero length name");
        }
        if self.read_pw || !matches!(self.tentry(last), Syntax::White) {
            self.ungetc(inp, last);
        }
        Ok((buf, esc, pack))
    }

    /// C `psymbol`: a token is a number, a symbol, or a package-qualified symbol.
    fn psymbol(&mut self, inp: Value) -> LResult {
        let (name, esc, pack) = self.pname(inp)?;
        if self.suppressed() {
            return Ok(Value::Nil);
        }
        if !esc
            && pack.is_none()
            && let Some(n) = self.parse_number(&name)?
        {
            return Ok(n);
        }
        let Some(pi) = pack else {
            return Ok(match self.current_package() {
                Some(p) => self.intern(&name, p),
                None => Value::Nil,
            });
        };
        let after = &name[pi + 1..];
        if after.is_empty() {
            return fail("zero length name after ':'");
        }
        let colons = 1 + after.iter().take_while(|&&c| c == b':').count();
        let sym = &name[pi + colons..];
        if pi == 0 {
            if colons > 2 {
                return fail("too many :'s");
            }
            return Ok(self.intern(sym, self.keyword_pack));
        }
        let Some(p) = self.find_package(&name[..pi]) else {
            let s = self.make_string(&name[..pi]);
            return error("package not found", s);
        };
        match colons {
            1 => match self.find_symbol(sym, p) {
                Found::External(s) => Ok(s),
                _ => {
                    let s = self.make_string(sym);
                    error("external symbol not found", s)
                }
            },
            2 => Ok(self.intern(sym, p)),
            _ => fail("too many :'s"),
        }
    }

    fn read_base(&self) -> u32 {
        match self.value(self.s.read_base) {
            Value::Fixnum(n @ 2..=36) => n as u32,
            _ => 10,
        }
    }

    /// C `isanumber` scan, without conversion.
    fn scan_number(&self, s: &[u8]) -> NumScan {
        let at = |i: usize| s.get(i).copied().unwrap_or(0);
        let radix = self.read_base();
        let mut p = usize::from(matches!(at(0), b'+' | b'-'));
        let (mut dl, mut dr) = (0, 0);
        while digit_ok(at(p), radix) {
            p += 1;
            dl += 1;
        }
        let mut kind = NumScan::Int(radix);
        if at(p) == b'/' {
            if dl == 0 {
                return NumScan::No;
            }
            p += 1;
            while digit_ok(at(p), radix) {
                p += 1;
                dr += 1;
            }
            if dr == 0 {
                return NumScan::No;
            }
            kind = NumScan::Ratio;
        } else if p < s.len() {
            kind = NumScan::Int(10);
            if at(p) == b'.' && p + 1 == s.len() {
                p += 1; // "123." forces decimal
            } else {
                p = usize::from(matches!(at(0), b'+' | b'-'));
                dl = 0;
                while at(p).is_ascii_digit() {
                    p += 1;
                    dl += 1;
                }
                if at(p) == b'.' {
                    p += 1;
                    while at(p).is_ascii_digit() {
                        p += 1;
                        dr += 1;
                    }
                }
                if (dl > 0 || dr > 0) && matches!(at(p), b'e' | b'E') {
                    p += 1;
                    if matches!(at(p), b'+' | b'-') {
                        p += 1;
                    }
                    while at(p).is_ascii_digit() {
                        p += 1;
                        dr += 1;
                    }
                }
                if dr > 0 {
                    kind = NumScan::Float;
                }
            }
        }
        if (dl == 0 && dr == 0) || p < s.len() {
            return NumScan::No;
        }
        kind
    }

    /// Does this token read as a number? (printer uses it to decide on escaping)
    pub(crate) fn looks_like_number(&self, s: &[u8]) -> bool {
        !matches!(self.scan_number(s), NumScan::No)
    }

    /// C `isanumber` with conversion.
    fn parse_number(&mut self, s: &[u8]) -> LResult<Option<Value>> {
        let scan = self.scan_number(s);
        let s = s.strip_prefix(b"+").unwrap_or(s);
        let s = s.strip_suffix(b".").unwrap_or(s);
        let text = std::str::from_utf8(s).unwrap_or_default();
        Ok(Some(match scan {
            NumScan::No => return Ok(None),
            NumScan::Float => Value::Flonum(text.parse().unwrap_or(0.0)),
            NumScan::Int(radix) => self.mk(int_value(text, radix)),
            NumScan::Ratio => {
                let (n, d) = text.split_once('/').unwrap();
                let radix = self.read_base();
                let d = int_value(d, radix);
                if d.zerop() {
                    let s = self.make_string(text.as_bytes());
                    return error("invalid rational number", s);
                }
                let r = div2(&int_value(n, radix), &d)?;
                self.mk(r)
            }
        }))
    }

    /// C `pnumber`: number after `#b`, `#o`, `#x`, `#nR`.
    fn pnumber(&mut self, inp: Value, radix: u32) -> LResult {
        let mut buf = String::new();
        let mut numer = None;
        let (mut digits, mut sign) = (0, false);
        let mut ch;
        loop {
            ch = self.getc(inp);
            let Some(c) = ch else { break };
            if buf.len() >= STRMAX {
                return fail("number too long to process");
            }
            if !sign && digits == 0 && (c == b'+' || c == b'-') {
                sign = true;
                if c == b'-' {
                    buf.push('-');
                }
            } else if c == b'/' && numer.is_none() {
                if digits == 0 {
                    return fail("unrecognized number");
                }
                numer = Some(int_value(&buf, radix));
                buf.clear();
                (digits, sign) = (0, false);
            } else if digit_ok(c, radix) {
                buf.push(c as char);
                digits += 1;
            } else {
                break;
            }
        }
        if self.read_pw || !matches!(self.tentry(ch), Syntax::White) {
            self.ungetc(inp, ch);
        }
        if digits == 0 {
            return fail("unrecognized number");
        }
        let n = int_value(&buf, radix);
        let n = match numer {
            Some(_) if n.zerop() => return fail("invalid ratio"),
            Some(numer) => div2(&numer, &n)?,
            None => n,
        };
        Ok(self.mk(n))
    }

    /// `#C(real imag)` (C `newcomplex`).
    fn read_complex(&mut self, list: Value) -> LResult {
        let rest = self.cdr(list);
        let proper = self.is_cons(list) && self.is_cons(rest) && self.cdr(rest).is_nil();
        let real = |n: Option<Num>| n.filter(|n| !matches!(n, Num::Cpx(_)));
        let r = real(self.num(self.car(list)));
        let i = real(self.num(self.car(rest)));
        match (r, i) {
            (Some(r), Some(i)) if proper => Ok(self.mk(cpx(r, i))),
            _ => error("bad complex number specification", list),
        }
    }
}

/// Integer conversion. Like C's `atol`, it stops at the first non-digit ("1e" reads as 1).
fn int_value(text: &str, radix: u32) -> Num {
    let start = usize::from(text.starts_with('-'));
    let end = text[start..]
        .find(|c: char| !c.is_digit(radix))
        .map_or(text.len(), |i| start + i);
    let b = BigInt::parse_bytes(&text.as_bytes()[..end], radix).unwrap_or_default();
    int(b)
}
