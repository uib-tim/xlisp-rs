//! Break loop, backtrace, top-level loop and hooks (C: xldbug.c, the
//! debugging subrs of xlbfun.c and xlsys.c, `toplevelloop` of xlisp.c).
//!
//! An error is signalled where it comes back to `eval_form` (eval.rs): with
//! `*BREAKENABLE*` set, the break loop runs there, so the lexical
//! environment and the call frames of the failing form are still in place.

use std::io::Write;

use crate::builtins::{Args, fixnum_arg, nargs};
use crate::interp::Interp;
use crate::value::{LResult, Unwind, Value, error, fail};

/// A call frame shown by BAKTRACE (C `xlfp` frame): the function and its
/// arguments, `argc` values from `base` on the stack (evaluated), or the
/// argument list of a special form (unevaluated).
#[derive(Clone, Copy)]
pub enum Frame {
    Args {
        fun: Value,
        base: usize,
        argc: usize,
    },
    List {
        fun: Value,
        args: Value,
    },
}

impl Interp {
    /// C `xlerrprint`: `hdr: msg - arg`, then `if continued: cmsg`.
    pub fn err_print(&mut self, hdr: &str, cmsg: Option<&str>, msg: &str, arg: Option<Value>) {
        let s = self.std_stream("*ERROR-OUTPUT*");
        self.fresh_line(s);
        let mut out = crate::io::latin1(format!("{hdr}: {msg}").as_bytes());
        if let Some(arg) = arg {
            out.extend_from_slice(b" - ");
            match self.print_to_vec(arg, true) {
                Ok(b) => out.extend_from_slice(&b),
                Err(_) => out.extend_from_slice(b"#<unprintable>"),
            }
        }
        out.push(b'\n');
        if let Some(at) = self.err_loc.take() {
            out.extend_from_slice(&crate::io::latin1(format!("  at {at}\n").as_bytes()));
        }
        if let Some(c) = cmsg {
            out.extend_from_slice(&crate::io::latin1(
                format!("if continued: {c}\n").as_bytes(),
            ));
        }
        self.put(s, &out);
    }

    /// `file:line` of the innermost form being evaluated that was read from a
    /// user file: the topmost such list on the stack (EVAL pushes each form).
    fn error_loc(&self) -> Option<String> {
        let base = self.loc_base.min(self.stack.len());
        self.stack[base..].iter().rev().find_map(|v| {
            let Value::Obj(r) = v else { return None };
            let (f, line) = self.positions.get(r)?;
            Some(format!("{}:{line}", self.pos_files[*f as usize]))
        })
    }

    /// C `xlerror` with `*BREAKENABLE*` set: the break loop takes over the error.
    /// Returns the exit the break loop ends with (it can't be continued).
    pub fn signal(&mut self, e: Unwind) -> Unwind {
        let Unwind::Error { msg, arg } = e else {
            return e;
        };
        self.gfx.revert();
        if self.err_loc.is_none() {
            self.err_loc = self.error_loc();
        }
        if self.value(self.s.breakenable).is_nil() {
            return Unwind::Error { msg, arg };
        }
        if msg == "evaluation stack overflow" {
            // C `xlabort`: no break loop down here (each form in it would
            // overflow again); back to the innermost loop.
            self.err_print("error", None, &msg, arg);
            return Unwind::BrkLevel;
        }
        let sp = self.stack.len();
        self.stack.extend(arg);
        let r = self.break_loop("error", None, &msg, arg, false);
        self.stack.truncate(sp);
        r.err().unwrap_or(Unwind::BrkLevel)
    }

