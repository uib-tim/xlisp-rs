//! The object system (C: xlobj.c).
//!
//! An object is `Obj::Object([class, ivar0, ivar1, ...])`. Classes are
//! objects of class CLASS with the instance variables below. A method runs
//! with an environment frame `(object . class-where-found)` so instance and
//! class variables resolve like lexical variables (see `Interp::lookup_var`).

use crate::builtins::{Args, bad};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, address, error, fail};

// Ids of the built-in methods in `builtins::TABLE` (C FT_CLNEW, ...).
pub const CLNEW: u16 = 8;
pub const CLISNEW: u16 = 9;
pub const CLANSWER: u16 = 10;
pub const OBISNEW: u16 = 11;
pub const OBCLASS: u16 = 12;
pub const OBSHOW: u16 = 13;
pub const OBPRIN1: u16 = 14;

// Instance variables of a class (C xldmem.h).
const MESSAGES: usize = 0;
const IVARS: usize = 1;
const CVARS: usize = 2;
const CVALS: usize = 3;
const SUPERCLASS: usize = 4;
const IVARCNT: usize = 5;
const IVARTOTAL: usize = 6;
const PNAME: usize = 7;
const CLASSSIZE: usize = 8;

/// Where a variable lives: a binding cell `(sym . value)` or a slot of an
/// object or class-variable vector.
#[derive(Clone, Copy)]
pub enum Slot {
    Cell(Value),
    Elem(Value, usize),
}

impl Interp {
    pub fn is_object(&self, v: Value) -> bool {
        matches!(self.heap.get(v), Some(Obj::Object(_)))
    }

    fn elems(&self, v: Value) -> &[Value] {
        match self.heap.get(v) {
            Some(Obj::Object(items) | Obj::Vector(items)) => items,
            _ => &[],
        }
    }

    pub fn elems_of(&self, v: Value) -> &[Value] {
        match self.heap.get(v) {
            Some(Obj::Object(items) | Obj::Vector(items) | Obj::Struct(items)) => items,
            _ => &[],
        }
    }

    pub fn class_of(&self, obj: Value) -> Value {
        self.elems(obj)[0]
    }

    fn ivar(&self, obj: Value, n: usize) -> Value {
        self.elems(obj).get(n + 1).copied().unwrap_or(Value::Nil)
    }

    fn set_ivar(&mut self, obj: Value, n: usize, v: Value) {
        self.set_slot(Slot::Elem(obj, n + 1), v);
    }

    pub fn get_slot(&self, s: Slot) -> Value {
        match s {
            Slot::Cell(c) => self.cdr(c),
            Slot::Elem(v, i) => self.elems(v)[i],
        }
    }

    pub fn set_slot(&mut self, s: Slot, val: Value) {
        match s {
            Slot::Cell(c) => self.set_cdr(c, val),
            Slot::Elem(v, i) => {
                if let Some(Obj::Object(items) | Obj::Vector(items)) = self.heap.get_mut(v) {
                    items[i] = val;
                }
            }
        }
    }

    fn new_object(&mut self, cls: Value, size: usize) -> Value {
        let mut items = vec![Value::Nil; size + 1];
        items[0] = cls;
        self.heap.alloc(Obj::Object(items))
    }

    /// C `getivcnt`.
    fn ivcnt(&self, cls: Value, which: usize) -> LResult<usize> {
        match self.ivar(cls, which) {
            Value::Fixnum(n) if n >= 0 => Ok(n as usize),
            _ => fail("bad value for instance variable count"),
        }
    }

    /// C `xlobgetvalue`/`xlobsetvalue`: in frame `(obj . cls)`, a class
    /// variable of `cls` itself (C is built with NOCLASSVARINH: they are not
    /// inherited), else an instance variable of `cls` or a superclass.
    pub fn object_slot(&self, frame: Value, sym: Value) -> Option<Slot> {
        let obj = self.car(frame);
        let mut cls = self.cdr(frame);
        let mut names = self.ivar(cls, CVARS);
        let mut n = 0;
        while self.is_cons(names) {
            if self.car(names) == sym {
                return Some(Slot::Elem(self.ivar(cls, CVALS), n));
            }
            names = self.cdr(names);
            n += 1;
        }
        while self.is_object(cls) {
            let total = self.ivcnt(cls, IVARTOTAL).ok()?;
            let cnt = self.ivcnt(cls, IVARCNT).ok()?;
            let mut names = self.ivar(cls, IVARS);
            for n in total - cnt..total {
                if self.car(names) == sym {
                    return Some(Slot::Elem(obj, n + 1));
                }
                names = self.cdr(names);
            }
            cls = self.ivar(cls, SUPERCLASS);
        }
        None
    }

