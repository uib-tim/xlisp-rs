# xlisp-rs

**▶ [Try it in the browser: XLISP-PLUS playground](https://uib-tim.github.io/xlisp-rs/playground/)**

A Rust implementation of **XLISP-PLUS 3.05**, the Lisp interpreter by Tom Almy based on David Betz's XLISP 2.1.

Status: **usable**. It loads the original Lisp files in `req/lsp/` unchanged and passes the original regression suite (`req/lsp/verify/`, 584 tests in `verall.lsp`).

Included: bignums, ratios and complex numbers, packages, multiple values, hash tables, structures, the object system, `FORMAT`, files and streams, the break loop and debugging hooks, `SAVE`/`RESTORE`, and the graphics of the Qt build (`xlispg`) in a window on every platform.

## Platforms

- Windows (x86_64)
- Linux (x86_64, aarch64)
- macOS Intel (x86_64)
- macOS Apple Silicon (aarch64)

## Install

Linux / macOS:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/uib-tim/xlisp-rs/releases/latest/download/xlisp-installer.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/uib-tim/xlisp-rs/releases/latest/download/xlisp-installer.ps1 | iex"
```

Update to the latest version:

```sh
xlisp-update
```

## Build from source

Requires a stable Rust toolchain ([rustup.rs](https://rustup.rs)).

```sh
cargo build --release
./target/release/xlisp            # REPL
./target/release/xlisp file.lsp   # load a file
```

The Lisp runtime files are built into the binary. To use your own copies, set `XLPATH` to their folder (for example `req/lsp`). `LOAD` searches `XLPATH`, then the current folder, then the folder of the file being loaded (this last one is not in the C version), so a program can load its own files with relative paths from any folder.

## Usage

```
xlisp [options] [file ...]
```

| Option | Meaning |
|--------|---------|
| `-v` | Load the files verbosely |
| `-b` | Batch mode: an uncaught error ends the program |
| `-tfile` | Write a transcript (`DRIBBLE`) to `file` |
| `-wfile` | Start from the workspace `file` instead of `xlisp.wks` |
| `-w` | Do not restore a workspace; load `init.lsp` |
| `-?` | Help |
| `--lint [--forbid=a,b] file ...` | Check the files without running them (see below) |

At startup `xlisp` restores `xlisp.wks` if there is one in the current folder, otherwise it loads `init.lsp`. `(save "name")` writes a workspace and `(restore "name")` reads it back. The workspace format is our own: it does not read `.wks` files from the C version.

Many example files need the Common Lisp extras: `(load "common")` and `(load "common2")`. To have these and the tools ready at every start, build a workspace: in a copy of `req/lsp` (it needs `glos.txt`), run `xlisp makewks`, which writes `xlisp.wks` there.

`xlisp --lint file.lsp` checks a file without running it and prints one line per finding, as `file:line:column: error|warning: message`: read errors such as unbalanced parentheses, undefined functions and variables (naming the library file to load, such as `common.lsp`), Lisp functions called with a wrong number of arguments, and the forms listed in `--forbid=` (for example `--forbid=setq,do,loop` in an assignment that does not allow them). Only definitions are evaluated (`defun`, `defmacro`, `defstruct`, also those of the files the program loads), so nothing else runs. The exit code is 1 if there are errors. The VS Code extension in `vscode-xlisp/` uses it.

Interactive input has line editing and history. Prompts, messages and errors go to stderr, as in the C version, so `xlisp file.lsp > out.txt` keeps only the program's output.

### Graphics

The graphics functions of the Qt build (`MODE`, `COLOR`, `MOVE`, `DRAW`, `MOVEREL`, `DRAWREL`, `DRAWRECT`, `DRAWELLIPSE`, `BRUSH`, `FONT`) draw in a window. `(mode 18)` or `(mode 20 0 640 480)` opens it, `(mode 3)` goes back to text mode, and in graphics mode printed text goes to the window. In text mode `CLS`, `GOTO-XY` and `CLEOL` use ANSI terminal sequences. Try, after loading `common` and `common2`:

```lisp
(load "turtle") (ext:GraphicsDemo)
(load "qt") (load "spiro") (spiro 20 70 50 30 90)
(load "qtblocks")
```

### Characters

Characters are ISO Latin-1, as in the C version on Linux and macOS: `(string-upcase "això")` is `"AIXÒ"`. The terminal and `LOAD` use UTF-8; characters outside Latin-1 read as `?`. Files written with `OPEN` hold Latin-1 bytes, as in C.

### VS Code

The XLISP-PLUS extension for VS Code (in `vscode-xlisp/`) adds syntax colours, snippets, completion and parameter hints, a **Run File** button, a REPL that receives the form under the cursor (`Ctrl+Enter`, `Cmd+Enter` on macOS) and lint on save with `xlisp --lint`. Install it from the [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=uib-tim.xlisp): in VS Code, search for **XLISP** in the Extensions view, or run `code --install-extension uib-tim.xlisp`. VS Code then keeps it up to date. Without the Marketplace, download [`xlisp-vscode.vsix`](https://github.com/uib-tim/xlisp-rs/releases/latest/download/xlisp-vscode.vsix) and run `code --install-extension xlisp-vscode.vsix`. It needs `xlisp` on the `PATH` (or its full path in the `xlisp.path` setting). See [vscode-xlisp/README.md](https://github.com/uib-tim/xlisp-rs/tree/main/vscode-xlisp#readme) for the settings, such as the forms an assignment forbids.

## Tests

```sh
cargo test                                          # unit, startup, regression suite, fast Euler problems
cargo test --release --test euler -- --ignored      # the slow Euler problems
```

## Releasing

Releases are built by [dist](https://opensource.axo.dev/cargo-dist/) from a version tag:

1. Set `version` in `Cargo.toml` (for example `4.0.0`) and commit it.
2. Tag that commit with the same version, prefixed with `v`, and push the tag:

   ```sh
   git tag v4.0.0 && git push --tags
   ```

3. The `Release` workflow (`.github/workflows/release.yml`) builds every target, creates the GitHub Release and uploads the binaries and the `xlisp-installer.sh`/`xlisp-installer.ps1` installers. Follow it with `gh run watch` or in the Actions tab.

4. Add the VS Code extension to the release (once the Release workflow has created it) and, if it changed (bump `version` in `vscode-xlisp/package.json` first), publish it to the Marketplace:

   ```sh
   cd vscode-xlisp && npm run package && gh release upload v4.0.0 xlisp-vscode.vsix --clobber
   npx @vscode/vsce publish --packagePath xlisp-vscode.vsix
   ```

The tag must match the `Cargo.toml` version, or dist refuses to build. Installed copies update with `xlisp-update`.

## Repository contents

- `src/` — Rust sources
- `playground/` — browser playground (the wasm build of `xlisp`)
- `src_c/` — original XLISP-PLUS C sources (reference only)
- `req/` — Lisp runtime files, examples and regression tests (`req/lsp/verify`)
- `doc/` — XLISP-PLUS manual (`XLISPPLUS3.pdf`)
- `xlisp_euler/` — Project Euler solutions used as tests

## Credits and licence

- XLISP-PLUS: Tom Almy and contributors, based on XLISP by David Betz.
- Rust port: Miquel A. Cabot (Universitat de les Illes Balears).
- Original home page: <https://almy.us/xlisp.html>

XLISP-PLUS is distributed for **non-commercial or educational use only**, and so is this port.
