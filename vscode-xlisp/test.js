// node test.js: checks the form scanner and the glossary parser.
const assert = require('assert');
const path = require('path');
const { topLevelForms, formAt, loadGlossary } = require('./lisp');

const src = `; (not a form)
(defun f (x) "a ) in a string" (list #\\( x))
'(a b)  #| (block
comment) |#
(f 1)`;
const forms = topLevelForms(src).map(([s, e]) => src.slice(s, e));
assert.deepStrictEqual(forms, ['(defun f (x) "a ) in a string" (list #\\( x))', "'(a b)", '(f 1)']);
assert.strictEqual(formAt(src, src.indexOf('list')).join(), topLevelForms(src)[0].join());
assert.strictEqual(formAt(src, src.length).join(), topLevelForms(src)[2].join()); // just after the form
assert.strictEqual(formAt(src, 2), undefined); // in a comment

const g = loadGlossary(path.join(__dirname, '..', 'req', 'lsp', 'glos.txt'));
assert.strictEqual(g.get('car').sig, '(car <expr>)');
assert.match(g.get('defmacro').doc, /DEFINE A MACRO/);
assert.match(g.get('nil').doc, /empty list/);
assert.match(g.get('+').sig, /^\(\+ /); // the function, not the REPL variable
assert.ok(g.size > 400, `${g.size} entries`);
console.log(`ok (${g.size} glossary entries)`);

const { parseLint } = require('./lisp');
assert.deepStrictEqual(parseLint('C:\\a\\b.lsp:3:11: warning: too few arguments\nnoise\n'), [
  { line: 2, column: 10, error: false, message: 'too few arguments' },
]);
console.log('ok (lint output)');