    /// C `breakloop`: print the message and read-eval-print at level `N> `
    /// until CONTINUE (Ok, when `cflag`), CLEAN-UP or end of input (BrkLevel),
    /// or another exit that leaves the loop (TOP-LEVEL, THROW...).
    pub fn break_loop(
        &mut self,
        hdr: &str,
        cmsg: Option<&str>,
        msg: &str,
        arg: Option<Value>,
        cflag: bool,
    ) -> LResult<()> {
        self.gfx.revert();
        self.err_print(hdr, cmsg, msg, arg);
        if self.batch {
            fatal("uncaught error");
        }
        self.flush_input();
        let te = self.enter("*TRACENABLE*");
        if !self.value(te).is_nil() {
            let tl = self.enter("*TRACELIMIT*");
            let n = match self.value(tl) {
                Value::Fixnum(n) => n,
                _ => -1,
            };
            self.baktrace(n);
        }
        self.debug_level += 1;
        let old_base = std::mem::replace(&mut self.loc_base, self.stack.len());
        let r = loop {
            self.gfx.revert();
            // C: "PKG 1> " in a break loop, "PKG> " at the top level.
            let mut prompt = self.package_prompt();
            if !prompt.is_empty() {
                prompt.push(b' ');
            }
            prompt.extend_from_slice(format!("{}> ", self.debug_level).as_bytes());
            let dbg = self.std_stream("*DEBUG-IO*");
            self.put(dbg, &prompt);
            let step = self.scoped(|it| {
                let dbg = it.std_stream("*DEBUG-IO*");
                it.stack.push(dbg);
                let Some(expr) = it.read(dbg)? else {
                    return Err(Unwind::CleanUp); // C: end of input is like CLEAN-UP
                };
                let v = it.eval_toplevel(expr)?;
                it.fresh_line(dbg);
                for v in it.values_of(v) {
                    it.stack.push(v);
                    it.print_to(dbg, v, true)?;
                    it.put(dbg, b"\n");
                }
                Ok(Value::Nil)
            });
            match step {
                // BrkLevel: an inner break loop was left; read the next form here.
                Ok(_) | Err(Unwind::BrkLevel) => {}
                Err(Unwind::Continue) if cflag => {
                    let dbg = self.std_stream("*DEBUG-IO*");
                    self.put(dbg, b"[ continue from break loop ]\n");
                    break Ok(());
                }
                // C `xlabort`: report and stay in this loop.
                Err(Unwind::Continue) => {
                    self.err_print("error", None, "this error can't be continued", None)
                }
                Err(Unwind::CleanUp) => break Err(Unwind::BrkLevel),
                Err(Unwind::Error { msg, arg }) => self.err_print("error", None, &msg, arg),
                Err(e) => break Err(e),
            }
        };
        self.loc_base = old_base;
        self.debug_level -= 1;
        r
    }

    /// The `PKG ` prefix of the prompts, unless the current package is USER.
    fn package_prompt(&self) -> Vec<u8> {
        match self.current_package().filter(|&p| p != self.user_pack) {
            Some(p) => self.package_name(p).to_vec(),
            None => Vec::new(),
        }
    }

    /// C `xlbaktrace`: the innermost `n` call frames (all when n < 0).
    pub fn baktrace(&mut self, n: i64) {
        let frames: Vec<Frame> = self.frames.iter().rev().copied().collect();
        let n = usize::try_from(n).unwrap_or(usize::MAX);
        let s = self.std_stream("*ERROR-OUTPUT*");
        for f in frames.into_iter().take(n) {
            let (fun, args) = match f {
                Frame::Args { fun, base, argc } => (fun, self.stack[base..base + argc].to_vec()),
                Frame::List { fun, args } => (fun, self.list_items(args)),
            };
            let mut out = b"Function: ".to_vec();
            out.extend(self.print_to_vec(fun, true).unwrap_or_default());
            out.push(b'\n');
            if !args.is_empty() {
                out.extend_from_slice(b"Arguments:\n");
            }
            for a in args {
                out.extend_from_slice(b"  ");
                out.extend(self.print_to_vec(a, true).unwrap_or_default());
                out.push(b'\n');
            }
            self.put(s, &out);
        }
    }

    /// C `toplevelloop`: read, evaluate and print until end of input, then exit.
    pub fn toplevel_loop(&mut self) -> LResult {
        loop {
            // The prompt and the next form are on the terminal, not in the window.
            self.gfx.revert();
            if self.stdin_tty {
                let mut prompt = self.package_prompt();
                prompt.extend_from_slice(b"> ");
                let dbg = self.std_stream("*DEBUG-IO*");
                self.put(dbg, &prompt);
            }
            let input = self.std_stream("*STANDARD-INPUT*");
            let Some(expr) = self.read(input)? else {
                exit(0);
            };
            crate::os::take_interrupt(); // a Ctrl+C at the prompt stops nothing
            let v = self.eval_toplevel(expr)?;
            // C: every value on its own line; none for (values).
            let vals = self.values_of(v);
            let out = self.std_stream("*STANDARD-OUTPUT*");
            let sp = self.stack.len();
            self.stack.extend_from_slice(&vals);
            self.fresh_line(out);
            for v in vals {
                self.print_to(out, v, true)?;
                self.put(out, b"\n");
            }
            self.stack.truncate(sp);
        }
    }
}

/// C `xlfatal` + `wrapup`.
pub fn fatal(msg: &str) -> ! {
    println!("error: {msg}");
    exit(0)
}

pub fn exit(code: i32) -> ! {
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}

/// The message of ERROR, CERROR and BREAK: FORMAT of the control string and
/// the remaining arguments (C `xlformat` into a string stream).
fn message(it: &mut Interp, args: &[Value]) -> LResult<String> {
    let mut fargs = vec![Value::Nil];
    fargs.extend_from_slice(args);
    let s = crate::format::format(it, &fargs)?;
    Ok(crate::io::utf8(&crate::builtins::string_arg(it, s)?))
}

