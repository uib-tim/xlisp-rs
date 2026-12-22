//! SAVE and RESTORE of the workspace (C: xlimage.c). Own format, not
//! compatible with C `.wks` files: the whole heap is written slot by slot,
//! so every Value (a heap index) stays valid, followed by the interpreter's
//! roots. An image only loads into the binary that wrote it (fingerprint of
//! the version and the builtin table): the well-known symbols are then at
//! the same heap slots.
//!
//! File streams are not saved (they come back closed); closures are saved
//! without their parsed lambda list, which is parsed again on restore.

use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};

use crate::builtins::TABLE;
use crate::interp::Interp;
use crate::io::Stream;
use crate::value::{Closure, Heap, LResult, Obj, Package, Symbol, Unwind, Value};

const MAGIC: &[u8] = b"XLISP-RS WORKSPACE\n";

/// The parts of the interpreter that RESTORE replaces.
pub struct Image {
    heap: Heap,
    packages: Vec<Value>,
    roots: [Value; 5],
}

fn fingerprint() -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    env!("CARGO_PKG_VERSION").hash(&mut h);
    for b in TABLE.iter() {
        b.name.hash(&mut h);
    }
    h.finish()
}

/// C `needsextension` + ".wks".
fn wks_name(name: &str) -> String {
    match std::path::Path::new(name).extension() {
        Some(_) => name.to_string(),
        None => format!("{name}.wks"),
    }
}

// --- writing ---

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, b: u8) {
        self.0.push(b);
    }
    fn u64(&mut self, n: u64) {
        self.0.extend_from_slice(&n.to_le_bytes());
    }
    fn len(&mut self, n: usize) {
        self.u64(n as u64);
    }
    fn bytes(&mut self, b: &[u8]) {
        self.len(b.len());
        self.0.extend_from_slice(b);
    }
    fn val(&mut self, v: Value) {
        match v {
            Value::Nil => self.u8(0),
            Value::Unbound => self.u8(1),
            Value::Fixnum(n) => {
                self.u8(2);
                self.u64(n as u64)
            }
            Value::Flonum(f) => {
                self.u8(3);
                self.u64(f.to_bits())
            }
            Value::Char(c) => {
                self.u8(4);
                self.u8(c)
            }
            Value::Obj(_) => {
                self.u8(5);
                self.u64(crate::value::index(v).unwrap() as u64)
            }
        }
    }
    fn vals(&mut self, vs: &[Value]) {
        self.len(vs.len());
        for &v in vs {
            self.val(v);
        }
    }
    fn table(&mut self, t: &std::collections::HashMap<Vec<u8>, Value>) {
        self.len(t.len());
        for (k, &v) in t {
            self.bytes(k);
            self.val(v);
        }
    }

    fn obj(&mut self, o: &Obj) {
        match o {
            Obj::Free => self.u8(0),
            Obj::Cons(a, d) => {
                self.u8(1);
                self.val(*a);
                self.val(*d);
            }
            Obj::Symbol(s) => {
                self.u8(2);
                self.bytes(&s.name);
                for v in [s.value, s.function, s.plist, s.package] {
                    self.val(v);
                }
                self.u8(s.special as u8 | (s.constant as u8) << 1);
            }
            Obj::Str(s) => {
                self.u8(3);
                self.bytes(s);
            }
            Obj::Vector(v) => {
                self.u8(4);
                self.vals(v);
            }
            Obj::Package(p) => {
                self.u8(5);
                self.len(p.names.len());
                for n in &p.names {
                    self.bytes(n);
                }
                self.table(&p.internal);
                self.table(&p.external);
                self.vals(&p.uses);
                self.vals(&p.used_by);
                self.vals(&p.shadowing);
            }
            Obj::Subr(id) => {
                self.u8(6);
                self.u64(*id as u64);
            }
            Obj::Closure(c) => {
                self.u8(7);
                self.u8(c.is_macro as u8);
                for v in [c.name, c.lambda, c.body, c.env, c.fenv] {
                    self.val(v);
                }
            }
            Obj::Stream(s) => {
                self.u8(8);
                match s {
                    Stream::Console => self.u8(0),
                    Stream::Stdin => self.u8(1),
                    Stream::Stdout { .. } => self.u8(2),
                    Stream::Unnamed(q) => {
                        self.u8(4);
                        self.bytes(&q.iter().copied().collect::<Vec<u8>>());
                    }
                    _ => self.u8(3), // files and pipes come back closed
                }
            }
            Obj::Bignum(b) => {
                self.u8(9);
                self.bytes(&b.to_signed_bytes_le());
            }
            Obj::Ratio(r) => {
                self.u8(10);
                self.bytes(&r.numer().to_signed_bytes_le());
                self.bytes(&r.denom().to_signed_bytes_le());
            }
            Obj::Complex(r, i) => {
                self.u8(11);
                self.val(*r);
                self.val(*i);
            }
            Obj::Struct(v) => {
                self.u8(12);
                self.vals(v);
            }
            Obj::Object(v) => {
                self.u8(13);
                self.vals(v);
            }
        }
    }
}

