//! xlisp: XLISP-PLUS 3.05 in Rust (C: xlisp.c).

mod builtins;
mod control;
mod eval;
mod gc;
mod interp;
mod printer;
mod reader;
mod symbol;
mod value;

use std::io::{self, IsTerminal, Write};

use interp::Interp;
use reader::Input;
use value::Unwind;

const BANNER: &str = "XLISP-PLUS version 3.05\n\
Portions Copyright (c) 1988, by David Betz.\n\
Modified by Thomas Almy and others.";

/// Console output with column tracking, for FRESH-LINE behaviour (C `lposition`).
struct Console {
    col: usize,
}

impl Console {
    fn write(&mut self, bytes: &[u8], to_stderr: bool) {
        if let Some(i) = bytes.iter().rposition(|&c| c == b'\n') {
            self.col = bytes.len() - i - 1;
        } else {
            self.col += bytes.len();
        }
        // Output errors (closed pipe) are ignored, as in C.
        let _ = if to_stderr {
            io::stderr().write_all(bytes)
        } else {
            io::stdout()
                .write_all(bytes)
                .and_then(|_| io::stdout().flush())
        };
    }

    fn fresh_line(&mut self, to_stderr: bool) {
        if self.col != 0 {
            self.write(b"\n", to_stderr);
        }
    }
}

fn main() {
    let repl = std::thread::Builder::new()
        .stack_size(eval::STACK_SIZE)
        .spawn(repl)
        .expect("cannot start interpreter thread");
    std::process::exit(repl.join().unwrap_or(1));
}

/// C `toplevelloop`: read, evaluate, print.
fn repl() -> i32 {
    let mut it = Interp::new();
    let interactive = io::stdin().is_terminal();
    let mut con = Console { col: 0 };
    if interactive {
        eprintln!("{BANNER}\nxlisp-rs {}", env!("CARGO_PKG_VERSION"));
    }
    let mut inp = Input::new(io::stdin().lock());
    loop {
        if interactive {
            let mut prompt = Vec::new();
            if let Some(p) = it.current_package().filter(|&p| p != it.user_pack) {
                prompt.extend_from_slice(it.package_name(p));
            }
            prompt.extend_from_slice(b"> ");
            con.write(&prompt, false);
        }
        let result = it.read(&mut inp);
        if interactive {
            con.col = 0; // the user's Enter ended the line
        }
        let result = match result {
            Ok(None) => return 0,
            Ok(Some(expr)) => it.eval_toplevel(expr),
            Err(e) => Err(e),
        };
        match result {
            Ok(v) => {
                con.fresh_line(false);
                let mut out = it.print_to_vec(v, true);
                out.push(b'\n');
                con.write(&out, false);
            }
            Err(e) => {
                print_error(&it, &mut con, &e);
                it.reset();
                if interactive {
                    inp.flush_line();
                }
            }
        }
    }
}

/// C `xlerrprint`: "error: <message> - <argument>".
fn print_error(it: &Interp, con: &mut Console, e: &Unwind) {
    let (msg, arg) = match e {
        Unwind::Error { msg, arg } => (msg.as_str(), *arg),
        // THROW, RETURN-FROM and GO check their target first, so these can't escape.
        _ => ("non-local exit escaped to top level", None),
    };
    con.fresh_line(true);
    let mut out = format!("error: {msg}").into_bytes();
    if let Some(arg) = arg {
        out.extend_from_slice(b" - ");
        it.print(arg, true, &mut out);
    }
    out.push(b'\n');
    con.write(&out, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;

    /// Read every expression in `src` and print each one with PRIN1.
    fn roundtrip(src: &str) -> String {
        let mut it = Interp::new();
        let mut inp = Input::from_bytes(src.as_bytes());
        let mut out = Vec::new();
        loop {
            match it.read(&mut inp) {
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
        let v = it
            .read(&mut Input::from_bytes(b"(1 (2 (3 (4))) 5 6 7)"))
            .unwrap()
            .unwrap();
        it.set_value(it.s.print_level, Value::Fixnum(2));
        it.set_value(it.s.print_length, Value::Fixnum(3));
        assert_eq!(it.print_to_vec(v, true), b"(1 (2 #) 5 ... )");
    }

    #[test]
    fn print_case() {
        let mut it = Interp::new();
        let v = it
            .read(&mut Input::from_bytes(b"(foo-bar |x|)"))
            .unwrap()
            .unwrap();
        it.set_value(it.s.print_case, it.s.k_downcase);
        assert_eq!(it.print_to_vec(v, true), b"(foo-bar |x|)");
        it.set_value(it.s.print_case, it.s.k_capitalize);
        assert_eq!(it.print_to_vec(v, true), b"(Foo-Bar |x|)");
    }
}
