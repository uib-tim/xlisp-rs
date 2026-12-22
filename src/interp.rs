//! Interpreter state and basic data accessors (C: xlglob.c, xlinit.c, xldmem.c).

use std::io::{self, IsTerminal};

use crate::io::Input;
use crate::value::{Heap, Obj, Package, Symbol, Value};

/// Well-known symbols (C `s_*`, `k_*` and `lk_*` globals).
#[derive(Default)]
pub struct Syms {
    pub t: Value,
    pub quote: Value,
    pub function: Value,
    pub backquote: Value,
    pub comma: Value,
    pub comma_at: Value,
    pub lambda: Value,
    pub dot: Value,
    pub and: Value,
    pub or: Value,
    pub not: Value,
    pub readtable: Value,
    pub readtable_case: Value,
    pub print_case: Value,
    pub print_level: Value,
    pub print_length: Value,
    pub package: Value,
    pub read_suppress: Value,
    pub read_base: Value,
    pub print_base: Value,
    pub hash_table: Value,
    pub tracelist: Value,
    pub trace_output: Value,
    /// DEFSTRUCT: slot descriptions and print function properties, and the
    /// internal parameter names S and X of the generated functions.
    pub sslots: Value,
    pub prntfunc: Value,
    pub s: Value,
    pub x: Value,
    pub self_: Value,
    pub k_new: Value,
    pub k_isnew: Value,
    pub k_prin1: Value,
    pub gethash: Value,
    pub features: Value,
    pub breakenable: Value,
    pub evalhook: Value,
    pub applyhook: Value,
    pub displace_macros: Value,
    pub gensym_counter: Value,
    /// SETF places (C `s_car` & co.) and the DEFSETF properties `*SETF*`, `*SETF-LAMBDA*`.
    pub car: Value,
    pub cdr: Value,
    pub nth: Value,
    pub aref: Value,
    pub get: Value,
    pub symbol_value: Value,
    pub symbol_function: Value,
    pub symbol_plist: Value,
    pub setf: Value,
    pub setfl: Value,
    /// REPL history variables: `-`, `+ ++ +++`, `* ** ***`.
    pub minus: Value,
    pub plus: [Value; 3],
    pub star: [Value; 3],
    pub k_wspace: Value,
    pub k_const: Value,
    pub k_nmacro: Value,
    pub k_tmacro: Value,
    pub k_sescape: Value,
    pub k_mescape: Value,
    pub k_upcase: Value,
    pub k_downcase: Value,
    pub k_preserve: Value,
    pub k_invert: Value,
    pub k_capitalize: Value,
    pub k_allow_other_keys: Value,
    pub lk_optional: Value,
    pub lk_rest: Value,
    pub lk_key: Value,
    pub lk_allow_other_keys: Value,
    pub lk_aux: Value,
}

/// Dynamic context that a non-local exit can target (C `CONTXT` flags).
#[derive(Clone, Copy)]
pub enum Ctx {
    Catch(Value),
    Block(i64),
    Tagbody(i64),
}

/// State saved on entry to a construct and restored on exit, normal or not.
pub struct Saved {
    sp: usize,
    env: Value,
    fenv: Value,
    denv: Value,
    contexts: usize,
}

