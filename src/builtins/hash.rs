//! Hash tables and HASH (C: xllist.c HASHFCNS, xlsym.c xlhash, xlbfun.c xhash).
//!
//! As in C a hash table is a structure `[HASH-TABLE, test, bucket...]`
//! whose buckets are alists, so MAPHASH visits entries in the C order.

use super::list::Test;
use super::{Args, bad, fixnum_arg, two};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value};

/// C `hash`: hash a symbol name or string (chars are signed, as in the C builds).
pub fn hash_name(name: &[u8], len: usize) -> usize {
    let mut i: i32 = 0;
    for &c in name {
        i = (i << 1) ^ (c as i8 as i32);
    }
    (i % len as i32).unsigned_abs() as usize
}

/// C `xlhash`: hash any object.
pub fn xlhash(it: &Interp, mut v: Value, len: usize) -> usize {
    loop {
        return match v {
            Value::Nil => hash_name(b"NIL", len),
            Value::Fixnum(n) => (n as u64 % len as u64) as usize,
            // ponytail: C hashes the float bits through a union whose upper half
            // is uninitialized; only the defined half is used here.
            Value::Flonum(f) => ((f as f32).to_bits() as u64 % len as u64) as usize,
            Value::Char(c) => c as usize % len,
            Value::Unbound => 0,
            Value::Obj(_) => match it.heap.get(v).unwrap() {
                Obj::Symbol(s) => hash_name(&s.name, len),
                Obj::Str(s) => hash_name(s, len),
                Obj::Subr(id) => *id as usize % len,
                Obj::Cons(a, _) => {
                    v = *a;
                    continue;
                }
                // C forgets to reduce the sum modulo len (`a + b % len`); fixed here.
                Obj::Complex(r, i) => (xlhash(it, *r, len) + xlhash(it, *i, len)) % len,
                Obj::Ratio(r) => {
                    (r.numer().iter_u32_digits().map(u64::from).sum::<u64>()
                        + r.denom().iter_u32_digits().map(u64::from).sum::<u64>())
                        as usize
                        % len
                }
                // ponytail: C sums its 16-bit bignum digits; 32-bit digits here.
                Obj::Bignum(b) => {
                    (b.iter_u32_digits().map(u64::from).sum::<u64>() % len as u64) as usize
                }
                Obj::Vector(items) | Obj::Struct(items) => {
                    items.iter().map(|&x| xlhash(it, x, len)).sum::<usize>() % len
                }
                _ => 0,
            },
        };
    }
}

/// `(hash object size)`.
pub fn hash(it: &mut Interp, args: &[Value]) -> LResult {
    let (obj, len) = two(args)?;
    match fixnum_arg(len)? {
        n if n > 0 => Ok(Value::Fixnum(xlhash(it, obj, n as usize) as i64)),
        _ => bad(len),
    }
}

/// `(make-hash-table &key :size :test)`.
pub fn make_hash_table(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let [size, test] = a.keys(it, [":SIZE", ":TEST"])?;
    let len = match size {
        Some(Value::Fixnum(n)) if n >= 1 => n as usize,
        Some(v) => return bad(v),
        None => 31,
    };
    let test = match test {
        Some(t) => t,
        None => {
            let eql = it.enter("EQL");
            it.function(eql)
        }
    };
    let mut items = vec![Value::Nil; len + 2];
    items[0] = it.s.hash_table;
    items[1] = test;
    Ok(it.heap.alloc(Obj::Struct(items)))
}

fn table_arg(it: &Interp, v: Value) -> LResult<usize> {
    match it.heap.get(v) {
        Some(Obj::Struct(items)) if items[0] == it.s.hash_table => Ok(items.len()),
        _ => bad(v),
    }
}

fn slot(it: &Interp, table: Value, i: usize) -> Value {
    match it.heap.get(table) {
        Some(Obj::Struct(items)) => items[i],
        _ => unreachable!(),
    }
}

fn set_slot(it: &mut Interp, table: Value, i: usize, v: Value) {
    if let Some(Obj::Struct(items)) = it.heap.get_mut(table) {
        items[i] = v;
    }
}

