//! `xlisp --lint [--forbid=a,b] file...`: static checks of Lisp files, for the
//! VS Code extension and the command line (not in C). One line per finding:
//! `file:line:column: error|warning: message`.
//!
//! The reader records where each list starts. A first pass defines what the
//! files define: DEFUN, DEFMACRO and DEFSTRUCT are evaluated (also when a user
//! macro such as DEFUN-TCO expands to them), global variables are only noted
//! (DEFVAR, DEFCONSTANT and top-level SETQ values are not evaluated), and
//! `(load "file")` does the same for the definitions of that file. Nothing
//! else of the program runs. A second pass walks the code, expanding macros,
//! and reports read errors, undefined functions and variables, calls of Lisp
//! functions with a wrong number of arguments, and the forbidden forms.
//! ponytail: the arity of built-in (Rust) functions is not known, so it is not checked.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::builtins::{Kind, TABLE};
use crate::interp::Interp;
use crate::io::{Stream, latin1, utf8};
use crate::value::{Obj, Ref, Unwind, Value};

/// Where the lists of the file being read start (set while lint reads it).
pub struct Positions {
    stream: Value,
    total: usize,
    at: HashMap<Ref, usize>,
}

impl Interp {
    /// The offset of the `(` just read, when lint is reading `inp`.
    pub(crate) fn lint_offset(&self, inp: Value) -> Option<usize> {
        let p = self.lint.as_ref().filter(|p| p.stream == inp)?;
        match self.heap.get(inp) {
            Some(Obj::Stream(Stream::Unnamed(q))) => Some(p.total - q.len() - 1),
            _ => None,
        }
    }

    pub(crate) fn lint_mark(&mut self, list: Value, at: Option<usize>) {
        if let (Some(at), Value::Obj(r), Some(p)) = (at, list, self.lint.as_mut()) {
            p.at.insert(r, at);
        }
    }
}

/// Minimum and maximum (None: any) number of arguments.
type Arity = (usize, Option<usize>);

#[derive(Default)]
struct Scope {
    vars: Vec<Value>,
    /// Local functions; None for MACROLET macros (their calls are not checked).
    funs: Vec<(Value, Option<Arity>)>,
}

impl Scope {
    fn fun(&self, name: Value) -> Option<Option<Arity>> {
        self.funs
            .iter()
            .rev()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| *a)
    }
}

struct Linter {
    forbid: HashSet<Vec<u8>>,
    /// Global variables the files define.
    known: HashSet<Ref>,
    /// Functions defined inside other forms, as `(let (...) (defun f ...))`.
    funs: HashMap<Ref, Arity>,
    /// Functions of the library files not loaded by init.lsp: name -> file.
    library: HashMap<Vec<u8>, &'static str>,
    /// Files already scanned for definitions.
    visited: HashSet<PathBuf>,
    pos: HashMap<Ref, usize>,
    diags: Vec<(usize, bool, String)>,
    /// Argument counts of the built-in functions, from the glossary.
    builtins: HashMap<Vec<u8>, Arity>,
    /// The file being reported (Latin-1).
    text: Vec<u8>,
}

/// Lint `files`; returns the exit code (1 if there were errors).
pub fn run(it: &mut Interp, files: &[String], forbid: &[String]) -> i32 {
    // ponytail: no collection while linting, so the recorded positions stay
    // valid; a lint run allocates little.
    it.gc_threshold = usize::MAX;
    it.gc_stress = false;
    let be = it.s.breakenable;
    it.set_value(be, Value::Nil);
    let mut errors = false;
    let library = library();
    let builtins = glossary_arities();
    for f in files {
        let mut l = Linter {
            forbid: forbid
                .iter()
                .map(|s| latin1(s.to_uppercase().as_bytes()))
                .collect(),
            known: HashSet::new(),
            funs: HashMap::new(),
            library: library.clone(),
            visited: HashSet::new(),
            pos: HashMap::new(),
            diags: Vec::new(),
            builtins: builtins.clone(),
            text: Vec::new(),
        };
        let text = match std::fs::read(f) {
            Ok(b) => latin1(&b),
            Err(e) => {
                println!("{f}:1:1: error: {e}");
                errors = true;
                continue;
            }
        };
        l.text = text.clone();
        l.file(it, &text, Path::new(f));
        l.diags.sort_by_key(|d| d.0);
        for (off, error, msg) in &l.diags {
            let (line, col) = line_col(&text, *off);
            let sev = if *error { "error" } else { "warning" };
            println!("{f}:{line}:{col}: {sev}: {msg}");
            errors |= error;
        }
    }
    i32::from(errors)
}

