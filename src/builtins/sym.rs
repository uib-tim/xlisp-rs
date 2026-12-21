//! Symbol, property list and package built-ins (C: xlbfun.c, xlsym.c).

use super::{Args, bad, bool_val, one, string_arg, symbol_arg, two};
use crate::interp::Interp;
use crate::symbol::Found;
use crate::value::{LResult, Obj, Value, error};

impl Interp {
    pub fn get_plist(&self, sym: Value) -> Value {
        self.symbol(sym).map_or(Value::Nil, |s| s.plist)
    }

    /// C `findprop`: the cell whose car is the value of `prop`.
    pub fn find_prop(&self, mut plist: Value, prop: Value) -> Option<Value> {
        while self.is_cons(plist) && self.is_cons(self.cdr(plist)) {
            if self.car(plist) == prop {
                return Some(self.cdr(plist));
            }
            plist = self.cdr(self.cdr(plist));
        }
        None
    }

    /// C `xlgetprop`.
    pub fn get_prop(&self, sym: Value, prop: Value) -> Value {
        self.find_prop(self.get_plist(sym), prop)
            .map_or(Value::Nil, |c| self.car(c))
    }

    /// C `xlputprop`.
    pub fn put_prop(&mut self, sym: Value, val: Value, prop: Value) {
        match self.find_prop(self.get_plist(sym), prop) {
            Some(cell) => self.set_car(cell, val),
            None => {
                let rest = self.cons(val, self.get_plist(sym));
                let plist = self.cons(prop, rest);
                if let Some(s) = self.symbol_mut(sym) {
                    s.plist = plist;
                }
            }
        }
    }

    /// C `xlremprop`.
    pub fn rem_prop(&mut self, sym: Value, prop: Value) {
        let mut last = Value::Nil;
        let mut p = self.get_plist(sym);
        while self.is_cons(p) && self.is_cons(self.cdr(p)) {
            let next = self.cdr(self.cdr(p));
            if self.car(p) == prop {
                if last.is_nil() {
                    if let Some(s) = self.symbol_mut(sym) {
                        s.plist = next;
                    }
                } else {
                    self.set_cdr(last, next);
                }
            } else {
                last = self.cdr(p);
            }
            p = next;
        }
    }

    /// C `xlgetpackage`: a package, or the name of one as a string or symbol.
    pub fn package_arg(&self, arg: Value) -> LResult {
        let found = match self.heap.get(arg) {
            Some(Obj::Package(_)) => Some(arg),
            Some(Obj::Str(s)) => self.find_package(s),
            _ if self.is_symbol(arg) => self.find_package(self.symbol_name(arg)),
            _ => None,
        };
        match found {
            None => error("package not found", arg),
            Some(p) if self.package(p).unwrap().names.is_empty() => {
                crate::value::fail("deleted package")
            }
            Some(p) => Ok(p),
        }
    }

    fn current_package_value(&self) -> Value {
        self.value(self.s.package)
    }
}

/// C `xlgasymornil`/`xlgasymbol` for a single argument.
fn sym1(it: &Interp, args: &[Value]) -> LResult {
    symbol_arg(it, one(args)?)
}

/// The cells of a symbol argument; NIL has none (it is not a heap symbol here).
fn sym_mut(it: &mut Interp, sym: Value) -> LResult<&mut crate::value::Symbol> {
    match it.symbol_mut(sym) {
        Some(s) => Ok(s),
        None => bad(sym),
    }
}

pub fn set(it: &mut Interp, args: &[Value]) -> LResult {
    let (sym, val) = two(args)?;
    symbol_arg(it, sym)?;
    if it.is_constant(sym) {
        return error("can't assign/bind to constant", sym);
    }
    it.set_value(sym, val);
    Ok(val)
}

pub fn symbol_value(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    match it.value(sym) {
        Value::Unbound => error("unbound variable", sym),
        v => Ok(v),
    }
}

pub fn symbol_function(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    match it.function(sym) {
        Value::Unbound => error("unbound function", sym),
        v => Ok(v),
    }
}

pub fn symbol_plist(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    Ok(it.get_plist(sym))
}

