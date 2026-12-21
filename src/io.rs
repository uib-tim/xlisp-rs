//! Streams, console I/O and LOAD (C: xlio.c, xlfio.c, `xlload` in xlread.c,
//! console code of osxstuff.c/linuxstuff.c).
//!
//! As in C, the console writes to **stderr**; `*STANDARD-OUTPUT*` is the
//! console unless stdout is redirected, and `*STANDARD-INPUT*` is the console
//! unless stdin is redirected.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::Path;

use crate::interp::Interp;
use crate::value::{LResult, Obj, Unwind, Value};

/// Line-buffered byte source with push-back (C file pointer + `savech`).
pub struct Input {
    src: Box<dyn BufRead>,
    line: Vec<u8>,
    pos: usize,
    back: Vec<u8>,
}

impl Input {
    pub fn new(src: impl BufRead + 'static) -> Self {
        Input {
            src: Box::new(src),
            line: Vec::new(),
            pos: 0,
            back: Vec::new(),
        }
    }

    fn getc(&mut self) -> Option<u8> {
        if let Some(c) = self.back.pop() {
            return Some(c);
        }
        if self.pos == self.line.len() {
            self.line.clear();
            self.pos = 0;
            if !matches!(self.src.read_until(b'\n', &mut self.line), Ok(n) if n > 0) {
                return None;
            }
        }
        self.pos += 1;
        Some(self.line[self.pos - 1])
    }

    /// Drop the rest of the buffered line (C `osflush`).
    fn flush(&mut self) {
        self.back.clear();
        self.pos = self.line.len();
    }
}

pub enum Stream {
    /// C `CONSOLE`: reads stdin when it is a terminal, writes stderr.
    Console,
    /// C `STDIN` file stream: redirected standard input.
    Stdin,
    /// C `STDOUT` file stream: redirected standard output.
    Stdout {
        col: usize,
    },
    /// Input file (LOAD), possibly an embedded runtime file.
    File(Input),
    /// C `USTREAM`: string stream, read at the front and written at the back.
    Unnamed(VecDeque<u8>),
    Closed,
}