/// The functions and macros the usual library files define, to tell where
/// an undefined function is (a text search for `(defun name` / `(defmacro name`).
fn library() -> HashMap<Vec<u8>, &'static str> {
    let mut map = HashMap::new();
    let files = [
        "common.lsp",
        "common2.lsp",
        "classes.lsp",
        "collections.lsp",
        "loop.lsp",
        "pp.lsp",
        "step.lsp",
    ];
    for (name, text) in crate::io::EMBEDDED
        .iter()
        .filter(|(n, _)| files.contains(n))
    {
        let text = text.to_ascii_uppercase();
        for def in [&b"(DEFUN "[..], b"(DEFMACRO "] {
            for (i, _) in text
                .windows(def.len())
                .enumerate()
                .filter(|(_, w)| *w == def)
            {
                let rest = &text[i + def.len()..];
                let end = rest
                    .iter()
                    .position(|c| c.is_ascii_whitespace() || b"()".contains(c));
                map.entry(rest[..end.unwrap_or(0)].to_vec())
                    .or_insert(*name);
            }
        }
    }
    map
}

/// 1-based line and column of a byte offset (one byte is one character).
fn line_col(text: &[u8], off: usize) -> (usize, usize) {
    let before = &text[..off.min(text.len())];
    let line = before.iter().filter(|&&c| c == b'\n').count() + 1;
    let start = before
        .iter()
        .rposition(|&c| c == b'\n')
        .map_or(0, |i| i + 1);
    (line, off - start + 1)
}

/// The first character of the next expression at or after `off`.
fn skip_blank(text: &[u8], mut off: usize) -> usize {
    while off < text.len() {
        match text[off] {
            b';' => {
                off += text[off..]
                    .iter()
                    .position(|&c| c == b'\n')
                    .unwrap_or(text.len() - off)
            }
            c if c.is_ascii_whitespace() => off += 1,
            _ => break,
        }
    }
    off
}

fn error_text(it: &mut Interp, e: &Unwind) -> String {
    match e {
        Unwind::Error { msg, arg: Some(a) } => {
            let a = it.print_to_vec(*a, true).unwrap_or_default();
            format!("{msg} - {}", utf8(&a))
        }
        Unwind::Error { msg, arg: None } => msg.clone(),
        _ => "non-local exit".into(),
    }
}

impl Linter {
    fn warn(&mut self, off: usize, msg: String) {
        if !self.diags.iter().any(|d| d.0 == off && d.2 == msg) {
            self.diags.push((off, false, msg));
        }
    }

    fn error(&mut self, off: usize, msg: String) {
        self.diags.push((off, true, msg));
    }

    /// Read every expression of `text`, defining what each one defines before
    /// reading the next (as LOAD does: IN-PACKAGE changes how the rest reads).
    /// On a read error, report it (when `report`) and stop there.
    fn read(
        &mut self,
        it: &mut Interp,
        text: &[u8],
        dir: &Path,
        report: bool,
    ) -> Vec<(Value, usize)> {
        let pkg = it.s.package;
        let old_pack = it.value(pkg);
        let strm = it.make_ustream(text);
        it.lint = Some(Positions {
            stream: strm,
            total: text.len(),
            at: HashMap::new(),
        });
        let mut forms = Vec::new();
        loop {
            let start = skip_blank(text, text.len() - self.remaining(it, strm));
            match it.read(strm) {
                Ok(Some(v)) => {
                    // Positions are not recorded while definitions are evaluated.
                    let p = it.lint.take();
                    self.define(it, v, dir, report.then_some(start));
                    it.lint = p;
                    forms.push((v, start));
                }
                Ok(None) => break,
                Err(e) => {
                    let now = text.len() - self.remaining(it, strm);
                    let msg = error_text(it, &e);
                    if report {
                        if msg.starts_with("EOF") {
                            self.error(
                                start,
                                "this expression is not closed: missing ')' or '\"'".into(),
                            );
                        } else if msg.starts_with("misplaced close paren") {
                            self.error(now.saturating_sub(1), "unexpected ')'".into());
                        } else {
                            self.error(start, msg);
                        }
                    }
                    break;
                }
            }
        }
        if let Some(p) = it.lint.take()
            && report
        {
            self.pos = p.at;
        }
        it.set_value(pkg, old_pack);
        forms
    }

