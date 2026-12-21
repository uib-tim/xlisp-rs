//! List, array and predicate built-ins (C: xllist.c, parts of xlbfun.c, xlseq.c).

use super::{Args, bad, bool_val, fixnum_arg, list_arg, nargs, one, two};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, error, fail};

// --- c[ad]+r ---

fn cxr(it: &Interp, args: &[Value], path: &str) -> LResult {
    let mut v = one(args)?;
    for c in path.bytes().rev() {
        v = list_arg(it, v)?;
        v = if c == b'a' { it.car(v) } else { it.cdr(v) };
    }
    Ok(v)
}

macro_rules! cxrs {
    ($($name:ident $path:literal)*) => {$(
        pub fn $name(it: &mut Interp, args: &[Value]) -> LResult {
            cxr(it, args, $path)
        }
    )*};
}

cxrs! {
    car "a" cdr "d"
    caar "aa" cadr "ad" cdar "da" cddr "dd"
    caaar "aaa" caadr "aad" cadar "ada" caddr "add"
    cdaar "daa" cdadr "dad" cddar "dda" cdddr "ddd"
    caaaar "aaaa" caaadr "aaad" caadar "aada" caaddr "aadd"
    cadaar "adaa" cadadr "adad" caddar "adda" cadddr "addd"
    cdaaar "daaa" cdaadr "daad" cdadar "dada" cdaddr "dadd"
    cddaar "ddaa" cddadr "ddad" cdddar "ddda" cddddr "dddd"
}

// --- construction ---

pub fn cons(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, d) = two(args)?;
    Ok(it.cons(a, d))
}

pub fn list(it: &mut Interp, args: &[Value]) -> LResult {
    Ok(it.list(args))
}

pub fn list_star(it: &mut Interp, args: &[Value]) -> LResult {
    let (&tail, items) = args.split_last().ok_or_else(super::too_few)?;
    Ok(items.iter().rev().fold(tail, |acc, &x| it.cons(x, acc)))
}

/// Copy `items` in front of `tail`.
fn prepend(it: &mut Interp, items: &[Value], tail: Value) -> Value {
    items.iter().rev().fold(tail, |acc, &x| it.cons(x, acc))
}

pub fn append(it: &mut Interp, args: &[Value]) -> LResult {
    let Some((&last, init)) = args.split_last() else {
        return Ok(Value::Nil);
    };
    let mut items = Vec::new();
    for &l in init {
        let mut p = l;
        while it.is_cons(p) {
            items.push(it.car(p));
            p = it.cdr(p);
        }
        if !p.is_nil() {
            return bad(l);
        }
    }
    Ok(prepend(it, &items, last))
}

pub fn reverse(it: &mut Interp, args: &[Value]) -> LResult {
    let seq = one(args)?;
    match it.heap.get(seq) {
        _ if seq.is_nil() => Ok(Value::Nil),
        Some(Obj::Cons(..)) => {
            let items = it.list_items(seq);
            Ok(items.into_iter().fold(Value::Nil, |acc, x| it.cons(x, acc)))
        }
        Some(Obj::Vector(v)) => {
            let v: Vec<Value> = v.iter().rev().copied().collect();
            Ok(it.make_vector(v))
        }
        Some(Obj::Str(s)) => {
            let s: Vec<u8> = s.iter().rev().copied().collect();
            Ok(it.make_string(&s))
        }
        _ => bad(seq),
    }
}

pub fn nreverse(it: &mut Interp, args: &[Value]) -> LResult {
    let seq = one(args)?;
    match it.heap.get_mut(seq) {
        _ if seq.is_nil() => Ok(Value::Nil),
        Some(Obj::Vector(v)) => {
            v.reverse();
            Ok(seq)
        }
        Some(Obj::Str(s)) => {
            s.reverse();
            Ok(seq)
        }
        Some(Obj::Cons(..)) => {
            let (mut val, mut p) = (Value::Nil, seq);
            while it.is_cons(p) {
                let next = it.cdr(p);
                it.set_cdr(p, val);
                val = p;
                p = next;
            }
            Ok(val)
        }
        _ => bad(seq),
    }
}

pub fn last(it: &mut Interp, args: &[Value]) -> LResult {
    let mut l = list_arg(it, one(args)?)?;
    while it.is_cons(it.cdr(l)) {
        l = it.cdr(l);
    }
    Ok(l)
}

