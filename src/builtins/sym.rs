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
        found.map_or_else(|| error("package not found", arg), Ok)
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
    let status = match it.find_symbol(&name, pack) {
        Found::Internal(_) => it.enter(":INTERNAL"),
        Found::External(_) => it.enter(":EXTERNAL"),
        Found::Inherited(_) => it.enter(":INHERITED"),
        Found::Missing => Value::Nil,
    };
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

/// `(export symbols [package])`.
pub fn export(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let syms = a.next()?;
    let pack = match a.opt() {
        Some(p) => it.package_arg(p)?,
        None => it.package_arg(it.current_package_value())?,
    };
    a.done()?;
    let syms = if it.is_cons(syms) {
        it.list_items(syms)
    } else {
        vec![syms]
    };
    for &s in &syms {
        symbol_arg(it, s)?;
    }
    if pack != it.keyword_pack {
        for s in syms {
            it.export(s, pack);
        }
    }
    Ok(it.s.t)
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

pub fn find_package(it: &mut Interp, args: &[Value]) -> LResult {
    let name = one(args)?;
    Ok(it.package_arg(name).unwrap_or(Value::Nil))
}

pub fn package_name(it: &mut Interp, args: &[Value]) -> LResult {
    let pack = it.package_arg(one(args)?)?;
    let name = it.package_name(pack).to_vec();
    Ok(it.make_string(&name))
}
