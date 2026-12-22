//! Symbols and packages (C: xlsym.c).

use crate::interp::Interp;
use crate::value::{LResult, Obj, Package, Symbol, Value};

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
        self.use_package(xlisp, user);
        self.package_mut(xlisp)
            .unwrap()
            .external
            .insert(b"NIL".to_vec(), Value::Nil);
    }

    pub fn make_package(&mut self, names: &[&str]) -> Value {
        let pack = self.heap.alloc(Obj::Package(Box::new(Package {
            names: names.iter().map(|n| n.as_bytes().to_vec()).collect(),
            ..Package::default()
        })));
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

    /// C `xlpackagename`: "NIL" for a deleted package.
    pub fn package_name(&self, pack: Value) -> &[u8] {
        self.package(pack)
            .and_then(|p| p.names.first())
            .map_or(b"NIL", |n| n)
    }

    /// C `xlfindsymbol`: own symbols first, then externals of used packages.
    pub fn find_symbol(&self, name: &[u8], pack: Value) -> Found {
        let p = self.package(pack).unwrap();
        if let Some(&s) = p.internal.get(name) {
            return Found::Internal(s);
        }
        if let Some(&s) = p.external.get(name) {
            return Found::External(s);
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

    /// C `xlexport` without the accessibility check (used at startup).
    pub fn export(&mut self, sym: Value, pack: Value) {
        let name = self.symbol_name(sym).to_vec();
        let p = self.package_mut(pack).unwrap();
        p.internal.remove(&name);
        p.external.insert(name, sym);
    }

    /// C `xlimport`: enter as internal unless already present.
    pub fn import(&mut self, sym: Value, pack: Value) {
        let name = self.symbol_name(sym).to_vec();
        if let Found::Missing | Found::Inherited(_) = self.find_symbol(&name, pack) {
            self.package_mut(pack).unwrap().internal.insert(name, sym);
        }
    }

    /// C `xlunexport`.
    pub fn unexport(&mut self, sym: Value, pack: Value) {
        let name = self.symbol_name(sym).to_vec();
        if self.find_symbol(&name, pack) == Found::External(sym) {
            let p = self.package_mut(pack).unwrap();
            p.external.remove(&name);
            p.internal.insert(name, sym);
        }
    }

    /// C `unintern`: drop a present symbol.
    fn remove_symbol(&mut self, sym: Value, pack: Value) {
        let name = self.symbol_name(sym).to_vec();
        if self.symbol_package(sym) == pack
            && let Some(s) = self.symbol_mut(sym)
        {
            s.package = Value::Nil;
        }
        let p = self.package_mut(pack).unwrap();
        p.internal.remove(&name);
        p.external.remove(&name);
        p.shadowing.retain(|&s| s != sym);
    }

    /// C `xlunintern`, with `check_unintern_conflicts`: removing a shadowing
    /// symbol must not expose two used packages' externals of that name.
    pub fn unintern(&mut self, sym: Value, pack: Value) -> LResult<bool> {
        let name = self.symbol_name(sym);
        match self.find_symbol(name, pack) {
            Found::Internal(s) | Found::External(s) if s == sym => {
                let p = self.package(pack).unwrap();
                if p.shadowing.iter().any(|&s| self.symbol_name(s) == name) {
                    let found: Vec<Value> = (p.uses.iter())
                        .filter_map(|&u| self.package(u).unwrap().external.get(name).copied())
                        .collect();
                    // C compares later finds with the shadowing symbol (it sets fsym2,
                    // meaning fsym1), so the same symbol from two packages "conflicts";
                    // compare the finds with each other instead.
                    if found.windows(2).any(|w| w[0] != w[1]) {
                        return crate::value::fail("name conflict");
                    }
                }
                self.remove_symbol(sym, pack);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// C `xlshadow`.
    pub fn shadow(&mut self, name: &[u8], pack: Value) {
        let sym = match self.find_symbol(name, pack) {
            Found::Internal(s) | Found::External(s) => s,
            _ => {
                let s = self.make_symbol(name);
                self.symbol_mut(s).unwrap().package = pack;
                self.package_mut(pack)
                    .unwrap()
                    .internal
                    .insert(name.to_vec(), s);
                s
            }
        };
        let p = self.package_mut(pack).unwrap();
        if !p.shadowing.contains(&sym) {
            p.shadowing.push(sym);
        }
    }

    /// C `xlshadowingimport`.
    pub fn shadowing_import(&mut self, sym: Value, pack: Value) {
        let name = self.symbol_name(sym).to_vec();
        if let Found::Internal(f) | Found::External(f) = self.find_symbol(&name, pack)
            && f != sym
        {
            self.remove_symbol(f, pack);
        }
        let p = self.package_mut(pack).unwrap();
        if !p.external.get(&name).is_some_and(|&s| s == sym) {
            p.internal.insert(name, sym);
        }
        if !p.shadowing.contains(&sym) {
            p.shadowing.push(sym);
        }
    }

    /// Present symbols of a package (C `getintsyms`/`getextsyms`).
    pub fn package_symbols(&self, pack: Value, external: bool) -> Vec<Value> {
        let p = self.package(pack).unwrap();
        let map = if external { &p.external } else { &p.internal };
        map.values().copied().collect()
    }

    /// C `check_export_conflicts`: a package using `pack` would see another symbol.
    pub fn export_conflict(&self, sym: Value, pack: Value) -> bool {
        let name = self.symbol_name(sym);
        self.package(pack).unwrap().used_by.iter().any(|&u| {
            self.find_symbol(name, u).symbol().is_some_and(|f| f != sym)
                && !self.is_shadowed(name, u)
        })
    }

    /// C `check_use_conflicts`: an external of `to_use` clashes with a symbol of `pack`.
    pub fn use_conflict(&self, to_use: Value, pack: Value) -> bool {
        self.package_symbols(to_use, true).into_iter().any(|sym| {
            let name = self.symbol_name(sym);
            self.find_symbol(name, pack)
                .symbol()
                .is_some_and(|f| f != sym)
                && !self.is_shadowed(name, pack)
        })
    }

    fn is_shadowed(&self, name: &[u8], pack: Value) -> bool {
        let p = self.package(pack).unwrap();
        p.shadowing.iter().any(|&s| self.symbol_name(s) == name)
    }

    /// C `use_package` without the conflict check.
    pub fn use_package(&mut self, to_use: Value, pack: Value) {
        if pack == to_use || pack == self.keyword_pack || to_use == self.keyword_pack {
            return;
        }
        let p = self.package_mut(pack).unwrap();
        if !p.uses.contains(&to_use) {
            p.uses.push(to_use);
        }
        let u = self.package_mut(to_use).unwrap();
        if !u.used_by.contains(&pack) {
            u.used_by.push(pack);
        }
    }

    /// C `unuse_package`.
    pub fn unuse_package(&mut self, to_unuse: Value, pack: Value) {
        if pack != to_unuse {
            self.package_mut(pack)
                .unwrap()
                .uses
                .retain(|&p| p != to_unuse);
            self.package_mut(to_unuse)
                .unwrap()
                .used_by
                .retain(|&p| p != pack);
        }
    }

    /// C `xdeletepackage` after the argument checks: unlink everything.
    pub fn delete_package(&mut self, pack: Value) {
        for u in self.package(pack).unwrap().uses.clone() {
            self.unuse_package(u, pack);
        }
        for ext in [false, true] {
            for sym in self.package_symbols(pack, ext) {
                if self.symbol_package(sym) == pack {
                    self.symbol_mut(sym).unwrap().package = Value::Nil;
                }
            }
        }
        let p = self.package_mut(pack).unwrap();
        p.internal.clear();
        p.external.clear();
        p.shadowing.clear();
        p.names.clear();
        self.packages.retain(|&p| p != pack);
    }

    /// C `xlmakesym`: a fresh uninterned symbol.
    pub fn make_symbol(&mut self, name: &[u8]) -> Value {
        self.heap.alloc(Obj::Symbol(Box::new(Symbol {
            name: name.to_vec(),
            value: Value::Unbound,
            function: Value::Unbound,
            plist: Value::Nil,
            package: Value::Nil,
            special: false,
            constant: false,
        })))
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