/// Runtime Lisp files shipped inside the binary; used when not found on disk.
static EMBEDDED: &[(&str, &[u8])] = &[
    ("ackerman.lsp", include_bytes!("../req/lsp/ackerman.lsp")),
    ("akalah.lsp", include_bytes!("../req/lsp/akalah.lsp")),
    ("akavect.lsp", include_bytes!("../req/lsp/akavect.lsp")),
    ("art.lsp", include_bytes!("../req/lsp/art.lsp")),
    ("backquot.lsp", include_bytes!("../req/lsp/backquot.lsp")),
    ("blocks.lsp", include_bytes!("../req/lsp/blocks.lsp")),
    ("change.lsp", include_bytes!("../req/lsp/change.lsp")),
    ("classes.lsp", include_bytes!("../req/lsp/classes.lsp")),
    (
        "collections.lsp",
        include_bytes!("../req/lsp/collections.lsp"),
    ),
    ("common.lsp", include_bytes!("../req/lsp/common.lsp")),
    ("common2.lsp", include_bytes!("../req/lsp/common2.lsp")),
    ("document.lsp", include_bytes!("../req/lsp/document.lsp")),
    ("dragon.lsp", include_bytes!("../req/lsp/dragon.lsp")),
    ("edit.lsp", include_bytes!("../req/lsp/edit.lsp")),
    ("evalenv.lsp", include_bytes!("../req/lsp/evalenv.lsp")),
    ("example.lsp", include_bytes!("../req/lsp/example.lsp")),
    ("fact.lsp", include_bytes!("../req/lsp/fact.lsp")),
    ("factor.lsp", include_bytes!("../req/lsp/factor.lsp")),
    ("fib.lsp", include_bytes!("../req/lsp/fib.lsp")),
    ("gblocks.lsp", include_bytes!("../req/lsp/gblocks.lsp")),
    ("glos.lsp", include_bytes!("../req/lsp/glos.lsp")),
    ("hanoi.lsp", include_bytes!("../req/lsp/hanoi.lsp")),
    ("hdwr.lsp", include_bytes!("../req/lsp/hdwr.lsp")),
    ("ifthen.lsp", include_bytes!("../req/lsp/ifthen.lsp")),
    ("infix.lsp", include_bytes!("../req/lsp/infix.lsp")),
    ("init.lsp", include_bytes!("../req/lsp/init.lsp")),
    ("inspect.lsp", include_bytes!("../req/lsp/inspect.lsp")),
    ("lisp99.lsp", include_bytes!("../req/lsp/lisp99.lsp")),
    ("loop.lsp", include_bytes!("../req/lsp/loop.lsp")),
    ("makewks.lsp", include_bytes!("../req/lsp/makewks.lsp")),
    ("match.lsp", include_bytes!("../req/lsp/match.lsp")),
    ("matrix.lsp", include_bytes!("../req/lsp/matrix.lsp")),
    ("memo.lsp", include_bytes!("../req/lsp/memo.lsp")),
    ("pp.lsp", include_bytes!("../req/lsp/pp.lsp")),
    ("profile.lsp", include_bytes!("../req/lsp/profile.lsp")),
    ("prolog.lsp", include_bytes!("../req/lsp/prolog.lsp")),
    ("qa.lsp", include_bytes!("../req/lsp/qa.lsp")),
    ("qt.lsp", include_bytes!("../req/lsp/qt.lsp")),
    ("qtblocks.lsp", include_bytes!("../req/lsp/qtblocks.lsp")),
    ("queens.lsp", include_bytes!("../req/lsp/queens.lsp")),
    ("queens2.lsp", include_bytes!("../req/lsp/queens2.lsp")),
    ("randtest.lsp", include_bytes!("../req/lsp/randtest.lsp")),
    ("rational.lsp", include_bytes!("../req/lsp/rational.lsp")),
    ("readme.lsp", include_bytes!("../req/lsp/readme.lsp")),
    ("repair.lsp", include_bytes!("../req/lsp/repair.lsp")),
    ("search.lsp", include_bytes!("../req/lsp/search.lsp")),
    ("sendmacr.lsp", include_bytes!("../req/lsp/sendmacr.lsp")),
    ("sort.lsp", include_bytes!("../req/lsp/sort.lsp")),
    ("spiro.lsp", include_bytes!("../req/lsp/spiro.lsp")),
    ("step.lsp", include_bytes!("../req/lsp/step.lsp")),
    ("stepper.lsp", include_bytes!("../req/lsp/stepper.lsp")),
    ("tak.lsp", include_bytes!("../req/lsp/tak.lsp")),
    ("tconc.lsp", include_bytes!("../req/lsp/tconc.lsp")),
    ("turtle.lsp", include_bytes!("../req/lsp/turtle.lsp")),
    ("turtles.lsp", include_bytes!("../req/lsp/turtles.lsp")),
    ("wildcard.lsp", include_bytes!("../req/lsp/wildcard.lsp")),
];

/// C `needsextension`: true unless the name ends in `.ext` (letters/digits after a dot).
fn needs_extension(name: &str) -> bool {
    for c in name.bytes().rev() {
        if c == b'.' {
            return false;
        }
        if !c.is_ascii_alphanumeric() {
            return true;
        }
    }
    true
}

/// C `ospopen`: search `XLPATH`, then the current directory, then the embedded files.
fn open_lisp_file(name: &str) -> Option<Input> {
    let open = |p: &Path| File::open(p).ok().map(|f| Input::new(BufReader::new(f)));
    let explicit = name.contains('/') || name.contains(std::path::MAIN_SEPARATOR);
    if !explicit && let Some(path) = std::env::var_os("XLPATH") {
        for dir in std::env::split_paths(&path) {
            if let Some(f) = open(&dir.join(name)) {
                return Some(f);
            }
        }
    }
    open(Path::new(name)).or_else(|| {
        let (_, bytes) = EMBEDDED.iter().find(|(n, _)| *n == name)?;
        Some(Input::new(*bytes))
    })
}

