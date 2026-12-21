//! Runs the original XLISP-PLUS regression suite in `req/lsp/verify/`.
//!
//! Each test starts `xlisp` with `XLPATH=req/lsp:req/lsp/verify` (so `init.lsp` is loaded),
//! feeds `(load "<file>")` on stdin and checks the output. Remove `#[ignore]`
//! from a test once its milestone (see AGENTS.md) makes it pass.
//! Run the pending ones with `cargo test --test verify -- --ignored`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const DONE: &str = "XLISP-VERIFY-DONE";

/// The tests were written to run in the workspace built by `req/lsp/makewks.lsp`
/// (e.g. vercol.lsp uses collection classes, looptest.lsp uses LOOP without loading them).
/// Load the same core files; the optional TOOLS packages are left out.
const PRELUDE: &str = r#"(load "common")
(load "common2")
(load "classes")
(require "collections")
(require "loop")
"#;

/// Output markers that mean a test failed.
const FAILURES: &[&str] = &[
    "***** Failed test", // ver*.lsp (r-fail)
    "* expected ",       // looptest.lsp
    "error: ",           // any uncaught Lisp error (xlerrprint)
];

fn run_verify(name: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file = root.join("req/lsp/verify").join(name);
    // Forward slashes are valid on Windows too and need no escaping in a Lisp string.
    let file = file.to_string_lossy().replace('\\', "/");

    // verfiles.lsp creates test.dat / test.bak in the current directory.
    let workdir = std::env::temp_dir().join(format!("xlisp-verify-{name}"));
    std::fs::create_dir_all(&workdir).unwrap();

    // ponytail: no timeout, a hung interpreter hangs the test; CI job has timeout-minutes.
    let mut child = Command::new(env!("CARGO_BIN_EXE_xlisp"))
        // verall.lsp loads the other files by bare name.
        .env(
            "XLPATH",
            std::env::join_paths([root.join("req/lsp"), root.join("req/lsp/verify")]).unwrap(),
        )
        .current_dir(&workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start xlisp");

    let script = format!("{PRELUDE}(load \"{file}\")\n(princ \"{DONE}\")\n(exit)\n");
    // Ignore write errors: an interpreter that exits early is reported below.
    let _ = child.stdin.take().unwrap().write_all(script.as_bytes());

    let out = child.wait_with_output().unwrap();
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let failed: Vec<_> = FAILURES.iter().filter(|m| output.contains(*m)).collect();
    assert!(
        out.status.success() && output.contains(DONE) && failed.is_empty(),
        "{name}: status={}, finished={}, failure markers={failed:?}\n--- output ---\n{output}",
        out.status,
        output.contains(DONE),
    );
}

macro_rules! verify_tests {
    ($($(#[$attr:meta])* $test:ident => $file:literal),* $(,)?) => {
        $(
            #[test]
            $(#[$attr])*
            fn $test() {
                run_verify($file);
            }
        )*
    };
}

// Grouped by the milestone in AGENTS.md that should make them pass.
verify_tests! {
    verbind => "verbind.lsp",       // 4
    verseq => "verseq.lsp",         // 4
    verstruc => "verstruc.lsp",     // 4
    verprin => "verprin.lsp",       // 4
    formattest => "formattest.lsp", // 4 (smoke only: results are not self-checked)
    verround => "verround.lsp",     // 5
    verobj => "verobj.lsp",         // 6
    vercol => "vercol.lsp",         // 6
    verfiles => "verfiles.lsp",     // 7
    looptest => "looptest.lsp",     // 7
    verall => "verall.lsp",         // all of the above in one run
}
