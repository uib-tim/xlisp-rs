# AGENTS.md — xlisp-rs

Port of **XLISP-PLUS 3.05** (Tom Almy, based on David Betz's XLISP 2.1) from C to Rust.
Rust port by Miquel A. Cabot (Universitat de les Illes Balears).
Targets: Windows x86_64, Linux x86_64 and aarch64, macOS Intel (x86_64), macOS Apple Silicon (aarch64),
and the browser (`wasm32-wasip1`, for the playground on GitHub Pages, milestone 10).

Goal: a single `xlisp` binary that runs the original Lisp files in `req/lsp/` **unchanged**
and passes the original regression tests in `req/lsp/verify/`.

## Repository layout

| Path | What it is | Rule |
|------|-----------|------|
| `src_c/sources/` | Original C sources (~45k lines). **The behavioural spec.** | Read-only reference. Never edit. |
| `req/lsp/` | Lisp runtime files (`init.lsp`, `common.lsp`, `pp.lsp`, `loop.lsp`, ...) and examples | Read-only. The interpreter must load them as-is. Only exception: the Rust port credit line in `init.lsp`. |
| `req/lsp/verify/` | Original regression suite (`verall.lsp`, `verseq.lsp`, `formattest.lsp`, ...) | Primary acceptance tests. |
| `xlisp_euler/` | Project Euler solutions; exercise bignums, packages, `require` | Secondary acceptance / perf tests. |
| `doc/XLISPPLUS3.pdf` | User manual (language reference) | Source of truth for documented behaviour. |
| `doc/Obsolete/xlispins.doc` | Internals description of the C interpreter | Read before designing eval/GC. |
| `src/` | Rust code | Where all new work goes. |
| `playground/` | Browser playground (`index.html`, `worker.js`): runs the wasm build of `xlisp` | Plain HTML/JS, no build step, no npm. `xlisp.wasm` is built and the editor's syntax colours come from `vscode-xlisp/syntaxes/xlisp.tmLanguage.json`; both are copied in, never committed. |

When C source and manual disagree, follow the C source (it is what the Lisp files and tests were run against) and add a comment.

## C → Rust module map

Keep one Rust module per C area so behaviour can be compared side by side:

| C file(s) | Rust module | Content |
|-----------|-------------|---------|
| `xlisp.h`, `xldmem.c`, `xldmem.h` | `value.rs`, `gc.rs` | Node types, heap, mark & sweep GC |
| `xleval.c`, `xlcont.c`, `xljump.c` | `eval.rs`, `control.rs` | Evaluator, special forms, CATCH/THROW, BLOCK/RETURN, TAGBODY/GO, UNWIND-PROTECT |
| `xlread.c` | `reader.rs` | Reader, readtable, read macros, `#+`/`#-` |
| `xlprin.c`, `xlpp.c` | `printer.rs` | Printer, `*print-*` variables, pretty print |
| `xlfio.c`, `xlio.c` | `io.rs`, `format.rs` | Streams, files, FORMAT |
| `xlmath*.c`, `xlbignum.c` | `number.rs` | Fixnum, flonum, bignum, ratio, complex |
| `xllist.c`, `xlseq.c`, `xlstr.c`, `xlbfun.c`, `xlsubr.c` | `builtins/*.rs` | Built-in functions (subrs get evaluated, rooted args) |
| `xlsym.c` | `symbol.rs` | Symbols, packages |
| `xlglob.c`, `xlinit.c` | `interp.rs` | `Interp` state, well-known symbols, startup |
| `xlobj.c` | `object.rs` | Object system (Class, Object, `send`) |
| `xlstruct.c` | `structs.rs` | DEFSTRUCT support |
| `xlftab.c` | `builtins/mod.rs` | Table of all built-in functions (name → fn, SUBR/FSUBR) |
| `xldbug.c` | `debug.rs` | Break loop, backtrace, error handling |
| `xlimage.c`, `dlimage.c` | `image.rs` (late) | SAVE/RESTORE workspace |
| `xlsys.c`, `*stuff.c`, `unixprim.c` | `os.rs` | OS layer — the only place with `cfg(target_os)` |
| `xlisp.c` | `main.rs` | CLI + REPL |
| `GRAPHICS` parts of `osxstuff.c`/`linuxstuff.c`, `application.cpp`, `Grapher.cpp` | `graphics.rs` | xlispg graphics window (milestone 9) |

Skip entirely: DOS/OS2/Amiga/BeOS stuff files, `gccasm.s`, makefiles, Borland/Windows GUI files, the Qt C++ layer (`*.cpp`, `*.pro`: graphics are reimplemented in Rust, see milestone 9).

## Design rules

- **Values**: `Value` is a small `Copy` enum/handle (index into a heap arena), not `Rc<RefCell<..>>`. Lisp data is cyclic; refcounting leaks. GC is a tracing mark & sweep like `xldmem.c` (`gc.rs`).
- **GC rule** (read `gc.rs` before writing code that evaluates): collection only happens at safe points (start of EVAL of a form), never inside an allocation. **A `Value` held in a Rust local across anything that can evaluate Lisp code (`eval`, `apply`, a subr that calls them) must be rooted, usually by pushing it on `it.stack`.** Subrs get their arguments already rooted. Run `XLISP_GC_STRESS=1 cargo test --release --bin xlisp --test startup --test verify` to collect at every safe point (the Euler tests are far too slow under it); a missing root then shows up as a wrong result or a "use of freed object" panic.
- **Dynamic state**: constructs that change `env`/`fenv`/dynamic bindings/stack use `it.scoped(|it| ...)`, which restores them on every exit, normal or not.
- **Non-local exits** (errors, THROW, RETURN-FROM, GO, `top-level`, `clean-up`): propagate as `Result<Value, Unwind>`. No panics or `longjmp`-style tricks for control flow. THROW/RETURN/GO check their target exists before unwinding (like C). UNWIND-PROTECT must run cleanups on every `Unwind`.
- **Recursion depth**: `eval::MAX_DEPTH` (120 000 nested EVALs, like C `EDEPTH` on 64-bit Unix) raises "evaluation stack overflow" instead of overflowing the Rust stack. The interpreter runs on a thread with `eval::STACK_SIZE` (1 GiB, reserved, not committed); tests that evaluate must use it too.
- **Compile options**: implement the feature set enabled by default in `xlisp.h` for OS X/Linux (PACKAGES, MULVALS, BIGNUMS, COMPLX, LEXBIND, KEYARG, HASHFCNS, SETS, REDUCE, etc.). No Cargo feature flags for them; they are always on.
- **Case**: reader upcases symbols by default (`READTABLECASE`); printer output must match the C version byte for byte where tests check it.
- **Characters**: one byte each, ISO Latin-1 (C `ASCII8`+`ANSI8`; case tables in `reader.rs`). Text from or to the terminal, `LOAD` files and OS strings (file names, command line) is UTF-8, converted only at that boundary with `io::latin1`/`io::utf8`. OPEN files keep Latin-1 bytes, as in C.
- **Text files**: ignore `\r` when reading (files may be CRLF). Path search uses the `XLPATH` environment variable, like the C version.
- **Platform code** lives only in `os.rs` behind `cfg`. No `unsafe` outside it, and only if unavoidable.
  The wasm build is `cfg(target_family = "wasm")` (neither `unix` nor `windows`): every `cfg(unix)`/`cfg(windows)` item needs a wasm counterpart, and the few other wasm `cfg`s (`main.rs`, `eval::MAX_DEPTH`) stay as small as possible.
- **Dependencies**: std first. Acceptable: `num-bigint`/`num-rational`/`num-complex` for numerics, `rustyline` for line editing, `minifb` for the graphics window. Anything else needs a reason in the PR.
- Error messages and the REPL prompt (`> `, break levels `1> `) copy the C text so the Lisp files that inspect them keep working.
- **Console = stderr**, as in the C Unix build (`ostputc` writes fd 2): prompts, `; loading`, errors and `*TERMINAL-IO*` go to stderr. `*STANDARD-OUTPUT*` is a stdout stream only when stdout is redirected (else the console); likewise `*STANDARD-INPUT*` for stdin (`io.rs`).

## Build & test

```sh
cargo build --release
cargo test                         # unit + integration tests
cargo run --release -- req/lsp/fib.lsp
```

Playground (wasm) build, served locally:

```sh
rustup target add wasm32-wasip1
cargo build --release --target wasm32-wasip1
cp target/wasm32-wasip1/release/xlisp.wasm playground/
cp vscode-xlisp/syntaxes/xlisp.tmLanguage.json playground/   # syntax colours
python3 -m http.server -d playground      # http://localhost:8000
```

Integration tests (in `tests/`) run the binary with `XLPATH=req/lsp` and:

1. `tests/verify.rs`: one test per file in `req/lsp/verify/`. Loads `init.lsp`, then the
   `makewks.lsp` core (`common`, `common2`, `classes`, `collections`, `loop`), then the file.
   Fails on `***** Failed test`, `* expected `, `error: `, or if the run does not finish.
   Tests start as `#[ignore]`; **remove the `#[ignore]` when a milestone makes a file pass.**
   See progress with `cargo test --test verify -- --ignored`.
2. `tests/startup.rs`: `init.lsp` loads from `XLPATH` and from the embedded copy.
3. `tests/euler.rs`: loads each file in `xlisp_euler/` and checks the answers. Calls slower than ~0.5 s
   (release) are in the ignored `_slow` tests: `cargo test --release --test euler -- --ignored`.

Before considering a change done: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`.

Cross-platform check: `.github/workflows/ci.yml` runs lint on Linux and `cargo test` on
`ubuntu-latest`, `windows-latest`, `macos-latest` (ARM) and `macos-15-intel`.

## Distribution & install

Foundry-style install, with no hand-written install scripts or release workflow:

1. **Cargo**: binary crate named `xlisp` (`[[bin]] name = "xlisp"`).
2. **GitHub**: `https://github.com/uib-tim/xlisp-rs`.
3. **[dist](https://opensource.axo.dev/cargo-dist/)** (cargo-dist): run `dist init` once and choose:
   - targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin`, `aarch64-apple-darwin`
   - installers: `shell` (Linux/macOS) and `powershell` (Windows)
   - `install-updater = true`: installs an `xlisp-update` command next to `xlisp`
4. **GitHub Actions**: `dist init` generates `.github/workflows/release.yml`. Do not edit it by hand: change `dist-workspace.toml` and run `dist generate`. The CI test matrix (`ci.yml`) is a separate workflow.
5. **Release**: bump `version` in `Cargo.toml`, then `git tag vX.Y.Z && git push --tags`. dist builds all targets, creates the GitHub Release and uploads binaries + installers.
6. **Install** (URLs are served by GitHub Releases, so no domain is needed):
   ```sh
   curl --proto '=https' --tlsv1.2 -LsSf https://github.com/uib-tim/xlisp-rs/releases/latest/download/xlisp-installer.sh | sh
   ```
   ```powershell
   powershell -ExecutionPolicy Bypass -c "irm https://github.com/uib-tim/xlisp-rs/releases/latest/download/xlisp-installer.ps1 | iex"
   ```
7. **Update**: `xlisp-update` (dist's built-in updater, the equivalent of `foundryup`). Do not write a custom updater.

The Lisp runtime files (`req/lsp/*.lsp`) must ship with the binary: embed them with `include_str!` so the installed `xlisp` works without `XLPATH`. `XLPATH`, when set, takes priority over the embedded copies.

## Milestones

Work in this order; each milestone ends with tests passing.

1. Reader + printer + core data types (cons, symbol, fixnum, flonum, string, char, vector).
2. Evaluator, special forms, closures, lambda lists (`&optional &rest &key &aux`), macros, GC.
3. Core built-ins until `init.lsp` loads; REPL.
4. Control flow, multiple values, packages, hash tables, structs, FORMAT → `common.lsp`, `common2.lsp`, `verbind`, `verseq`, `verstruc`, `verprin`, `formattest` pass.
5. Bignums/ratios/complex → `verround`, Euler problems.
6. Object system → `verobj`, `classes.lsp`, `collections.lsp`, `vercol`.
7. Files/streams → `verfiles`; `loop.lsp` → `looptest`.
8. Debug/break loop, `step.lsp`, `pp.lsp`, `glos.lsp`; SAVE/RESTORE last (own image format; no compatibility with C `.wks` files).
9. Graphics (the Qt build `xlispg`, behaviour of `osxstuff.c`/`linuxstuff.c` under `GRAPHICS`/`USEQT`) on every platform, Windows included:
   `MODE COLOR MOVE DRAW MOVEREL DRAWREL DRAWRECT DRAWELLIPSE FONT BRUSH` in a window (`minifb`, drawing into our own pixel buffer),
   `CLS GOTO-XY CLEOL` via ANSI sequences in text mode. Follow Unix, not the old Windows build:
   - The graphics window is opened with `MODE` (e.g. `(mode 0 0 640 375)`), and also on any `MOVE`/`DRAW`; `MODE` 0–3 goes back to text mode.
   - Text is positioned with `GOTO-XY` and also with `MOVE`/`MOVEREL`; in graphics mode printed text goes to the window.
   - Drawing must be fast: refresh the window on `MODE`, on keyboard input and at the prompt, not after every primitive.
   - The window lives on the main thread (macOS requirement); the interpreter already runs on its own thread.
   Acceptance: `qt.lsp`, `turtle.lsp`, `spiro.lsp`, `qtblocks.lsp` run unchanged.
10. Browser playground on GitHub Pages (`https://uib-tim.github.io/xlisp-rs/playground/`), in the spirit of play.rust-lang.org.
   - The same `xlisp` binary built for `wasm32-wasip1`; no `wasm-bindgen`, no JS dependencies. `playground/worker.js` is a minimal WASI layer:
     the program text is stdin (like `xlisp < file`), stdout/stderr go to the output pane, no files (no preopened dirs: OPEN fails, LOAD uses the embedded `req/lsp`).
   - It runs in a Web Worker; Stop is `worker.terminate()` (there is no Ctrl+C).
   - Recursion: wasm frames use the browser's native stack (~1 MiB in V8, no flag can grow it), so wasm has its own `eval::MAX_DEPTH` (~150 levels of Lisp recursion), calibrated in a Chrome Worker (half the stack of Node) so the Lisp error comes before the engine's; recursion outside EVAL (printing a list nested thousands deep) can still hit the engine's limit, which `worker.js` reports as "browser stack overflow". The shadow stack is set in `.cargo/config.toml`.
   - Deploy: `.github/workflows/pages.yml` builds the Jekyll site (README, with our own `_layouts/default.html`, no theme, same look as the playground) plus `xlisp.wasm` (Pages source: "GitHub Actions"). CI lints the wasm build with clippy.
   - Phase 1 (done): editor + Run/Stop + output. Phase 2: an interactive REPL (xterm.js; blocking stdin needs `SharedArrayBuffer`, hence COOP/COEP headers, which GitHub Pages lacks: `coi-serviceworker`), and graphics drawn on a `<canvas>` from the `graphics.rs` pixel buffer.

## Licence

XLISP-PLUS is distributed for **non-commercial / educational use only**. This port inherits that restriction. Do not add licence text claiming otherwise.
