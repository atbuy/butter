// Keys are drawn as caps, and code isn't.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Keys = require('../theme/keys.js');

const docs = path.join(__dirname, '../../docs');

test('shortcuts are split into their keys', () => {
  assert.deepEqual(Keys.split('Ctrl+Shift+G'), ['Ctrl', 'Shift', 'G']);
  assert.deepEqual(Keys.split('Ctrl+Page Down'), ['Ctrl', 'Page Down']);
  assert.deepEqual(Keys.split('Ctrl++'), ['Ctrl', '+']);
  assert.deepEqual(Keys.split('Ctrl+-'), ['Ctrl', '-']);
  assert.deepEqual(Keys.split('Ctrl+,'), ['Ctrl', ',']);
  assert.deepEqual(Keys.split('F2'), ['F2']);
  assert.deepEqual(Keys.split('J'), ['J']);
});

test('code is left alone', () => {
  for (const text of ['butter test', 'DELETE', 'GET', 'ctrl-shift-g', 'Ctrl', 'Ctrl+', 'n', '5', '*', '-n', 'a+b', 'Content-Type', 'end']) {
    assert.equal(Keys.split(text), null, text);
  }
});

test('the tables of shortcuts have only keys in their first column', () => {
  const rows = fs.readFileSync(path.join(docs, 'shortcuts.md'), 'utf8').split('\n').filter(line => line.startsWith('| `'));
  assert.ok(rows.length > 70, `only ${rows.length} found`);
  for (const row of rows) for (const [, text] of row.split(' | ')[0].matchAll(/`([^`]+)`/g)) assert.ok(Keys.split(text), text);
});
