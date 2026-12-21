//! Interpreter state and basic data accessors (C: xlglob.c, xlinit.c, xldmem.c).

use crate::value::{Heap, Obj, Package, Symbol, Value};

/// Well-known symbols (C `s_*` and `k_*` globals).
#[derive(Default)]
pub struct Syms {
    pub t: Value,
    pub quote: Value,
    pub function: Value,
    pub backquote: Value,
    pub comma: Value,
    pub comma_at: Value,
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
    pub features: Value,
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
}

pub struct Interp {
    pub heap: Heap,
    pub packages: Vec<Value>,
    pub xlisp_pack: Value,
    pub keyword_pack: Value,
    pub user_pack: Value,
    pub s: Syms,
}

impl Interp {
    pub fn new() -> Self {
        let mut it = Interp {
            heap: Heap::default(),
            packages: Vec::new(),
            xlisp_pack: Value::Nil,
            keyword_pack: Value::Nil,
            user_pack: Value::Nil,
            s: Syms::default(),
        };
        it.init_packages();
        it.init_symbols();
        it.init_readtable();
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
            features: self.enter("*FEATURES*"),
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
        };
        for v in [
            s.print_level,
            s.print_length,
            s.read_suppress,
            s.read_base,
            s.features,
        ] {
            self.set_value(v, Value::Nil);
        }
        self.set_value(s.print_case, s.k_upcase);
        self.set_value(s.readtable_case, s.k_upcase);
        self.set_value(s.package, self.user_pack);
        self.s = s;
    }

    // --- conses ---

    pub fn cons(&mut self, a: Value, d: Value) -> Value {
        self.heap.alloc(Obj::Cons(a, d))
    }

    pub fn is_cons(&self, v: Value) -> bool {
        matches!(self.heap.get(v), Some(Obj::Cons(..)))
    }

    /// Unchecked CAR like the C macro: NIL for NIL, panics on a non-list (an interpreter bug).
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

    pub fn symbol(&self, v: Value) -> Option<&Symbol> {
        match self.heap.get(v) {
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
        if let Some(Obj::Symbol(s)) = self.heap.get_mut(sym) {
            s.value = val;
        }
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
