//! Streams, console I/O and LOAD (C: xlio.c, xlfio.c, `xlload` in xlread.c,
//! console code of osxstuff.c/linuxstuff.c).
//!
//! As in C, the console writes to **stderr**; `*STANDARD-OUTPUT*` is the
//! console unless stdout is redirected, and `*STANDARD-INPUT*` is the console
//! unless stdin is redirected.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::interp::Interp;
use crate::value::{LResult, Obj, Unwind, Value};

/// Text from outside (UTF-8) as XLISP characters, which are ISO Latin-1 as
/// in the C Unix builds (ANSI8). A character past U+00FF becomes `?`; bytes
/// that are not UTF-8 are kept, so Latin-1 text reads as it is.
pub fn latin1(b: &[u8]) -> Vec<u8> {
    if b.is_ascii() {
        return b.to_vec();
    }
    let mut out = Vec::with_capacity(b.len());
    for chunk in b.utf8_chunks() {
        out.extend(
            chunk
                .valid()
                .chars()
                .map(|c| u8::try_from(c).unwrap_or(b'?')),
        );
        out.extend_from_slice(chunk.invalid());
    }
    out
}

/// XLISP characters (Latin-1) as UTF-8 text.
pub fn utf8(b: &[u8]) -> String {
    b.iter().map(|&c| char::from(c)).collect()
}

/// Write XLISP characters as UTF-8 text.
fn write_text(w: &mut impl Write, b: &[u8]) -> io::Result<()> {
    if b.is_ascii() {
        w.write_all(b)
    } else {
        w.write_all(utf8(b).as_bytes())
    }
}

/// Line-buffered byte source with push-back (C file pointer + `savech`).
pub struct Input {
    src: Box<dyn BufRead>,
    line: Vec<u8>,
    pos: usize,
    back: Vec<u8>,
    /// Lines read so far: the number of the line being read.
    pub lines: u32,
}

impl Input {
    pub fn new(src: impl BufRead + 'static) -> Self {
        Input {
            src: Box::new(src),
            line: Vec::new(),
            pos: 0,
            back: Vec::new(),
            lines: 0,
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
            self.lines += 1;
            if !self.line.is_ascii() {
                self.line = latin1(&self.line);
            }
        }
        self.pos += 1;
        Some(self.line[self.pos - 1])
    }

    /// The next `getc` reads a new line from the source.
    fn at_line_end(&self) -> bool {
        self.back.is_empty() && self.pos == self.line.len()
    }

    /// Make `line` the next one read.
    fn push_line(&mut self, line: Vec<u8>) {
        (self.line, self.pos) = (line, 0);
    }

    /// Drop the rest of the buffered line (C `osflush`).
    fn flush(&mut self) {
        self.back.clear();
        self.pos = self.line.len();
    }
}

/// Console input with line editing and history (rustyline), used when stdin
/// is a terminal. The prompt is the partial line already written to the
/// console (`Interp::console_line`), which rustyline redraws in place.
pub struct LineEditor {
    ed: rustyline::DefaultEditor,
    prompt: Rc<RefCell<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
}

impl LineEditor {
    pub fn new(prompt: Rc<RefCell<Vec<u8>>>) -> Option<Self> {
        let ed = rustyline::DefaultEditor::new().ok()?;
        Some(LineEditor {
            ed,
            prompt,
            buf: Vec::new(),
            pos: 0,
        })
    }
}