    fn remaining(&self, it: &Interp, strm: Value) -> usize {
        match it.heap.get(strm) {
            Some(Obj::Stream(Stream::Unnamed(q))) => q.len(),
            _ => 0,
        }
    }

    fn file(&mut self, it: &mut Interp, text: &[u8], path: &Path) {
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        if let Ok(p) = path.canonicalize() {
            self.visited.insert(p);
        }
        let forms = self.read(it, text, &dir, true);
        for (f, off) in forms {
            self.form(it, f, off, &mut Scope::default());
        }
    }

    // --- first pass: definitions ---

    /// `off` is the form's position, None in a loaded file (not reported).
    fn define(&mut self, it: &mut Interp, f: Value, dir: &Path, off: Option<usize>) {
        if !it.is_cons(f) || !it.is_symbol(it.car(f)) {
            return;
        }
        let head = it.car(f);
        let args = it.list_items(it.cdr(f));
        match it.symbol_name(head) {
            b"DEFUN" | b"DEFMACRO" | b"DEFSTRUCT" => {
                if let Err(e) = it.eval(f) {
                    let msg = error_text(it, &e);
                    if let Some(off) = off {
                        self.error(off, msg);
                    }
                }
            }
            b"IN-PACKAGE" | b"MAKE-PACKAGE" | b"DEFPACKAGE" | b"USE-PACKAGE" | b"EXPORT"
            | b"IMPORT" | b"SHADOW" | b"PROVIDE" => {
                let _ = it.eval(f);
            }
            b"DEFVAR" | b"DEFPARAMETER" | b"DEFCONSTANT" => self.note_var(args.first()),
            b"SETQ" | b"SETF" | b"PSETQ" | b"PSETF" => {
                args.iter().step_by(2).for_each(|v| self.note_var(Some(v)))
            }
            b"PROGN" => args.into_iter().for_each(|a| self.define(it, a, dir, off)),
            b"LOAD" | b"REQUIRE" => {
                // (load "file"), (require 'name) or (require "name")
                let mut a = args.first().copied().unwrap_or(Value::Nil);
                if it.is_cons(a) && it.car(a) == it.s.quote {
                    a = it.car(it.cdr(a));
                }
                let name = match it.heap.get(a) {
                    Some(Obj::Str(s)) => Some(utf8(s)),
                    Some(Obj::Symbol(_)) if !a.is_nil() => {
                        Some(utf8(it.symbol_name(a)).to_lowercase())
                    }
                    _ => None,
                };
                if let Some(name) = name {
                    self.load(it, &name, dir, off);
                }
            }
            _ => match it.macroexpand_1(f) {
                Ok(Some(e)) => self.define(it, e, dir, off),
                _ => self.note_defuns(it, f),
            },
        }
    }

    /// DEFUNs inside a form that is not evaluated: note their names.
    fn note_defuns(&mut self, it: &Interp, f: Value) {
        let mut l = f;
        while it.is_cons(l) {
            self.note_defuns(it, it.car(l));
            l = it.cdr(l);
        }
        if it.is_cons(f) {
            let items = it.list_items(f);
            if let [h, Value::Obj(name), ll, ..] = items[..]
                && it.is_symbol(h)
                && matches!(it.symbol_name(h), b"DEFUN" | b"DEFMACRO")
            {
                self.funs.insert(name, arity(it, ll));
            }
        }
    }

    fn note_var(&mut self, v: Option<&Value>) {
        if let Some(Value::Obj(r)) = v {
            self.known.insert(*r);
        }
    }