impl Interp {
    /// C `xlinit` stream setup.
    pub(crate) fn init_streams(&mut self) {
        let console = self.heap.alloc(Obj::Stream(Stream::Console));
        let stdin = if self.stdin_tty {
            console
        } else {
            self.heap.alloc(Obj::Stream(Stream::Stdin))
        };
        let stdout = if io::stdout().is_terminal() {
            console
        } else {
            self.heap.alloc(Obj::Stream(Stream::Stdout { col: 0 }))
        };
        for (name, v) in [
            ("*ERROR-OUTPUT*", console),
            ("*TERMINAL-IO*", console),
            ("*STANDARD-INPUT*", stdin),
            ("*STANDARD-OUTPUT*", stdout),
            ("*DEBUG-IO*", console),
            ("*TRACE-OUTPUT*", console),
        ] {
            let sym = self.enter(name);
            self.set_special(sym, v);
        }
    }

    pub fn is_stream(&self, v: Value) -> bool {
        matches!(self.heap.get(v), Some(Obj::Stream(_)))
    }

    /// The value of a stream variable such as `*STANDARD-OUTPUT*`.
    pub fn std_stream(&mut self, name: &str) -> Value {
        let sym = self.enter(name);
        self.value(sym)
    }

    /// C `xlgetc`: next byte, `None` at end of file (or for a closed stream).
    pub fn getc(&mut self, s: Value) -> Option<u8> {
        match self.heap.get_mut(s) {
            Some(Obj::Stream(Stream::File(inp))) => inp.getc(),
            Some(Obj::Stream(Stream::Unnamed(q))) => q.pop_front(),
            Some(Obj::Stream(Stream::Stdin)) => {
                let _ = io::stdout().flush();
                self.stdin.getc()
            }
            Some(Obj::Stream(Stream::Console)) => {
                let _ = io::stdout().flush();
                let c = self.stdin.getc();
                if c == Some(b'\n') {
                    self.console_col = 0; // the terminal echoed the user's Enter
                }
                c
            }
            _ => None,
        }
    }

    /// C `xlungetc`.
    pub fn ungetc(&mut self, s: Value, c: Option<u8>) {
        let Some(c) = c else { return };
        match self.heap.get_mut(s) {
            Some(Obj::Stream(Stream::File(inp))) => inp.back.push(c),
            Some(Obj::Stream(Stream::Unnamed(q))) => q.push_front(c),
            Some(Obj::Stream(Stream::Stdin | Stream::Console)) => self.stdin.back.push(c),
            _ => {}
        }
    }

    /// C `xlflush`: discard pending console input after an error.
    pub fn flush_input(&mut self) {
        self.stdin.flush();
    }

    /// C `xlputc` for a run of bytes. Write errors (closed pipe) are ignored.
    pub fn put(&mut self, s: Value, bytes: &[u8]) {
        match self.heap.get_mut(s) {
            Some(Obj::Stream(Stream::Unnamed(q))) => q.extend(bytes),
            Some(Obj::Stream(Stream::Stdout { col })) => {
                for &c in bytes {
                    *col = if c == b'\n' { 0 } else { *col + 1 };
                }
                let mut out = io::stdout().lock();
                let _ = out.write_all(bytes).and_then(|_| out.flush());
            }
            Some(Obj::Stream(Stream::Console)) => {
                // C `ostputc`: track the column, expand tabs, ignore a backspace at column 0.
                let mut out = Vec::with_capacity(bytes.len());
                let col = &mut self.console_col;
                for &c in bytes {
                    match c {
                        b'\n' => *col = 0,
                        8 if *col == 0 => continue,
                        8 => *col -= 1,
                        b'\t' => {
                            loop {
                                out.push(b' ');
                                *col += 1;
                                if (*col).is_multiple_of(8) {
                                    break;
                                }
                            }
                            continue;
                        }
                        32..=126 => *col += 1,
                        _ => {}
                    }
                    out.push(c);
                }
                let _ = io::stdout().flush();
                let _ = io::stderr().write_all(&out);
            }
            _ => {}
        }
    }

