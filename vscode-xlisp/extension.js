// XLISP-PLUS for VS Code: run files and a REPL in a terminal with the xlisp
// interpreter, completion and hover help from the XLISP-PLUS glossary.
const vscode = require('vscode');
const fs = require('fs');
const path = require('path');
const { formAt, loadGlossary } = require('./lisp');

// The terminal running xlisp (the REPL).
let repl;

function startRepl(file) {
  if (repl) repl.dispose();
  const doc = vscode.window.activeTextEditor?.document;
  // Run in the file's folder, so LOAD and OPEN find files with relative paths.
  const cwd = file
    ? path.dirname(file)
    : doc && !doc.isUntitled
      ? path.dirname(doc.fileName)
      : vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  repl = vscode.window.createTerminal({
    name: 'XLISP',
    shellPath: vscode.workspace.getConfiguration('xlisp').get('path') || 'xlisp',
    shellArgs: file ? [path.basename(file)] : [],
    cwd,
  });
  repl.show();
}

async function runFile() {
  const doc = vscode.window.activeTextEditor?.document;
  if (!doc) return;
  if (doc.isDirty || doc.isUntitled) await doc.save();
  if (doc.isUntitled) return;
  startRepl(doc.fileName);
}

function sendToRepl() {
  const editor = vscode.window.activeTextEditor;
  if (!editor) return;
  const doc = editor.document;
  let text = doc.getText(editor.selection);
  if (!text.trim()) {
    const form = formAt(doc.getText(), doc.offsetAt(editor.selection.active));
    if (!form) return;
    text = doc.getText().slice(form[0], form[1]);
  }
  if (!repl) startRepl();
  repl.show(true);
  repl.sendText(text.trimEnd(), true);
}

// Help for the symbol under the cursor and completion of all documented names.
function registerGlossary(context) {
  const file = [path.join(__dirname, 'glos.txt'), path.join(__dirname, '..', 'req', 'lsp', 'glos.txt')].find(
    (f) => fs.existsSync(f),
  );
  if (!file) return;
  const glossary = loadGlossary(file);
  const help = (e) => new vscode.MarkdownString().appendCodeblock(e.doc, 'text');
  context.subscriptions.push(
    vscode.languages.registerHoverProvider('xlisp', {
      provideHover(doc, pos) {
        const range = doc.getWordRangeAtPosition(pos);
        const e = range && glossary.get(doc.getText(range).toLowerCase());
        return e && new vscode.Hover(help(e), range);
      },
    }),
    vscode.languages.registerCompletionItemProvider('xlisp', {
      provideCompletionItems() {
        return [...glossary].map(([name, e]) => {
          const item = new vscode.CompletionItem(name, vscode.CompletionItemKind.Function);
          item.detail = e.sig;
          item.documentation = help(e);
          return item;
        });
      },
    }),
  );
}

function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand('xlisp.runFile', runFile),
    vscode.commands.registerCommand('xlisp.startRepl', () => startRepl()),
    vscode.commands.registerCommand('xlisp.sendToRepl', sendToRepl),
    vscode.window.onDidCloseTerminal((t) => {
      if (t === repl) repl = undefined;
    }),
  );
  registerGlossary(context);
}

module.exports = { activate };