    /// `(load name)`: a file next to the one being linted (as LOAD finds it,
    /// see io.rs) is scanned for definitions; anything else, such as
    /// common.lsp, is a library file and is loaded.
    fn load(&mut self, it: &mut Interp, name: &str, dir: &Path, off: Option<usize>) {
        let candidates = [dir.join(name), dir.join(format!("{name}.lsp"))];
        if let Some(p) = candidates.iter().find(|p| p.is_file()) {
            let Ok(p) = p.canonicalize() else { return };
            if !self.visited.insert(p.clone()) {
                return;
            }
            let Ok(bytes) = std::fs::read(&p) else { return };
            let sub = p.parent().unwrap_or(Path::new("")).to_path_buf();
            self.read(it, &latin1(&bytes), &sub, false);
            return;
        }
        if !matches!(it.load(name, false, false), Ok(true))
            && let Some(off) = off
        {
            self.warn(off, format!("can't load file \"{name}\""));
        }
    }

    // --- second pass: the code ---

    fn forms(&mut self, it: &mut Interp, list: Value, off: usize, sc: &mut Scope) {
        for f in it.list_items(list) {
            self.form(it, f, off, sc);
        }
    }

    fn form(&mut self, it: &mut Interp, f: Value, off: usize, sc: &mut Scope) {
        if it.is_symbol(f) {
            return self.var(it, f, off, sc);
        }
        if !it.is_cons(f) {
            return;
        }
        let off = match f {
            Value::Obj(r) => self.pos.get(&r).copied().unwrap_or(off),
            _ => off,
        };
        let (head, args) = (it.car(f), it.cdr(f));
        if it.is_cons(head) && it.car(head) == it.s.lambda {
            self.lambda(it, it.cdr(head), off, sc);
            return self.forms(it, args, off, sc);
        }
        if !it.is_symbol(head) {
            let h = utf8(&it.print_to_vec(head, true).unwrap_or_default());
            return self.error(off, format!("bad function - {h}"));
        }
        let name = it.symbol_name(head).to_vec();
        let lname = utf8(&name).to_lowercase();
        if self.forbid.contains(&name) {
            self.error(off, format!("{lname} is not allowed"));
        }
        let nargs = it.list_items(args).len();
        if let Some(local) = sc.fun(head) {
            if let Some(ar) = local {
                self.arity(off, &lname, ar, nargs);
                self.forms(it, args, off, sc);
            }
            return;
        }
        enum F {
            Macro,
            Fun(Value),
            Special,
            Other,
            Unbound,
        }
        let fun = it.function(head);
        let kind = match it.heap.get(fun) {
            Some(Obj::Closure(c)) if c.is_macro => F::Macro,
            Some(Obj::Closure(c)) => F::Fun(c.lambda),
            Some(Obj::Subr(id)) if matches!(TABLE[*id as usize].kind, Kind::FSubr(_)) => F::Special,
            _ if matches!(fun, Value::Unbound) => F::Unbound,
            _ => F::Other,
        };
        match kind {
            F::Macro => match it.macroexpand_1(f) {
                Ok(Some(e)) => self.form(it, e, off, sc),
                Ok(None) => {}
                Err(e) => {
                    let msg = error_text(it, &e);
                    self.warn(off, format!("error expanding macro {lname}: {msg}"));
                }
            },
            F::Fun(ll) => {
                let ar = arity(it, ll);
                self.arity(off, &lname, ar, nargs);
                self.forms(it, args, off, sc);
            }
            F::Special => self.special(it, &name, args, off, sc),
            F::Other => {
                if let Some(&ar) = self.builtins.get(&name) {
                    self.arity(off, &lname, ar, nargs);
                }
                self.forms(it, args, off, sc)
            }
            F::Unbound => {
                match head {
                    Value::Obj(r) if self.funs.contains_key(&r) => {
                        let ar = self.funs[&r];
                        self.arity(off, &lname, ar, nargs);
                    }
                    _ => self.undefined(off, &name),
                }
                self.forms(it, args, off, sc);
            }
        }
    }

    fn undefined(&mut self, off: usize, name: &[u8]) {
        let lname = utf8(name).to_lowercase();
        let msg = match self.library.get(name) {
            Some(file) => {
                let stem = file.trim_end_matches(".lsp");
                format!("undefined function {lname}: it is in {file}, add (load \"{stem}\")")
            }
            None => format!("undefined function {lname}"),
        };
        self.warn(off, msg);
    }

