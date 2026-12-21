//! Lisp values and the heap (C: xlisp.h, xldmem.c).
//!
//! `Value` is a small `Copy` handle. Immediate data (fixnums, flonums,
//! characters) live inside it; everything else is an index into `Heap`.
//! ponytail: the heap never frees yet; mark & sweep GC comes with the evaluator (milestone 2).

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default)]
pub enum Value {
    #[default]
    Nil,
    /// C `s_unbound`: marks an unbound variable or function cell.
    Unbound,
    Fixnum(i64),
    Flonum(f64),
    /// Characters are bytes, as in XLISP-PLUS (codes 0..=255).
    Char(u8),
    Obj(Ref),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ref(u32);

/// `==` is Lisp EQ.
impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        Value::eq(*self, *other)
    }
}

impl Value {
    /// Lisp EQ. Immediates compare by value.
    pub fn eq(self, other: Value) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) | (Value::Unbound, Value::Unbound) => true,
            (Value::Fixnum(a), Value::Fixnum(b)) => a == b,
            (Value::Flonum(a), Value::Flonum(b)) => a.to_bits() == b.to_bits(),
            (Value::Char(a), Value::Char(b)) => a == b,
            (Value::Obj(a), Value::Obj(b)) => a == b,
            _ => false,
        }
    }

    pub fn is_nil(self) -> bool {
        matches!(self, Value::Nil)
    }
}

pub enum Obj {
    Cons(Value, Value),
    Symbol(Symbol),
    Str(Vec<u8>),
    Vector(Vec<Value>),
    Package(Package),
    /// Built-in function, index into `builtins::TABLE`.
    Subr(u16),
}

/// Function cell and property list are added with the evaluator (milestone 2).
pub struct Symbol {
    pub name: Vec<u8>,
    pub value: Value,
    /// Home package, or NIL when uninterned.
    pub package: Value,
}

#[derive(Default)]
pub struct Package {
    /// Name followed by nicknames.
    pub names: Vec<Vec<u8>>,
    pub internal: HashMap<Vec<u8>, Value>,
    pub external: HashMap<Vec<u8>, Value>,
    pub uses: Vec<Value>,
}

/// Non-local exit. Errors only for now; THROW, RETURN-FROM, GO join in milestone 2.
#[derive(Debug)]
pub enum Unwind {
    Error { msg: String, arg: Option<Value> },
}

pub type LResult<T = Value> = Result<T, Unwind>;

/// C `xlfail`: error without argument.
pub fn fail<T>(msg: &str) -> LResult<T> {
    Err(Unwind::Error {
        msg: msg.into(),
        arg: None,
    })
}

/// C `xlerror`: error with an offending argument.
pub fn error<T>(msg: &str, arg: Value) -> LResult<T> {
    Err(Unwind::Error {
        msg: msg.into(),
        arg: Some(arg),
    })
}

#[derive(Default)]
pub struct Heap {
    objs: Vec<Obj>,
}

impl Heap {
    pub fn alloc(&mut self, obj: Obj) -> Value {
        self.objs.push(obj);
        Value::Obj(Ref((self.objs.len() - 1) as u32))
    }

    pub fn get(&self, v: Value) -> Option<&Obj> {
        match v {
            Value::Obj(Ref(i)) => Some(&self.objs[i as usize]),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, v: Value) -> Option<&mut Obj> {
        match v {
            Value::Obj(Ref(i)) => Some(&mut self.objs[i as usize]),
            _ => None,
        }
    }
}

/// Address shown in `#<...: #addr>` printouts.
pub fn address(v: Value) -> u32 {
    match v {
        Value::Obj(Ref(i)) => i,
        _ => 0,
    }
}