    /// C `xlclass`: a class bound to a constant.
    fn make_class(&mut self, name: &str, vcnt: usize) -> Value {
        let sym = self.enter(name);
        let cls = self.new_object(Value::Nil, CLASSSIZE);
        self.set_value(sym, cls);
        self.symbol_mut(sym).unwrap().constant = true;
        self.set_ivar(cls, IVARCNT, Value::Fixnum(vcnt as i64));
        self.set_ivar(cls, IVARTOTAL, Value::Fixnum(vcnt as i64));
        let pname = self.make_string(name.as_bytes());
        self.set_ivar(cls, PNAME, pname);
        cls
    }

    /// C `entermsg`: the `(selector . method)` entry of a class.
    fn enter_msg(&mut self, cls: Value, msg: Value) -> Value {
        let mut l = self.ivar(cls, MESSAGES);
        while self.is_cons(l) {
            let m = self.car(l);
            if self.car(m) == msg {
                return m;
            }
            l = self.cdr(l);
        }
        let m = self.cons(msg, Value::Nil);
        let l = self.cons(m, self.ivar(cls, MESSAGES));
        self.set_ivar(cls, MESSAGES, l);
        m
    }

    fn add_msg(&mut self, cls: Value, msg: &str, id: u16) {
        let sym = self.enter(msg);
        let m = self.enter_msg(cls, sym);
        let f = self.heap.alloc(Obj::Subr(id));
        self.set_cdr(m, f);
    }

    /// C `xloinit`.
    pub(crate) fn init_objects(&mut self) {
        let class = self.make_class("CLASS", CLASSSIZE);
        if let Some(Obj::Object(items)) = self.heap.get_mut(class) {
            items[0] = class;
        }
        let object = self.make_class("OBJECT", 0);
        if let Some(Obj::Object(items)) = self.heap.get_mut(object) {
            items[0] = class;
        }
        self.set_ivar(class, SUPERCLASS, object);
        // C pushes them in reverse, so IVARS reads MESSAGES ... PNAME.
        for name in [
            "PNAME",
            "IVARTOTAL",
            "IVARCNT",
            "SUPERCLASS",
            "CVALS",
            "CVARS",
            "IVARS",
            "MESSAGES",
        ] {
            let s = self.enter(name);
            let l = self.cons(s, self.ivar(class, IVARS));
            self.set_ivar(class, IVARS, l);
        }
        self.add_msg(class, ":NEW", CLNEW);
        self.add_msg(class, ":ISNEW", CLISNEW);
        self.add_msg(class, ":ANSWER", CLANSWER);
        self.add_msg(object, ":ISNEW", OBISNEW);
        self.add_msg(object, ":CLASS", OBCLASS);
        self.add_msg(object, ":SHOW", OBSHOW);
        self.add_msg(object, ":PRIN1", OBPRIN1);
        self.cls_class = class;
        self.cls_object = object;
    }

    /// The `(selector . method)` entry for `sym` and the class it was found in.
    fn find_method(&self, mut cls: Value, sym: Value) -> Option<(Value, Value)> {
        while !cls.is_nil() {
            let mut l = self.ivar(cls, MESSAGES);
            while self.is_cons(l) {
                let m = self.car(l);
                if !m.is_nil() && self.car(m) == sym {
                    return Some((cls, m));
                }
                l = self.cdr(l);
            }
            cls = self.ivar(cls, SUPERCLASS);
        }
        None
    }