impl Read for LineEditor {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.len().min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for LineEditor {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos == self.buf.len() {
            let prompt = utf8(&self.prompt.borrow());
            self.buf = match self.ed.readline(&prompt) {
                Ok(line) => {
                    if !line.trim().is_empty() {
                        let _ = self.ed.add_history_entry(line.as_str());
                    }
                    format!("{line}\n").into_bytes()
                }
                // Ctrl+C: an empty line, and a running program stops at its next safe point.
                Err(rustyline::error::ReadlineError::Interrupted) => {
                    crate::os::INTERRUPT.store(true, std::sync::atomic::Ordering::Relaxed);
                    b"\n".to_vec()
                }
                Err(_) => Vec::new(), // end of input
            };
            self.pos = 0;
            self.prompt.borrow_mut().clear();
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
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
    File(Box<Input>),
    /// C `USTREAM`: string stream, read at the front and written at the back.
    Unnamed(VecDeque<u8>),
    /// File opened with OPEN.
    Disk(Box<Disk>),
    /// Process started with POPEN: we read its stdout (`input`) or write its stdin.
    Pipe(Box<Pipe>),
    Closed,
}

pub struct Pipe {
    pub child: std::process::Child,
    pub input: Option<Input>,
    pub name: String,
    col: usize,
}

/// A file stream from OPEN (C `FILETABLE` entry plus the stream node flags).
/// ponytail: text is written and read as Latin-1 bytes, as in C, while LOAD
/// and the terminal use UTF-8; encode/decode here if UTF-8 files are wanted.
pub struct Disk {
    f: File,
    /// C `tname`: the truename, printed and used by DELETE-FILE.
    pub name: String,
    pub read: bool,
    pub write: bool,
    /// Bytes per element for binary files (C `n_bsiz`); 0 for character files.
    pub bsiz: usize,
    pub unsigned: bool,
    /// Read buffer: `buf[bpos..]` is read from the file but not yet consumed.
    buf: Vec<u8>,
    bpos: usize,
    /// C `savech`: one pushed-back byte.
    back: Option<u8>,
    col: usize,
}

impl Disk {
    fn getc(&mut self) -> Option<u8> {
        if let Some(c) = self.back.take() {
            return Some(c);
        }
        if self.bpos == self.buf.len() {
            self.buf.resize(4096, 0);
            let n = self.f.read(&mut self.buf).unwrap_or(0);
            self.buf.truncate(n);
            self.bpos = 0;
            if n == 0 {
                return None;
            }
        }
        self.bpos += 1;
        Some(self.buf[self.bpos - 1])
    }

    /// Logical position, in bytes (C `OSTELL` adjusted for `savech`).
    fn pos(&mut self) -> u64 {
        let ahead = (self.buf.len() - self.bpos + self.back.is_some() as usize) as u64;
        self.f.stream_position().map_or(0, |p| p - ahead)
    }

    fn seek(&mut self, to: SeekFrom) -> bool {
        self.buf.clear();
        self.bpos = 0;
        self.back = None;
        self.f.seek(to).is_ok()
    }

    fn len(&self) -> u64 {
        self.f.metadata().map_or(0, |m| m.len())
    }