    /// C `xlgetcolumn`.
    pub fn column(&self, s: Value) -> usize {
        match self.heap.get(s) {
            Some(Obj::Stream(Stream::Unnamed(q))) => {
                q.iter().rev().take_while(|&&c| c != b'\n').count()
            }
            Some(Obj::Stream(Stream::Stdout { col })) => *col,
            Some(Obj::Stream(Stream::Console)) => self.console_col,
            _ => 0,
        }
    }

    /// C `xlfreshline`: newline unless at the start of a line.
    pub fn fresh_line(&mut self, s: Value) -> bool {
        let fresh = self.column(s) != 0;
        if fresh {
            self.put(s, b"\n");
        }
        fresh
    }

    /// C `xlprint` to a stream.
    pub fn print_to(&mut self, s: Value, v: Value, escape: bool) -> LResult<()> {
        let out = self.print_to_vec(v, escape)?;
        self.put(s, &out);
        Ok(())
    }

    /// C `newustream` with initial contents.
    pub fn make_ustream(&mut self, bytes: &[u8]) -> Value {
        self.heap.alloc(Obj::Stream(Stream::Unnamed(
            bytes.iter().copied().collect(),
        )))
    }

    /// C `getstroutput`: take everything written to an unnamed stream.
    pub fn ustream_take(&mut self, s: Value) -> Vec<u8> {
        match self.heap.get_mut(s) {
            Some(Obj::Stream(Stream::Unnamed(q))) => q.drain(..).collect(),
            _ => Vec::new(),
        }
    }

    /// C `xlerrprint("error", ...)` on `*ERROR-OUTPUT*`.
    pub fn print_error(&mut self, e: &Unwind) {
        let (msg, arg) = match e {
            Unwind::Error { msg, arg } => (msg.as_str(), *arg),
            // THROW, RETURN-FROM and GO check their target first, so these can't escape.
            _ => ("non-local exit escaped to top level", None),
        };
        let s = self.std_stream("*ERROR-OUTPUT*");
        self.fresh_line(s);
        let mut out = format!("error: {msg}").into_bytes();
        if let Some(arg) = arg {
            out.extend_from_slice(b" - ");
            match self.print_to_vec(arg, true) {
                Ok(b) => out.extend_from_slice(&b),
                Err(_) => out.extend_from_slice(b"#<unprintable>"),
            }
        }
        out.push(b'\n');
        self.put(s, &out);
    }

