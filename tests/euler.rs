//! Runs the Project Euler solutions in `xlisp_euler/` and checks the answers.
//!
//! Each test starts `xlisp` in `xlisp_euler/` (euler54 reads `poker.txt`) with
//! `XLPATH=xlisp_euler:req/lsp`, loads one file and evaluates the calls. A call
//! passes when its value or what it prints contains the expected text (several
//! solutions print their answer and return NIL).
//!
//! The answers are those the code computes, which for euler26 and euler58 are
//! off by one from the Project Euler answers (983, 26241): the code returns the
//! index, and its DO* steps once more.
//!
//! Calls that take over ~0.5 s in a release build are in the `_slow` tests (ignored):
//! `cargo test --release --test euler -- --ignored`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const MARK: &str = "@@EULER@@";

fn run_euler(file: &str, checks: &[(&str, &str)]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("xlisp_euler");
    let mut script = format!(
        "(nodebug)\n(load \"common\")\n(load \"common2\")\n(load \"{file}\")\n(in-package \"EULER\")\n"
    );
    for (call, _) in checks {
        // Capture what the call prints; the value and the output follow the mark.
        script.push_str(&format!(
            "(let* ((s (make-string-output-stream)) \
                    (v (let ((*standard-output* s)) (errset {call}))))\
               (format t \"~%{MARK}~%~s ~a~%\" v (get-output-stream-string s)))\n"
        ));
    }
    script.push_str("(exit)\n");

    let mut child = Command::new(env!("CARGO_BIN_EXE_xlisp"))
        .env(
            "XLPATH",
            std::env::join_paths([dir.clone(), root.join("req/lsp")]).unwrap(),
        )
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start xlisp");
    let _ = child.stdin.take().unwrap().write_all(script.as_bytes());
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let results: Vec<&str> = stdout.split(MARK).skip(1).collect();

    let failed: Vec<String> = checks
        .iter()
        .enumerate()
        .filter(|(i, (_, want))| !results.get(*i).is_some_and(|r| r.contains(want)))
        .map(|(i, (call, want))| {
            let got = results.get(i).map_or("<no result>", |r| r.trim());
            format!("{call}: expected {want}, got {got}")
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{file}:\n{}\n--- stderr ---\n{}",
        failed.join("\n"),
        String::from_utf8_lossy(&out.stderr)
    );
}

macro_rules! euler_tests {
    ($($(#[$attr:meta])* $test:ident, $file:literal => [$($call:literal = $want:literal),* $(,)?];)*) => {
        $(
            #[test]
            $(#[$attr])*
            fn $test() {
                run_euler($file, &[$(($call, $want)),*]);
            }
        )*
    };
}

euler_tests! {
    euler1_10, "euler1-10" => [
        "(euler1)" = "233168", "(euler2)" = "4613732", "(euler3)" = "6857",
        "(euler4)" = "906609", "(euler5)" = "232792560", "(euler6)" = "25164150",
        "(euler8)" = "40824", "(euler9)" = "31875000",
    ];
    #[ignore = "slow"]
    euler1_10_slow, "euler1-10" => ["(euler7)" = "104743", "(euler10)" = "142913828922"];

    euler11_20, "euler11-20" => [
        "(euler11)" = "70600674", "(euler13)" = "5537376230", "(euler15)" = "137846528820",
        "(euler16)" = "1366", "(euler17)" = "21124", "(euler18)" = "1074",
        "(euler18a)" = "1074", "(euler19)" = "171", "(euler20)" = "648",
    ];
    #[ignore = "slow"]
    euler11_20_slow, "euler11-20" => ["(euler12)" = "76576500", "(euler14)" = "837799"];

    euler21_30, "euler21-30" => [
        "(euler22)" = "871198282", "(euler24)" = "(2 7 8 3 9 1 5 4 6 0)", "(euler25)" = "4782",
        "(euler28)" = "669171001", "(euler29)" = "9183", "(euler29a)" = "9183",
    ];
    #[ignore = "slow"]
    // euler23, euler23a and euler23b are the slow first attempts (far over 10 minutes).
    euler21_30_slow, "euler21-30" => [
        "(euler21)" = "31626", "(euler21a)" = "31626", "(euler21b)" = "31626",
        "(euler23c)" = "4179871", "(euler23d)" = "4179871", "(euler26)" = "982",
        "(euler27)" = "-59231", "(euler30)" = "443839",
    ];

    euler31_40, "euler31-40" => [
        "(euler31 200)" = "73682", "(euler32)" = "45228", "(euler33)" = "1/100",
        "(euler38)" = "932718654", "(euler39)" = "840", "(euler40)" = "210",
    ];
    #[ignore = "slow"]
    euler31_40_slow, "euler31-40" => [
        "(euler34)" = "40730", "(euler35)" = "55", "(euler35a)" = "55",
        "(euler36)" = "872187", "(euler37)" = "748317",
    ];

    euler41_50, "euler41-50" => [
        "(euler41 7)" = "7652413", "(euler42)" = "162", "(euler45)" = "1533776805",
        "(euler45a)" = "1533776805", "(euler45b)" = "1533776805", "(euler48)" = "9110846700",
        "(euler49)" = "296962999629",
    ];
    #[ignore = "slow"]
    euler41_50_slow, "euler41-50" => [
        "(euler43)" = "16695334890", "(euler44 2200)" = "5482660", "(euler46)" = "5777",
        "(euler47)" = "134043", "(euler50)" = "997651", "(euler50a)" = "997651",
    ];

    euler51_60, "euler51-60" => [
        "(euler51)" = "121313", "(euler52)" = "142857", "(euler53)" = "4075",
        "(euler53a)" = "4075", "(euler54)" = "376", "(euler55)" = "249",
        "(euler56)" = "972", "(euler57)" = "153",
    ];
    #[ignore = "slow"]
    euler51_60_slow, "euler51-60" => [
        "(euler58)" = "26243", "(euler59)" = "107359", "(euler60)" = "26033",
    ];

    euler61_70, "euler61-70" => [
        "(euler61)" = "(1281 8128 2882 8256 5625 2512)", "(euler62)" = "127035954683",
        "(euler63)" = "49", "(euler65)" = "272", "(euler67)" = "7273",
        "(euler68)" = "6531031914842725", "(euler69)" = "510510",
    ];
    #[ignore = "slow"]
    euler61_70_slow, "euler61-70" => ["(euler64)" = "1322", "(euler70)" = "8319823"];

    euler71_80, "euler71-80" => [
        "(euler71)" = "428570", "(euler77)" = "71",
        "(euler79)" = "(#\\7 #\\3 #\\1 #\\6 #\\2 #\\8 #\\9 #\\0)", "(euler80)" = "40886",
    ];
    #[ignore = "slow"]
    euler71_80_slow, "euler71-80" => [
        "(euler72)" = "303963552391", "(euler73)" = "7295372", "(euler74)" = "402",
        "(euler74a)" = "402", "(euler75)" = "161667", "(euler76)" = "190569291",
        "(euler78)" = "55374",
    ];

    euler81_99, "euler81-99" => [
        "(euler81)" = "427337", "(euler89)" = "743", "(euler97)" = "8739992577",
        "(euler99)" = "709", "(euler84::euler84)" = "10 15 24",
    ];
    #[ignore = "slow"]
    euler81_99_slow, "euler81-99" => [
        "(euler82)" = "260324", "(euler83)" = "425185", "(euler92)" = "8581146",
        "(euler92a)" = "8581146",
    ];
}