    fn arity(&mut self, off: usize, name: &str, (min, max): Arity, n: usize) {
        if n < min {
            self.warn(
                off,
                format!(
                    "too few arguments to {name}: {n}, expects {}",
                    expects(min, max)
                ),
            );
        } else if max.is_some_and(|m| n > m) {
            self.warn(
                off,
                format!(
                    "too many arguments to {name}: {n}, expects {}",
                    expects(min, max)
                ),
            );
        }
    }

    /// A variable reference (or assignment).
    fn var(&mut self, it: &mut Interp, v: Value, off: usize, sc: &Scope) {
        let known = v.is_nil()
            || v == it.s.t
            || it.is_keyword(v)
            || it.is_constant(v)
            || sc.vars.contains(&v)
            || !matches!(it.value(v), Value::Unbound)
            || matches!(v, Value::Obj(r) if self.known.contains(&r));
        if !known {
            let name = utf8(it.symbol_name(v)).to_lowercase();
            let at = find_symbol(&self.text, off, it.symbol_name(v)).unwrap_or(off);
            self.warn(at, format!("undefined variable {name}"));
        }
    }

    /// `(lambda-list body...)`: the parameters are bound in the defaults and the body.
    fn lambda(&mut self, it: &mut Interp, list: Value, off: usize, sc: &mut Scope) {
        if !it.is_cons(list) {
            return;
        }
        let n = sc.vars.len();
        let mut init = false;
        for p in it.list_items(it.car(list)) {
            if it.is_symbol(p) {
                if it.symbol_name(p).starts_with(b"&") {
                    init = !matches!(it.symbol_name(p), b"&REST");
                } else {
                    sc.vars.push(p);
                }
            } else if init && it.is_cons(p) {
                // (var [default [supplied-p]]), for &key also ((:key var) ...)
                let items = it.list_items(p);
                if let Some(&d) = items.get(1) {
                    self.form(it, d, off, sc);
                }
                let var = if it.is_cons(items[0]) {
                    it.car(it.cdr(items[0]))
                } else {
                    items[0]
                };
                sc.vars.push(var);
                sc.vars.extend(items.get(2).copied());
            }
        }
        self.forms(it, it.cdr(list), off, sc);
        sc.vars.truncate(n);
    }

    /// TAGBODY body: the symbols are tags.
    fn tagbody(&mut self, it: &mut Interp, list: Value, off: usize, sc: &mut Scope) {
        for f in it.list_items(list) {
            if it.is_cons(f) {
                self.form(it, f, off, sc);
            }
        }
    }

    /// The comma forms of a backquote template.
    fn backquote(&mut self, it: &mut Interp, t: Value, off: usize, sc: &mut Scope) {
        if !it.is_cons(t) {
            return;
        }
        let head = it.car(t);
        if head == it.s.comma || head == it.s.comma_at {
            self.form(it, it.car(it.cdr(t)), off, sc);
        } else if head != it.s.backquote {
            self.backquote(it, head, off, sc);
            self.backquote(it, it.cdr(t), off, sc);
        }
    }

