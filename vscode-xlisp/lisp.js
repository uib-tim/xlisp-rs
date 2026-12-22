// Text helpers with no VS Code dependency, so test.js can run them under node.
const fs = require('fs');

// The top-level parenthesized forms of `text`, as [start, end) offsets.
// Skips comments, strings and character literals such as #\( .
// A quote before the form (' ` , #') is part of it.
function topLevelForms(text) {
  const forms = [];
  let depth = 0;
  let start = -1;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === ';') {
      while (i < text.length && text[i] !== '\n') i++;
    } else if (c === '"') {
      for (i++; i < text.length && text[i] !== '"'; i++) if (text[i] === '\\') i++;
    } else if (c === '#' && text[i + 1] === '|') {
      const end = text.indexOf('|#', i + 2);
      i = end < 0 ? text.length : end + 1;
    } else if (c === '#' && text[i + 1] === '\\') {
      i += 2;
    } else if (c === '(') {
      if (depth++ === 0) {
        start = i;
        while (start > 0 && "'`,#".includes(text[start - 1])) start--;
      }
    } else if (c === ')' && depth > 0) {
      if (--depth === 0) forms.push([start, i + 1]);
    }
  }
  return forms;
}

// The top-level form around `offset` (the cursor may also be just after it).
function formAt(text, offset) {
  return topLevelForms(text).find(([s, e]) => s <= offset && offset <= e);
}

// The XLISP-PLUS glossary (req/lsp/glos.txt): name -> {sig, doc}.
// An entry is one or more lines starting at column 0 with "(name" or ".name",
// then its indented description, up to a blank line.
function loadGlossary(file) {
  const entries = new Map();
  const lines = fs.readFileSync(file, 'latin1').split(/\r?\n/);
  const head = /^[(.]([^\s()]+)/;
  for (let i = 0; i < lines.length; i++) {
    if (!head.test(lines[i])) continue;
    const sigs = [];
    while (i < lines.length && head.test(lines[i])) sigs.push(lines[i++]);
    const body = [];
    while (i < lines.length && lines[i].trim() !== '' && !head.test(lines[i])) body.push(lines[i++]);
    i--;
    const doc = [...sigs, ...body].join('\n');
    for (const s of sigs) {
      const name = s.match(head)[1].toLowerCase();
      // A function wins over a variable of the same name (+ and the REPL's +).
      if (!entries.has(name) || entries.get(name).sig.startsWith('.')) {
        entries.set(name, { sig: s.split(/\s{2,}/)[0], doc });
      }
    }
  }
  return entries;
}

// The findings of `xlisp --lint`: lines "file:line:column: error|warning: message".
function parseLint(output) {
  const found = [];
  for (const line of output.split(/\r?\n/)) {
    const m = line.match(/^(.*):(\d+):(\d+): (error|warning): (.*)$/);
    if (m) found.push({ line: +m[2] - 1, column: +m[3] - 1, error: m[4] === 'error', message: m[5] });
  }
  return found;
}

module.exports = { topLevelForms, formAt, loadGlossary, parseLint };
