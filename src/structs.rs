//! DEFSTRUCT (C: xlstruct.c).
//!
//! A structure is `Obj::Struct([type, slot1, slot2, ...])`. DEFSTRUCT builds
//! closures for MAKE-x, x-P, COPY-x and the accessors, and records the slots
//! as `((name default-form) ...)` on the type's `*STRUCT-SLOTS*` property.
//! A non-NIL default form is `(#<closure>)`, so it is evaluated in the
//! environment of the DEFSTRUCT.

use crate::builtins::{Args, bad, fixnum_arg, symbol_arg};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, error};

impl Interp {
    /// `(#<closure>)` for a default form, NIL for NIL (C `newclosure` + `setbody`).
    fn default_form(&mut self, expr: Value) -> LResult {
        if expr.is_nil() {
            return Ok(Value::Nil);
        }
        let body = self.cons(expr, Value::Nil);
        let f = self.make_closure(Value::Nil, false, Value::Nil, body, self.env, self.fenv)?;
        Ok(self.cons(f, Value::Nil))
    }

    /// A slot description: `name` or `(name [default])`.
    fn slot_desc(&self, d: Value) -> LResult<(Value, Value)> {
        if self.is_symbol(d) {
            Ok((d, Value::Nil))
        } else if self.is_cons(d) && self.is_symbol(self.car(d)) {
            let rest = self.cdr(d);
            Ok((self.car(d), self.car(rest)))
        } else {
            error("bad slot description", d)
        }
    }

    /// `(lambda args body)` closed in `env`, as the function of `prefix+name`
    /// interned in the current package.
    fn struct_fun(&mut self, name: &[u8], args: &[Value], body: Value) -> LResult<Value> {
        let pack = self.current_package().unwrap_or(self.user_pack);
        let sym = self.intern(name, pack);
        let args = self.list(args);
        let body = self.cons(body, Value::Nil);
        let f = self.make_closure(sym, false, args, body, Value::Nil, Value::Nil)?;
        self.set_function(sym, f);
        Ok(sym)
    }

    /// C `addslot`: accessor and SETF update function for slot number `n`.
    fn add_slot(&mut self, prefix: &[u8], slot: Value, n: usize) -> LResult<()> {
        let (s, x) = (self.s.s, self.s.x);
        let name = [prefix, self.symbol_name(slot)].concat();
        let strref = self.enter("%STRUCT-REF");
        let body = self.list(&[strref, s, Value::Fixnum(n as i64)]);
        let sym = self.struct_fun(&name, &[s], body)?;
        let strset = self.enter("%STRUCT-SET");
        let body = self.list(&[strset, s, Value::Fixnum(n as i64), x]);
        let body = self.cons(body, Value::Nil);
        let args = self.list(&[s, x]);
        let update = self.make_closure(Value::Nil, false, args, body, Value::Nil, Value::Nil)?;
        self.put_prop(sym, update, self.s.setf);
        Ok(())
    }
}

/// `(defstruct name-and-options [doc] slot...)` (special form).
pub fn defstruct(it: &mut Interp, args: Value) -> LResult {
    let mut items = it.list_items(args).into_iter();
    let Some(head) = items.next() else {
        return Err(crate::builtins::too_few());
    };
    let (name, options) = if it.is_symbol(head) {
        (head, Value::Nil)
    } else if it.is_cons(head) && it.is_symbol(it.car(head)) {
        (it.car(head), it.cdr(head))
    } else {
        return bad(head);
    };
    let pname = it.symbol_name(name).to_vec();
    let mut prefix = [&pname[..], b"-"].concat();
    // (slot name, default form) in order.
    let mut slots: Vec<(Value, Value)> = Vec::new();
    for opt in it.list_items(options) {
        if it.is_symbol(opt) {
            return error("unknown option", opt);
        }
        if !it.is_cons(opt) || !it.is_symbol(it.car(opt)) {
            return error("bad option syntax", opt);
        }
        let (key, oargs) = (it.car(opt), it.cdr(opt));
        let arg_sym = it.is_cons(oargs) && it.is_symbol(it.car(oargs));
        if key == it.enter(":CONC-NAME") {
            if !arg_sym {
                return error("expecting a symbol", oargs);
            }
            prefix = it.symbol_name(it.car(oargs)).to_vec();
        } else if key == it.enter(":INCLUDE") {
            if !arg_sym {
                return error("expecting a structure name", oargs);
            }
            let included = it.get_prop(it.car(oargs), it.s.sslots);
            for s in it.list_items(included) {
                if it.is_cons(s) && it.is_cons(it.cdr(s)) {
                    slots.push((it.car(s), it.car(it.cdr(s))));
                }
            }
            // C `updateslot`: overridden defaults of included slots.
            for o in it.list_items(it.cdr(oargs)) {
                let (slot, expr) = it.slot_desc(o)?;
                let Some(i) = slots.iter().position(|&(s, _)| s == slot) else {
                    return error("unknown slot name", slot);
                };
                slots[i].1 = it.default_form(expr)?;
            }
        } else if key == it.enter(":PRINT-FUNCTION") {
            if !arg_sym {
                return error("expecting a print function name", oargs);
            }
            it.put_prop(name, it.car(oargs), it.s.prntfunc);
        } else {
            return error("unknown option", opt);
        }
    }
    let mut rest: Vec<Value> = items.collect();
    if rest
        .first()
        .is_some_and(|&d| matches!(it.heap.get(d), Some(Obj::Str(_))))
    {
        rest.remove(0);
    }
    for d in rest {
        let (slot, expr) = it.slot_desc(d)?;
        let form = it.default_form(expr)?;
        slots.push((slot, form));
    }
    for (n, &(slot, _)) in slots.iter().enumerate() {
        it.add_slot(&prefix, slot, n + 1)?;
    }
    let specs: Vec<Value> = slots.iter().map(|&(s, d)| it.list(&[s, d])).collect();
    let spec_list = it.list(&specs);
    it.put_prop(name, spec_list, it.s.sslots);

    // (defun make-name (&key (slot default)...) (%make-struct 'name slot...))
    let quoted = it.list(&[it.s.quote, name]);
    let mk = it.enter("%MAKE-STRUCT");
    let mut call = vec![mk, quoted];
    call.extend(slots.iter().map(|&(s, _)| s));
    let body = it.list(&call);
    let body = it.cons(body, Value::Nil);
    let lambda = it.cons(it.s.lk_key, spec_list);
    let pack = it.current_package().unwrap_or(it.user_pack);
    let make = it.intern(&[b"MAKE-", &pname[..]].concat(), pack);
    let f = it.make_closure(make, false, lambda, body, it.env, it.fenv)?;
    it.set_function(make, f);

    let x = it.s.x;
    let typep = it.enter("%STRUCT-TYPE-P");
    let body = it.list(&[typep, quoted, x]);
    it.struct_fun(&[&pname[..], b"-P"].concat(), &[x], body)?;
    let copy = it.enter("%COPY-STRUCT");
    let body = it.list(&[copy, x]);
    it.struct_fun(&[b"COPY-", &pname[..]].concat(), &[x], body)?;
    Ok(name)
}