    /// C `sendmsg`: `args` excludes `obj`; all of them must be rooted.
    pub fn send_msg(&mut self, obj: Value, cls: Value, sym: Value, args: &[Value]) -> LResult {
        let Some((msgcls, msg)) = self.find_method(cls, sym) else {
            return error("no method for this message", sym);
        };
        let method = self.cdr(msg);
        let mut argv = Vec::with_capacity(args.len() + 1);
        argv.push(obj);
        argv.extend_from_slice(args);
        let val = match self.heap.get(method) {
            Some(Obj::Subr(_)) => {
                let v = self.apply(method, &argv)?;
                self.results = None;
                v
            }
            Some(Obj::Closure(c)) if !c.is_macro => self.call_method(obj, msgcls, method, &argv)?,
            _ => return error("bad method", method),
        };
        if sym == self.s.k_new && !val.is_nil() {
            let sp = self.stack.len();
            self.stack.push(val);
            let r = self.send_msg(val, self.class_of(val), self.s.k_isnew, args);
            self.stack.truncate(sp);
            r?;
            self.results = None;
        }
        Ok(val)
    }

    /// C `evmethod`: run a method closure with the object frame in its environment.
    fn call_method(&mut self, obj: Value, msgcls: Value, fun: Value, args: &[Value]) -> LResult {
        let Some(Obj::Closure(c)) = self.heap.get(fun) else {
            unreachable!()
        };
        let (name, params, body, env, fenv) = (c.name, c.params.clone(), c.body, c.env, c.fenv);
        self.scoped(|it| {
            it.stack.push(fun);
            let frame = it.cons(obj, msgcls);
            let env = it.cons(frame, env);
            it.env = it.cons(Value::Nil, env);
            it.fenv = fenv;
            it.bind_args(&params, args)?;
            it.results = None;
            if name.is_nil() {
                it.eval_body(body)
            } else {
                it.in_block(name, |it| it.eval_body(body))
            }
        })
    }

    /// True when printing `obj` would run the built-in `:PRIN1` (no Lisp code).
    pub fn default_prin1(&self, obj: Value) -> bool {
        self.find_method(self.class_of(obj), self.s.k_prin1)
            .is_some_and(|(_, m)| matches!(self.heap.get(self.cdr(m)), Some(Obj::Subr(OBPRIN1))))
    }

    /// C `xputobj`.
    pub fn put_object(&self, v: Value, out: &mut Vec<u8>) {
        let cls = self.class_of(v);
        let (what, named) = if cls == self.cls_class {
            ("class", self.ivar(v, PNAME))
        } else {
            ("a", self.ivar(cls, PNAME))
        };
        let s = match self.heap.get(named) {
            Some(Obj::Str(n)) => format!("#<{what} {}: #", String::from_utf8_lossy(n)),
            _ if what == "class" => "#<class ???: #".to_string(),
            _ => "#<a ??? object: #".to_string(),
        };
        out.extend_from_slice(s.as_bytes());
        out.extend_from_slice(format!("{:x}>", address(v)).as_bytes());
    }
}

// --- built-ins ---

fn object_arg(it: &Interp, v: Value) -> LResult {
    if it.is_object(v) { Ok(v) } else { bad(v) }
}

/// `(send object selector args...)`.
pub fn send(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let obj = object_arg(it, a.next()?)?;
    let sym = crate::builtins::symbol_arg(it, a.next()?)?;
    let cls = it.class_of(obj);
    it.send_msg(obj, cls, sym, a.rest())
}

/// `(send-super selector args...)`: from inside a method, start at the superclass.
pub fn send_super(it: &mut Interp, args: &[Value]) -> LResult {
    let mut env = it.env;
    while !env.is_nil() {
        let p = it.car(env);
        if !p.is_nil() && it.is_cons(p) && it.is_object(it.car(p)) {
            let mut a = Args::new(args);
            let sym = crate::builtins::symbol_arg(it, a.next()?)?;
            let (obj, cls) = (it.car(p), it.cdr(p));
            let sup = it.ivar(cls, SUPERCLASS);
            return it.send_msg(obj, sup, sym, a.rest());
        }
        env = it.cdr(env);
    }
    fail("not in a method")
}