// --- reading ---

struct R<'a>(&'a [u8]);

fn bad_image() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "bad workspace file")
}

impl R<'_> {
    fn u8(&mut self) -> io::Result<u8> {
        let (&b, rest) = self.0.split_first().ok_or_else(bad_image)?;
        self.0 = rest;
        Ok(b)
    }
    fn u64(&mut self) -> io::Result<u64> {
        let mut b = [0; 8];
        self.0.read_exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn len(&mut self) -> io::Result<usize> {
        let n = self.u64()? as usize;
        if n > self.0.len() * 8 + 8 {
            return Err(bad_image()); // more items than bytes left
        }
        Ok(n)
    }
    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.len()?;
        let mut b = vec![0; n];
        self.0.read_exact(&mut b)?;
        Ok(b)
    }
    fn val(&mut self) -> io::Result<Value> {
        Ok(match self.u8()? {
            0 => Value::Nil,
            1 => Value::Unbound,
            2 => Value::Fixnum(self.u64()? as i64),
            3 => Value::Flonum(f64::from_bits(self.u64()?)),
            4 => Value::Char(self.u8()?),
            5 => crate::value::from_index(self.u64()? as usize),
            _ => return Err(bad_image()),
        })
    }
    fn vals(&mut self) -> io::Result<Vec<Value>> {
        (0..self.len()?).map(|_| self.val()).collect()
    }
    fn table(&mut self) -> io::Result<std::collections::HashMap<Vec<u8>, Value>> {
        (0..self.len()?)
            .map(|_| Ok((self.bytes()?, self.val()?)))
            .collect()
    }
    fn big(&mut self) -> io::Result<num_bigint::BigInt> {
        Ok(num_bigint::BigInt::from_signed_bytes_le(&self.bytes()?))
    }

    fn obj(&mut self) -> io::Result<Obj> {
        Ok(match self.u8()? {
            0 => Obj::Free,
            1 => Obj::Cons(self.val()?, self.val()?),
            2 => {
                let name = self.bytes()?;
                let [value, function, plist, package] =
                    [self.val()?, self.val()?, self.val()?, self.val()?];
                let flags = self.u8()?;
                Obj::Symbol(Box::new(Symbol {
                    name,
                    value,
                    function,
                    plist,
                    package,
                    special: flags & 1 != 0,
                    constant: flags & 2 != 0,
                }))
            }
            3 => Obj::Str(self.bytes()?),
            4 => Obj::Vector(self.vals()?),
            5 => {
                let names = (0..self.len()?)
                    .map(|_| self.bytes())
                    .collect::<io::Result<_>>()?;
                Obj::Package(Box::new(Package {
                    names,
                    internal: self.table()?,
                    external: self.table()?,
                    uses: self.vals()?,
                    used_by: self.vals()?,
                    shadowing: self.vals()?,
                }))
            }
            6 => {
                let id = self.u64()?;
                if id as usize >= TABLE.len() {
                    return Err(bad_image());
                }
                Obj::Subr(id as u16)
            }
            7 => {
                let is_macro = self.u8()? != 0;
                let [name, lambda, body, env, fenv] = [
                    self.val()?,
                    self.val()?,
                    self.val()?,
                    self.val()?,
                    self.val()?,
                ];
                Obj::Closure(Box::new(Closure {
                    name,
                    is_macro,
                    lambda,
                    body,
                    env,
                    fenv,
                    params: Default::default(), // parsed again by `restore`
                }))
            }
            8 => Obj::Stream(match self.u8()? {
                0 => Stream::Console,
                1 => Stream::Stdin,
                2 => Stream::Stdout { col: 0 },
                4 => Stream::Unnamed(self.bytes()?.into()),
                _ => Stream::Closed,
            }),
            9 => Obj::Bignum(self.big()?),
            10 => Obj::Ratio(Box::new(num_rational::BigRational::new_raw(
                self.big()?,
                self.big()?,
            ))),
            11 => Obj::Complex(self.val()?, self.val()?),
            12 => Obj::Struct(self.vals()?),
            13 => Obj::Object(self.vals()?),
            _ => return Err(bad_image()),
        })
    }
}

