//! Mark & sweep garbage collector (C: xldmem.c).
//!
//! Collection only happens at safe points (`Interp::safe_point`, called when
//! EVAL starts on a form), never inside an allocation. So the rule for Rust
//! code is:
//!
//! **A Value held in a Rust local across anything that can evaluate Lisp code
//! (eval, apply, a subr that calls them) must be reachable from a root**,
//! usually by pushing it on `Interp::stack`. Values used only between two
//! allocations need nothing.
//!
//! Roots: packages (and through them every interned symbol), the stack, the
//! lexical/dynamic environments and the CATCH tags.
//! Run the tests with `XLISP_GC_STRESS=1` to collect at every safe point.

use crate::builtins::{Args, fixnum_arg, nargs};
use crate::interp::{Ctx, Interp};
use crate::value::{LResult, Obj, Value, index};

/// Collect after at least this many allocations.
pub const MIN_THRESHOLD: usize = 100_000;

impl Interp {
    pub fn safe_point(&mut self) -> LResult<()> {
        // C `oscheck`: Ctrl+C goes back to the top level.
        if crate::os::take_interrupt() {
            return crate::debug::top_level(self, &[]).map(|_| ());
        }
        if self.gc_stress || self.heap.allocated >= self.gc_threshold {
            self.collect()?;
        }
        if self.gfx.dirty {
            self.gfx.tick();
        }
        Ok(())
    }

    /// C `gc`: collect, with the `*GC-FLAG*` message and the `*GC-HOOK*` call
    /// `(hook nodes free)`. Only at a safe point (or from the GC function).
    pub fn collect(&mut self) -> LResult<()> {
        let flag = self.enter("*GC-FLAG*");
        let verbose = !self.value(flag).is_nil();
        if verbose {
            let dbg = self.std_stream("*DEBUG-IO*");
            self.put(dbg, format!("[ gc: total {}, ", self.heap.len()).as_bytes());
        }
        self.gc();
        let free = self.heap.free_count() as i64;
        let hook_sym = self.enter("*GC-HOOK*");
        let hook = self.value(hook_sym);
        if !matches!(hook, Value::Nil | Value::Unbound) {
            let nodes = Value::Fixnum(self.heap.len() as i64);
            self.scoped(|it| {
                it.dyn_bind(hook_sym, Value::Nil);
                it.stack.push(hook);
                it.apply(hook, &[nodes, Value::Fixnum(free)])
            })?;
        }
        if verbose {
            let dbg = self.std_stream("*DEBUG-IO*");
            self.put(dbg, format!("{free} free ]\n").as_bytes());
        }
        Ok(())
    }

    pub fn gc(&mut self) {
        let mut marks = vec![false; self.heap.len()];
        let mut work: Vec<Value> = self.packages.clone();
        work.extend_from_slice(&self.stack);
        work.extend([self.env, self.fenv, self.denv]);
        work.extend(self.results.iter().flatten());
        work.extend(self.contexts.iter().filter_map(|c| match c {
            Ctx::Catch(tag) => Some(*tag),
            _ => None,
        }));
        while let Some(v) = work.pop() {
            let Some(i) = index(v) else { continue };
            if marks[i] {
                continue;
            }
            marks[i] = true;
            match self.heap.get(v).unwrap() {
                Obj::Cons(a, d) => work.extend([*a, *d]),
                Obj::Symbol(s) => work.extend([s.value, s.function, s.plist, s.package]),
                Obj::Vector(items) | Obj::Struct(items) | Obj::Object(items) => {
                    work.extend_from_slice(items)
                }
                Obj::Package(p) => {
                    work.extend(p.internal.values());
                    work.extend(p.external.values());
                    work.extend_from_slice(&p.uses);
                    work.extend_from_slice(&p.used_by);
                    work.extend_from_slice(&p.shadowing);
                }
                Obj::Closure(c) => {
                    work.extend([c.name, c.lambda, c.body, c.env, c.fenv]);
                    work.extend(c.params.values());
                }
                Obj::Complex(r, i) => work.extend([*r, *i]),
                Obj::Str(_)
                | Obj::Subr(_)
                | Obj::Stream(_)
                | Obj::Bignum(_)
                | Obj::Ratio(_)
                | Obj::Free => {}
            }
        }
        // Forget where freed lists were read: their slots get reused.
        self.positions
            .retain(|r, _| index(Value::Obj(*r)).is_some_and(|i| marks[i]));
        let live = self.heap.sweep(&marks);
        self.gc_threshold = live.max(MIN_THRESHOLD);
        self.gc_count += 1;
    }
}

/// C `xgc`.
pub fn gc(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    it.collect()?;
    Ok(Value::Nil)
}

/// C `xmem`: `(room [x])` prints memory statistics (C `stats`).
/// Nodes are heap slots; there is one growable segment.
pub fn room(it: &mut Interp, args: &[Value]) -> LResult {
    if args.len() > 1 {
        return crate::value::fail("too many arguments");
    }
    let nodes = it.heap.len();
    let free = it.heap.free_count();
    let total = nodes * std::mem::size_of::<Obj>();
    let msg = format!(
        "Nodes:       {nodes:7}  Free nodes:  {free:7}  Segments:  {:4}\n\
         Allocate:    {:7}  Total:       {total:7}\n\
         Collections: {:7}  Time (sec):   {:6}\n",
        1, it.alloc_nodes, it.gc_count, 0
    );
    let out = it.std_stream("*STANDARD-OUTPUT*");
    it.put(out, msg.as_bytes());
    Ok(Value::Nil)
}

/// C `xexpand`: `(expand [n])`. The heap grows by itself; returns n as if added.
pub fn expand(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let n = a.opt().map_or(Ok(1), fixnum_arg)?;
    a.done()?;
    Ok(Value::Fixnum(n.max(0)))
}

/// C `xalloc`: `(alloc n)` sets the allocation size (clipped to >= 1000), returns the old one.
/// Only reported by ROOM: the heap grows by itself.
pub fn alloc(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let n = fixnum_arg(a.next()?)?;
    let _ = a.opt();
    a.done()?;
    let old = it.alloc_nodes;
    it.alloc_nodes = n.max(1000);
    Ok(Value::Fixnum(old))
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;
    use crate::value::Value;

    #[test]
    fn frees_garbage_and_keeps_roots() {
        let mut it = Interp::new();
        let kept = it.list(&[Value::Fixnum(1), Value::Fixnum(2)]);
        it.stack.push(kept);
        for i in 0..1000 {
            it.cons(Value::Fixnum(i), Value::Nil);
        }
        let before = it.heap.len();
        it.gc();
        // Garbage slots are reused instead of growing the heap.
        for i in 0..1000 {
            it.cons(Value::Fixnum(i), Value::Nil);
        }
        assert_eq!(it.heap.len(), before);
        assert_eq!(it.list_items(kept), [Value::Fixnum(1), Value::Fixnum(2)]);
    }
}
