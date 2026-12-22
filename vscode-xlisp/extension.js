// XLISP-PLUS for VS Code: run files and a REPL in a terminal with the xlisp
// interpreter, lint with `xlisp --lint`, completion and hover help from the
// XLISP-PLUS glossary.
const vscode = require('vscode');
const cp = require('child_process');
const fs = require('fs');
const path = require('path');
const { formAt, loadGlossary, parseLint } = require('./lisp');

// The terminal running xlisp (the REPL).
let repl;

const xlispPath = () => vscode.workspace.getConfiguration('xlisp').get('path') || 'xlisp';

// Lint findings, from `xlisp --lint` when a file is opened or saved.
const diagnostics = vscode.languages.createDiagnosticCollection('xlisp');
let canLint; // undefined: not checked yet

// An xlisp without --lint would load (run) the file instead: ask its help first.
function checkLint(then) {
  if (canLint !== undefined) return canLint && then();
  cp.execFile(xlispPath(), ['-?'], { timeout: 10000 }, (err, stdout, stderr) => {
    canLint = (stdout + stderr).includes('--lint');
    if (canLint) return then();
    const why = err && err.code === 'ENOENT' ? `cannot run "${xlispPath()}"; set xlisp.path` : 'this xlisp has no --lint; update it with xlisp-update';
    vscode.window.showWarningMessage(`XLISP lint is off: ${why}.`);
  });
}

function lint(doc) {
  if (doc.languageId !== 'xlisp' || doc.uri.scheme !== 'file') return;
  const config = vscode.workspace.getConfiguration('xlisp', doc.uri);
  if (!config.get('lint.enable')) return diagnostics.delete(doc.uri);
  checkLint(() => runLint(doc, config));
}

function runLint(doc, config) {
  const args = ['--lint'];
  const forbidden = config.get('lint.forbidden') || [];
  if (forbidden.length) args.push('--forbid=' + forbidden.join(','));
  args.push(doc.fileName);
  const options = { cwd: path.dirname(doc.fileName), timeout: 20000 };
  cp.execFile(xlispPath(), args, options, (err, stdout) => {
    const found = parseLint(stdout).map((f) => {
      const start = new vscode.Position(f.line, f.column);
      // From the position (often a '(') to the end of the name after it.
      const word = doc.getWordRangeAtPosition(start.translate(0, 1)) || doc.getWordRangeAtPosition(start);
      const range = new vscode.Range(start, word ? word.end : start.translate(0, 1));
      const severity = f.error ? vscode.DiagnosticSeverity.Error : vscode.DiagnosticSeverity.Warning;
      const d = new vscode.Diagnostic(range, f.message, severity);
      d.source = 'xlisp';
      return d;
    });
    diagnostics.set(doc.uri, found);
  });
}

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
    shellPath: xlispPath(),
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
    diagnostics,
    vscode.workspace.onDidOpenTextDocument(lint),
    vscode.workspace.onDidSaveTextDocument(lint),
    vscode.workspace.onDidCloseTextDocument((doc) => diagnostics.delete(doc.uri)),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration('xlisp')) {
        canLint = undefined;
        vscode.workspace.textDocuments.forEach(lint);
      }
    }),
  );
  vscode.workspace.textDocuments.forEach(lint);
  registerGlossary(context);
}

module.exports = { activate };
