//! Startup: `init.lsp` loads from `XLPATH`, or from the copy embedded in the
//! binary. Also the top level: break loop, SAVE/RESTORE.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Run xlisp with `input` on stdin; returns stdout + stderr.
fn run(xlpath: Option<&Path>, input: &str) -> String {
    run_args(xlpath, &[], input)
}

fn run_args(xlpath: Option<&Path>, args: &[&str], input: &str) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xlisp"));
    cmd.args(args)
        .env_remove("XLPATH")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(p) = xlpath {
        cmd.env("XLPATH", p);
    }
    let mut child = cmd.spawn().expect("failed to start xlisp");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn check(xlpath: Option<&Path>) {
    let out = run(
        xlpath,
        "(strcat \"ab\" \"cd\")\n(car (member :math *features*))\n",
    );
    assert!(
        out.contains("Initialization file (init.lsp) loaded."),
        "{out}"
    );
    assert!(!out.contains("error:"), "{out}");
    // init.lsp sets *print-case* to :downcase.
    assert!(
        out.contains("\"abcd\"\n") && out.contains(":math\n"),
        "{out}"
    );
}

#[test]
fn init_from_xlpath() {
    check(Some(&Path::new(env!("CARGO_MANIFEST_DIR")).join("req/lsp")));
}

#[test]
fn init_embedded() {
    check(None);
}

#[test]
fn errors_go_on_to_the_next_form() {
    let out = run(None, "(car 1)\n(+ 1 2)\n");
    assert!(out.contains("error: bad argument type - 1\n"), "{out}");
    assert!(out.contains("3\n"), "{out}");
}

#[test]
fn break_loop() {
    let out = run(
        None,
        "(defun f (x) (car x))\n(f 5)\nx\n(baktrace 2)\n(continue)\n(clean-up)\n\
         (cerror \"go on\" \"bad ~a\" 7)\n(continue)\n(+ 1 2)\n",
    );
    for want in [
        "error: bad argument type - 5\n1> 5\n",
        "Function: #<Subr-CAR: ",
        "Arguments:\n  5\n",
        "error: this error can't be continued\n",
        "[ back to previous break level ]\n",
        "error: bad 7\nif continued: go on\n1> [ continue from break loop ]\n",
        "3\n",
    ] {
        assert!(out.contains(want), "missing {want:?} in:\n{out}");
    }
}

#[test]
fn batch_mode_stops_on_error() {
    let out = run_args(None, &["-b"], "(car 1)\n(print 'after)\n");
    assert!(out.contains("error: uncaught error"), "{out}");
    assert!(!out.contains("after"), "{out}");
}

#[test]
fn save_and_restore() {
    let file = std::env::temp_dir().join(format!("xlisp-test-{}", std::process::id()));
    let name = file.to_string_lossy().replace('\\', "/");
    let out = run_args(
        None,
        &["-w"],
        &format!(
            "(defun sq (x &optional (y 2)) (* x y))\n(setq big (expt 2 100) r 2/3)\n\
             (save \"{name}\")\n(setq zz 1)\n(restore \"{name}\")\n(list (sq 3) big r (boundp 'zz))\n"
        ),
    );
    let _ = std::fs::remove_file(format!("{name}.wks"));
    assert!(
        out.contains("(6 1267650600228229401496703205376 2/3 nil)"),
        "{out}"
    );
}

/// LOAD also searches the directory of the file being loaded (not in C).
#[test]
fn load_relative_to_loading_file() {
    let dir = std::env::temp_dir().join(format!("xlisp-load-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("main.lsp"), "(load \"lib/a.lsp\")\n").unwrap();
    std::fs::write(dir.join("lib/a.lsp"), "(load \"b\")\n").unwrap();
    std::fs::write(dir.join("lib/b.lsp"), "(setq loaded-b 42)\n").unwrap();
    let main = dir.join("main.lsp");
    let out = run_args(None, &[main.to_str().unwrap()], "loaded-b\n");
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(out.contains("42\n") && !out.contains("error:"), "{out}");
}

/// An error in code read from a user file says where that code is.
#[test]
fn error_reports_file_and_line() {
    let dir = std::env::temp_dir().join(format!("xlisp-errloc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("f.lsp");
    std::fs::write(&file, "(defun f (x)\n  (+ x\n     1))\n").unwrap();
    let load = format!("(load {:?})\n(f 'a)\n(car 3)\n", file.to_str().unwrap());
    let out = run_args(None, &[], &load);
    std::fs::remove_dir_all(&dir).unwrap();
    let at = format!("error: bad argument type - a\n  at {}:2\n", file.display());
    assert!(out.contains(&at), "{out}");
    // An error typed in the break loop is not placed in the file.
    assert!(out.contains("error: bad argument type - 3\n2>"), "{out}");
}

/// `xlisp --lint`: one line per finding, exit code 1 when there are errors.
#[test]
fn lint_reports_findings() {
    let dir = std::env::temp_dir().join(format!("xlisp-lint-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.lsp"), "(defun helper (a b) (+ a b))\n").unwrap();
    let file = dir.join("main.lsp");
    std::fs::write(
        &file,
        "(load \"lib\")\n(defun f (x)\n  (setq y (helper x))\n  (dolist (e x) (print e))\n  (foo (car x x)))\n(print 1\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_xlisp"))
        .args(["--lint", "--forbid=setq", file.to_str().unwrap()])
        .env_remove("XLPATH")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.split_once(".lsp:").unwrap().1)
        .collect();
    assert_eq!(
        lines,
        [
            "3:3: error: setq is not allowed",
            "3:9: warning: undefined variable y",
            "3:11: warning: too few arguments to helper: 1, expects 2",
            "5:3: warning: undefined function foo",
            "5:8: warning: too many arguments to car: 2, expects 1",
            "6:1: error: this expression is not closed: missing ')' or '\"'",
        ],
        "{text}"
    );
    assert_eq!(out.status.code(), Some(1));
}