pub fn butlast(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let l = list_arg(it, a.next()?)?;
    let n = match a.opt() {
        Some(v) => match fixnum_arg(v)? {
            n if n < 0 => return error("bad index", v),
            n => n as usize,
        },
        None => 1,
    };
    a.done()?;
    let items = it.list_items(l);
    let keep = items.len().saturating_sub(n);
    Ok(it.list(&items[..keep]))
}

/// C `nth`: the index must be a non-negative fixnum.
fn nth_cdr(it: &Interp, args: &[Value]) -> LResult {
    let (num, l) = two(args)?;
    let mut n = fixnum_arg(num)?;
    let mut l = list_arg(it, l)?;
    if n < 0 {
        return fail("bad argument");
    }
    while it.is_cons(l) && n > 0 {
        l = it.cdr(l);
        n -= 1;
    }
    Ok(l)
}

pub fn nth(it: &mut Interp, args: &[Value]) -> LResult {
    let l = nth_cdr(it, args)?;
    Ok(if it.is_cons(l) { it.car(l) } else { l })
}

pub fn nthcdr(it: &mut Interp, args: &[Value]) -> LResult {
    nth_cdr(it, args)
}

// --- searching (C dotest2 with :test / :test-not / :key) ---

/// Parsed `:test`, `:test-not` and `:key` arguments (C `xltest`, `xlkey`).
pub struct Test {
    /// None means EQL (the C fast path).
    fun: Option<Value>,
    want: bool,
    key: Option<Value>,
}

impl Test {
    pub fn parse(it: &mut Interp, a: &mut Args) -> LResult<Test> {
        let [test, test_not, key] = a.keys(it, [":TEST", ":TEST-NOT", ":KEY"])?;
        Ok(Test::new(it, test, test_not, key))
    }

    /// From the values of `:test`, `:test-not` and `:key` (C `xltest`, `xlkey`).
    pub fn new(
        it: &mut Interp,
        test: Option<Value>,
        test_not: Option<Value>,
        key: Option<Value>,
    ) -> Test {
        let (fun, want) = match (test, test_not) {
            (Some(f), _) => (Some(f), true),
            (None, Some(f)) => (Some(f), false),
            _ => (None, true),
        };
        let eql = it.enter("EQL");
        let eql = it.function(eql);
        Test {
            fun: fun.filter(|&f| f != eql),
            want,
            key: key.filter(|k| !k.is_nil()),
        }
    }

    /// C `dotest2`: the key applies to the second argument only.
    pub fn check(&self, it: &mut Interp, x: Value, mut y: Value) -> LResult<bool> {
        if let Some(k) = self.key {
            y = it.apply(k, &[y])?;
        }
        let r = match self.fun {
            None => it.eql(x, y),
            Some(f) => {
                let sp = it.stack.len();
                it.stack.push(y);
                let r = it.apply(f, &[x, y]);
                it.stack.truncate(sp);
                !r?.is_nil()
            }
        };
        Ok(r == self.want)
    }
}

pub fn member(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let x = a.next()?;
    let mut l = list_arg(it, a.next()?)?;
    let t = Test::parse(it, &mut a)?;
    while it.is_cons(l) {
        if t.check(it, x, it.car(l))? {
            return Ok(l);
        }
        l = it.cdr(l);
        if !it.is_list(l) {
            return error("not a proper list", l);
        }
    }
    Ok(Value::Nil)
}

pub fn assoc(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let x = a.next()?;
    let mut l = list_arg(it, a.next()?)?;
    let t = Test::parse(it, &mut a)?;
    while it.is_cons(l) {
        let pair = it.car(l);
        if it.is_cons(pair) && t.check(it, x, it.car(pair))? {
            return Ok(pair);
        }
        l = it.cdr(l);
        if !it.is_list(l) {
            return error("not a proper list", l);
        }
    }
    Ok(Value::Nil)
}

pub fn length(it: &mut Interp, args: &[Value]) -> LResult {
    let v = one(args)?;
    let n = match it.heap.get(v) {
        _ if v.is_nil() => 0,
        Some(Obj::Cons(..)) => it.list_items(v).len(),
        Some(Obj::Str(s)) => s.len(),
        Some(Obj::Vector(items)) => items.len(),
        _ => return bad(v),
    };
    Ok(Value::Fixnum(n as i64))
}

