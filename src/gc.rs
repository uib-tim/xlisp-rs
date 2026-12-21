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

use crate::interp::{Ctx, Interp};
use crate::value::{Obj, Value, index};

/// Collect after at least this many allocations.
pub const MIN_THRESHOLD: usize = 100_000;

impl Interp {
    pub fn safe_point(&mut self) {
        if self.gc_stress || self.heap.allocated >= self.gc_threshold {
            self.gc();
        }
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
        let live = self.heap.sweep(&marks);
        self.gc_threshold = live.max(MIN_THRESHOLD);
    }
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
