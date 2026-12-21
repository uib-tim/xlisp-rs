//! Symbols and packages (C: xlsym.c).

use crate::interp::Interp;
use crate::value::{Obj, Package, Symbol, Value};

/// Result of a symbol lookup (C `SYM_*`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Found {
    Missing,
    Internal(Value),
    External(Value),
    Inherited(Value),
}

impl Found {
    pub fn symbol(self) -> Option<Value> {
        match self {
            Found::Missing => None,
            Found::Internal(s) | Found::External(s) | Found::Inherited(s) => Some(s),
        }
    }
}

impl Interp {
    /// C `xlsinit` (package part): XLISP, KEYWORD and USER, with NIL in XLISP.
    pub(crate) fn init_packages(&mut self) {
        self.xlisp_pack = self.make_package(&["XLISP", "LISP", "COMMON-LISP", "CL"]);
        self.keyword_pack = self.make_package(&["KEYWORD"]);
        self.user_pack = self.make_package(&["USER", "COMMON-LISP-USER", "CL-USER"]);
        let (xlisp, user) = (self.xlisp_pack, self.user_pack);
        self.package_mut(user).unwrap().uses.push(xlisp);
        self.package_mut(xlisp)
            .unwrap()
            .external
            .insert(b"NIL".to_vec(), Value::Nil);
    }

    pub fn make_package(&mut self, names: &[&str]) -> Value {
        let pack = self.heap.alloc(Obj::Package(Package {
            names: names.iter().map(|n| n.as_bytes().to_vec()).collect(),
            ..Package::default()
        }));
        self.packages.push(pack);
        pack
    }

    /// Find a package by name or nickname.
    pub fn find_package(&self, name: &[u8]) -> Option<Value> {
        self.packages
            .iter()
            .copied()
            .find(|&p| self.package(p).unwrap().names.iter().any(|n| n == name))
    }

    pub fn package_name(&self, pack: Value) -> &[u8] {
        &self.package(pack).unwrap().names[0]
    }

    /// C `xlfindsymbol`: own symbols first, then externals of used packages.
    pub fn find_symbol(&self, name: &[u8], pack: Value) -> Found {
        let p = self.package(pack).unwrap();
        if let Some(&s) = p.external.get(name) {
            return Found::External(s);
        }
        if let Some(&s) = p.internal.get(name) {
            return Found::Internal(s);
        }
        p.uses
            .iter()
            .find_map(|&u| self.package(u).unwrap().external.get(name).copied())
            .map_or(Found::Missing, Found::Inherited)
    }

    /// C `xlintern`: find or create. Keywords are external and evaluate to themselves.
    pub fn intern(&mut self, name: &[u8], pack: Value) -> Value {
        if let Some(sym) = self.find_symbol(name, pack).symbol() {
            return sym;
        }
        let sym = self.make_symbol(name);
        let keyword = pack.eq(self.keyword_pack);
        if let Some(Obj::Symbol(s)) = self.heap.get_mut(sym) {
            s.package = pack;
            if keyword {
                s.value = sym;
                s.constant = true;
            }
        }
        let p = self.package_mut(pack).unwrap();
        if keyword {
            p.external.insert(name.to_vec(), sym);
        } else {
            p.internal.insert(name.to_vec(), sym);
        }
        sym
    }

    pub fn export(&mut self, sym: Value, pack: Value) {
        let name = self.symbol_name(sym).to_vec();
        let p = self.package_mut(pack).unwrap();
        p.internal.remove(&name);
        p.external.insert(name, sym);
    }

    /// C `xlmakesym`: a fresh uninterned symbol.
    pub fn make_symbol(&mut self, name: &[u8]) -> Value {
        self.heap.alloc(Obj::Symbol(Symbol {
            name: name.to_vec(),
            value: Value::Unbound,
            function: Value::Unbound,
            plist: Value::Nil,
            package: Value::Nil,
            special: false,
            constant: false,
        }))
    }

    /// C `senter` during initialization: ":NAME" goes to KEYWORD, anything
    /// else is interned and exported in XLISP.
    pub fn enter(&mut self, name: &str) -> Value {
        match name.strip_prefix(':') {
            Some(key) => self.intern(key.as_bytes(), self.keyword_pack),
            None => {
                let sym = self.intern(name.as_bytes(), self.xlisp_pack);
                self.export(sym, self.xlisp_pack);
                sym
            }
        }
    }

    /// C `goodpackagep`-style access to `*PACKAGE*`.
    pub fn current_package(&self) -> Option<Value> {
        let p = self.value(self.s.package);
        self.package(p).map(|_| p)
    }

    pub fn is_keyword(&self, sym: Value) -> bool {
        self.symbol_package(sym).eq(self.keyword_pack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages() {
        let mut it = Interp::new();
        let (xlisp, user, key) = (it.xlisp_pack, it.user_pack, it.keyword_pack);
        // T is external in XLISP and inherited by USER.
        assert_eq!(it.find_symbol(b"T", xlisp), Found::External(it.s.t));
        assert_eq!(it.find_symbol(b"T", user), Found::Inherited(it.s.t));
        assert!(it.intern(b"NIL", user).is_nil());
        // New symbols are internal to the package where they are interned.
        let foo = it.intern(b"FOO", user);
        assert_eq!(it.find_symbol(b"FOO", user), Found::Internal(foo));
        assert_eq!(it.find_symbol(b"FOO", xlisp), Found::Missing);
        // Keywords are self-evaluating.
        let k = it.intern(b"TEST", key);
        assert!(it.value(k).eq(k));
        assert_eq!(it.find_package(b"CL-USER"), Some(user));
    }
}