/// NIL for a circular list.
pub fn list_length(it: &mut Interp, args: &[Value]) -> LResult {
    let l = list_arg(it, one(args)?)?;
    let (mut fast, mut slow, mut n) = (l, l, 0);
    while it.is_cons(fast) {
        fast = it.cdr(fast);
        if !it.is_cons(fast) {
            n += 1;
            break;
        }
        if fast == slow {
            return Ok(Value::Nil);
        }
        fast = it.cdr(fast);
        slow = it.cdr(slow);
        n += 2;
    }
    Ok(Value::Fixnum(n))
}

// --- mapping (C `map`) ---

#[derive(Clone, Copy, PartialEq)]
enum Collect {
    None,
    List,
    Concat,
}

fn map(it: &mut Interp, args: &[Value], on_cars: bool, collect: Collect) -> LResult {
    if args.len() < 2 {
        return Err(super::too_few());
    }
    let fun = args[0];
    let mut lists = args[1..].to_vec();
    for &l in &lists {
        list_arg(it, l)?;
    }
    // Result list hangs from a rooted anchor cell.
    let anchor = it.cons(Value::Nil, Value::Nil);
    let sp = it.stack.len();
    it.stack.push(anchor);
    let mut last = anchor;
    let r = (|| {
        while lists.iter().all(|&l| it.is_cons(l)) {
            let argv: Vec<Value> = lists
                .iter()
                .map(|&l| if on_cars { it.car(l) } else { l })
                .collect();
            for l in &mut lists {
                *l = it.cdr(*l);
            }
            let v = it.apply(fun, &argv)?;
            match collect {
                Collect::None => {}
                Collect::List => {
                    let cell = it.cons(v, Value::Nil);
                    it.set_cdr(last, cell);
                    last = cell;
                }
                Collect::Concat if v.is_nil() => {}
                Collect::Concat => {
                    if !it.is_cons(v) {
                        return error("non-list to concatenate", v);
                    }
                    it.set_cdr(last, v);
                    last = v;
                    while it.is_cons(it.cdr(last)) {
                        last = it.cdr(last);
                    }
                }
            }
        }
        Ok(())
    })();
    it.stack.truncate(sp);
    r?;
    Ok(match collect {
        Collect::None => args[1],
        _ => it.cdr(anchor),
    })
}

pub fn mapc(it: &mut Interp, args: &[Value]) -> LResult {
    map(it, args, true, Collect::None)
}

pub fn mapcar(it: &mut Interp, args: &[Value]) -> LResult {
    map(it, args, true, Collect::List)
}

pub fn mapl(it: &mut Interp, args: &[Value]) -> LResult {
    map(it, args, false, Collect::None)
}

pub fn maplist(it: &mut Interp, args: &[Value]) -> LResult {
    map(it, args, false, Collect::List)
}

pub fn mapcan(it: &mut Interp, args: &[Value]) -> LResult {
    map(it, args, true, Collect::Concat)
}

pub fn mapcon(it: &mut Interp, args: &[Value]) -> LResult {
    map(it, args, false, Collect::Concat)
}

// --- destructive operations ---

fn cons_arg(it: &Interp, v: Value) -> LResult {
    if it.is_cons(v) { Ok(v) } else { bad(v) }
}

pub fn rplaca(it: &mut Interp, args: &[Value]) -> LResult {
    let (c, v) = two(args)?;
    it.set_car(cons_arg(it, c)?, v);
    Ok(c)
}

pub fn rplacd(it: &mut Interp, args: &[Value]) -> LResult {
    let (c, v) = two(args)?;
    it.set_cdr(cons_arg(it, c)?, v);
    Ok(c)
}

pub fn nconc(it: &mut Interp, args: &[Value]) -> LResult {
    let Some((&tail, init)) = args.split_last() else {
        return Ok(Value::Nil);
    };
    let (mut val, mut last) = (Value::Nil, Value::Nil);
    for &l in init {
        if l.is_nil() {
            continue;
        }
        if !it.is_cons(l) {
            return bad(l);
        }
        if val.is_nil() {
            val = l;
        } else {
            it.set_cdr(last, l);
        }
        last = l;
        while it.is_cons(it.cdr(last)) {
            last = it.cdr(last);
        }
    }
    if val.is_nil() {
        return Ok(tail);
    }
    it.set_cdr(last, tail);
    Ok(val)
}

