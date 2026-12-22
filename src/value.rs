//! Lisp values and the heap (C: xlisp.h, xldmem.c).
//!
//! `Value` is a small `Copy` handle. Immediate data (fixnums, flonums,
//! characters) live inside it; everything else is an index into `Heap`.
//! Freed slots become `Obj::Free` and are reused; see gc.rs for the rules.

use std::collections::HashMap;
use std::rc::Rc;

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
    /// A slot released by the GC.
    Free,
    Cons(Value, Value),
    Symbol(Box<Symbol>),
    Str(Vec<u8>),
    Vector(Vec<Value>),
    Package(Box<Package>),
    /// Built-in function, index into `builtins::TABLE`.
    Subr(u16),
    Closure(Box<Closure>),
    Stream(crate::io::Stream),
    /// Always outside the fixnum range (see number.rs).
    Bignum(num_bigint::BigInt),
    /// Reduced, denominator > 1.
    Ratio(Box<num_rational::BigRational>),
    /// Real and imaginary parts: both rational or both flonums.
    Complex(Value, Value),
    /// C `STRUCT`: element 0 is the type symbol. Hash tables are
    /// `[HASH-TABLE, test function, bucket alists...]`, as in C.
    Struct(Vec<Value>),
    /// C `OBJECT`: element 0 is the class, then the instance variables (object.rs).
    Object(Vec<Value>),
}

// Most objects are conses: keep every variant small (box the big ones).
const _: () = assert!(std::mem::size_of::<Obj>() <= 40);

pub struct Symbol {
    pub name: Vec<u8>,
    pub value: Value,
    pub function: Value,
    pub plist: Value,
    /// Home package, or NIL when uninterned.
    pub package: Value,
    /// C `F_SPECIAL`: bound dynamically (DEFVAR, DEFPARAMETER, system variables).
    pub special: bool,
    /// C `F_CONSTANT`: DEFCONSTANT, T, keywords.
    pub constant: bool,
}

#[derive(Default)]
pub struct Package {
    /// Name followed by nicknames.
    pub names: Vec<Vec<u8>>,
    pub internal: HashMap<Vec<u8>, Value>,
    pub external: HashMap<Vec<u8>, Value>,
    pub uses: Vec<Value>,
    pub used_by: Vec<Value>,
    pub shadowing: Vec<Value>,
}

/// A LAMBDA or MACRO closure (C `CLOSURE` node, built by `xlclose`).
pub struct Closure {
    /// Function name (DEFUN, FLET) or NIL; names the implicit BLOCK.
    pub name: Value,
    pub is_macro: bool,
    /// The formal argument list as written.
    pub lambda: Value,
    pub body: Value,
    pub env: Value,
    pub fenv: Value,
    /// Shared so a call can hold it while evaluating default forms.
    pub params: Rc<Params>,
}

/// Parsed lambda list.
#[derive(Default)]
pub struct Params {
    pub required: Vec<Value>,
    /// (variable, default form, supplied-p variable or NIL)
    pub optional: Vec<(Value, Value, Value)>,
    /// `&rest` variable or NIL.
    pub rest: Value,
    /// `&key` parameters; `None` when the lambda list has no `&key`.
    pub keys: Option<Vec<KeyParam>>,
    pub allow_other_keys: bool,
    /// (variable, init form)
    pub aux: Vec<(Value, Value)>,
}

pub struct KeyParam {
    pub key: Value,
    pub var: Value,
    pub default: Value,
    pub svar: Value,
}

impl Params {
    /// Every Value held, for the GC.
    pub fn values(&self) -> impl Iterator<Item = Value> + '_ {
        let opt = self.optional.iter().flat_map(|&(a, b, c)| [a, b, c]);
        let keys = self
            .keys
            .iter()
            .flatten()
            .flat_map(|k| [k.key, k.var, k.default, k.svar]);
        let aux = self.aux.iter().flat_map(|&(a, b)| [a, b]);
        self.required
            .iter()
            .copied()
            .chain(opt)
            .chain([self.rest])
            .chain(keys)
            .chain(aux)
    }
}

/// Non-local exit, propagated with `?` (C `longjmp` through `CONTXT`s).
#[derive(Debug)]
pub enum Unwind {
    Error {
        msg: String,
        arg: Option<Value>,
    },
    Throw {
        tag: Value,
        val: Value,
    },
    /// RETURN-FROM the BLOCK with this context id.
    Return {
        id: i64,
        val: Value,
    },
    /// GO to `tag` in the TAGBODY with this context id.
    Go {
        id: i64,
        tag: Value,
    },
    /// TOP-LEVEL (C `xltoplevel`): back to the top-level loop, abandoning
    /// break loops and the files being loaded from the command line.
    TopLevel,
    /// CLEAN-UP (C `xlcleanup`): leave the innermost break loop.
    CleanUp,
    /// CONTINUE (C `xlcontinue`): continue from the innermost break loop.
    Continue,
    /// C `xlbrklevel`: back to the innermost (break or top-level) loop, which reads the next form.
    BrkLevel,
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
    free: Vec<u32>,
    /// Allocations since the last collection.
    pub allocated: usize,
}

impl Heap {
    pub fn alloc(&mut self, obj: Obj) -> Value {
        self.allocated += 1;
        let i = match self.free.pop() {
            Some(i) => {
                self.objs[i as usize] = obj;
                i
            }
            None => {
                self.objs.push(obj);
                (self.objs.len() - 1) as u32
            }
        };
        Value::Obj(Ref(i))
    }

    pub fn get(&self, v: Value) -> Option<&Obj> {
        match v {
            Value::Obj(Ref(i)) => {
                let obj = &self.objs[i as usize];
                debug_assert!(!matches!(obj, Obj::Free), "use of freed object #{i:x}");
                Some(obj)
            }
            _ => None,
        }
    }

    pub fn get_mut(&mut self, v: Value) -> Option<&mut Obj> {
        match v {
            Value::Obj(Ref(i)) => Some(&mut self.objs[i as usize]),
            _ => None,
        }
    }

    pub fn len(&self) -> usize {
        self.objs.len()
    }

    /// The object in slot `i`, free or not (SAVE).
    pub fn slot(&self, i: usize) -> &Obj {
        &self.objs[i]
    }

    pub fn get_slot(&self, i: usize) -> Option<&Obj> {
        self.objs.get(i)
    }

    /// A heap with these slots (RESTORE).
    pub fn from_objs(objs: Vec<Obj>) -> Heap {
        let free = (0..objs.len() as u32)
            .filter(|&i| matches!(objs[i as usize], Obj::Free))
            .collect();
        Heap {
            objs,
            free,
            allocated: 0,
        }
    }

    /// Free slots (C `nfree`).
    pub fn free_count(&self) -> usize {
        self.free.len()
    }

    /// Free every object whose mark is false; returns the number of live objects.
    pub fn sweep(&mut self, marks: &[bool]) -> usize {
        let mut live = 0;
        for (i, obj) in self.objs.iter_mut().enumerate() {
            if marks[i] {
                live += 1;
            } else if !matches!(obj, Obj::Free) {
                *obj = Obj::Free;
                self.free.push(i as u32);
            }
        }
        self.allocated = 0;
        live
    }
}

/// Heap index of an object value.
pub fn from_index(i: usize) -> Value {
    Value::Obj(Ref(i as u32))
}

pub fn index(v: Value) -> Option<usize> {
    match v {
        Value::Obj(Ref(i)) => Some(i as usize),
        _ => None,
    }
}

/// Address shown in `#<...: #addr>` printouts.
pub fn address(v: Value) -> u32 {
    index(v).unwrap_or(0) as u32
}
