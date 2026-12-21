//! Sequence functions (C: xlseq.c), SORT, set and tree functions (xllist.c),
//! COERCE (xlsys.c) and COMPLEMENT (xlcont.c).
//!
//! Sequences are lists, vectors and strings. Most functions work on a copy
//! of the elements (`Vec<Value>`); the elements stay reachable from the
//! argument sequence, which is rooted. New values produced by calling Lisp
//! functions are pushed on the stack.

use super::list::Test;
use super::string::seq_items;
use super::{Args, bad, bool_val, fixnum_arg, one, two};
use crate::interp::Interp;
use crate::value::{LResult, Obj, Value, error, fail};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    List,
    Vector,
    Str,
}

/// C `getlength` type check.
fn kind(it: &Interp, v: Value) -> LResult<Kind> {
    match it.heap.get(v) {
        _ if v.is_nil() => Ok(Kind::List),
        Some(Obj::Cons(..)) => Ok(Kind::List),
        Some(Obj::Vector(_)) => Ok(Kind::Vector),
        Some(Obj::Str(_)) => Ok(Kind::Str),
        _ => bad(v),
    }
}

/// Build a sequence of `kind` (C `cattocons`, `cattovector`, `cattostring`).
fn build(it: &mut Interp, kind: Kind, items: &[Value]) -> LResult {
    Ok(match kind {
        Kind::List => it.list(items),
        Kind::Vector => it.make_vector(items.to_vec()),
        Kind::Str => {
            let mut s = Vec::with_capacity(items.len());
            for &c in items {
                let Value::Char(c) = c else {
                    return error("can't make into string", c);
                };
                s.push(c);
            }
            it.make_string(&s)
        }
    })
}

/// Store `items` back into `seq` (same length), for the destructive functions.
fn store(it: &mut Interp, seq: Value, items: &[Value]) {
    if it.is_cons(seq) {
        let mut p = seq;
        for &x in items {
            it.set_car(p, x);
            p = it.cdr(p);
        }
        return;
    }
    match it.heap.get_mut(seq) {
        Some(Obj::Vector(v)) => v.copy_from_slice(items),
        Some(Obj::Str(s)) => {
            for (b, &c) in s.iter_mut().zip(items) {
                if let Value::Char(c) = c {
                    *b = c;
                }
            }
        }
        _ => {}
    }
}

/// C `xlcvttype` for the sequence types.
fn seq_type(it: &Interp, ty: Value) -> Option<Kind> {
    if !it.is_symbol(ty) || ty.is_nil() {
        return None;
    }
    match it.symbol_name(ty) {
        b"CONS" | b"LIST" => Some(Kind::List),
        // C knows only ARRAY; VECTOR is accepted as well.
        b"ARRAY" | b"VECTOR" => Some(Kind::Vector),
        b"STRING" => Some(Kind::Str),
        _ => None,
    }
}

/// C `getseqbounds`.
fn bounds(len: usize, start: Option<Value>, end: Option<Value>) -> LResult<(usize, usize)> {
    let start = match start {
        None => 0,
        Some(v) => match fixnum_arg(v)? {
            n if n < 0 || n as usize > len => return error("range error", v),
            n => n as usize,
        },
    };
    let end = match end {
        None | Some(Value::Nil) => len,
        Some(v) => match fixnum_arg(v)? {
            n if n < start as i64 || n as usize > len => return error("range error", v),
            n => n as usize,
        },
    };
    Ok((start, end))
}

/// `:count`: -1 means no limit; negative values count as 0.
fn count_arg(v: Option<Value>) -> LResult<i64> {
    match v {
        None | Some(Value::Nil) => Ok(-1),
        Some(v) => Ok(fixnum_arg(v)?.max(0)),
    }
}

fn apply1(it: &mut Interp, f: Value, x: Value) -> LResult {
    it.apply(f, &[x])
}

/// C `xlkey`: NIL (or no :key) means no key function.
fn key_arg(it: &mut Interp, key: Option<Value>) -> Option<Value> {
    let identity = it.enter("IDENTITY");
    key.filter(|&k| !k.is_nil() && k != identity)
}

fn keyed(it: &mut Interp, key: Option<Value>, x: Value) -> LResult {
    match key {
        Some(k) => apply1(it, k, x),
        None => Ok(x),
    }
}

