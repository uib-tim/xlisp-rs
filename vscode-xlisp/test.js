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

const { callAt, sigParams, userDefs } = require('./lisp');
const at = (s) => callAt(s.replace('|', ''), s.indexOf('|'));
assert.deepStrictEqual(at('(mapcar |'), { name: 'mapcar', arg: 0 });
assert.deepStrictEqual(at("(mapcar #'car|"), { name: 'mapcar', arg: 0 });
assert.deepStrictEqual(at("(mapcar #'car |"), { name: 'mapcar', arg: 1 });
assert.deepStrictEqual(at('(f (g 1 |) 2)'), { name: 'g', arg: 1 });
assert.deepStrictEqual(at('(f (g 1) |'), { name: 'f', arg: 1 });
assert.deepStrictEqual(at('(format t "a ) b" |'), { name: 'format', arg: 2 });
assert.strictEqual(at('(mapc|'), null); // writing the name
assert.strictEqual(at("'(a b |"), null); // quoted list
assert.strictEqual(at('(f) |'), null); // outside
const sig = '(format <stream> <fmt> [<arg>...])';
assert.deepStrictEqual(sigParams(sig).map(([s, e]) => sig.slice(s, e)), ['<stream>', '<fmt>', '[<arg>...]']);
const usig = '(fact n &optional (r 1))';
assert.deepStrictEqual(sigParams(usig).map(([s, e]) => usig.slice(s, e)), ['n', '(r 1)']);
assert.deepStrictEqual(userDefs('(defun fact (n &optional (r 1))\n  "Factorial."\n  (if (< n 2) r (fact (1- n) (* r n))))\n(defmacro m () 1)'), [
  { name: 'fact', sig: '(fact n &optional (r 1))', doc: 'Factorial.' },
  { name: 'm', sig: '(m)', doc: '' },
]);
console.log('ok (signatures)');