/// The bucket index of `key` and the pair holding it, if any (C `assoc`).
/// `key` and `table` must be rooted.
fn lookup(it: &mut Interp, key: Value, table: Value) -> LResult<(usize, Option<Value>)> {
    let size = table_arg(it, table)?;
    let idx = xlhash(it, key, size - 2) + 2;
    let test = Test::new(it, Some(slot(it, table, 1)), None, None);
    let mut l = slot(it, table, idx);
    let base = it.stack.len();
    while it.is_cons(l) {
        it.stack.push(l);
        let pair = it.car(l);
        if it.is_cons(pair) && test.check(it, key, it.car(pair))? {
            it.stack.truncate(base);
            return Ok((idx, Some(pair)));
        }
        l = it.cdr(l);
    }
    it.stack.truncate(base);
    Ok((idx, None))
}

/// `(gethash key table [default])`: the value and whether it was found.
pub fn gethash(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (key, table) = (a.next()?, a.next()?);
    let default = a.opt().unwrap_or(Value::Nil);
    a.done()?;
    let vals = match lookup(it, key, table)?.1 {
        Some(pair) => vec![it.cdr(pair), it.s.t],
        None => vec![default, Value::Nil],
    };
    Ok(it.set_values(vals))
}

/// C `xlsetgethash`, for `(setf (gethash key table) value)`.
pub fn set_gethash(it: &mut Interp, key: Value, table: Value, value: Value) -> LResult<()> {
    let base = it.stack.len();
    it.stack.extend([key, table, value]);
    let found = lookup(it, key, table);
    it.stack.truncate(base);
    match found? {
        (_, Some(pair)) => it.set_cdr(pair, value),
        (idx, None) => {
            let pair = it.cons(key, value);
            let l = it.cons(pair, slot(it, table, idx));
            set_slot(it, table, idx, l);
        }
    }
    Ok(())
}

pub fn remhash(it: &mut Interp, args: &[Value]) -> LResult {
    let (key, table) = two(args)?;
    let (idx, pair) = lookup(it, key, table)?;
    let Some(pair) = pair else {
        return Ok(Value::Nil);
    };
    // Unlink the first cell holding `pair` (C compares with the test again).
    let mut l = slot(it, table, idx);
    if it.car(l) == pair {
        let rest = it.cdr(l);
        set_slot(it, table, idx, rest);
    } else {
        while it.car(it.cdr(l)) != pair {
            l = it.cdr(l);
        }
        let rest = it.cdr(it.cdr(l));
        it.set_cdr(l, rest);
    }
    Ok(it.s.t)
}

pub fn clrhash(it: &mut Interp, args: &[Value]) -> LResult {
    let table = super::one(args)?;
    let size = table_arg(it, table)?;
    for i in 2..size {
        set_slot(it, table, i, Value::Nil);
    }
    Ok(table)
}

pub fn hash_table_count(it: &mut Interp, args: &[Value]) -> LResult {
    let table = super::one(args)?;
    let size = table_arg(it, table)?;
    let n: usize = (2..size)
        .map(|i| it.list_items(slot(it, table, i)).len())
        .sum();
    Ok(Value::Fixnum(n as i64))
}

/// `(maphash fn table)`: buckets from last to first, as C.
pub fn maphash(it: &mut Interp, args: &[Value]) -> LResult {
    let (fun, table) = two(args)?;
    let size = table_arg(it, table)?;
    let base = it.stack.len();
    for i in (2..size).rev() {
        let mut l = slot(it, table, i);
        while it.is_cons(l) {
            let pair = it.car(l);
            l = it.cdr(l); // in case the entry is removed
            it.stack.truncate(base);
            it.stack.push(l);
            let (k, v) = (it.car(pair), it.cdr(pair));
            if let Err(e) = it.apply(fun, &[k, v]) {
                it.stack.truncate(base);
                return Err(e);
            }
        }
    }
    it.stack.truncate(base);
    Ok(Value::Nil)
}