pub fn symbol_name(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    let name = it.symbol_name(sym).to_vec();
    Ok(it.make_string(&name))
}

pub fn symbol_package(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    Ok(it.symbol_package(sym))
}

pub fn boundp(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    Ok(bool_val(it, !matches!(it.value(sym), Value::Unbound)))
}

pub fn fboundp(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    Ok(bool_val(it, !matches!(it.function(sym), Value::Unbound)))
}

pub fn makunbound(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    if it.is_constant(sym) {
        return error("can't unbind constant", sym);
    }
    sym_mut(it, sym)?.value = Value::Unbound;
    Ok(sym)
}

pub fn fmakunbound(it: &mut Interp, args: &[Value]) -> LResult {
    let sym = sym1(it, args)?;
    sym_mut(it, sym)?.function = Value::Unbound;
    Ok(sym)
}

pub fn specialp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    Ok(bool_val(it, it.is_special(v) || v.is_nil()))
}

/// C `xconstantp`: self-evaluating objects and constant symbols.
pub fn constantp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let c = if it.is_symbol(v) {
        it.is_constant(v)
    } else if it.is_cons(v) {
        it.car(v) == it.s.quote
    } else {
        true
    };
    Ok(bool_val(it, c))
}

/// `(mark-as-special sym [constant-flag [value]])`.
pub fn mark_as_special(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let sym = symbol_arg(it, a.next()?)?;
    let constant = a.opt().is_some_and(|v| !v.is_nil());
    let val = a.opt();
    a.done()?;
    let s = sym_mut(it, sym)?;
    s.special = true;
    s.constant |= constant;
    if let Some(v) = val {
        s.value = v;
    }
    Ok(Value::Nil)
}

/// C `xgensym` (BETTERGENSYM): prefix string or number, counter in `*GENSYM-COUNTER*`.
pub fn gensym(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let counter = it.value(it.s.gensym_counter);
    let mut suffix = match counter {
        Value::Fixnum(n) if n >= 0 => n,
        _ => return error("*gensym-counter* isn't non-negative fixnum", counter),
    };
    let mut prefix = b"G".to_vec();
    let mut store = true;
    if let Some(x) = a.opt() {
        match (x, it.heap.get(x)) {
            (_, Some(Obj::Str(s))) => prefix = s.clone(),
            (Value::Fixnum(n), _) if n > 0 => {
                suffix = n;
                store = false;
            }
            _ => return error("Invalid argument", x),
        }
    }
    a.done()?;
    prefix.extend_from_slice(suffix.to_string().as_bytes());
    if store {
        let next = if suffix == i64::MAX { 0 } else { suffix + 1 };
        it.set_value(it.s.gensym_counter, Value::Fixnum(next));
    }
    Ok(it.make_symbol(&prefix))
}

pub fn make_symbol(it: &mut Interp, args: &[Value]) -> LResult {
    let name = string_arg(it, one(args)?)?;
    Ok(it.make_symbol(&name))
}

/// `(intern name [package])`. ponytail: the second value (status) comes with multiple values.
pub fn intern(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let name = string_arg(it, a.next()?)?;
    let pack = match a.opt() {
        Some(p) => it.package_arg(p)?,
        None => it.package_arg(it.current_package_value())?,
    };
    a.done()?;
    // C `xintern`: second value :INTERNAL, :EXTERNAL, :INHERITED or NIL.
    let found = it.find_symbol(&name, pack);
    let status = status_key(it, found);
    let sym = it.intern(&name, pack);
    Ok(it.set_values(vec![sym, status]))
}

pub fn get(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let sym = symbol_arg(it, a.next()?)?;
    let prop = a.next()?;
    let default = a.opt().unwrap_or(Value::Nil);
    a.done()?;
    Ok(it
        .find_prop(it.get_plist(sym), prop)
        .map_or(default, |c| it.car(c)))
}

pub fn putprop(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let sym = symbol_arg(it, a.next()?)?;
    let (val, prop) = (a.next()?, a.next()?);
    a.done()?;
    sym_mut(it, sym)?;
    it.put_prop(sym, val, prop);
    Ok(val)
}

