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

// The call the cursor is in: { name, arg } with arg the index of the argument
// being written (0 is the first after the name); null outside a call, while
// writing the name, or in a quoted list.
function callAt(text, offset) {
  const frames = []; // { quoted, elems, name, nameStart }
  let space = true; // the last character ends an element
  const begin = (f, i) => {
    if (f && space) {
      if (f.elems === 0) f.nameStart = i;
      f.elems++;
    }
  };
  for (let i = 0; i < offset; i++) {
    const c = text[i];
    const f = frames[frames.length - 1];
    if (c === ';') {
      while (i < offset && text[i] !== '\n') i++;
      space = true;
    } else if (c === '#' && text[i + 1] === '|') {
      const end = text.indexOf('|#', i + 2);
      i = end < 0 ? offset : end + 1;
      space = true;
    } else if (c === '"') {
      begin(f, i);
      for (i++; i < offset && text[i] !== '"'; i++) if (text[i] === '\\') i++;
      space = false;
    } else if (c === '#' && text[i + 1] === '\\') {
      begin(f, i);
      i += 2;
      space = false;
    } else if (c === '(') {
      begin(f, i);
      frames.push({ quoted: i > 0 && "'`".includes(text[i - 1]), elems: 0, name: null });
      space = true;
    } else if (c === ')') {
      frames.pop();
      space = false;
    } else if (/\s/.test(c)) {
      if (f && f.elems === 1 && f.name === null) f.name = text.slice(f.nameStart, i);
      space = true;
    } else {
      begin(f, i);
      space = false;
    }
  }
  const f = frames[frames.length - 1];
  if (!f || f.quoted || f.elems === 0 || (f.elems === 1 && !space)) return null;
  const name = f.name ?? text.slice(f.nameStart, offset).trim();
  if (!name || name.startsWith('(')) return null;
  return { name: name.toLowerCase(), arg: f.elems - (space ? 1 : 2) };
}

// The parameters of a signature such as "(format <stream> <fmt> [<arg>...])":
// [start, end) offsets in it, without lambda-list keywords such as &optional.
function sigParams(sig) {
  const params = [];
  const end = sig.lastIndexOf(')');
  let i = sig.search(/\s/);
  if (i < 0 || end < 0) return params;
  let depth = 0;
  let start = -1;
  for (; i <= end; i++) {
    const c = i === end ? ' ' : sig[i];
    if ('([<'.includes(c)) depth++;
    if (')]>'.includes(c)) depth--;
    if (/\s/.test(c) && depth <= 0) {
      if (start >= 0 && sig[start] !== '&') params.push([start, i]);
      start = -1;
    } else if (start < 0) start = i;
  }
  return params;
}

// The DEFUNs and DEFMACROs of a file: { name, sig, doc } with sig as written,
// e.g. "(fact n &optional (r 1))", and doc the documentation string, if any.
function userDefs(text) {
  const defs = [];
  for (const [s, e] of topLevelForms(text)) {
    const form = text.slice(s, e);
    const m = form.match(/^\(\s*(?:defun|defmacro)\s+([^\s()]+)\s*\(/i);
    if (!m) continue;
    const llStart = m[0].length - 1;
    const [, llLen] = topLevelForms(form.slice(llStart))[0] || [];
    if (!llLen) continue;
    const ll = form.slice(llStart + 1, llStart + llLen - 1).replace(/\s+/g, ' ').trim();
    const doc = form.slice(llStart + llLen).match(/^\s*"((?:[^"\\]|\\.)*)"\s*\S/);
    defs.push({ name: m[1].toLowerCase(), sig: `(${m[1]}${ll ? ' ' + ll : ''})`, doc: doc ? doc[1] : '' });
  }
  return defs;
}

module.exports = { topLevelForms, formAt, loadGlossary, parseLint, callAt, sigParams, userDefs };
