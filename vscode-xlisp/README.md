# XLISP-PLUS for VS Code

Support for [XLISP-PLUS](https://github.com/uib-tim/xlisp-rs) `.lsp` files:

- **Syntax colours**: comments, strings and `FORMAT` directives, characters, numbers, keywords, special forms and definitions.
- **Run File** (`Ctrl+Shift+Enter`, `Cmd+Shift+Enter` on macOS, or the ▶ button): starts `xlisp` with the file in a terminal, in the file's folder, so `LOAD` and `OPEN` find files with relative paths. The REPL stays open afterwards.
- **Send to REPL** (`Ctrl+Enter`, `Cmd+Enter` on macOS): sends the selection, or the top-level form under the cursor, to the REPL. Starts the REPL if there is none.
- **XLISP: Start REPL** in the command palette.
- **Completion and hover help** for every function and variable in the XLISP-PLUS glossary.

The graphics window (`MODE`, `DRAW`...) opens on its own.

## Requirements

The `xlisp` interpreter, from [xlisp-rs](https://github.com/uib-tim/xlisp-rs#install). If it is not on the `PATH`, set `xlisp.path` to its full path.

## Building

```sh
npm test           # checks the form scanner and the glossary parser
npm run package    # makes xlisp-0.1.0.vsix (copies glos.txt and LICENSE from the repository)
code --install-extension xlisp-0.1.0.vsix
```

To try it without packaging, open this folder in VS Code and press `F5`.

## Licence

XLISP-PLUS is distributed for non-commercial or educational use only; see `LICENSE`.