pub fn remprop(it: &mut Interp, args: &[Value]) -> LResult {
    let (sym, prop) = two(args)?;
    symbol_arg(it, sym)?;
    it.rem_prop(sym, prop);
    Ok(Value::Nil)
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Export,
    Unexport,
    Import,
    Shadow,
    ShadowingImport,
    Use,
    Unuse,
}

/// C `packop`: `(op symbols [package])`, symbols a list or a single one.
fn packop(it: &mut Interp, args: &[Value], op: Op) -> LResult {
    let mut a = Args::new(args);
    let arg = a.next()?;
    let pack = match a.opt() {
        Some(p) => it.package_arg(p)?,
        None => it.package_arg(it.current_package_value())?,
    };
    a.done()?;
    let items = if it.is_cons(arg) {
        it.list_items(arg)
    } else {
        vec![arg]
    };
    for &x in &items {
        match op {
            Op::Use | Op::Unuse => {
                if it.package_arg(x)? == it.keyword_pack && op == Op::Use {
                    return crate::value::fail("can't explicitly use KEYWORD package");
                }
            }
            Op::Shadow if matches!(it.heap.get(x), Some(Obj::Str(_))) => {}
            _ => {
                symbol_arg(it, x)?;
            }
        }
    }
    if pack == it.keyword_pack {
        if op == Op::Unexport {
            return crate::value::fail("can't unexport in KEYWORD package");
        }
        return Ok(it.s.t);
    }
    // ponytail: C reports conflicts with a continuable error (xlcerror) that
    // rechecks after the user fixes them; here it is a plain error.
    for &x in &items {
        let conflict = match op {
            Op::Import => {
                let name = it.symbol_name(x).to_vec();
                it.find_symbol(&name, pack).symbol().is_some_and(|f| f != x)
            }
            Op::Export => it.export_conflict(x, pack),
            Op::Use => {
                let to_use = it.package_arg(x)?;
                to_use != pack && it.use_conflict(to_use, pack)
            }
            _ => false,
        };
        if conflict {
            return error("name conflict", x);
        }
    }
    for x in items {
        match op {
            Op::Export => {
                let name = it.symbol_name(x).to_vec();
                match it.find_symbol(&name, pack) {
                    Found::Internal(f) | Found::Inherited(f) if f == x => it.export(x, pack),
                    Found::External(f) if f == x => {}
                    _ => return error("symbol not accessible", x),
                }
            }
            Op::Unexport => it.unexport(x, pack),
            Op::Import => it.import(x, pack),
            Op::Shadow => {
                let name = match it.heap.get(x) {
                    Some(Obj::Str(s)) => s.clone(),
                    _ => it.symbol_name(x).to_vec(),
                };
                it.shadow(&name, pack);
            }
            Op::ShadowingImport => it.shadowing_import(x, pack),
            Op::Use => {
                let p = it.package_arg(x)?;
                it.use_package(p, pack);
            }
            Op::Unuse => {
                let p = it.package_arg(x)?;
                it.unuse_package(p, pack);
            }
        }
    }
    Ok(it.s.t)
}

pub fn export(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::Export)
}
pub fn unexport(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::Unexport)
}
pub fn import(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::Import)
}
pub fn shadow(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::Shadow)
}
pub fn shadowing_import(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::ShadowingImport)
}
pub fn use_package(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::Use)
}
pub fn unuse_package(it: &mut Interp, args: &[Value]) -> LResult {
    packop(it, args, Op::Unuse)
}

/// C `xlgastrorsym`: the name of a string or symbol argument.
fn name_arg(it: &Interp, v: Value) -> LResult<Vec<u8>> {
    if it.is_symbol(v) {
        Ok(it.symbol_name(v).to_vec())
    } else {
        string_arg(it, v)
    }
}

