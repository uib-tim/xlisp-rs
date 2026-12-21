//! xlisp: XLISP-PLUS 3.05 in Rust (C: xlisp.c).

mod builtins;
mod control;
mod eval;
mod format;
mod gc;
mod interp;
mod io;
mod number;
mod object;
mod os;
mod printer;
mod reader;
mod structs;
mod symbol;
mod value;

use interp::Interp;
use value::{LResult, Unwind, Value};

const BANNER: &str = "XLISP-PLUS version 3.05\n\
Portions Copyright (c) 1988, by David Betz.\n\
Modified by Thomas Almy and others.";

fn main() {
    let repl = std::thread::Builder::new()
        .stack_size(eval::STACK_SIZE)
        .spawn(run)
        .expect("cannot start interpreter thread");
    let code = repl.join().unwrap_or(1);
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

/// Command-line switches (C `main` in xlisp.c).
struct Options {
    verbose: bool,
    /// `-b`: an uncaught error ends the program (C `batchmode`).
    batch: bool,
    files: Vec<String>,
}

fn options(args: &[String]) -> Result<Options, i32> {
    let mut o = Options {
        verbose: false,
        batch: false,
        files: Vec::new(),
    };
    for a in &args[1..] {
        let Some(switch) = a.strip_prefix('-') else {
            o.files.push(a.clone());
            continue;
        };
        match switch.chars().next().map(|c| c.to_ascii_lowercase()) {
            Some('v') => o.verbose = true,
            Some('b') => o.batch = true,
            // ponytail: transcript files (DRIBBLE) and workspaces come later (milestones 7, 8).
            Some('t' | 'w') => {}
            Some('?') => {
                eprintln!(
                    "Valid Arguments:\n\t-?\tThis help\n\
                     \t-tfname\tOpen transcript (dribble) file fname\n\
                     \t-v\tLoad verbosely\n\
                     \t-b\tBatch mode (non-interactive)\n\
                     \tfname\tLoad file fname"
                );
                return Err(1);
            }
            _ => eprintln!("Bad switch: {a}"),
        }
    }
    Ok(o)
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let opts = match options(&args) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut it = Interp::new();
    if it.stdin_tty {
        eprintln!("{BANNER}\nxlisp-rs {}", env!("CARGO_PKG_VERSION"));
    }
    let line: Vec<Value> = args.iter().map(|a| it.make_string(a.as_bytes())).collect();
    let line = it.list(&line);
    let cl = it.enter("*COMMAND-LINE*");
    it.set_value(cl, line);

    // C: an error during startup goes to the top level (or the break loop).
    let r = it.load("init.lsp", true, false);
    toplevel_error(&mut it, r, opts.batch);
    let lfa = it.enter("*LOAD-FILE-ARGUMENTS*");
    if !it.value(lfa).is_nil() {
        for f in &opts.files {
            let r = it.load(f, true, opts.verbose).and_then(|ok| {
                if ok {
                    Ok(Value::Nil)
                } else {
                    let name = it.make_string(f.as_bytes());
                    value::error("can't load file", name)
                }
            });
            if toplevel_error(&mut it, r.map(|_| true), opts.batch) {
                break;
            }
        }
    }
    repl(&mut it, opts.batch);
    0
}

/// Report an error that reached the top level; true if there was one.
fn toplevel_error<T>(it: &mut Interp, r: LResult<T>, batch: bool) -> bool {
    let Err(e) = r else { return false };
    if !matches!(e, Unwind::TopLevel) {
        it.print_error(&e);
    }
    if batch && !matches!(e, Unwind::TopLevel) {
        // C `xlfatal("uncaught error")`.
        println!("error: uncaught error");
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(0);
    }
    it.reset();
    for name in ["*EVALHOOK*", "*APPLYHOOK*"] {
        let sym = it.enter(name);
        it.set_value(sym, Value::Nil);
    }
    if it.stdin_tty {
        it.flush_input();
    }
    true
}

/// C `toplevelloop`: read, evaluate, print.
fn repl(it: &mut Interp, batch: bool) {
    loop {
        if it.stdin_tty {
            let mut prompt = Vec::new();
            if let Some(p) = it.current_package().filter(|&p| p != it.user_pack) {
                prompt.extend_from_slice(it.package_name(p));
            }
            prompt.extend_from_slice(b"> ");
            let dbg = it.std_stream("*DEBUG-IO*");
            it.put(dbg, &prompt);
        }
        let input = it.std_stream("*STANDARD-INPUT*");
        let r = it.read(input).and_then(|expr| match expr {
            None => Ok(None),
            Some(expr) => it.eval_toplevel(expr).map(Some),
        });
        match r {
            Ok(None) => return,
            Ok(Some(v)) => {
                // C: every value on its own line; none for (values).
                let vals = it.values_of(v);
                let out = it.std_stream("*STANDARD-OUTPUT*");
                let sp = it.stack.len();
                it.stack.extend_from_slice(&vals);
                let r = vals.into_iter().try_for_each(|v| {
                    it.fresh_line(out);
                    it.print_to(out, v, true)?;
                    it.put(out, b"\n");
                    Ok(())
                });
                it.stack.truncate(sp);
                if r.is_err() {
                    toplevel_error(it, r, batch);
                }
            }
            Err(e) => {
                toplevel_error(it, Err::<(), Unwind>(e), batch);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read every expression in `src` and print each one with PRIN1.
    fn roundtrip(src: &str) -> String {
        let mut it = Interp::new();
        let inp = it.make_ustream(src.as_bytes());
        it.stack.push(inp);
        let mut out = Vec::new();
        loop {
            match it.read(inp) {
                Ok(None) => break,
                Ok(Some(v)) => it.print(v, true, &mut out),
                Err(Unwind::Error { msg, .. }) => {
                    out.extend_from_slice(format!("<{msg}>").as_bytes())
                }
                Err(e) => panic!("reader can't exit non-locally: {e:?}"),
            }
            out.push(b' ');
        }
        String::from_utf8_lossy(&out).trim_end().to_string()
    }

    #[test]
    fn reads_and_prints() {
        for (src, want) in [
            ("foo Bar |Mixed| a\\b", "FOO BAR |Mixed| |Ab|"),
            ("(a b . c) (1 (2 3) ()) nil", "(A B . C) (1 (2 3) NIL) NIL"),
            (
                "'x `(a ,b ,@c) #'car",
                "(QUOTE X) (BACKQUOTE (A (COMMA B) (COMMA-AT C))) (FUNCTION CAR)",
            ),
            (
                "12 -7 +3 1. 1.5 .5 1e3 -2.5E-3",
                "12 -7 3 1 1.5 0.5 1000.0 -0.0025",
            ),
            ("#b101 #o17 #xFf #3r12 #x-10", "5 15 255 5 -16"),
            ("\"a\\\"b\\n\" \"tab\\tx\"", "\"a\\\"b\n\" \"tab\\tx\""),
            (
                "#\\a #\\Space #\\newline #\\C-a #\\( #\\M-a",
                "#\\a #\\Space #\\Newline #\\C-A #\\( #\\\u{FFFD}",
            ),
            ("#(1 #(2) x) #()", "#(1 #(2) X) #()"),
            (
                ":key keyword:key keyword:other xlisp:t xlisp::new #:g1",
                ":KEY :KEY <external symbol not found> T XLISP::NEW #:G1",
            ),
            ("|1| |#X| |#x| \\12 + - ...", "\\1 \\#X |#x| \\12 + - ..."),
            ("; comment\n a #| nested #| |# |# b", "A B"),
            ("#+:none skipped #-:none kept", "KEPT"),
            (
                "(a . b c)",
                "<invalid dotted pair> C <misplaced close paren>",
            ),
            ("nosuchpkg:x", "<package not found>"),
            ("(1 2", "<EOF reached before expression end>"),
        ] {
            assert_eq!(roundtrip(src), want, "reading {src:?}");
        }
    }

    #[test]
    fn print_level_and_length() {
        let mut it = Interp::new();
        let inp = it.make_ustream(b"(1 (2 (3 (4))) 5 6 7)");
        let v = it.read(inp).unwrap().unwrap();
        it.set_value(it.s.print_level, Value::Fixnum(2));
        it.set_value(it.s.print_length, Value::Fixnum(3));
        assert_eq!(it.print_to_vec(v, true).unwrap(), b"(1 (2 #) 5 ... )");
    }

    #[test]
    fn print_case() {
        let mut it = Interp::new();
        let inp = it.make_ustream(b"(foo-bar |x|)");
        let v = it.read(inp).unwrap().unwrap();
        it.set_value(it.s.print_case, it.s.k_downcase);
        assert_eq!(it.print_to_vec(v, true).unwrap(), b"(foo-bar |x|)");
        it.set_value(it.s.print_case, it.s.k_capitalize);
        assert_eq!(it.print_to_vec(v, true).unwrap(), b"(Foo-Bar |x|)");
    }
}