impl Interp {
    fn roots(&self) -> [Value; 5] {
        [
            self.xlisp_pack,
            self.keyword_pack,
            self.user_pack,
            self.cls_class,
            self.cls_object,
        ]
    }

    /// C `xlisave`: write the workspace to `name`.
    pub fn save_image(&self, name: &str) -> io::Result<()> {
        let mut w = W(MAGIC.to_vec());
        w.u64(fingerprint());
        w.vals(&self.packages);
        w.vals(&self.roots());
        w.len(self.heap.len());
        for i in 0..self.heap.len() {
            w.obj(self.heap.slot(i));
        }
        std::fs::File::create(name)?.write_all(&w.0)
    }

    /// C `xlirestore`, first half: read an image (the interpreter is unchanged).
    pub fn read_image(name: &str) -> io::Result<Image> {
        let data = std::fs::read(name)?;
        let mut r = R(data.strip_prefix(MAGIC).ok_or_else(bad_image)?);
        if r.u64()? != fingerprint() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace saved by another xlisp version",
            ));
        }
        let packages = r.vals()?;
        let roots: [Value; 5] = r.vals()?.try_into().map_err(|_| bad_image())?;
        let n = r.len()?;
        let objs = (0..n).map(|_| r.obj()).collect::<io::Result<Vec<_>>>()?;
        Ok(Image {
            heap: Heap::from_objs(objs),
            packages,
            roots,
        })
    }

    /// Second half: replace the workspace by `img` (at the top level only:
    /// no Rust frame may hold a Value of the old heap).
    pub fn install_image(&mut self, img: Image) -> LResult<()> {
        self.heap = img.heap;
        self.packages = img.packages;
        [
            self.xlisp_pack,
            self.keyword_pack,
            self.user_pack,
            self.cls_class,
            self.cls_object,
        ] = img.roots;
        self.reset();
        // Parse the lambda lists again.
        for i in 0..self.heap.len() {
            let v = crate::value::from_index(i);
            if let Some(Obj::Closure(c)) = self.heap.get_slot(i) {
                let lambda = c.lambda;
                let params = self.parse_lambda_list(lambda)?;
                if let Some(Obj::Closure(c)) = self.heap.get_mut(v) {
                    c.params = std::rc::Rc::new(params);
                }
            }
        }
        Ok(())
    }
}

/// C `xsave`: `(save name)`, T on success.
pub fn save(it: &mut Interp, args: &[Value]) -> LResult {
    let name = crate::io::file_name(it, crate::builtins::one(args)?)?;
    let ok = it.save_image(&wks_name(&name)).is_ok();
    Ok(crate::builtins::bool_val(it, ok))
}

/// C `xrestore`: `(restore name)`. NIL when the file can't be read; otherwise
/// the new workspace is installed back at the top level (see main.rs).
pub fn restore(it: &mut Interp, args: &[Value]) -> LResult {
    let name = crate::io::file_name(it, crate::builtins::one(args)?)?;
    match Interp::read_image(&wks_name(&name)) {
        Ok(img) => {
            it.pending_image = Some(img);
            Err(Unwind::TopLevel)
        }
        Err(_) => Ok(Value::Nil),
    }
}

/// The workspace file to restore at startup: `-wname`, else `xlisp.wks` (C `resfile`).
pub fn startup_name(arg: Option<&str>) -> String {
    wks_name(arg.unwrap_or("xlisp.wks"))
}