    /// C `xlload`: read and evaluate every expression of a file.
    /// Ok(false) when the file can't be opened, or when an error was caught
    /// (only with `*BREAKENABLE*` NIL; otherwise the error propagates, see below).
    pub fn load(&mut self, name: &str, verbose: bool, print: bool) -> LResult<bool> {
        let name = if needs_extension(name) {
            format!("{name}.lsp")
        } else {
            name.to_string()
        };
        let Some(inp) = open_lisp_file(&name) else {
            return Ok(false);
        };
        if verbose {
            let dbg = self.std_stream("*DEBUG-IO*");
            self.put(dbg, format!("; loading \"{name}\"\n").as_bytes());
        }
        let pkg = self.s.package;
        let old_pack = self.value(pkg);
        let strm = self.heap.alloc(Obj::Stream(Stream::File(inp)));
        let r = self.scoped(|it| {
            it.stack.extend([old_pack, strm]);
            it.env = Value::Nil;
            it.fenv = Value::Nil;
            while let Some(expr) = it.read(strm)? {
                let v = it.eval(expr)?;
                if print {
                    let out = it.std_stream("*STANDARD-OUTPUT*");
                    it.print_to(out, v, true)?;
                    it.put(out, b"\n");
                }
            }
            Ok(Value::Nil)
        });
        self.set_value(pkg, old_pack);
        if let Some(Obj::Stream(st)) = self.heap.get_mut(strm) {
            *st = Stream::Closed;
        }
        match r {
            Ok(_) => Ok(true),
            // C: with *BREAKENABLE* the error enters the break loop instead of
            // being caught here. ponytail: no break loop yet (milestone 8), so
            // the error goes up to the top level.
            Err(e @ Unwind::Error { .. }) if self.value(self.s.breakenable).is_nil() => {
                self.print_error(&e);
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

// --- built-in functions (C xlfio.c) ---

use crate::builtins::{Args, bad, char_arg, fixnum_arg, one, string_arg};

/// C `xlgetfile`: NIL is `*STANDARD-OUTPUT*`/`*STANDARD-INPUT*`, T is `*TERMINAL-IO*`.
fn stream_arg(it: &mut Interp, v: Option<Value>, output: bool) -> LResult {
    let v = match v {
        None | Some(Value::Nil) => {
            return Ok(it.std_stream(if output {
                "*STANDARD-OUTPUT*"
            } else {
                "*STANDARD-INPUT*"
            }));
        }
        Some(v) if v == it.s.t => return Ok(it.std_stream("*TERMINAL-IO*")),
        Some(v) => v,
    };
    match it.heap.get(v) {
        Some(Obj::Stream(Stream::Closed)) => crate::value::fail("file not open"),
        Some(Obj::Stream(_)) => Ok(v),
        _ => bad(v),
    }
}

pub fn out_arg(it: &mut Interp, a: &mut Args) -> LResult {
    let s = a.opt();
    a.done()?;
    stream_arg(it, s, true)
}

/// Common `[stream [eof-error-p [eof-value]]]` arguments of the reading functions.
fn read_args(it: &mut Interp, a: &mut Args) -> LResult<(Value, bool, Value)> {
    let s = stream_arg(it, a.opt(), false)?;
    let eof_error = a.opt().is_none_or(|v| !v.is_nil());
    let eof = a.opt().unwrap_or(Value::Nil);
    Ok((s, eof_error, eof))
}

fn eof_value(eof_error: bool, eof: Value) -> LResult {
    if eof_error {
        return crate::value::fail("end of file on read");
    }
    Ok(eof)
}

pub fn read(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (s, eof_error, eof) = read_args(it, &mut a)?;
    let _recursive = a.opt();
    a.done()?;
    match it.read(s)? {
        Some(v) => Ok(v),
        None => eof_value(eof_error, eof),
    }
}

fn print_it(it: &mut Interp, args: &[Value], escape: bool, newline: bool) -> LResult {
    let mut a = Args::new(args);
    let v = a.next()?;
    let s = out_arg(it, &mut a)?;
    it.print_to(s, v, escape)?;
    if newline {
        it.put(s, b"\n");
    }
    Ok(v)
}

pub fn print(it: &mut Interp, args: &[Value]) -> LResult {
    print_it(it, args, true, true)
}

pub fn prin1(it: &mut Interp, args: &[Value]) -> LResult {
    print_it(it, args, true, false)
}

pub fn princ(it: &mut Interp, args: &[Value]) -> LResult {
    print_it(it, args, false, false)
}

pub fn terpri(it: &mut Interp, args: &[Value]) -> LResult {
    let s = out_arg(it, &mut Args::new(args))?;
    it.put(s, b"\n");
    Ok(Value::Nil)
}

pub fn fresh_line(it: &mut Interp, args: &[Value]) -> LResult {
    let s = out_arg(it, &mut Args::new(args))?;
    let fresh = it.fresh_line(s);
    Ok(if fresh { it.s.t } else { Value::Nil })
}

pub fn flatsize(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(Value::Fixnum(it.print_to_vec(v, true)?.len() as i64))
}

pub fn flatc(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(Value::Fixnum(it.print_to_vec(v, false)?.len() as i64))
}

pub fn read_char(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (s, eof_error, eof) = read_args(it, &mut a)?;
    a.done()?;
    match it.getc(s) {
        Some(c) => Ok(Value::Char(c)),
        None => eof_value(eof_error, eof),
    }
}

/// `(peek-char [skip-white [stream [eof-error-p [eof-value]]]])`.
pub fn peek_char(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let skip = a.opt().is_some_and(|v| !v.is_nil());
    let (s, eof_error, eof) = read_args(it, &mut a)?;
    a.done()?;
    let mut c = it.getc(s);
    while skip && c.is_some_and(|c| c.is_ascii_whitespace()) {
        c = it.getc(s);
    }
    it.ungetc(s, c);
    match c {
        Some(c) => Ok(Value::Char(c)),
        None => eof_value(eof_error, eof),
    }
}

pub fn write_char(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let ch = a.next()?;
    let c = char_arg(ch)?;
    let s = out_arg(it, &mut a)?;
    it.put(s, &[c]);
    Ok(ch)
}

pub fn read_line(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (s, eof_error, eof) = read_args(it, &mut a)?;
    a.done()?;
    let mut line = Vec::new();
    let mut c = it.getc(s);
    if c.is_none() {
        return eof_value(eof_error, eof);
    }
    while let Some(ch) = c.filter(|&ch| ch != b'\n') {
        line.push(ch);
        c = it.getc(s);
    }
    if line.last() == Some(&b'\r') {
        line.pop(); // CRLF files
    }
    Ok(it.make_string(&line))
}

/// `(make-string-input-stream string [start [end]])`.
pub fn make_string_input_stream(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let s = string_arg(it, a.next()?)?;
    let idx = |v: Value, lo: usize| -> LResult<usize> {
        match fixnum_arg(v)? {
            n if n < lo as i64 || n as usize > s.len() => {
                crate::value::error("string index out of bounds", v)
            }
            n => Ok(n as usize),
        }
    };
    let start = a.opt().map_or(Ok(0), |v| idx(v, 0))?;
    let end = match a.opt() {
        None | Some(Value::Nil) => s.len(),
        Some(v) => idx(v, start)?,
    };
    a.done()?;
    Ok(it.make_ustream(&s[start..end]))
}

pub fn make_string_output_stream(it: &mut Interp, args: &[Value]) -> LResult {
    Args::new(args).done()?;
    Ok(it.make_ustream(b""))
}

fn ustream_arg(it: &Interp, args: &[Value]) -> LResult {
    let s = one(args)?;
    match it.heap.get(s) {
        Some(Obj::Stream(Stream::Unnamed(_))) => Ok(s),
        _ => bad(s),
    }
}

pub fn get_output_stream_string(it: &mut Interp, args: &[Value]) -> LResult {
    let s = ustream_arg(it, args)?;
    let bytes = it.ustream_take(s);
    Ok(it.make_string(&bytes))
}

pub fn get_output_stream_list(it: &mut Interp, args: &[Value]) -> LResult {
    let s = ustream_arg(it, args)?;
    let chars: Vec<Value> = it.ustream_take(s).into_iter().map(Value::Char).collect();
    Ok(it.list(&chars))
}

/// C `xload`: `(load name &key :verbose :print)`.
pub fn load(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let name = a.next()?;
    let name = match it.heap.get(name) {
        Some(Obj::Str(s)) => s.clone(),
        _ if it.is_symbol(name) => it.symbol_name(name).to_vec(),
        _ => return bad(name),
    };
    let [verbose, print] = a.keys(it, [":VERBOSE", ":PRINT"])?;
    let verbose = verbose.is_none_or(|v| !v.is_nil());
    let print = print.is_some_and(|v| !v.is_nil());
    let ok = it.load(&String::from_utf8_lossy(&name), verbose, print)?;
    Ok(if ok { it.s.t } else { Value::Nil })
}
