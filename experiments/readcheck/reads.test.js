// SPDX-License-Identifier: AGPL-3.0-only
// node --test experiments/readcheck/reads.test.js
const test = require('node:test');
const assert = require('node:assert');
const { Reads, added } = require('./reads');

const lines = Array.from({ length: 100 }, (_, i) => (i % 10 === 9 ? '}' : `line ${i}`));
const all = lines.map((_, i) => i);
const left = (r, text = lines) => r.check('a', text, all).unread.length;

test('scrolling past is not reading, staying is', () => {
  const r = new Reads();
  for (let i = 0; i < 20; i++) { r.sign(i * 100); r.look('a', lines, [[i * 4, i * 4 + 20]], 100, i * 100); }
  assert.equal(left(r), 90);
  for (let i = 0; i < 20; i++) r.look('a', lines, [[0, 19]], 500, 3000 + i * 500);
  assert.equal(left(r), 72);
});
test('a screen left open stops counting after a minute', () => {
  const r = new Reads();
  r.sign(0);
  r.look('a', lines, [[0, 99]], 500, 61_000);
  assert.equal(left(r), 90);
});
test('lines stay read when others are put above them', () => {
  const r = new Reads();
  r.sign(0);
  for (let i = 0; i < 80; i++) r.look('a', lines, [[0, 49]], 500, i * 500);
  const moved = ['new', ...lines];
  assert.equal(left(r), 45);
  assert.equal(r.check('a', moved, [0, 1, 2]).unread.length, 1);
});
test('the same line twice has to be seen twice', () => {
  const r = new Reads();
  r.sign(0);
  r.look('a', ['same', 'x', 'same'], [[0, 0]], 5000, 0);
  assert.deepEqual(r.check('a', ['same', 'x', 'same'], [0, 2]).unread, [2]);
});
test('reads a diff', () => {
  assert.deepEqual([...added('+++ b/a b.js\n@@ -1 +1,2 @@\n+x\n@@ -9,0 +12 @@\n+++ b/c\n')][0], ['a b.js', [0, 1, 11]]);
});
