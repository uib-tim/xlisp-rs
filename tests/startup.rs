//! Startup: `init.lsp` loads from `XLPATH`, or from the copy embedded in the binary.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Run xlisp with `input` on stdin; returns stdout + stderr.
fn run(xlpath: Option<&Path>, input: &str) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xlisp"));
    cmd.env_remove("XLPATH")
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