    /// A special form (FSUBR): which parts are evaluated, and what they bind.
    fn special(&mut self, it: &mut Interp, name: &[u8], args: Value, off: usize, sc: &mut Scope) {
        let items = it.list_items(args);
        let first = items.first().copied().unwrap_or(Value::Nil);
        let rest = if it.is_cons(args) {
            it.cdr(args)
        } else {
            Value::Nil
        };
        match name {
            b"QUOTE" | b"GO" | b"DEFSTRUCT" | b"IN-PACKAGE" | b"TRACE" | b"UNTRACE" => {}
            b"FUNCTION" => {
                if it.is_cons(first) && it.car(first) == it.s.lambda {
                    self.lambda(it, it.cdr(first), off, sc);
                } else if it.is_symbol(first)
                    && sc.fun(first).is_none()
                    && matches!(it.function(first), Value::Unbound)
                    && !matches!(first, Value::Obj(r) if self.funs.contains_key(&r))
                {
                    let n = it.symbol_name(first).to_vec();
                    self.undefined(off, &n);
                }
            }
            b"BACKQUOTE" => self.backquote(it, first, off, sc),
            b"LAMBDA" => self.lambda(it, args, off, sc),
            b"DEFUN" | b"DEFMACRO" => self.lambda(it, rest, off, sc),
            b"DEFVAR" | b"DEFPARAMETER" | b"DEFCONSTANT" | b"BLOCK" | b"RETURN-FROM" => {
                self.forms(it, rest, off, sc)
            }
            b"SETQ" | b"PSETQ" => {
                for (i, &x) in items.iter().enumerate() {
                    if i % 2 == 1 || !it.is_symbol(x) {
                        self.form(it, x, off, sc);
                    } else {
                        self.var(it, x, off, sc);
                    }
                }
            }
            b"COND" => items.iter().for_each(|&c| self.forms(it, c, off, sc)),
            b"CASE" => {
                self.form(it, first, off, sc);
                for c in it.list_items(rest) {
                    if it.is_cons(c) {
                        self.forms(it, it.cdr(c), off, sc);
                    }
                }
            }
            b"LET" | b"LET*" | b"PROG" | b"PROG*" => {
                let star = name.ends_with(b"*");
                let n = sc.vars.len();
                let mut later = Vec::new();
                for b in it.list_items(first) {
                    let (var, init) = if it.is_cons(b) {
                        (it.car(b), it.car(it.cdr(b)))
                    } else {
                        (b, Value::Nil)
                    };
                    self.form(it, init, off, sc);
                    if star {
                        sc.vars.push(var)
                    } else {
                        later.push(var)
                    }
                }
                sc.vars.extend(later);
                if name.starts_with(b"PROG") {
                    self.tagbody(it, rest, off, sc);
                } else {
                    self.forms(it, rest, off, sc);
                }
                sc.vars.truncate(n);
            }
            b"FLET" | b"LABELS" | b"MACROLET" => {
                let n = sc.funs.len();
                let defs = it.list_items(first);
                let local = |it: &Interp, d: Value| {
                    let ar = (name != b"MACROLET").then(|| arity(it, it.car(it.cdr(d))));
                    (it.car(d), ar)
                };
                if name == b"LABELS" {
                    for &d in &defs {
                        let l = local(it, d);
                        sc.funs.push(l);
                    }
                }
                if name != b"MACROLET" {
                    for &d in &defs {
                        self.lambda(it, it.cdr(d), off, sc);
                    }
                }
                if name != b"LABELS" {
                    for &d in &defs {
                        let l = local(it, d);
                        sc.funs.push(l);
                    }
                }
                self.forms(it, rest, off, sc);
                sc.funs.truncate(n);
            }
            b"TAGBODY" => self.tagbody(it, args, off, sc),
            b"DO" | b"DO*" => {
                let star = name == b"DO*";
                let n = sc.vars.len();
                let specs = it.list_items(first);
                let mut later = Vec::new();
                for &s in &specs {
                    let (var, init) = if it.is_cons(s) {
                        (it.car(s), it.car(it.cdr(s)))
                    } else {
                        (s, Value::Nil)
                    };
                    self.form(it, init, off, sc);
                    if star {
                        sc.vars.push(var)
                    } else {
                        later.push(var)
                    }
                }
                sc.vars.extend(later);
                for &s in &specs {
                    if it.is_cons(s) {
                        let step = it.cdr(it.cdr(s));
                        self.forms(it, step, off, sc);
                    }
                }
                if let Some(&end) = items.get(1) {
                    self.forms(it, end, off, sc);
                }
                let body = if it.is_cons(rest) {
                    it.cdr(rest)
                } else {
                    Value::Nil
                };
                self.tagbody(it, body, off, sc);
                sc.vars.truncate(n);
            }
            b"DOLIST" | b"DOTIMES" => {
                let spec = it.list_items(first);
                if let Some(&l) = spec.get(1) {
                    self.form(it, l, off, sc);
                }
                let n = sc.vars.len();
                sc.vars.extend(spec.first().copied());
                for &r in spec.iter().skip(2) {
                    self.form(it, r, off, sc);
                }
                self.tagbody(it, rest, off, sc);
                sc.vars.truncate(n);
            }
            _ => self.forms(it, args, off, sc),
        }
    }
}