/// C `xlrdstruct`: `#S(name slot value ...)` calls MAKE-name with quoted values.
pub fn read_struct(it: &mut Interp, list: Value) -> LResult {
    if !it.is_cons(list) || !it.is_symbol(it.car(list)) {
        return error("bad structure initialization list", list);
    }
    let name = [b"MAKE-", it.symbol_name(it.car(list))].concat();
    let pack = it.current_package().unwrap_or(it.user_pack);
    let mut call = vec![it.intern(&name, pack)];
    let mut l = it.cdr(list);
    while it.is_cons(l) && it.is_cons(it.cdr(l)) {
        let slot = it.car(l);
        if !it.is_symbol(slot) {
            return error("expecting a slot name", slot);
        }
        let key_name = it.symbol_name(slot).to_vec();
        call.push(it.intern(&key_name, it.keyword_pack));
        l = it.cdr(l);
        let q = it.list(&[it.s.quote, it.car(l)]);
        call.push(q);
        l = it.cdr(l);
    }
    if it.is_cons(l) {
        return error("bad structure initialization list", l);
    }
    let expr = it.list(&call);
    it.stack.push(expr);
    let r = it.eval(expr);
    it.stack.pop();
    r
}

fn struct_arg(it: &Interp, v: Value) -> LResult<usize> {
    match it.heap.get(v) {
        Some(Obj::Struct(items)) => Ok(items.len()),
        _ => bad(v),
    }
}

/// `(%make-struct type slot...)`.
pub fn make_struct(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let ty = symbol_arg(it, a.next()?)?;
    let mut items = vec![ty];
    items.extend_from_slice(a.rest());
    Ok(it.heap.alloc(Obj::Struct(items)))
}

pub fn copy_struct(it: &mut Interp, args: &[Value]) -> LResult {
    let s = crate::builtins::one(args)?;
    struct_arg(it, s)?;
    let Some(Obj::Struct(items)) = it.heap.get(s) else {
        unreachable!()
    };
    let items = items.clone();
    Ok(it.heap.alloc(Obj::Struct(items)))
}

fn index(it: &Interp, s: Value, i: Value) -> LResult<usize> {
    let size = struct_arg(it, s)?;
    match fixnum_arg(i)? {
        n if n >= 0 && (n as usize) < size => Ok(n as usize),
        _ => error("bad structure reference", s),
    }
}

pub fn struct_ref(it: &mut Interp, args: &[Value]) -> LResult {
    let (s, i) = crate::builtins::two(args)?;
    let i = index(it, s, i)?;
    match it.heap.get(s) {
        Some(Obj::Struct(items)) => Ok(items[i]),
        _ => unreachable!(),
    }
}

pub fn struct_set(it: &mut Interp, args: &[Value]) -> LResult {
    crate::builtins::nargs(args, 3)?;
    let (s, i, v) = (args[0], args[1], args[2]);
    let i = index(it, s, i)?;
    if let Some(Obj::Struct(items)) = it.heap.get_mut(s) {
        items[i] = v;
    }
    Ok(v)
}

pub fn struct_type_p(it: &mut Interp, args: &[Value]) -> LResult {
    let (ty, v) = crate::builtins::two(args)?;
    symbol_arg(it, ty)?;
    let yes = matches!(it.heap.get(v), Some(Obj::Struct(items)) if items[0] == ty);
    Ok(crate::builtins::bool_val(it, yes))
}