pub struct Interp {
    pub heap: Heap,
    pub packages: Vec<Value>,
    pub xlisp_pack: Value,
    pub keyword_pack: Value,
    pub user_pack: Value,
    /// The CLASS and OBJECT classes (object.rs).
    pub cls_class: Value,
    pub cls_object: Value,
    pub s: Syms,
    /// GC root stack: values that Rust code holds across evaluation (see gc.rs).
    pub stack: Vec<Value>,
    /// Lexical variable environment: list of frames, each a list of `(sym . value)`.
    pub env: Value,
    /// Lexical function environment (FLET, LABELS, MACROLET).
    pub fenv: Value,
    /// Dynamic bindings: list of `(sym . previous value)`, undone by `unbind_to`.
    pub denv: Value,
    pub contexts: Vec<Ctx>,
    pub next_id: i64,
    /// Current EVAL nesting, limited by `MAX_DEPTH`.
    pub depth: usize,
    pub gc_threshold: usize,
    /// Collect at every safe point (env XLISP_GC_STRESS): finds missing GC roots.
    pub gc_stress: bool,
    /// Standard input, shared by the console and stdin streams.
    pub stdin: Input,
    /// Stdin is a terminal (C `!redirectin`): prompts are shown.
    pub stdin_tty: bool,
    /// Console output column (C `lposition`).
    pub console_col: usize,
    /// Console output since the last newline: the prompt for line editing.
    pub console_line: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    /// C `xlresults`: the values of the last evaluation when it produced
    /// other than exactly one (VALUES, FLOOR, ...); `None` means a single
    /// value, the one returned. Reset by every atom and every subr that is
    /// not marked `mv` in the builtin table.
    pub results: Option<Vec<Value>>,
    /// Values met by the (pure) printer that print with Lisp code (objects
    /// with a `:PRIN1` method, structures with a print function):
    /// (offset in the output, value, print level). `print_to_vec` runs them.
    pub print_pending: std::cell::RefCell<Vec<(usize, Value, i64)>>,
    /// C `xltrcindent`: nesting of traced calls.
    pub trace_indent: usize,
    /// C `*PRESERVE-WHITESPACE*`: set by READ-PRESERVING-WHITESPACE.
    pub read_pw: bool,
    /// The graphics window (graphics.rs).
    pub gfx: crate::graphics::Graphics,
    /// Directory of the file being LOADed, searched for nested LOADs (not in C).
    pub load_dir: Option<std::path::PathBuf>,
    /// The stream LOAD reads a user file from, and its index in `pos_files`.
    pub load_pos: Option<(Value, u32)>,
    /// Where the lists read from user files start: (file, line). Kept for
    /// error messages; entries of freed lists are dropped by the GC.
    pub positions: std::collections::HashMap<crate::value::Ref, (u32, u32)>,
    pub pos_files: Vec<String>,
    /// `file:line` of the form that signalled the error being reported.
    pub err_loc: Option<String>,
    /// Stack height where the current break loop started: forms below it
    /// belong to the error that opened the loop.
    pub loc_base: usize,
    /// Set while `xlisp --lint` reads a file: where its lists start (lint.rs).
    pub lint: Option<crate::lint::Positions>,
    /// C `gccalls`, and `anodes` (only reported by ROOM).
    pub gc_count: i64,
    pub alloc_nodes: i64,
    /// C `tfp`: the DRIBBLE transcript, a copy of console input and output.
    pub transcript: Option<std::fs::File>,
    /// A workspace read by RESTORE, installed when the exit reaches the top level.
    pub pending_image: Option<crate::image::Image>,
    /// C `xldebug`: break loop nesting.
    pub debug_level: usize,
    /// `-b`: an error that would enter a break loop ends the program (C `batchmode`).
    pub batch: bool,
    /// Call frames for BAKTRACE (C `xlfp` chain), innermost last.
    pub frames: Vec<crate::debug::Frame>,
}