    // ponytail: unbuffered writes, one syscall per `put`; add a write buffer if file output gets slow.
    fn put(&mut self, bytes: &[u8]) {
        if self.back.is_some() || self.bpos < self.buf.len() {
            let p = self.pos();
            self.seek(SeekFrom::Start(p));
        }
        for &c in bytes {
            self.col = if c == b'\n' { 0 } else { self.col + 1 };
        }
        let _ = self.f.write_all(bytes);
    }
}

/// Runtime Lisp files shipped inside the binary; used when not found on disk.
pub(crate) static EMBEDDED: &[(&str, &[u8])] = &[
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

/// C `ospopen`: search `XLPATH`, then the current directory, then (not in C)
/// the directory of the file being loaded, then the embedded files.
/// Returns the input and the directory of the file found (None if embedded).
fn open_lisp_file(name: &str, load_dir: Option<&Path>) -> Option<(Input, Option<PathBuf>)> {
    let open = |p: &Path| {
        let f = File::open(p).ok()?;
        Some((
            Input::new(BufReader::new(f)),
            p.parent().map(Path::to_path_buf),
        ))
    };
    let explicit = name.contains('/') || name.contains(std::path::MAIN_SEPARATOR);
    if !explicit && let Some(path) = std::env::var_os("XLPATH") {
        for dir in std::env::split_paths(&path) {
            if let Some(f) = open(&dir.join(name)) {
                return Some(f);
            }
        }
    }
    open(Path::new(name))
        .or_else(|| open(&load_dir?.join(name)))
        .or_else(|| {
            let (_, bytes) = EMBEDDED.iter().find(|(n, _)| *n == name)?;
            Some((Input::new(*bytes), None))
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
            Some(Obj::Stream(Stream::Disk(d))) => d.getc(),
            Some(Obj::Stream(Stream::Pipe(p))) => p.input.as_mut()?.getc(),
            Some(Obj::Stream(Stream::Unnamed(q))) => q.pop_front(),
            Some(Obj::Stream(Stream::Stdin)) => {
                let _ = io::stdout().flush();
                self.stdin.getc()
            }
            Some(Obj::Stream(Stream::Console)) => {
                // In graphics mode a new line is typed in the window, if it is open.
                if self.gfx.out
                    && self.stdin.at_line_end()
                    && let Some(line) = self.gfx.read_line()
                {
                    self.stdin.push_line(line);
                }
                if self.stdin.at_line_end() {
                    self.gfx.revert();
                }
                let _ = io::stdout().flush();
                let fresh = self.stdin.at_line_end();
                let c = self.stdin.getc();
                if fresh && c.is_some() {
                    // C `ostgetc`: a line was read, the user's Enter ended it.
                    self.console_col = 0;
                    self.console_line.borrow_mut().clear();
                }
                if let (Some(t), Some(c)) = (&mut self.transcript, c) {
                    let _ = write_text(t, &[c]);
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
            Some(Obj::Stream(Stream::Disk(d))) => d.back = Some(c),
            Some(Obj::Stream(Stream::Pipe(p))) => {
                if let Some(inp) = &mut p.input {
                    inp.back.push(c)
                }
            }
            Some(Obj::Stream(Stream::Unnamed(q))) => q.push_front(c),
            Some(Obj::Stream(Stream::Stdin | Stream::Console)) => self.stdin.back.push(c),
            _ => {}
        }
    }

    /// C `xlflush`: discard pending console input after an error.
    pub fn flush_input(&mut self) {
        self.gfx.flush();
        self.gfx.drain_keys();
        self.stdin.flush();
    }

    /// C `xlputc` for a run of bytes. Write errors (closed pipe) are ignored.
    pub fn put(&mut self, s: Value, bytes: &[u8]) {
        match self.heap.get_mut(s) {
            Some(Obj::Stream(Stream::Unnamed(q))) => q.extend(bytes),
            Some(Obj::Stream(Stream::Disk(d))) => d.put(bytes),
            Some(Obj::Stream(Stream::Pipe(p))) => {
                for &c in bytes {
                    p.col = if c == b'\n' { 0 } else { p.col + 1 };
                }
                if let Some(w) = &mut p.child.stdin {
                    let _ = write_text(w, bytes);
                }
            }
            Some(Obj::Stream(Stream::Stdout { col })) => {
                for &c in bytes {
                    *col = if c == b'\n' { 0 } else { *col + 1 };
                }
                let mut out = io::stdout().lock();
                let _ = write_text(&mut out, bytes).and_then(|_| out.flush());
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
                if self.gfx.out {
                    out.iter().for_each(|&c| self.gfx.putc(c));
                } else {
                    let _ = io::stdout().flush();
                    let _ = write_text(&mut io::stderr(), &out);
                }
                // The partial line is the prompt for line editing.
                let mut line = self.console_line.borrow_mut();
                match out.iter().rposition(|&c| c == b'\n') {
                    Some(i) => *line = out[i + 1..].to_vec(),
                    None => line.extend_from_slice(&out),
                }
                if let Some(t) = &mut self.transcript {
                    let _ = write_text(t, &out);
                }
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
            Some(Obj::Stream(Stream::Disk(d))) => d.col,
            Some(Obj::Stream(Stream::Pipe(p))) => p.col,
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
        match e {
            Unwind::Error { msg, arg } => self.err_print("error", None, msg, *arg),
            // THROW, RETURN-FROM and GO check their target first, so these can't escape.
            _ => self.err_print("error", None, "non-local exit escaped to top level", None),
        }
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
        let Some((inp, dir)) = open_lisp_file(&name, self.load_dir.as_deref()) else {
            return Ok(false);
        };
        let base = Path::new(&name).file_name().unwrap_or_default();
        let user_file = !EMBEDDED.iter().any(|(n, _)| base == *n);
        let file = dir.as_deref().filter(|_| user_file).map(|d| {
            self.pos_files
                .push(d.join(base).to_string_lossy().into_owned());
            self.pos_files.len() as u32 - 1
        });
        let old_dir = std::mem::replace(&mut self.load_dir, dir);
        if verbose {
            let dbg = self.std_stream("*DEBUG-IO*");
            self.put(dbg, &latin1(format!("; loading \"{name}\"\n").as_bytes()));
        }
        let pkg = self.s.package;
        let old_pack = self.value(pkg);
        let strm = self.heap.alloc(Obj::Stream(Stream::File(Box::new(inp))));
        let old_pos = std::mem::replace(&mut self.load_pos, file.map(|f| (strm, f)));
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
        self.load_dir = old_dir;
        self.load_pos = old_pos;
        if let Some(Obj::Stream(st)) = self.heap.get_mut(strm) {
            *st = Stream::Closed;
        }
        match r {
            Ok(_) => Ok(true),
            // With *BREAKENABLE* the break loop has already taken the error.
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
pub fn stream_arg(it: &mut Interp, v: Option<Value>, output: bool) -> LResult {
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
        Some(Obj::Stream(Stream::Disk(d))) if output && !d.write => {
            crate::value::error("can't write read-only file stream", v)
        }
        Some(Obj::Stream(Stream::Disk(d))) if !output && !d.read => {
            crate::value::error("can't read write-only file stream", v)
        }
        Some(Obj::Stream(Stream::Pipe(p))) if output != p.input.is_none() => {
            let msg = if output {
                "can't write read-only file stream"
            } else {
                "can't read write-only file stream"
            };
            crate::value::error(msg, v)
        }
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

/// C `xread` and `xreadpw`: the preserve-whitespace flag is set for the
/// outermost (non-recursive) read only.
fn read_it(it: &mut Interp, args: &[Value], pw: bool) -> LResult {
    let mut a = Args::new(args);
    let (s, eof_error, eof) = read_args(it, &mut a)?;
    let recursive = a.opt().is_some_and(|v| !v.is_nil());
    a.done()?;
    let old = it.read_pw;
    if !recursive {
        it.read_pw = pw;
    }
    let r = it.read(s);
    it.read_pw = old;
    match r? {
        Some(v) => Ok(v),
        None => eof_value(eof_error, eof),
    }
}

pub fn read(it: &mut Interp, args: &[Value]) -> LResult {
    read_it(it, args, false)
}

pub fn read_preserving_whitespace(it: &mut Interp, args: &[Value]) -> LResult {
    read_it(it, args, true)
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
    let ok = it.load(&utf8(&name), verbose, print)?;
    Ok(if ok { it.s.t } else { Value::Nil })
}

// --- file streams (C xlfio.c, FILETABLE parts of osxstuff.c) ---

/// C `xlgetfname`: a string or a symbol's name.
pub fn file_name(it: &Interp, v: Value) -> LResult<String> {
    match it.heap.get(v) {
        Some(Obj::Str(s)) => Ok(utf8(s)),
        Some(Obj::Stream(Stream::Disk(d))) => Ok(d.name.clone()),
        _ if it.is_symbol(v) => Ok(utf8(it.symbol_name(v))),
        _ => bad(v),
    }
}

/// C `truename` (Unix): absolute name built from the current directory,
/// peeling leading `../` and `./`, without touching the file system.
fn truename_of(name: &str) -> String {
    let p = Path::new(name);
    if p.is_absolute() {
        return name.to_string();
    }
    let mut dir = std::env::current_dir().unwrap_or_default();
    let mut rest = name;
    loop {
        if let Some(r) = rest.strip_prefix("../") {
            dir.pop();
            rest = r;
        } else if let Some(r) = rest.strip_prefix("./") {
            rest = r;
        } else {
            break;
        }
    }
    dir.join(rest).to_string_lossy().into_owned()
}

/// C `renamebackup`: rename `name` to the same name with a `.bak` extension.
fn rename_backup(name: &str) -> bool {
    let bak = Path::new(name).with_extension("bak");
    let _ = std::fs::remove_file(&bak);
    std::fs::rename(name, bak).is_ok()
}

#[derive(PartialEq)]
enum Action {
    Nil,
    Err,
    Rename,
    Over,
    Append,
    Super,
    Create,
}

/// C `xopen`: `(open name &key :direction :element-type :if-exists :if-does-not-exist)`.
pub fn open(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let fname = a.next()?;
    let name = file_name(it, fname)?;
    let [dir, etype, exists, nexists] = a.keys(
        it,
        [
            ":DIRECTION",
            ":ELEMENT-TYPE",
            ":IF-EXISTS",
            ":IF-DOES-NOT-EXIST",
        ],
    )?;
    let kw = |it: &mut Interp, v: Value, n: &str| v == it.enter(n);
    let invalid = |v: Value| crate::value::error("invalid argument", v);
    let (read, write) = match dir {
        None => (true, false),
        Some(v) if kw(it, v, ":INPUT") => (true, false),
        Some(v) if kw(it, v, ":OUTPUT") => (false, true),
        Some(v) if kw(it, v, ":IO") => (true, true),
        Some(v) if kw(it, v, ":PROBE") => (false, false),
        Some(v) => return invalid(v),
    };
    let (mut bsiz, mut unsigned) = (0, false);
    if let Some(t) = etype.filter(|&t| !kw(it, t, "CHARACTER")) {
        let (sbyte, ubyte) = (it.enter("SIGNED-BYTE"), it.enter("UNSIGNED-BYTE"));
        let mut nbits = 8;
        unsigned = true;
        if t == sbyte {
            unsigned = false;
        } else if it.is_cons(t) && (it.car(t) == sbyte || it.car(t) == ubyte) {
            let r = it.cdr(t);
            match (
                it.is_cons(r).then(|| it.car(r)),
                it.is_cons(r).then(|| it.cdr(r)),
            ) {
                (Some(Value::Fixnum(n)), Some(Value::Nil)) => nbits = n,
                _ => return invalid(t),
            }
            unsigned = it.car(t) == ubyte;
        } else if t != ubyte && !kw(it, t, "FIXNUM") {
            return invalid(t);
        }
        if nbits <= 0 || nbits % 8 != 0 || nbits > 32 * 32767 {
            return invalid(t);
        }
        bsiz = (nbits / 8) as usize;
    }
    let exist = match exists {
        Some(v) if write && !kw(it, v, ":RENAME") && !kw(it, v, ":NEW-VERSION") => {
            if v.is_nil() {
                Action::Nil
            } else if kw(it, v, ":ERROR") {
                Action::Err
            } else if kw(it, v, ":OVERWRITE") {
                Action::Over
            } else if kw(it, v, ":APPEND") {
                Action::Append
            } else if kw(it, v, ":SUPERSEDE") || kw(it, v, ":RENAME-AND-DELETE") {
                Action::Super
            } else {
                return invalid(v);
            }
        }
        _ => Action::Rename,
    };
    let nexist = match nexists {
        Some(Value::Nil) => Action::Nil,
        Some(v) if kw(it, v, ":ERROR") => Action::Err,
        Some(v) if kw(it, v, ":CREATE") => Action::Create,
        Some(v) => return invalid(v),
        None if (read && !write) || exist == Action::Over || exist == Action::Append => Action::Err,
        None if write => Action::Create,
        None => Action::Nil,
    };

    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(write)
        .open(&name)
        .ok();
    if let Some(file) = &mut f {
        if write {
            match exist {
                Action::Err => return crate::value::error("file exists", fname),
                Action::Rename => {
                    f = None;
                    if !rename_backup(&name) {
                        return crate::value::error("couldn't create backup file", fname);
                    }
                }
                Action::Append => {
                    let _ = file.seek(SeekFrom::End(0));
                }
                Action::Super => f = None,
                Action::Nil => return Ok(Value::Nil),
                _ => {}
            }
        }
    } else {
        match nexist {
            Action::Err => return crate::value::error("file does not exist", fname),
            Action::Nil => return Ok(Value::Nil),
            _ => {}
        }
    }
    let f = match f {
        Some(f) => f,
        None => std::fs::OpenOptions::new()
            .read(read)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&name)
            .or_else(|_| crate::value::error("couldn't create file", fname))?,
    };
    if !read && !write {
        return Ok(it.heap.alloc(Obj::Stream(Stream::Closed))); // probe
    }
    let disk = Disk {
        f,
        name: truename_of(&name),
        read,
        write,
        bsiz,
        unsigned,
        buf: Vec::new(),
        bpos: 0,
        back: None,
        col: 0,
    };
    Ok(it.heap.alloc(Obj::Stream(Stream::Disk(Box::new(disk)))))
}

/// C `xlgastream`: any stream argument.
fn any_stream(it: &Interp, v: Value) -> LResult {
    if it.is_stream(v) { Ok(v) } else { bad(v) }
}

fn disk(it: &mut Interp, s: Value) -> Option<&mut Disk> {
    match it.heap.get_mut(s) {
        Some(Obj::Stream(Stream::Disk(d))) => Some(d),
        _ => None,
    }
}

/// C `xclose`.
pub fn close(it: &mut Interp, args: &[Value]) -> LResult {
    let s = any_stream(it, one(args)?)?;
    let Some(Obj::Stream(st)) = it.heap.get_mut(s) else {
        unreachable!()
    };
    if matches!(st, Stream::Closed | Stream::Console) {
        return Ok(Value::Nil);
    }
    *st = Stream::Closed;
    Ok(it.s.t)
}

/// C `xfileposition`: `(file-position stream [pos])`, in elements for binary files.
pub fn file_position(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let s = any_stream(it, a.next()?)?;
    let pos = a.opt();
    a.done()?;
    if matches!(it.heap.get(s), Some(Obj::Stream(Stream::Closed))) {
        return crate::value::fail("file not open");
    }
    let (k_start, k_end, t) = (it.enter(":START"), it.enter(":END"), it.s.t);
    let Some(d) = disk(it, s) else {
        return Ok(Value::Nil);
    };
    let bsiz = d.bsiz.max(1) as i64;
    let Some(pos) = pos else {
        return Ok(Value::Fixnum(d.pos() as i64 / bsiz));
    };
    let to = match pos {
        _ if pos == k_end => SeekFrom::End(0),
        _ if pos == k_start => SeekFrom::Start(0),
        Value::Fixnum(n) => {
            let i = n * bsiz;
            if i < 0 || i as u64 > d.len() {
                return crate::value::error("position outside of file", pos);
            }
            SeekFrom::Start(i as u64)
        }
        _ => return bad(pos),
    };
    Ok(if d.seek(to) { t } else { Value::Nil })
}

/// C `xfilelength`.
pub fn file_length(it: &mut Interp, args: &[Value]) -> LResult {
    let s = any_stream(it, one(args)?)?;
    if matches!(it.heap.get(s), Some(Obj::Stream(Stream::Closed))) {
        return crate::value::fail("file not open");
    }
    Ok(disk(it, s).map_or(Value::Nil, |d| {
        Value::Fixnum((d.len() / d.bsiz.max(1) as u64) as i64)
    }))
}

fn binary_arg(it: &mut Interp, a: &mut Args, output: bool) -> LResult<(Value, usize, bool)> {
    let s = stream_arg(it, Some(a.next()?), output)?;
    match disk(it, s) {
        Some(d) if d.bsiz > 0 => Ok((s, d.bsiz, d.unsigned)),
        _ => crate::value::fail("not a binary file"),
    }
}

/// C `xrdbyte`: little-endian elements of `bsiz` bytes.
pub fn read_byte(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (s, bsiz, unsigned) = binary_arg(it, &mut a, false)?;
    let eof_error = a.opt().is_none_or(|v| !v.is_nil());
    let eof = a.opt().unwrap_or(Value::Nil);
    a.done()?;
    let mut bytes = Vec::with_capacity(bsiz);
    for _ in 0..bsiz {
        match it.getc(s) {
            Some(c) => bytes.push(c),
            None => return eof_value(eof_error, eof),
        }
    }
    let n = if unsigned {
        num_bigint::BigInt::from_bytes_le(num_bigint::Sign::Plus, &bytes)
    } else {
        num_bigint::BigInt::from_signed_bytes_le(&bytes)
    };
    Ok(it.mk(crate::number::int(n)))
}

/// C `xwrbyte`: the low `bsiz` bytes of the two's complement value.
pub fn write_byte(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let v = a.next()?;
    let n = match it.num(v) {
        Some(crate::number::Num::Fix(i)) => num_bigint::BigInt::from(i),
        Some(crate::number::Num::Big(b)) => b,
        _ => return bad(v),
    };
    let (s, bsiz, unsigned) = binary_arg(it, &mut a, true)?;
    a.done()?;
    if unsigned && n.sign() == num_bigint::Sign::Minus {
        return crate::value::error("Can't do unsigned write-byte of", v);
    }
    let fill = if n.sign() == num_bigint::Sign::Minus {
        0xff
    } else {
        0
    };
    let mut bytes = n.to_signed_bytes_le();
    bytes.resize(bsiz, fill);
    it.put(s, &bytes);
    Ok(v)
}

fn stream_flag(it: &mut Interp, args: &[Value], f: fn(&Stream) -> bool) -> LResult {
    let s = any_stream(it, one(args)?)?;
    let Some(Obj::Stream(st)) = it.heap.get(s) else {
        unreachable!()
    };
    let b = f(st);
    Ok(crate::builtins::bool_val(it, b))
}

/// C `xopenstreamp`.
pub fn open_stream_p(it: &mut Interp, args: &[Value]) -> LResult {
    stream_flag(it, args, |s| !matches!(s, Stream::Closed))
}

/// C `xinputstreamp`.
pub fn input_stream_p(it: &mut Interp, args: &[Value]) -> LResult {
    stream_flag(it, args, |s| match s {
        Stream::Disk(d) => d.read,
        Stream::Pipe(p) => p.input.is_some(),
        Stream::Closed | Stream::Stdout { .. } => false,
        _ => true,
    })
}

/// C `xoutputstreamp`.
pub fn output_stream_p(it: &mut Interp, args: &[Value]) -> LResult {
    stream_flag(it, args, |s| match s {
        Stream::Disk(d) => d.write,
        Stream::Pipe(p) => p.input.is_none(),
        Stream::Closed | Stream::Stdin | Stream::File(_) => false,
        _ => true,
    })
}

/// C `xtruename`.
pub fn truename(it: &mut Interp, args: &[Value]) -> LResult {
    let name = file_name(it, one(args)?)?;
    Ok(it.make_string(&latin1(truename_of(&name).as_bytes())))
}

/// C `xdeletefile`: a file stream is closed first. Only a permission error fails.
pub fn delete_file(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let name = match it.heap.get_mut(v) {
        Some(Obj::Stream(st @ Stream::Disk(_))) => {
            let Stream::Disk(d) = std::mem::replace(st, Stream::Closed) else {
                unreachable!()
            };
            d.name
        }
        _ => file_name(it, v)?,
    };
    match std::fs::remove_file(&name) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            crate::value::error("cannot delete file", v)
        }
        _ => Ok(it.s.t),
    }
}

/// C `xsystem`: T on exit status 0, else the status.
pub fn system(it: &mut Interp, args: &[Value]) -> LResult {
    let cmd = string_arg(it, one(args)?)?;
    match crate::os::system(&utf8(&cmd)) {
        Ok(0) => Ok(it.s.t),
        Ok(n) => Ok(Value::Fixnum(n as i64)),
        Err(_) => crate::value::fail("error in system call"),
    }
}

/// C `xgetkey`: `(get-key)`, the code of one key pressed in the terminal
/// (os.rs) or in the graphics window; with stdin redirected and no window,
/// the next byte of stdin (-1 at end).
pub fn get_key(it: &mut Interp, args: &[Value]) -> LResult {
    Args::new(args).done()?;
    it.gfx.flush();
    let _ = io::stdout().flush();
    let g = &mut it.gfx;
    let k = if it.stdin_tty {
        crate::os::get_key(&mut || g.key(false))
    } else {
        g.key(true)
    };
    Ok(Value::Fixnum(match k {
        Some(k) => k,
        None => it.stdin.getc().map_or(-1, i64::from),
    }))
}

/// C `xtranscript`: `(dribble [file])` closes the current transcript and opens
/// a new one; T when a transcript is open.
pub fn dribble(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let name = a.opt().map(|v| file_name(it, v)).transpose()?;
    a.done()?;
    it.transcript = name.and_then(|n| File::create(n).ok());
    Ok(crate::builtins::bool_val(it, it.transcript.is_some()))
}

/// C `Prim_POPEN`: `(popen command &key :direction)`, :input (default) or :output.
pub fn popen(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let cmd = file_name(it, a.next()?)?;
    let [dir] = a.keys(it, [":DIRECTION"])?;
    let write = match dir {
        None => false,
        Some(d) if d == it.enter(":INPUT") => false,
        Some(d) if d == it.enter(":OUTPUT") => true,
        Some(d) => return crate::value::error("bad direction", d),
    };
    let Ok(mut child) = crate::os::popen(&cmd, write) else {
        return crate::value::fail("error opening pipe");
    };
    let input = child.stdout.take().map(|o| Input::new(BufReader::new(o)));
    let name = truename_of(&cmd);
    let pipe = Pipe {
        child,
        input,
        name,
        col: 0,
    };
    Ok(it.heap.alloc(Obj::Stream(Stream::Pipe(Box::new(pipe)))))
}

/// C `Prim_PCLOSE`: close the pipe and wait; T on exit status 0, else the status.
pub fn pclose(it: &mut Interp, args: &[Value]) -> LResult {
    let s = any_stream(it, one(args)?)?;
    let Some(Obj::Stream(st)) = it.heap.get_mut(s) else {
        unreachable!()
    };
    match st {
        Stream::Closed => return Ok(Value::Nil),
        Stream::Pipe(_) => {}
        _ => return crate::value::fail("<stream> has not been opened with popen"),
    }
    let Stream::Pipe(mut p) = std::mem::replace(st, Stream::Closed) else {
        unreachable!()
    };
    p.child.stdin = None; // close the pipe: the child sees end of input
    drop(p.input.take());
    match p.child.wait().map(|s| s.code().unwrap_or(-1)) {
        Ok(0) => Ok(it.s.t),
        Ok(n) => Ok(Value::Fixnum(n as i64)),
        Err(_) => Ok(Value::Fixnum(-1)),
    }
}