/// C `xerror`: `(error fmt &rest args)`.
pub fn error_(it: &mut Interp, args: &[Value]) -> LResult {
    if args.is_empty() {
        return Err(crate::builtins::too_few());
    }
    let msg = message(it, args)?;
    Err(Unwind::Error { msg, arg: None })
}

/// C `xcerror`: `(cerror cfmt efmt &rest args)`; NIL when continued.
pub fn cerror(it: &mut Interp, args: &[Value]) -> LResult {
    if args.len() < 2 {
        return Err(crate::builtins::too_few());
    }
    let cmsg = message(it, &[&args[..1], &args[2..]].concat())?;
    let msg = message(it, &args[1..])?;
    if it.value(it.s.breakenable).is_nil() {
        // C `xlcerror` without break loop: an ordinary error (errset catches it).
        return Err(Unwind::Error { msg, arg: None });
    }
    it.break_loop("error", Some(&cmsg), &msg, None, true)?;
    Ok(Value::Nil)
}

/// C `xbreak`: `(break [fmt &rest args])`; NIL when continued.
pub fn break_(it: &mut Interp, args: &[Value]) -> LResult {
    let msg = if args.is_empty() {
        "**BREAK**".to_string()
    } else {
        message(it, args)?
    };
    it.break_loop("break", Some("return from BREAK"), &msg, None, true)?;
    Ok(Value::Nil)
}

/// C `xtoplevel`.
pub fn top_level(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    let dbg = it.std_stream("*DEBUG-IO*");
    it.put(dbg, b"[ back to top level ]\n");
    Err(Unwind::TopLevel)
}

/// C `xcleanup`: leave the break loop (at the top level, start over there).
pub fn clean_up(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    let dbg = it.std_stream("*DEBUG-IO*");
    it.put(dbg, b"[ back to previous break level ]\n");
    Err(Unwind::CleanUp)
}

/// C `xcontinue`.
pub fn continue_(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    if it.debug_level == 0 {
        return fail("not in a break loop");
    }
    Err(Unwind::Continue)
}

/// C `xbaktrace`: `(baktrace [n])`.
pub fn baktrace(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let n = a.opt().map_or(Ok(-1), fixnum_arg)?;
    a.done()?;
    it.baktrace(n);
    Ok(Value::Nil)
}

/// C `xevalhook`: `(evalhook expr evalhook applyhook [env])`, evaluating
/// `expr` without calling the hooks, in `env` (`(venv . fenv)`) or the global one.
pub fn evalhook(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (expr, eh, ah) = (a.next()?, a.next()?, a.next()?);
    let env = a.opt().unwrap_or(Value::Nil);
    a.done()?;
    if !it.is_list(env) {
        return error("bad argument type", env);
    }
    it.scoped(|it| {
        it.dyn_bind(it.s.evalhook, eh);
        it.dyn_bind(it.s.applyhook, ah);
        it.env = it.car(env);
        it.fenv = it.cdr(env);
        it.eval_nohook(expr)
    })
}

/// C `xapplyhook`: `(applyhook fun args evalhook applyhook)`.
pub fn applyhook(it: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    let (fun, list, eh, ah) = (a.next()?, a.next()?, a.next()?, a.next()?);
    a.done()?;
    let items = it.list_items(list);
    it.scoped(|it| {
        it.dyn_bind(it.s.evalhook, eh);
        it.dyn_bind(it.s.applyhook, ah);
        it.stack.extend_from_slice(&items);
        it.apply(fun, &items)
    })
}

/// C `xtoplevelloop`: the default value of `*TOP-LEVEL-LOOP*`.
pub fn top_level_loop(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    it.toplevel_loop()
}

/// C `xresetsystem`: discard pending console input.
pub fn reset_system(it: &mut Interp, args: &[Value]) -> LResult {
    nargs(args, 0)?;
    it.flush_input();
    Ok(Value::Nil)
}

/// C `xsetmark`: `(set-stack-mark n)` returns the old high-water margin.
/// ponytail: no stack margin here (MAX_DEPTH guards the stack); always 0.
pub fn set_stack_mark(_: &mut Interp, args: &[Value]) -> LResult {
    let mut a = Args::new(args);
    fixnum_arg(a.next()?)?;
    a.done()?;
    Ok(Value::Fixnum(0))
}

/// PEEK, POKE, ADDRESS-OF: raw memory access has no meaning here (values are heap indices).
pub fn no_memory_access(_: &mut Interp, _: &[Value]) -> LResult {
    fail("raw memory access not supported")
}
