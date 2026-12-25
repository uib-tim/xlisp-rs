//! xlisp: XLISP-PLUS 3.05 in Rust (C: xlisp.c).

mod builtins;
mod control;
mod debug;
mod eval;
mod format;
mod gc;
mod graphics;
mod image;
mod interp;
mod io;
mod lint;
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

#[cfg(not(target_family = "wasm"))]
fn main() {
    // The graphics window must live on the main thread (macOS).
    let (tx, rx) = std::sync::mpsc::channel();
    let (ktx, krx) = std::sync::mpsc::channel();
    let repl = std::thread::Builder::new()
        .stack_size(eval::STACK_SIZE)
        .spawn(|| run(tx, krx))
        .expect("cannot start interpreter thread");
    graphics::window_loop(rx, ktx);
    let code = repl.join().unwrap_or(1);
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

/// Browser playground (`playground/`): no threads, so no graphics window, and the
/// interpreter runs on the main (only) thread, whose stack is set in `.cargo/config.toml`.
#[cfg(target_family = "wasm")]
fn main() {
    let (frames, _) = std::sync::mpsc::channel();
    let (_, keys) = std::sync::mpsc::channel();
    let code = run(frames, keys);
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

/// Command-line switches (C `main` in xlisp.c).
struct Options {
    verbose: bool,
    /// `-b`: an uncaught error ends the program (C `batchmode`).
    batch: bool,
    /// `-tname`: transcript file (DRIBBLE).
    transcript: Option<String>,
    /// Workspace restored at startup: `xlisp.wks`, `-wname`, none with `-w`.
    workspace: Option<String>,
    files: Vec<String>,
    /// `--lint`: check the files instead of loading them (lint.rs).
    lint: bool,
    /// `--forbid=a,b`: forms the lint reports as not allowed.
    forbid: Vec<String>,
}

fn options(args: &[String]) -> Result<Options, i32> {
    let mut o = Options {
        verbose: false,
        batch: false,
        transcript: None,
        workspace: Some("xlisp.wks".into()),
        files: Vec::new(),
        lint: false,
        forbid: Vec::new(),
    };
    for a in &args[1..] {
        if a == "--lint" {
            o.lint = true;
            continue;
        }
        if let Some(list) = a.strip_prefix("--forbid=") {
            o.forbid = list
                .split(',')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            continue;
        }
        let Some(switch) = a.strip_prefix('-') else {
            o.files.push(a.clone());
            continue;
        };
        match switch.chars().next().map(|c| c.to_ascii_lowercase()) {
            Some('v') => o.verbose = true,
            Some('b') => o.batch = true,
            Some('t') => o.transcript = Some(switch[1..].to_string()),
            Some('w') => o.workspace = Some(switch[1..].to_string()).filter(|w| !w.is_empty()),
            Some('?') => {
                eprintln!(
                    "Valid Arguments:\n\t-?\tThis help\n\
                     \t-tfname\tOpen transcript (dribble) file fname\n\
                     \t-v\tLoad verbosely\n\
                     \t-b\tBatch mode (non-interactive)\n\
                     \t-w\tDon't restore from xlisp.wks\n\
                     \t-wfname\tRestore from fname\n\
                     \t--lint [--forbid=a,b] fname...\tCheck files (lint.rs)\n\
                     \tfname\tLoad file fname"
                );
                return Err(1);
            }
            _ => eprintln!("Bad switch: {a}"),
        }
    }
    Ok(o)
}

fn run(
    frames: std::sync::mpsc::Sender<graphics::Frame>,
    keys: std::sync::mpsc::Receiver<i64>,
) -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let opts = match options(&args) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut it = Interp::new();
    it.gfx.tx = Some(frames);
    it.gfx.keys = Some(keys);
    if it.stdin_tty && !opts.lint {
        eprintln!("XLISP-PLUS version {}", env!("CARGO_PKG_VERSION"));
    }

    it.batch = opts.batch;
    if let Some(t) = &opts.transcript {
        it.transcript = std::fs::File::create(t).ok();
        if it.transcript.is_none() {
            println!("error: can't open transcript file: \"{t}\"");
        }
    }
    // C `xlinit`: a restored workspace replaces init.lsp.
    let image = opts
        .workspace
        .as_deref()
        .and_then(|w| Interp::read_image(&image::startup_name(Some(w))).ok());
    let restored = match image {
        Some(img) => it.install_image(img).is_ok(),
        None => false,
    };
    let line: Vec<Value> = args
        .iter()
        .map(|a| it.make_string(&io::latin1(a.as_bytes())))
        .collect();
    let line = it.list(&line);
    let cl = it.enter("*COMMAND-LINE*");
    it.set_value(cl, line);
    if opts.lint {
        // init.lsp without its banner, then only the lint output.
        let so = it.enter("*STANDARD-OUTPUT*");
        let out = it.value(so);
        let quiet = it.make_ustream(b"");
        it.set_value(so, quiet);
        if !restored {
            let r = it.load("init.lsp", false, false);
            toplevel_error(&mut it, r);
        }
        it.set_value(so, out);
        return lint::run(&mut it, &opts.files, &opts.forbid);
    }
    if it.stdin_tty {
        os::catch_interrupt(); // interactive: Ctrl+C goes back to the top level
    }
    if !restored {
        // C: an error during startup goes to the top level (or the break loop).
        let r = it.load("init.lsp", true, false);
        toplevel_error(&mut it, r);
    }
    // C: then the functions on *STARTUP-FUNCTIONS* (L. Tierney).
    let sf = it.enter("*STARTUP-FUNCTIONS*");
    let funs = it.value(sf);
    let funs = it.list_items(funs);
    let r = funs
        .into_iter()
        .try_for_each(|f| it.apply(f, &[]).map(|_| ()));
    toplevel_error(&mut it, r);
    let lfa = it.enter("*LOAD-FILE-ARGUMENTS*");
    if !it.value(lfa).is_nil() {
        for f in &opts.files {
            let r = it.load(f, true, opts.verbose).and_then(|ok| {
                if ok {
                    Ok(Value::Nil)
                } else {
                    let name = it.make_string(&io::latin1(f.as_bytes()));
                    value::error("can't load file", name)
                }
            });
            if toplevel_error(&mut it, r) {
                break;
            }
        }
    }
    // C main loop: call *TOP-LEVEL-LOOP* (TOP-LEVEL-LOOP, which exits at end of input).
    let tll = it.enter("*TOP-LEVEL-LOOP*");
    loop {
        let r = match it.value(tll) {
            Value::Unbound => it.toplevel_loop(),
            f => it.apply(f, &[]),
        };
        toplevel_error(&mut it, r);
    }
}

/// Back at the top level after a non-local exit; true if there was one.
/// An error is reported (in batch mode it ends the program, C `xlbrklevel`).
fn toplevel_error<T>(it: &mut Interp, r: LResult<T>) -> bool {
    let Err(e) = r else { return false };
    if let Some(img) = it.pending_image.take() {
        // RESTORE: the old workspace is gone; nothing here holds its values.
        if let Err(e) = it.install_image(img) {
            it.print_error(&e);
        }
    }
    if matches!(
        e,
        Unwind::Error { .. } | Unwind::Throw { .. } | Unwind::Return { .. } | Unwind::Go { .. }
    ) {
        it.print_error(&e);
        if it.batch {
            debug::fatal("uncaught error");
        }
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
