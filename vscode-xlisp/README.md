# XLISP-PLUS for VS Code

Support for [XLISP-PLUS](https://github.com/uib-tim/xlisp-rs) `.lsp` files:

- **Syntax colours**: comments, strings and `FORMAT` directives, characters, numbers, keywords, special forms, definitions, and the built-in functions of the XLISP-PLUS glossary.
- **Snippets**: `defun`, `defmacro`, `defvar`, `defparameter`, `defconstant`, `if`, `cond`, `let`, `let*`, `lambda`, `dolist`, `dotimes`, `setf`.
- **Run File** (`Ctrl+Shift+Enter`, `Cmd+Shift+Enter` on macOS, or the ▶ button): starts `xlisp` with the file in a terminal, in the file's folder, so `LOAD` and `OPEN` find files with relative paths. The REPL stays open afterwards.
- **Send to REPL** (`Ctrl+Enter`, `Cmd+Enter` on macOS): sends the selection, or the top-level form under the cursor, to the REPL. Starts the REPL if there is none.
- **XLISP: Start REPL** in the command palette.
- **Completion and hover help** for the file's own `defun`s and `defmacro`s (with their parameters and documentation string) and for every function and variable in the XLISP-PLUS glossary.
- **Parameter hints** while writing a call: the signature, with the argument being written highlighted, e.g. `(format <stream> <fmt> [<arg>...])`.
- **Lint** when a file is opened or saved, with `xlisp --lint`: unbalanced parentheses and other read errors, undefined functions and variables (with the library file to load, such as `common.lsp`), Lisp functions called with a wrong number of arguments, and forms not allowed in an assignment.

The graphics window (`MODE`, `DRAW`...) opens on its own.

## Settings

| Setting | Default | |
|---|---|---|
| `xlisp.path` | `xlisp` | The interpreter |
| `xlisp.lint.enable` | `true` | Lint on open and save |
| `xlisp.lint.forbidden` | `[]` | Forms reported as errors, e.g. `["setq", "do", "loop"]` |

For an assignment, put the forbidden forms in the project's `.vscode/settings.json`:

```json
{ "xlisp.lint.forbidden": ["setq", "setf", "do", "do*", "dolist", "dotimes", "loop"] }
```

The same check runs on the command line: `xlisp --lint --forbid=setq,loop file.lsp`.

## Install

From the [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=uib-tim.xlisp): search for **XLISP** in the Extensions view, or run `code --install-extension uib-tim.xlisp`. VS Code keeps it up to date.

Without the Marketplace: download [`xlisp-vscode.vsix`](https://github.com/uib-tim/xlisp-rs/releases/latest/download/xlisp-vscode.vsix) and run `code --install-extension xlisp-vscode.vsix`, or in VS Code: Extensions view → `…` → **Install from VSIX…**.

## Requirements

The `xlisp` interpreter (a version with `--lint` for linting), from [xlisp-rs](https://github.com/uib-tim/xlisp-rs#install). If it is not on the `PATH`, set `xlisp.path` to its full path.

## Building

```sh
npm test           # checks the form scanner and the glossary parser
npm run package    # makes xlisp-vscode.vsix (copies glos.txt and LICENSE from the repository)
code --install-extension xlisp-vscode.vsix
```

To try it without packaging, open this folder in VS Code and press `F5`.

## Licence

XLISP-PLUS is distributed for non-commercial or educational use only; see `LICENSE`.