/// The number of arguments a lambda list takes.
fn arity(it: &Interp, ll: Value) -> Arity {
    let (mut req, mut opt, mut any, mut mode) = (0, 0, false, b"" as &[u8]);
    for p in it.list_items(ll) {
        if it.is_symbol(p) && it.symbol_name(p).starts_with(b"&") {
            mode = it.symbol_name(p);
            any |= matches!(mode, b"&REST" | b"&KEY" | b"&BODY");
            continue;
        }
        match mode {
            b"" => req += 1,
            b"&OPTIONAL" => opt += 1,
            _ => {}
        }
    }
    (req, (!any).then_some(req + opt))
}

fn expects(min: usize, max: Option<usize>) -> String {
    match max {
        Some(m) if m == min => format!("{min}"),
        Some(m) => format!("{min} to {m}"),
        None => format!("at least {min}"),
    }
}

/// Where the symbol `name` (upper case) is first written at or after `off`,
/// outside strings and comments; None if not found.
fn find_symbol(text: &[u8], off: usize, name: &[u8]) -> Option<usize> {
    let delim = |c: u8| c.is_ascii_whitespace() || b"()'`,\";|".contains(&c);
    let mut i = off;
    while i < text.len() {
        match text[i] {
            b';' => {
                i += text[i..].iter().position(|&c| c == b'\n')?;
            }
            b'"' => {
                i += 1;
                while i < text.len() && text[i] != b'"' {
                    i += if text[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            c if delim(c) => i += 1,
            _ => {
                let end = text[i..]
                    .iter()
                    .position(|&c| delim(c))
                    .map_or(text.len(), |n| i + n);
                if text[i..end].eq_ignore_ascii_case(name) {
                    return Some(i);
                }
                i = end;
            }
        }
    }
    None
}

/// Argument counts of the functions documented in the glossary, from their
/// signatures: `<x>` is required, `[...]` optional, `<x>...` and `&key`
/// any number more. Names with several signatures get the loosest count.
fn glossary_arities() -> HashMap<Vec<u8>, Arity> {
    let mut map: HashMap<Vec<u8>, Arity> = HashMap::new();
    let text = include_str!("../req/lsp/glos.txt");
    for line in text.lines().filter(|l| l.starts_with('(')) {
        // The signature ends at the `)` that closes the first `(`.
        let mut depth = 0;
        let Some(end) = line.find(|c| {
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            depth == 0
        }) else {
            continue;
        };
        let sig = &line[1..end];
        let (name, rest) = sig.split_once(' ').unwrap_or((sig, ""));
        let (mut min, mut max, mut brackets, mut braces) = (0, Some(0), 0, 0);
        let mut optional = false;
        let mut chars = rest.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            match c {
                '[' => brackets += 1,
                ']' => brackets -= 1,
                // `{<x>}`: any number; a bare `:key` is a keyword argument.
                '{' => (braces, max) = (braces + 1, None),
                '}' => braces -= 1,
                ':' => max = None,
                '&' if rest[i..].starts_with("&optional") => optional = true,
                '&' => max = None,
                '.' if rest[i..].starts_with("...") => {
                    max = None;
                    chars.nth(1);
                }
                '<' => {
                    while chars.next_if(|&(_, c)| c != '>').is_some() {}
                    chars.next();
                    let dots = rest[i..]
                        .find('>')
                        .is_some_and(|j| rest[i + j + 1..].starts_with("..."));
                    if dots || braces > 0 {
                        continue; // any number: counted by the dots or the braces
                    }
                    if brackets == 0 && !optional {
                        min += 1;
                    }
                    max = max.map(|m| m + 1);
                }
                _ => {}
            }
        }
        // The glossary is wrong here: VALUES takes any number, the divisor is optional.
        (min, max) = match name {
            "values" => (0, None),
            "truncate" | "round" | "floor" | "ceiling" => (1, Some(2)),
            _ => (min, max),
        };
        let name = name.to_ascii_uppercase().into_bytes();
        map.entry(name)
            .and_modify(|(lo, hi)| {
                *lo = (*lo).min(min);
                *hi = hi.zip(max).map(|(a, b)| a.max(b));
            })
            .or_insert((min, max));
    }
    map
}