/// What the REMOVE, FIND, ... families look for.
enum Pred {
    /// `(remove item seq :test ...)`: C `dotest2(item, elem)`.
    Item(Value, Test),
    /// `-IF` (true) and `-IF-NOT` (false) with an optional key: C `dotest1`.
    Fn(Value, bool, Option<Value>),
}

impl Pred {
    fn hit(&self, it: &mut Interp, e: Value) -> LResult<bool> {
        match self {
            Pred::Item(x, t) => t.check(it, *x, e),
            Pred::Fn(f, want, key) => {
                let sp = it.stack.len();
                let e = keyed(it, *key, e)?;
                it.stack.push(e);
                let r = apply1(it, *f, e);
                it.stack.truncate(sp);
                Ok(!r?.is_nil() == *want)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Item,
    If,
    IfNot,
}

/// Arguments common to REMOVE, DELETE, SUBSTITUTE and NSUBSTITUTE.
struct Common {
    pred: Pred,
    seq: Value,
    kind: Kind,
    items: Vec<Value>,
    start: usize,
    end: usize,
    count: i64,
    from_end: bool,
}

/// `[new] item-or-fn seq &key :test :test-not :key :start :end :count :from-end`.
fn common(it: &mut Interp, a: &mut Args, mode: Mode) -> LResult<Common> {
    let x = a.next()?;
    let seq = a.next()?;
    let [test, test_not, key, start, end, count, from_end] = a.keys(
        it,
        [
            ":TEST",
            ":TEST-NOT",
            ":KEY",
            ":START",
            ":END",
            ":COUNT",
            ":FROM-END",
        ],
    )?;
    let kind = kind(it, seq)?;
    let items = seq_items(it, seq)?;
    let (start, end) = bounds(items.len(), start, end)?;
    let count = count_arg(count)?;
    let key = key_arg(it, key);
    let pred = match mode {
        Mode::Item => Pred::Item(x, Test::new(it, test, test_not, key)),
        _ if test.is_some() || test_not.is_some() => return fail("too many arguments"),
        Mode::If => Pred::Fn(x, true, key),
        Mode::IfNot => Pred::Fn(x, false, key),
    };
    Ok(Common {
        pred,
        seq,
        kind,
        items,
        start,
        end,
        count,
        from_end: from_end.is_some_and(|v| !v.is_nil()),
    })
}

impl Common {
    /// Which elements match, honouring :start, :end, :count and :from-end.
    fn hits(&self, it: &mut Interp) -> LResult<Vec<bool>> {
        let mut hit = vec![false; self.items.len()];
        let mut left = self.count;
        let range = self.start..self.end;
        let order: Box<dyn Iterator<Item = usize>> = if self.from_end && self.count > 0 {
            Box::new(range.rev())
        } else {
            Box::new(range)
        };
        for i in order {
            if left == 0 {
                break;
            }
            if self.pred.hit(it, self.items[i])? {
                hit[i] = true;
                left -= i64::from(left > 0);
            }
        }
        Ok(hit)
    }

    fn kept(&self, hit: &[bool]) -> Vec<Value> {
        self.items
            .iter()
            .zip(hit)
            .filter(|(_, h)| !**h)
            .map(|(&x, _)| x)
            .collect()
    }
}

fn remove_gen(it: &mut Interp, args: &[Value], mode: Mode) -> LResult {
    let c = common(it, &mut Args::new(args), mode)?;
    if c.seq.is_nil() {
        return Ok(Value::Nil);
    }
    let hit = c.hits(it)?;
    build(it, c.kind, &c.kept(&hit))
}

/// Like REMOVE, but reuses the list cells (C relinks them); a vector or
/// string is compacted in place and copied when it gets shorter.
fn delete_gen(it: &mut Interp, args: &[Value], mode: Mode) -> LResult {
    let c = common(it, &mut Args::new(args), mode)?;
    if c.seq.is_nil() {
        return Ok(Value::Nil);
    }
    let hit = c.hits(it)?;
    let kept = c.kept(&hit);
    if c.kind != Kind::List {
        if kept.len() == c.items.len() {
            return Ok(c.seq);
        }
        return build(it, c.kind, &kept);
    }
    let mut cells = Vec::new();
    let mut p = c.seq;
    while it.is_cons(p) {
        cells.push(p);
        p = it.cdr(p);
    }
    let kept: Vec<Value> = cells
        .iter()
        .zip(&hit)
        .filter(|(_, h)| !**h)
        .map(|(&c, _)| c)
        .collect();
    for w in kept.windows(2) {
        it.set_cdr(w[0], w[1]);
    }
    match kept.last() {
        Some(&l) => {
            it.set_cdr(l, Value::Nil);
            Ok(kept[0])
        }
        None => Ok(Value::Nil),
    }
}

fn substitute_args(
    it: &mut Interp,
    args: &[Value],
    mode: Mode,
) -> LResult<(Value, Common, Vec<bool>)> {
    let mut a = Args::new(args);
    let new = a.next()?;
    let c = common(it, &mut a, mode)?;
    if c.kind == Kind::Str && !matches!(new, Value::Char(_)) {
        return error("substitution invalid for string", new);
    }
    let hit = if c.seq.is_nil() {
        Vec::new()
    } else {
        c.hits(it)?
    };
    Ok((new, c, hit))
}

fn replaced(new: Value, c: &Common, hit: &[bool]) -> Vec<Value> {
    c.items
        .iter()
        .zip(hit)
        .map(|(&x, &h)| if h { new } else { x })
        .collect()
}

fn substitute_gen(it: &mut Interp, args: &[Value], mode: Mode) -> LResult {
    let (new, c, hit) = substitute_args(it, args, mode)?;
    if c.seq.is_nil() {
        return Ok(Value::Nil);
    }
    build(it, c.kind, &replaced(new, &c, &hit))
}

fn nsubstitute_gen(it: &mut Interp, args: &[Value], mode: Mode) -> LResult {
    let (new, c, hit) = substitute_args(it, args, mode)?;
    store(it, c.seq, &replaced(new, &c, &hit));
    Ok(c.seq)
}

#[derive(Clone, Copy, PartialEq)]
enum Sink {
    Count,
    Find,
    Position,
}

/// C `xlkitchensink`: COUNT, FIND and POSITION with their -IF variants.
fn sink(it: &mut Interp, args: &[Value], what: Sink, mode: Mode) -> LResult {
    let mut a = Args::new(args);
    let x = a.next()?;
    let seq = a.next()?;
    let [test, test_not, key, start, end, from_end] = a.keys(
        it,
        [":TEST", ":TEST-NOT", ":KEY", ":START", ":END", ":FROM-END"],
    )?;
    let kind = kind(it, seq)?;
    let items = seq_items(it, seq)?;
    let (start, end) = bounds(items.len(), start, end)?;
    let key = key_arg(it, key);
    let pred = match mode {
        Mode::Item => Pred::Item(x, Test::new(it, test, test_not, key)),
        _ if test.is_some() || test_not.is_some() => return fail("too many arguments"),
        Mode::If => Pred::Fn(x, true, key),
        Mode::IfNot => Pred::Fn(x, false, key),
    };
    let from_end = from_end.is_some_and(|v| !v.is_nil());
    let (mut n, mut found) = (0, None);
    // C tests lists front to back even with :from-end (keeping the last
    // match), vectors and strings back to front.
    let order: Box<dyn Iterator<Item = usize>> = if from_end && kind != Kind::List {
        Box::new((start..end).rev())
    } else {
        Box::new(start..end)
    };
    for i in order {
        if pred.hit(it, items[i])? {
            n += 1;
            found = Some(i);
            if what != Sink::Count && !(from_end && kind == Kind::List) {
                break;
            }
        }
    }
    Ok(match what {
        Sink::Count => Value::Fixnum(n),
        Sink::Find => found.map_or(Value::Nil, |i| items[i]),
        Sink::Position => found.map_or(Value::Nil, |i| Value::Fixnum(i as i64)),
    })
}

macro_rules! family {
    ($($name:ident = $f:ident($($arg:expr),*);)*) => {$(
        pub fn $name(it: &mut Interp, args: &[Value]) -> LResult {
            $f(it, args, $($arg),*)
        }
    )*};
}

family! {
    remove = remove_gen(Mode::Item);
    remove_if = remove_gen(Mode::If);
    remove_if_not = remove_gen(Mode::IfNot);
    delete = delete_gen(Mode::Item);
    delete_if = delete_gen(Mode::If);
    delete_if_not = delete_gen(Mode::IfNot);
    substitute = substitute_gen(Mode::Item);
    substitute_if = substitute_gen(Mode::If);
    substitute_if_not = substitute_gen(Mode::IfNot);
    nsubstitute = nsubstitute_gen(Mode::Item);
    nsubstitute_if = nsubstitute_gen(Mode::If);
    nsubstitute_if_not = nsubstitute_gen(Mode::IfNot);
    count = sink(Sink::Count, Mode::Item);
    count_if = sink(Sink::Count, Mode::If);
    count_if_not = sink(Sink::Count, Mode::IfNot);
    find = sink(Sink::Find, Mode::Item);
    find_if = sink(Sink::Find, Mode::If);
    find_if_not = sink(Sink::Find, Mode::IfNot);
    position = sink(Sink::Position, Mode::Item);
    position_if = sink(Sink::Position, Mode::If);
    position_if_not = sink(Sink::Position, Mode::IfNot);
}

/// C `xelt`.
pub fn elt(it: &mut Interp, args: &[Value]) -> LResult {
    let (seq, index) = two(args)?;
    let i = fixnum_arg(index)?;
    let items = match it.heap.get(seq) {
        _ if seq.is_nil() => Vec::new(),
        Some(Obj::Cons(..)) => it.list_items(seq),
        Some(Obj::Str(_) | Obj::Vector(_)) => seq_items(it, seq)?,
        _ => return bad(seq),
    };
    usize::try_from(i)
        .ok()
        .and_then(|i| items.get(i).copied())
        .map_or_else(|| error("index out of bounds", index), Ok)
}

/// `(search seq1 seq2 &key :test :test-not :key :start1 :end1 :start2 :end2)`.
pub fn search(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (s1, s2) = (a.next()?, a.next()?);
    let (i1, i2) = (seq_items(it, s1)?, seq_items(it, s2)?);
    let [test, test_not, key, start1, end1, start2, end2] = a.keys(
        it,
        [
            ":TEST",
            ":TEST-NOT",
            ":KEY",
            ":START1",
            ":END1",
            ":START2",
            ":END2",
        ],
    )?;
    let (start1, end1) = bounds(i1.len(), start1, end1)?;
    let (start2, end2) = bounds(i2.len(), start2, end2)?;
    let key = key_arg(it, key);
    let t = Test::new(it, test, test_not, key);
    let len1 = end1 - start1;
    if end2 - start2 < len1 || end2 == start2 {
        return Ok(Value::Nil);
    }
    'outer: for i in start2..=end2 - len1 {
        for j in 0..len1 {
            // C dotest2s: the key applies to both elements.
            let sp = it.stack.len();
            let x = keyed(it, key, i1[start1 + j])?;
            it.stack.push(x);
            let ok = t.check(it, x, i2[i + j]);
            it.stack.truncate(sp);
            if !ok? {
                continue 'outer;
            }
        }
        return Ok(Value::Fixnum(i as i64));
    }
    Ok(Value::Nil)
}

/// `(reduce fn seq &key :initial-value :start :end)`.
pub fn reduce(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (f, seq) = (a.next()?, a.next()?);
    let [init, start, end] = a.keys(it, [":INITIAL-VALUE", ":START", ":END"])?;
    kind(it, seq)?;
    let items = seq_items(it, seq)?;
    let (start, end) = bounds(items.len(), start, end)?;
    let mut rest = items[start..end].iter().copied();
    let mut acc = match init {
        Some(v) => v,
        None => match rest.next() {
            Some(v) => v,
            None => return it.apply(f, &[]),
        },
    };
    let sp = it.stack.len();
    for x in rest {
        it.stack.push(acc);
        acc = it.apply(f, &[acc, x])?;
    }
    it.stack.truncate(sp);
    Ok(acc)
}

/// `(remove-duplicates seq &key :test :test-not :key :start :end)`: an
/// element is dropped when a later one in the range matches it.
/// NOTE: the C list version copies the first element `start` times instead
/// of the first `start` elements; this copies them correctly.
pub fn remove_duplicates(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let seq = a.next()?;
    let [test, test_not, key, start, end] =
        a.keys(it, [":TEST", ":TEST-NOT", ":KEY", ":START", ":END"])?;
    let kind = kind(it, seq)?;
    let items = seq_items(it, seq)?;
    let (start, end) = bounds(items.len(), start, end)?;
    let key = key_arg(it, key);
    let t = Test::new(it, test, test_not, key);
    if seq.is_nil() {
        return Ok(Value::Nil);
    }
    let mut out = items[..start].to_vec();
    for i in start..end {
        let sp = it.stack.len();
        let x = keyed(it, key, items[i])?;
        it.stack.push(x);
        let mut dup = false;
        for &y in &items[i + 1..end] {
            if t.check(it, x, y)? {
                dup = true;
                break;
            }
        }
        it.stack.truncate(sp);
        if !dup {
            out.push(items[i]);
        }
    }
    out.extend_from_slice(&items[end..]);
    build(it, kind, &out)
}

/// Element `i` of each sequence, as arguments for MAP and friends.
fn nth_args(seqs: &[Vec<Value>], i: usize) -> Vec<Value> {
    seqs.iter().map(|s| s[i]).collect()
}

fn seqs_of(it: &Interp, args: &[Value]) -> LResult<Vec<Vec<Value>>> {
    args.iter().map(|&s| seq_items(it, s)).collect()
}

/// `(map type fn seq...)`; type NIL discards the results.
pub fn map(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (ty, f) = (a.next()?, a.next()?);
    let kind = match ty {
        Value::Nil => None,
        _ => Some(seq_type(it, ty).map_or_else(|| error("invalid result type", ty), Ok)?),
    };
    a.next()?; // at least one sequence
    let seqs = seqs_of(it, &args[2..])?;
    let len = seqs.iter().map(Vec::len).min().unwrap_or(0);
    let sp = it.stack.len();
    for i in 0..len {
        let v = it.apply(f, &nth_args(&seqs, i))?;
        if kind == Some(Kind::Str) && !matches!(v, Value::Char(_)) {
            return error("map function returned non-character", v);
        }
        it.stack.push(v);
    }
    let results = it.stack.split_off(sp);
    match kind {
        None => Ok(Value::Nil),
        Some(k) => build(it, k, &results),
    }
}

/// `(map-into result fn seq...)`.
pub fn map_into(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (result, f) = (a.next()?, a.next()?);
    if result.is_nil() {
        return Ok(Value::Nil);
    }
    let kind = kind(it, result)?;
    let mut out = seq_items(it, result)?;
    let seqs = seqs_of(it, a.rest())?;
    let len = seqs.iter().map(Vec::len).fold(out.len(), usize::min);
    let sp = it.stack.len();
    for (i, slot) in out.iter_mut().enumerate().take(len) {
        let v = it.apply(f, &nth_args(&seqs, i))?;
        if kind == Kind::Str && !matches!(v, Value::Char(_)) {
            return error("map function returned non-character", v);
        }
        it.stack.push(v);
        *slot = v;
    }
    store(it, result, &out);
    it.stack.truncate(sp);
    Ok(result)
}

/// C `xlmapwhile`: stop when the result is NIL (`stop_on_nil`) or non-NIL.
/// Like C, EVERY returns the last value rather than T.
fn map_while(it: &mut Interp, args: &[Value], stop_on_nil: bool, invert: bool) -> LResult {
    let mut a = Args::new(args);
    let f = a.next()?;
    a.next()?;
    let seqs = seqs_of(it, &args[1..])?;
    let len = seqs.iter().map(Vec::len).min().unwrap_or(0);
    let mut val = if stop_on_nil { it.s.t } else { Value::Nil };
    for i in 0..len {
        val = it.apply(f, &nth_args(&seqs, i))?;
        if val.is_nil() == stop_on_nil {
            break;
        }
    }
    Ok(if invert {
        bool_val(it, val.is_nil())
    } else {
        val
    })
}

pub fn every(it: &mut Interp, args: &[Value]) -> LResult {
    map_while(it, args, true, false)
}

pub fn some(it: &mut Interp, args: &[Value]) -> LResult {
    map_while(it, args, false, false)
}

pub fn notany(it: &mut Interp, args: &[Value]) -> LResult {
    map_while(it, args, false, true)
}

pub fn notevery(it: &mut Interp, args: &[Value]) -> LResult {
    map_while(it, args, true, true)
}

/// `(sort seq fn &key :key)`, stable. Lists are sorted in place, vectors and
/// strings into a new sequence (as in C).
/// ponytail: the sorted elements are written into the original cells, so
/// the first cell stays first; C relinks the cells instead.
pub fn sort(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (seq, f) = (a.next()?, a.next()?);
    let [key] = a.keys(it, [":KEY"])?;
    let kind = kind(it, seq)?;
    let items = seq_items(it, seq)?;
    let key = key_arg(it, key);
    let sp = it.stack.len();
    let mut keys = Vec::with_capacity(items.len());
    for &x in &items {
        let k = keyed(it, key, x)?;
        it.stack.push(k);
        keys.push(k);
    }
    let order = merge_sort(it, f, &keys, (0..items.len()).collect())?;
    it.stack.truncate(sp);
    let sorted: Vec<Value> = order.iter().map(|&i| items[i]).collect();
    if kind == Kind::List {
        store(it, seq, &sorted);
        return Ok(seq);
    }
    build(it, kind, &sorted)
}

/// C `xmergesort`: the right element goes first only when it is strictly smaller.
fn merge_sort(it: &mut Interp, f: Value, keys: &[Value], v: Vec<usize>) -> LResult<Vec<usize>> {
    if v.len() < 2 {
        return Ok(v);
    }
    let mut right = v;
    let left = right.drain(..right.len().div_ceil(2)).collect();
    let left = merge_sort(it, f, keys, left)?;
    let right = merge_sort(it, f, keys, right)?;
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut l, mut r) = (0, 0);
    while l < left.len() && r < right.len() {
        let (x, y) = (keys[left[l]], keys[right[r]]);
        let right_first = it.apply(f, &[x, y])?.is_nil() && !it.apply(f, &[y, x])?.is_nil();
        if right_first {
            out.push(right[r]);
            r += 1;
        } else {
            out.push(left[l]);
            l += 1;
        }
    }
    out.extend_from_slice(&left[l..]);
    out.extend_from_slice(&right[r..]);
    Ok(out)
}

// --- Sets (C set_op, xadjoin) ---

/// Test, key and the two lists of a set function.
fn set_args(it: &mut Interp, args: &[Value]) -> LResult<(Value, Value, Test, Option<Value>)> {
    let mut a = Args::new(args);
    let (x, list) = (a.next()?, a.next()?);
    let [test, test_not, key] = a.keys(it, [":TEST", ":TEST-NOT", ":KEY"])?;
    if !it.is_list(list) {
        return bad(list);
    }
    let key = key_arg(it, key);
    Ok((x, list, Test::new(it, test, test_not, key), key))
}

/// C `membr`: the key applies to `x` and to each element.
fn member(it: &mut Interp, x: Value, list: Value, t: &Test, key: Option<Value>) -> LResult<bool> {
    let sp = it.stack.len();
    let x = keyed(it, key, x)?;
    it.stack.push(x);
    let mut found = false;
    for e in it.list_items(list) {
        if t.check(it, x, e)? {
            found = true;
            break;
        }
    }
    it.stack.truncate(sp);
    Ok(found)
}

pub fn adjoin(it: &mut Interp, args: &[Value]) -> LResult {
    let (x, list, t, key) = set_args(it, args)?;
    if member(it, x, list, &t, key)? {
        Ok(list)
    } else {
        Ok(it.cons(x, list))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SetOp {
    Union,
    Intersection,
    Difference,
    Subsetp,
}

fn set_op(it: &mut Interp, args: &[Value], op: SetOp) -> LResult {
    let (l1, l2, t, key) = set_args(it, args)?;
    if !it.is_list(l1) {
        return bad(l1);
    }
    // C conses the results onto the front, in reverse order of the scan.
    let (scan, other) = match op {
        SetOp::Union | SetOp::Intersection => (l2, l1),
        SetOp::Difference | SetOp::Subsetp => (l1, l2),
    };
    let sp = it.stack.len();
    let mut result = if op == SetOp::Union { l1 } else { Value::Nil };
    it.stack.push(result);
    for x in it.list_items(scan) {
        let found = member(it, x, other, &t, key)?;
        let take = match op {
            SetOp::Intersection => found,
            SetOp::Subsetp if !found => {
                it.stack.truncate(sp);
                return Ok(Value::Nil);
            }
            SetOp::Subsetp => false,
            _ => !found,
        };
        if take {
            result = it.cons(x, result);
            it.stack.push(result);
        }
    }
    it.stack.truncate(sp);
    Ok(if op == SetOp::Subsetp { it.s.t } else { result })
}

pub fn union(it: &mut Interp, args: &[Value]) -> LResult {
    set_op(it, args, SetOp::Union)
}

pub fn intersection(it: &mut Interp, args: &[Value]) -> LResult {
    set_op(it, args, SetOp::Intersection)
}

pub fn set_difference(it: &mut Interp, args: &[Value]) -> LResult {
    set_op(it, args, SetOp::Difference)
}

pub fn subsetp(it: &mut Interp, args: &[Value]) -> LResult {
    set_op(it, args, SetOp::Subsetp)
}

// --- Trees (C subst, sublis, nsub) ---

/// What a tree substitution replaces.
enum TreeMatch {
    /// SUBST, NSUBST: `test(from, key(node))`, replaced by `to`.
    Item(Value, Value, Test),
    /// NSUBST-IF(-NOT): `fn(key(node))`, replaced by `to`.
    Fn(Value, Pred),
    /// SUBLIS, NSUBLIS: an alist entry whose car matches `key(node)`.
    Alist(Value, Test, Option<Value>),
}

impl TreeMatch {
    /// The replacement for `node`, if it matches.
    fn find(&self, it: &mut Interp, node: Value) -> LResult<Option<Value>> {
        match self {
            TreeMatch::Item(to, from, t) => Ok(t.check(it, *from, node)?.then_some(*to)),
            TreeMatch::Fn(to, p) => Ok(p.hit(it, node)?.then_some(*to)),
            TreeMatch::Alist(alist, t, key) => {
                let sp = it.stack.len();
                let k = keyed(it, *key, node)?;
                it.stack.push(k);
                let mut r = None;
                for pair in it.list_items(*alist) {
                    if it.is_cons(pair) && t.check(it, k, it.car(pair))? {
                        r = Some(it.cdr(pair));
                        break;
                    }
                }
                it.stack.truncate(sp);
                Ok(r)
            }
        }
    }

    /// C `subst`/`sublis`: copy only the changed parts.
    fn copy(&self, it: &mut Interp, node: Value) -> LResult {
        if let Some(to) = self.find(it, node)? {
            return Ok(to);
        }
        if !it.is_cons(node) {
            return Ok(node);
        }
        let sp = it.stack.len();
        let a = self.copy(it, it.car(node))?;
        it.stack.push(a);
        let d = self.copy(it, it.cdr(node));
        it.stack.truncate(sp);
        let d = d?;
        if a == it.car(node) && d == it.cdr(node) {
            Ok(node)
        } else {
            Ok(it.cons(a, d))
        }
    }

    /// C `nsub1`: replace in place.
    fn replace(&self, it: &mut Interp, node: Value) -> LResult {
        if let Some(to) = self.find(it, node)? {
            return Ok(to);
        }
        let mut cell = node;
        while it.is_cons(cell) {
            let a = self.replace(it, it.car(cell))?;
            it.set_car(cell, a);
            let d = it.cdr(cell);
            if let Some(to) = self.find(it, d)? {
                it.set_cdr(cell, to);
                break;
            }
            cell = d;
        }
        Ok(node)
    }
}

/// Keys for the tree functions: `:test :test-not :key`.
fn tree_keys(it: &mut Interp, a: &mut Args) -> LResult<(Test, Option<Value>)> {
    let [test, test_not, key] = a.keys(it, [":TEST", ":TEST-NOT", ":KEY"])?;
    let key = key_arg(it, key);
    Ok((Test::new(it, test, test_not, key), key))
}

fn subst_gen(it: &mut Interp, args: &[Value], destructive: bool) -> LResult {
    let mut a = Args::new(args);
    let (to, from, tree) = (a.next()?, a.next()?, a.next()?);
    let (t, _) = tree_keys(it, &mut a)?;
    let m = TreeMatch::Item(to, from, t);
    if destructive {
        m.replace(it, tree)
    } else {
        m.copy(it, tree)
    }
}

fn sublis_gen(it: &mut Interp, args: &[Value], destructive: bool) -> LResult {
    let mut a = Args::new(args);
    let (alist, tree) = (a.next()?, a.next()?);
    if !it.is_list(alist) {
        return bad(alist);
    }
    // The key applies to the tree node only (C `assoc` without key).
    let [test, test_not, key] = a.keys(it, [":TEST", ":TEST-NOT", ":KEY"])?;
    let key = key_arg(it, key);
    let m = TreeMatch::Alist(alist, Test::new(it, test, test_not, None), key);
    if destructive {
        m.replace(it, tree)
    } else {
        m.copy(it, tree)
    }
}

fn nsubst_if_gen(it: &mut Interp, args: &[Value], want: bool) -> LResult {
    let mut a = Args::new(args);
    let (to, f, tree) = (a.next()?, a.next()?, a.next()?);
    let [key] = a.keys(it, [":KEY"])?;
    let key = key_arg(it, key);
    TreeMatch::Fn(to, Pred::Fn(f, want, key)).replace(it, tree)
}

pub fn subst(it: &mut Interp, args: &[Value]) -> LResult {
    subst_gen(it, args, false)
}

pub fn nsubst(it: &mut Interp, args: &[Value]) -> LResult {
    subst_gen(it, args, true)
}

pub fn sublis(it: &mut Interp, args: &[Value]) -> LResult {
    sublis_gen(it, args, false)
}

pub fn nsublis(it: &mut Interp, args: &[Value]) -> LResult {
    sublis_gen(it, args, true)
}

pub fn nsubst_if(it: &mut Interp, args: &[Value]) -> LResult {
    nsubst_if_gen(it, args, true)
}

pub fn nsubst_if_not(it: &mut Interp, args: &[Value]) -> LResult {
    nsubst_if_gen(it, args, false)
}

// --- COERCE, COMPLEMENT ---

/// C `ntype` names used by COERCE.
fn type_tag(it: &Interp, v: Value) -> &'static str {
    match v {
        Value::Nil => "CONS",
        Value::Fixnum(_) => "FIXNUM",
        Value::Flonum(_) => "FLONUM",
        Value::Char(_) => "CHARACTER",
        Value::Unbound => "",
        Value::Obj(_) => match it.heap.get(v).unwrap() {
            Obj::Cons(..) => "CONS",
            Obj::Str(_) => "STRING",
            Obj::Vector(_) => "ARRAY",
            Obj::Symbol(_) => "SYMBOL",
            Obj::Bignum(_) => "BIGNUM",
            Obj::Ratio(_) => "RATIO",
            Obj::Complex(..) => "COMPLEX",
            _ => "",
        },
    }
}

/// C `xcoerce`.
pub fn coerce(it: &mut Interp, args: &[Value]) -> LResult {
    let (x, ty) = two(args)?;
    let bad_coerce = || error("illegal coersion", x);
    if ty == it.s.t {
        return Ok(x);
    }
    let name: &[u8] = if it.is_symbol(ty) && !ty.is_nil() {
        it.symbol_name(ty)
    } else {
        b""
    };
    let new = match name {
        b"LIST" => "CONS",
        b"CONS" | b"ARRAY" | b"STRING" | b"CHARACTER" | b"FLONUM" | b"COMPLEX" | b"FIXNUM"
        | b"SYMBOL" | b"RATIO" | b"BIGNUM" => std::str::from_utf8(name).unwrap(),
        _ => return bad_coerce(),
    };
    let old = type_tag(it, x);
    if old == new {
        return Ok(x);
    }
    match (new, old) {
        ("CONS" | "ARRAY" | "STRING", "CONS" | "ARRAY" | "STRING") => {
            let items = seq_items(it, x)?;
            let kind = match new {
                "CONS" => Kind::List,
                "ARRAY" => Kind::Vector,
                _ => Kind::Str,
            };
            build(it, kind, &items)
        }
        ("CHARACTER", "FIXNUM") => match x {
            Value::Fixnum(n) => Ok(Value::Char(n as u8)),
            _ => bad_coerce(),
        },
        ("CHARACTER", "STRING" | "SYMBOL") => {
            let s = if old == "SYMBOL" {
                it.symbol_name(x).to_vec()
            } else {
                super::string_arg(it, x)?
            };
            match s[..] {
                [c] => Ok(Value::Char(c)),
                _ => bad_coerce(),
            }
        }
        ("FLONUM", "FIXNUM" | "RATIO" | "BIGNUM") => {
            let f = it.num(x).unwrap().to_f();
            Ok(Value::Flonum(f))
        }
        ("COMPLEX", "FIXNUM" | "BIGNUM" | "RATIO") => Ok(x),
        ("COMPLEX", "FLONUM") => crate::number::complex(it, &[x]),
        _ => bad_coerce(),
    }
}

/// C `xcomplement`: `(lambda (&rest x) (not (apply s x)))` with S bound to the function.
pub fn complement(it: &mut Interp, args: &[Value]) -> LResult {
    let f = one(args)?;
    let (x, s) = (it.enter("X"), it.enter("S"));
    let (not, apply, rest) = (it.s.not, it.enter("APPLY"), it.s.lk_rest);
    let fargs = it.list(&[rest, x]);
    let call = it.list(&[apply, s, x]);
    let body = it.list(&[not, call]);
    let body = it.list(&[body]);
    let binding = it.cons(s, f);
    let frame = it.list(&[binding]);
    let env = it.cons(frame, Value::Nil);
    it.make_closure(Value::Nil, false, fargs, body, env, Value::Nil)
}