impl Interp {
    pub fn new() -> Self {
        let console_line = std::rc::Rc::default();
        let stdin_tty = io::stdin().is_terminal();
        let editor = stdin_tty
            .then(|| crate::io::LineEditor::new(std::rc::Rc::clone(&console_line)))
            .flatten();
        let stdin = match editor {
            Some(ed) => Input::new(ed),
            None => Input::new(io::stdin().lock()),
        };
        let mut it = Interp {
            heap: Heap::default(),
            packages: Vec::new(),
            xlisp_pack: Value::Nil,
            keyword_pack: Value::Nil,
            user_pack: Value::Nil,
            cls_class: Value::Nil,
            cls_object: Value::Nil,
            s: Syms::default(),
            stack: Vec::new(),
            env: Value::Nil,
            fenv: Value::Nil,
            denv: Value::Nil,
            contexts: Vec::new(),
            next_id: 0,
            depth: 0,
            results: None,
            print_pending: Default::default(),
            trace_indent: 0,
            read_pw: false,
            gfx: Default::default(),
            load_dir: None,
            load_pos: None,
            positions: Default::default(),
            pos_files: Vec::new(),
            err_loc: None,
            loc_base: 0,
            lint: None,
            debug_level: 0,
            pending_image: None,
            transcript: None,
            gc_count: 0,
            alloc_nodes: 2000,
            batch: false,
            frames: Vec::new(),
            gc_threshold: crate::gc::MIN_THRESHOLD,
            gc_stress: std::env::var_os("XLISP_GC_STRESS").is_some(),
            stdin,
            stdin_tty,
            console_col: 0,
            console_line,
        };
        it.init_packages();
        it.init_symbols();
        it.init_readtable();
        it.init_streams();
        it.init_builtins();
        it.init_objects();
        it.init_random();
        crate::os::init_clock();
        // C `xlinit`: other constants.
        // VERSION follows the xlisp-rs version in Cargo.toml (C: 3.05), so init.lsp
        // prints e.g. "XLISP-PLUS 4.00" and adds the feature :V400.
        let major = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0);
        let minor = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0);
        let version = it.cons(Value::Fixnum(major), Value::Fixnum(minor));
        for (name, v) in [
            (
                "INTERNAL-TIME-UNITS-PER-SECOND",
                Value::Fixnum(crate::os::TICKS_PER_SECOND),
            ),
            ("PI", Value::Flonum(std::f64::consts::PI)),
            ("VERSION", version),
        ] {
            let sym = it.enter(name);
            it.set_special(sym, v);
            it.symbol_mut(sym).unwrap().constant = true;
        }
        it
    }

    /// C `xlsymbols`: enter the well-known symbols and set their initial values.
    fn init_symbols(&mut self) {
        let t = self.enter("T");
        self.set_value(t, t);
        let s = Syms {
            t,
            quote: self.enter("QUOTE"),
            function: self.enter("FUNCTION"),
            backquote: self.enter("BACKQUOTE"),
            comma: self.enter("COMMA"),
            comma_at: self.enter("COMMA-AT"),
            lambda: self.enter("LAMBDA"),
            dot: self.enter("."),
            and: self.enter("AND"),
            or: self.enter("OR"),
            not: self.enter("NOT"),
            readtable: self.enter("*READTABLE*"),
            readtable_case: self.enter("*READTABLE-CASE*"),
            print_case: self.enter("*PRINT-CASE*"),
            print_level: self.enter("*PRINT-LEVEL*"),
            print_length: self.enter("*PRINT-LENGTH*"),
            package: self.enter("*PACKAGE*"),
            read_suppress: self.enter("*READ-SUPPRESS*"),
            read_base: self.enter("*READ-BASE*"),
            print_base: self.enter("*PRINT-BASE*"),
            hash_table: self.enter("HASH-TABLE"),
            tracelist: self.enter("*TRACELIST*"),
            trace_output: self.enter("*TRACE-OUTPUT*"),
            sslots: self.enter("*STRUCT-SLOTS*"),
            prntfunc: self.enter("*STRUCT-PRINT-FUNCTION*"),
            s: self.intern(b"S", self.xlisp_pack),
            x: self.intern(b"X", self.xlisp_pack),
            self_: self.enter("SELF"),
            k_new: self.enter(":NEW"),
            k_isnew: self.enter(":ISNEW"),
            k_prin1: self.enter(":PRIN1"),
            gethash: self.enter("GETHASH"),
            features: self.enter("*FEATURES*"),
            breakenable: self.enter("*BREAKENABLE*"),
            evalhook: self.enter("*EVALHOOK*"),
            applyhook: self.enter("*APPLYHOOK*"),
            displace_macros: self.enter("*DISPLACE-MACROS*"),
            gensym_counter: self.enter("*GENSYM-COUNTER*"),
            car: self.enter("CAR"),
            cdr: self.enter("CDR"),
            nth: self.enter("NTH"),
            aref: self.enter("AREF"),
            get: self.enter("GET"),
            symbol_value: self.enter("SYMBOL-VALUE"),
            symbol_function: self.enter("SYMBOL-FUNCTION"),
            symbol_plist: self.enter("SYMBOL-PLIST"),
            setf: self.enter("*SETF*"),
            setfl: self.enter("*SETF-LAMBDA*"),
            minus: self.enter("-"),
            plus: [self.enter("+"), self.enter("++"), self.enter("+++")],
            star: [self.enter("*"), self.enter("**"), self.enter("***")],
            k_wspace: self.enter(":WHITE-SPACE"),
            k_const: self.enter(":CONSTITUENT"),
            k_nmacro: self.enter(":NMACRO"),
            k_tmacro: self.enter(":TMACRO"),
            k_sescape: self.enter(":SESCAPE"),
            k_mescape: self.enter(":MESCAPE"),
            k_upcase: self.enter(":UPCASE"),
            k_downcase: self.enter(":DOWNCASE"),
            k_preserve: self.enter(":PRESERVE"),
            k_invert: self.enter(":INVERT"),
            k_capitalize: self.enter(":CAPITALIZE"),
            k_allow_other_keys: self.enter(":ALLOW-OTHER-KEYS"),
            lk_optional: self.enter("&OPTIONAL"),
            lk_rest: self.enter("&REST"),
            lk_key: self.enter("&KEY"),
            lk_allow_other_keys: self.enter("&ALLOW-OTHER-KEYS"),
            lk_aux: self.enter("&AUX"),
        };
        self.symbol_mut(t).unwrap().constant = true;
        let mut specials = vec![
            s.print_level,
            s.print_length,
            s.read_suppress,
            s.read_base,
            s.features,
            s.minus,
        ];
        specials.extend(s.plus);
        specials.extend(s.star);
        specials.extend([s.breakenable, s.displace_macros]);
        for name in [
            "*EVALHOOK*",
            "*APPLYHOOK*",
            "*TRACELIST*",
            "*TRACENABLE*",
            "*TRACELIMIT*",
            "*GC-FLAG*",
            "*GC-HOOK*",
            "*PRINT-BASE*",
            "*INTEGER-FORMAT*",
            "*FLOAT-FORMAT*",
            "*DOS-INPUT*",
            "*STARTUP-FUNCTIONS*",
            "*COMMAND-LINE*",
        ] {
            specials.push(self.enter(name));
        }
        // C `setsvalue`: system variables are special.
        for v in specials {
            self.set_special(v, Value::Nil);
        }
        self.set_special(s.print_case, s.k_upcase);
        self.set_special(s.readtable_case, s.k_upcase);
        self.set_special(s.package, self.user_pack);
        self.set_special(s.readtable, Value::Nil);
        self.set_special(s.gensym_counter, Value::Fixnum(1));
        let lfa = self.enter("*LOAD-FILE-ARGUMENTS*");
        self.set_special(lfa, t);
        let copyright = self.enter("**Copyright-1988-by-David-Betz**");
        self.set_special(copyright, t);
        self.s = s;
    }

    pub(crate) fn set_special(&mut self, sym: Value, val: Value) {
        self.set_value(sym, val);
        self.symbol_mut(sym).unwrap().special = true;
    }

    // --- dynamic state ---

    /// Save the dynamic state; pair with `restore`, also on error paths.
    pub fn save(&mut self) -> Saved {
        let saved = Saved {
            sp: self.stack.len(),
            env: self.env,
            fenv: self.fenv,
            denv: self.denv,
            contexts: self.contexts.len(),
        };
        // Root the saved environments: they may be dropped from `env`/`fenv` meanwhile.
        self.stack.push(self.env);
        self.stack.push(self.fenv);
        saved
    }

    pub fn restore(&mut self, saved: Saved) {
        self.unbind_to(saved.denv);
        self.env = saved.env;
        self.fenv = saved.fenv;
        self.stack.truncate(saved.sp);
        self.contexts.truncate(saved.contexts);
    }

    /// Back to the top level after an error.
    pub fn reset(&mut self) {
        self.err_loc = None;
        self.loc_base = 0;
        self.restore(Saved {
            sp: 0,
            env: Value::Nil,
            fenv: Value::Nil,
            denv: Value::Nil,
            contexts: 0,
        });
        self.depth = 0;
        self.results = None;
        self.trace_indent = 0;
        self.debug_level = 0;
        self.frames.clear();
    }

    /// All values of an evaluation that returned `v`.
    pub fn values_of(&self, v: Value) -> Vec<Value> {
        self.results.clone().unwrap_or_else(|| vec![v])
    }

    /// Return several values (C `xvalues`): the first one, or NIL.
    pub fn set_values(&mut self, vals: Vec<Value>) -> Value {
        let first = vals.first().copied().unwrap_or(Value::Nil);
        self.results = if vals.len() == 1 { None } else { Some(vals) };
        first
    }

    /// C `xlunbind`: undo dynamic bindings made since `old`.
    pub fn unbind_to(&mut self, old: Value) {
        while self.denv != old && self.is_cons(self.denv) {
            let b = self.car(self.denv);
            self.set_value(self.car(b), self.cdr(b));
            self.denv = self.cdr(self.denv);
        }
    }

    pub fn new_id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    // --- conses ---

    pub fn cons(&mut self, a: Value, d: Value) -> Value {
        self.heap.alloc(Obj::Cons(a, d))
    }

    pub fn is_cons(&self, v: Value) -> bool {
        matches!(self.heap.get(v), Some(Obj::Cons(..)))
    }

    /// C `listp`: NIL or a cons.
    pub fn is_list(&self, v: Value) -> bool {
        v.is_nil() || self.is_cons(v)
    }

    /// Unchecked CAR like the C macro: NIL for NIL, panics on a non-list (an interpreter bug).
    /// Car and cdr of a cons, None for anything else (one heap access).
    #[inline]
    pub fn pair(&self, v: Value) -> Option<(Value, Value)> {
        match self.heap.get(v) {
            Some(&Obj::Cons(a, d)) => Some((a, d)),
            _ => None,
        }
    }

    pub fn car(&self, v: Value) -> Value {
        match (v, self.heap.get(v)) {
            (Value::Nil, _) => Value::Nil,
            (_, Some(Obj::Cons(a, _))) => *a,
            _ => panic!("car of non-list {v:?}"),
        }
    }

    pub fn cdr(&self, v: Value) -> Value {
        match (v, self.heap.get(v)) {
            (Value::Nil, _) => Value::Nil,
            (_, Some(Obj::Cons(_, d))) => *d,
            _ => panic!("cdr of non-list {v:?}"),
        }
    }

    pub fn set_car(&mut self, v: Value, a: Value) {
        if let Some(Obj::Cons(car, _)) = self.heap.get_mut(v) {
            *car = a;
        }
    }

    pub fn set_cdr(&mut self, v: Value, d: Value) {
        if let Some(Obj::Cons(_, cdr)) = self.heap.get_mut(v) {
            *cdr = d;
        }
    }

    /// Build a proper list from a slice.
    pub fn list(&mut self, items: &[Value]) -> Value {
        items
            .iter()
            .rev()
            .fold(Value::Nil, |acc, &x| self.cons(x, acc))
    }

    /// Elements of a list (stops at the first non-cons tail).
    pub fn list_items(&self, mut list: Value) -> Vec<Value> {
        let mut items = Vec::new();
        while self.is_cons(list) {
            items.push(self.car(list));
            list = self.cdr(list);
        }
        items
    }

    /// C `is_member` (EQ test).
    pub fn memq(&self, x: Value, mut list: Value) -> bool {
        while self.is_cons(list) {
            if self.car(list).eq(x) {
                return true;
            }
            list = self.cdr(list);
        }
        false
    }

    // --- strings and vectors ---

    pub fn make_string(&mut self, bytes: &[u8]) -> Value {
        self.heap.alloc(Obj::Str(bytes.to_vec()))
    }

    pub fn make_vector(&mut self, items: Vec<Value>) -> Value {
        self.heap.alloc(Obj::Vector(items))
    }

    pub fn vector_items(&self, v: Value) -> Option<&[Value]> {
        match self.heap.get(v) {
            Some(Obj::Vector(items)) => Some(items),
            _ => None,
        }
    }

    // --- symbols ---

    pub fn is_symbol(&self, v: Value) -> bool {
        v.is_nil() || matches!(self.heap.get(v), Some(Obj::Symbol(_)))
    }

    pub fn symbol(&self, v: Value) -> Option<&Symbol> {
        match self.heap.get(v) {
            Some(Obj::Symbol(s)) => Some(s),
            _ => None,
        }
    }

    pub fn symbol_mut(&mut self, v: Value) -> Option<&mut Symbol> {
        match self.heap.get_mut(v) {
            Some(Obj::Symbol(s)) => Some(s),
            _ => None,
        }
    }

    pub fn symbol_name(&self, v: Value) -> &[u8] {
        match v {
            Value::Nil => b"NIL",
            _ => &self.symbol(v).expect("not a symbol").name,
        }
    }

    /// Home package of a symbol (NIL when uninterned).
    pub fn symbol_package(&self, v: Value) -> Value {
        match v {
            Value::Nil => self.xlisp_pack,
            _ => self.symbol(v).map_or(Value::Nil, |s| s.package),
        }
    }

    /// Global value of a symbol; `Value::Unbound` when unbound.
    pub fn value(&self, sym: Value) -> Value {
        match sym {
            Value::Nil => Value::Nil,
            _ => self.symbol(sym).map_or(Value::Unbound, |s| s.value),
        }
    }

    pub fn set_value(&mut self, sym: Value, val: Value) {
        if let Some(s) = self.symbol_mut(sym) {
            s.value = val;
        }
    }

    /// Global function cell; `Value::Unbound` when undefined.
    pub fn function(&self, sym: Value) -> Value {
        self.symbol(sym).map_or(Value::Unbound, |s| s.function)
    }

    pub fn set_function(&mut self, sym: Value, val: Value) {
        if let Some(s) = self.symbol_mut(sym) {
            s.function = val;
        }
    }

    pub fn is_special(&self, sym: Value) -> bool {
        self.symbol(sym).is_some_and(|s| s.special)
    }

    /// NIL counts as a constant.
    pub fn is_constant(&self, sym: Value) -> bool {
        sym.is_nil() || self.symbol(sym).is_some_and(|s| s.constant)
    }

    pub fn package(&self, v: Value) -> Option<&Package> {
        match self.heap.get(v) {
            Some(Obj::Package(p)) => Some(p),
            _ => None,
        }
    }

    pub fn package_mut(&mut self, v: Value) -> Option<&mut Package> {
        match self.heap.get_mut(v) {
            Some(Obj::Package(p)) => Some(p),
            _ => None,
        }
    }
}
