# xlisp-rs

A Rust implementation of **XLISP-PLUS 3.05**, the Lisp interpreter by Tom Almy based on David Betz's XLISP 2.1.

Status: **early development** — nothing runs yet.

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

The Lisp runtime files are built into the binary. To use your own copies, set `XLPATH` to their folder (for example `req/lsp`).

## Repository contents

- `src/` — Rust sources
- `src_c/` — original XLISP-PLUS C sources (reference only)
- `req/` — Lisp runtime files, examples and regression tests (`req/lsp/verify`)
- `doc/` — XLISP-PLUS manual (`XLISPPLUS3.pdf`)
- `xlisp_euler/` — Project Euler solutions used as tests

## Credits and licence

XLISP-PLUS: Tom Almy and contributors, based on XLISP by David Betz.
Rust port: Miquel A. Cabot (Universitat de les Illes Balears).
Original home page: <https://almy.us/xlisp.html>

XLISP-PLUS is distributed for **non-commercial or educational use only**, and so is this port.