pub fn objectp(it: &mut Interp, args: &[Value]) -> LResult {
    let v = crate::builtins::one(args)?;
    Ok(crate::builtins::bool_val(it, it.is_object(v)))
}

pub fn obisnew(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let obj = object_arg(it, a.next()?)?;
    a.done()?;
    Ok(obj)
}

pub fn obclass(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let obj = object_arg(it, a.next()?)?;
    a.done()?;
    Ok(it.class_of(obj))
}

/// `:SHOW [stream]`: the object, its class and its instance variables.
pub fn obshow(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let obj = object_arg(it, a.next()?)?;
    let s = crate::io::out_arg(it, &mut a)?;
    a.done()?;
    let mut cls = it.class_of(obj);
    it.put(s, b"Object is ");
    it.print_to(s, obj, true)?;
    it.put(s, b", Class is ");
    it.print_to(s, cls, true)?;
    it.put(s, b"\n");
    while !cls.is_nil() {
        let mut names = it.ivar(cls, IVARS);
        let total = it.ivcnt(cls, IVARTOTAL)?;
        let cnt = it.ivcnt(cls, IVARCNT)?;
        for n in total - cnt..total {
            it.put(s, b"  ");
            it.print_to(s, it.car(names), true)?;
            it.put(s, b" = ");
            it.print_to(s, it.ivar(obj, n), true)?;
            it.put(s, b"\n");
            names = it.cdr(names);
        }
        cls = it.ivar(cls, SUPERCLASS);
    }
    Ok(obj)
}

/// `:PRIN1 [stream]`: the default `#<a Name: #addr>`.
pub fn obprin1(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let obj = object_arg(it, a.next()?)?;
    let s = crate::io::out_arg(it, &mut a)?;
    a.done()?;
    let mut out = Vec::new();
    it.put_object(obj, &mut out);
    it.put(s, &out);
    Ok(obj)
}

/// Class `:NEW`: an instance with every variable NIL (`:ISNEW` follows).
pub fn clnew(it: &mut Interp, args: &[Value]) -> LResult {
    let cls = object_arg(it, *args.first().ok_or_else(crate::builtins::too_few)?)?;
    let n = it.ivcnt(cls, IVARTOTAL)?;
    Ok(it.new_object(cls, n))
}

/// Class `:ISNEW ivars [cvars [superclass]]`.
pub fn clisnew(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let cls = object_arg(it, a.next()?)?;
    let ivars = crate::builtins::list_arg(it, a.next()?)?;
    let cvars = match a.opt() {
        Some(v) => crate::builtins::list_arg(it, v)?,
        None => Value::Nil,
    };
    let sup = match a.opt() {
        Some(v) => object_arg(it, v)?,
        None => it.cls_object,
    };
    a.done()?;
    it.set_ivar(cls, IVARS, ivars);
    it.set_ivar(cls, CVARS, cvars);
    let ncv = it.list_items(cvars).len();
    let cvals = if ncv > 0 {
        it.heap.alloc(Obj::Vector(vec![Value::Nil; ncv]))
    } else {
        Value::Nil
    };
    it.set_ivar(cls, CVALS, cvals);
    it.set_ivar(cls, SUPERCLASS, sup);
    let n = it.list_items(ivars).len();
    it.set_ivar(cls, IVARCNT, Value::Fixnum(n as i64));
    let total = n + it.ivcnt(sup, IVARTOTAL)?;
    it.set_ivar(cls, IVARTOTAL, Value::Fixnum(total as i64));
    Ok(cls)
}

/// Class `:ANSWER selector fargs body`: a method closing over the caller's environment.
pub fn clanswer(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let cls = object_arg(it, a.next()?)?;
    let msg = crate::builtins::symbol_arg(it, a.next()?)?;
    let fargs = crate::builtins::list_arg(it, a.next()?)?;
    let code = crate::builtins::list_arg(it, a.next()?)?;
    a.done()?;
    let m = it.enter_msg(cls, msg);
    let fargs = it.cons(it.s.self_, fargs);
    it.stack.push(fargs);
    let f = it.make_closure(msg, false, fargs, code, it.env, it.fenv)?;
    it.set_cdr(m, f);
    Ok(cls)
}
