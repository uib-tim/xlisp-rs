# xlisp-rs

A Rust implementation of **XLISP-PLUS 3.05**, the Lisp interpreter by Tom Almy based on David Betz's XLISP 2.1.

Status: **early development** — nothing runs yet.

## Platforms

- Windows (x86_64)
- Linux (x86_64)
- macOS Intel (x86_64)
- macOS Apple Silicon (aarch64)

## Build

Requires a stable Rust toolchain ([rustup.rs](https://rustup.rs)).

```sh
cargo build --release
./target/release/xlisp            # REPL
./target/release/xlisp file.lsp   # load a file
```

Set `XLPATH` to the folder with the Lisp runtime files (`req/lsp`) so `init.lsp` and `require` find them.

## Repository contents

- `src/` — Rust sources
- `src_c/` — original XLISP-PLUS C sources (reference only)
- `req/` — Lisp runtime files, examples and regression tests (`req/lsp/verify`)
- `doc/` — XLISP-PLUS manual (`XLISPPLUS3.pdf`)
- `xlisp_euler/` — Project Euler solutions used as tests

## Credits and licence

XLISP-PLUS: Tom Almy and contributors, based on XLISP by David Betz.
Original home page: <https://almy.us/xlisp.html>

XLISP-PLUS is distributed for **non-commercial or educational use only**, and so is this port.