pub fn endp(it: &mut Interp, args: &[Value]) -> LResult {
    let l = list_arg(it, one(args)?)?;
    Ok(bool_val(it, l.is_nil()))
}

// --- arrays ---

pub fn make_array(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let size = a.next()?;
    let n = match fixnum_arg(size)? {
        n @ 0..=0x7fff_ffff => n as usize,
        _ => return error("out of range", size),
    };
    let [contents, elem] = a.keys(it, [":INITIAL-CONTENTS", ":INITIAL-ELEMENT"])?;
    let items = match contents.filter(|c| !c.is_nil()) {
        None => vec![elem.unwrap_or(Value::Nil); n],
        Some(c) => {
            let items = match it.heap.get(c) {
                Some(Obj::Vector(v)) => v.clone(),
                Some(Obj::Cons(..)) => it.list_items(c),
                _ => return bad(c),
            };
            if items.len() != n {
                return error("initial contents length mismatch", c);
            }
            items
        }
    };
    Ok(it.make_vector(items))
}

pub fn aref(it: &mut Interp, args: &[Value]) -> LResult {
    let (arr, index) = two(args)?;
    let i = fixnum_arg(index)?;
    match it.heap.get(arr) {
        Some(Obj::Str(s)) => match usize::try_from(i).ok().and_then(|i| s.get(i)) {
            Some(&c) => Ok(Value::Char(c)),
            None => error("string index out of bounds", index),
        },
        Some(Obj::Vector(v)) => match usize::try_from(i).ok().and_then(|i| v.get(i)) {
            Some(&x) => Ok(x),
            None => error("array index out of bounds", index),
        },
        _ => bad(arr),
    }
}

pub fn vector(it: &mut Interp, args: &[Value]) -> LResult {
    Ok(it.make_vector(args.to_vec()))
}

// --- predicates ---

fn pred(it: &Interp, args: &[Value], f: impl Fn(&Interp, Value) -> bool) -> LResult {
    let v = one(args)?;
    Ok(bool_val(it, f(it, v)))
}

fn obj_is(it: &Interp, v: Value, f: impl Fn(&Obj) -> bool) -> bool {
    it.heap.get(v).is_some_and(f)
}

pub fn atom(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| !it.is_cons(v))
}

pub fn symbolp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| it.is_symbol(v))
}

pub fn numberp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| it.is_number(v))
}

pub fn integerp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| it.num(v).is_some_and(|n| n.is_integer()))
}

pub fn floatp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |_, v| matches!(v, Value::Flonum(_)))
}

pub fn stringp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| {
        obj_is(it, v, |o| matches!(o, Obj::Str(_)))
    })
}

pub fn characterp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |_, v| matches!(v, Value::Char(_)))
}

pub fn arrayp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| {
        obj_is(it, v, |o| matches!(o, Obj::Vector(_)))
    })
}

pub fn streamp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| it.is_stream(v))
}

pub fn null(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |_, v| v.is_nil())
}

pub fn listp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| it.is_list(v))
}

pub fn consp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| it.is_cons(v))
}

pub fn functionp(it: &mut Interp, args: &[Value]) -> LResult {
    pred(it, args, |it, v| {
        obj_is(it, v, |o| matches!(o, Obj::Subr(_) | Obj::Closure(_)))
    })
}

pub fn eq(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two(args)?;
    Ok(bool_val(it, a == b))
}

pub fn eql(it: &mut Interp, args: &[Value]) -> LResult {
    let (a, b) = two(args)?;
    Ok(bool_val(it, it.eql(a, b)))
}

pub fn equal(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 2)?;
    Ok(bool_val(it, it.equal(args[0], args[1])))
}

impl Interp {
    /// C `equal`: conses and strings by contents, everything else by EQL.
    pub fn equal(&self, mut a: Value, mut b: Value) -> bool {
        loop {
            if self.eql(a, b) {
                return true;
            }
            match (self.heap.get(a), self.heap.get(b)) {
                (Some(Obj::Str(x)), Some(Obj::Str(y))) => return x == y,
                (Some(Obj::Cons(a1, d1)), Some(Obj::Cons(a2, d2))) => {
                    if !self.equal(*a1, *a2) {
                        return false;
                    }
                    (a, b) = (*d1, *d2);
                }
                _ => return false,
            }
        }
    }
}