/// C `check_nicknames`: names that are free or already belong to `pack`.
fn nicknames(it: &Interp, list: Value, pack: Value) -> LResult<Vec<Vec<u8>>> {
    if !it.is_list(list) {
        return error("must be a list", list);
    }
    let mut names = Vec::new();
    for s in it.list_items(list) {
        if !it.is_symbol(s) && !matches!(it.heap.get(s), Some(Obj::Str(_))) {
            return error("not a string or symbol", s);
        }
        let name = name_arg(it, s)?;
        if it.find_package(&name).is_some_and(|p| p != pack) {
            return error("package already exists", s);
        }
        names.push(name);
    }
    Ok(names)
}

/// `(make-package name &key :nicknames :use)`.
pub fn make_package(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let name_v = a.next()?;
    let name = name_arg(it, name_v)?;
    let [nicks, uses] = a.keys(it, [":NICKNAMES", ":USE"])?;
    let nicks = nicknames(it, nicks.unwrap_or(Value::Nil), Value::Nil)?;
    let uses = uses.unwrap_or(Value::Nil);
    if !it.is_list(uses) {
        return error("must be a list", uses);
    }
    let mut use_packs = Vec::new();
    for u in it.list_items(uses) {
        let p = it.package_arg(u)?;
        if p == it.keyword_pack {
            return crate::value::fail("can't explicitly use KEYWORD package");
        }
        use_packs.push(p);
    }
    if it.find_package(&name).is_some() {
        return error("package already exists", name_v);
    }
    let pack = it.make_package(&[]);
    it.package_mut(pack).unwrap().names = std::iter::once(name).chain(nicks).collect();
    for u in use_packs {
        it.use_package(u, pack);
    }
    Ok(pack)
}

/// C `xinpackage` (special form): the name is not evaluated.
pub fn in_package(it: &mut Interp, args: Value) -> LResult {
    if !it.is_cons(args) {
        return Err(super::too_few());
    }
    if it.is_cons(it.cdr(args)) {
        return crate::value::fail("too many arguments");
    }
    let name = it.car(args);
    let found = match it.heap.get(name) {
        Some(Obj::Str(s)) => it.find_package(s),
        _ if it.is_symbol(name) => it.find_package(it.symbol_name(name)),
        _ => return bad(name),
    };
    let Some(pack) = found else {
        return error("package not found", name);
    };
    it.set_value(it.s.package, pack);
    Ok(pack)
}

/// C `xfindpackage`: also returns a live package given as itself.
pub fn find_package(it: &mut Interp, args: &[Value]) -> LResult {
    let name = one(args)?;
    Ok(it.package_arg(name).unwrap_or(Value::Nil))
}

/// `(find-symbol name [package])`: the symbol and its status, as INTERN.
pub fn find_symbol(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let name = string_arg(it, a.next()?)?;
    let pack = match a.opt() {
        Some(p) => it.package_arg(p)?,
        None => it.package_arg(it.current_package_value())?,
    };
    a.done()?;
    let found = it.find_symbol(&name, pack);
    let status = status_key(it, found);
    let sym = found.symbol().unwrap_or(Value::Nil);
    Ok(it.set_values(vec![sym, status]))
}

fn status_key(it: &mut Interp, found: Found) -> Value {
    match found {
        Found::Internal(_) => it.enter(":INTERNAL"),
        Found::External(_) => it.enter(":EXTERNAL"),
        Found::Inherited(_) => it.enter(":INHERITED"),
        Found::Missing => Value::Nil,
    }
}

pub fn unintern(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let sym = symbol_arg(it, a.next()?)?;
    let pack = match a.opt() {
        Some(p) => it.package_arg(p)?,
        None => it.package_arg(it.current_package_value())?,
    };
    a.done()?;
    let r = it.unintern(sym, pack);
    Ok(bool_val(it, r))
}

fn pack1(it: &Interp, args: &[Value]) -> LResult {
    it.package_arg(one(args)?)
}

pub fn package_use_list(it: &mut Interp, args: &[Value]) -> LResult {
    let p = pack1(it, args)?;
    let l = it.package(p).unwrap().uses.clone();
    Ok(it.list(&l))
}

pub fn package_used_by_list(it: &mut Interp, args: &[Value]) -> LResult {
    let p = pack1(it, args)?;
    let l = it.package(p).unwrap().used_by.clone();
    Ok(it.list(&l))
}

pub fn package_shadowing_symbols(it: &mut Interp, args: &[Value]) -> LResult {
    let p = pack1(it, args)?;
    let l = it.package(p).unwrap().shadowing.clone();
    Ok(it.list(&l))
}

pub fn package_nicknames(it: &mut Interp, args: &[Value]) -> LResult {
    let p = pack1(it, args)?;
    let names = it.package(p).unwrap().names[1..].to_vec();
    let strs: Vec<Value> = names.iter().map(|n| it.make_string(n)).collect();
    Ok(it.list(&strs))
}

/// `(package-obarray package [external])`: a vector of HSIZE (199) buckets,
/// placed with the C symbol hash. ponytail: a fresh copy, not the live table.
pub fn package_obarray(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let p = it.package_arg(a.next()?)?;
    let external = a.opt().is_none_or(|v| !v.is_nil());
    a.done()?;
    const HSIZE: usize = 199;
    let mut buckets = vec![Value::Nil; HSIZE];
    for sym in it.package_symbols(p, external) {
        let i = super::hash::hash_name(it.symbol_name(sym), HSIZE);
        buckets[i] = it.cons(sym, buckets[i]);
    }
    Ok(it.heap.alloc(Obj::Vector(buckets)))
}

pub fn package_valid_p(it: &mut Interp, args: &[Value]) -> LResult {
    let p = one(args)?;
    let ok = it.package(p).is_some_and(|p| !p.names.is_empty());
    Ok(bool_val(it, ok))
}

/// C `xlistallpackages`: oldest first.
pub fn list_all_packages(it: &mut Interp, args: &[Value]) -> LResult {
    super::nargs(args, 0)?;
    let l = it.packages.clone();
    Ok(it.list(&l))
}

pub fn delete_package(it: &mut Interp, args: &[Value]) -> LResult {
    let p = pack1(it, args)?;
    if p == it.xlisp_pack || p == it.keyword_pack {
        return Ok(Value::Nil);
    }
    if p == it.current_package_value() {
        return crate::value::fail("can't delete the current package");
    }
    let used_by = it.package(p).unwrap().used_by.clone();
    if !used_by.is_empty() {
        let l = it.list(&used_by);
        return error("package is used", l);
    }
    it.delete_package(p);
    Ok(it.s.t)
}

/// `(rename-package package name [nicknames])`; the system packages keep their name.
pub fn rename_package(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let p = it.package_arg(a.next()?)?;
    let name_v = a.next()?;
    let mut name = name_arg(it, name_v)?;
    let nicks = match a.opt() {
        Some(l) => super::list_arg(it, l)?,
        None => Value::Nil,
    };
    a.done()?;
    if p == it.xlisp_pack || p == it.keyword_pack || p == it.user_pack {
        name = it.package_name(p).to_vec();
    }
    if it.find_package(&name).is_some_and(|q| q != p) {
        return error("packages already exists", name_v);
    }
    let nicks = nicknames(it, nicks, p)?;
    it.package_mut(p).unwrap().names = std::iter::once(name).chain(nicks).collect();
    Ok(p)
}

pub fn find_all_symbols(it: &mut Interp, args: &[Value]) -> LResult {
    let name = name_arg(it, one(args)?)?;
    let mut found: Vec<Value> = Vec::new();
    // C walks the package list newest first.
    for p in it.packages.clone().into_iter().rev() {
        if let Some(s) = it.find_symbol(&name, p).symbol()
            && !found.contains(&s)
        {
            found.push(s);
        }
    }
    found.reverse(); // C pushes onto the front
    Ok(it.list(&found))
}

pub fn package_name(it: &mut Interp, args: &[Value]) -> LResult {
    let pack = it.package_arg(one(args)?)?;
    let name = it.package_name(pack).to_vec();
    Ok(it.make_string(&name))
}

/// `(getf plist prop [default])`.
pub fn getf(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (plist, prop) = (a.next()?, a.next()?);
    let default = a.opt().unwrap_or(Value::Nil);
    a.done()?;
    Ok(it.find_prop(plist, prop).map_or(default, |c| it.car(c)))
}
