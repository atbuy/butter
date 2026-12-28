// Pressed keys get the names the docs use.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Shortcuts = require('../demos/shortcuts.js');

const press = (key, code, ...held) => Shortcuts.name({ key, code, ctrlKey: held.includes('ctrl'), altKey: held.includes('alt'), shiftKey: held.includes('shift'), metaKey: held.includes('meta') });

test('pressed keys', () => {
  assert.equal(press('p', 'KeyP', 'ctrl'), 'Ctrl+P');
  assert.equal(press('O', 'KeyO', 'ctrl', 'shift'), 'Ctrl+Shift+O');
  assert.equal(press('k', 'KeyK', 'meta'), 'Ctrl+K');
  assert.equal(press('Control', 'ControlLeft', 'ctrl'), '');
  // A layout's own letter wins over its place; other alphabets go by place.
  assert.equal(press('a', 'KeyQ', 'ctrl'), 'Ctrl+A');
  assert.equal(press('з', 'KeyP', 'ctrl'), 'Ctrl+P');
  assert.equal(press('!', 'Digit1', 'ctrl', 'shift'), 'Ctrl+Shift+1');
  assert.equal(press('&', 'Digit1', 'ctrl'), 'Ctrl+1');
  assert.equal(Shortcuts.normal('shift + Ctrl+p'), Shortcuts.normal('Ctrl+Shift+P'));
});

test('every default shortcut in Butter can be pressed', () => {
  const source = fs.readFileSync(path.join(__dirname, '../../crates/butter-app/src/keymap.rs'), 'utf8');
  const commands = source.slice(source.indexOf('pub const COMMANDS'), source.indexOf('\n];', source.indexOf('pub const COMMANDS')));
  const keys = [...commands.matchAll(/\[("[^\]]+")\]/g)].flatMap(([, list]) => list.match(/[^",\s][^"]*/g)).concat('ctrl-,');
  assert.ok(keys.length > 50, `only ${keys.length} found`);
  const special = { enter: ['Enter'], space: [' ', 'Space'], tab: ['Tab'], delete: ['Delete'], backspace: ['Backspace'], escape: ['Escape'], home: ['Home'], end: ['End'], pageup: ['PageUp', 'Page Up'], pagedown: ['PageDown', 'Page Down'], up: ['ArrowUp', 'Up'], down: ['ArrowDown', 'Down'], left: ['ArrowLeft', 'Left'], right: ['ArrowRight', 'Right'] };
  for (const text of new Set(keys)) {
    const held = text.match(/(?:ctrl|alt|shift)(?=-)/g) ?? [];
    const last = text.replace(/(?:ctrl|alt|shift)-/g, '');
    const [key, shown] = special[last] ?? [last];
    assert.ok(special[last] || /^(?:.|f\d+)$/.test(last), text);
    const code = /^[a-z]$/.test(last) ? `Key${last.toUpperCase()}` : /^\d$/.test(last) ? `Digit${last}` : key;
    const label = shown ?? last.toUpperCase();
    const expected = ['ctrl', 'alt', 'shift'].filter(k => held.includes(k)).map(k => k[0].toUpperCase() + k.slice(1)).concat(label === 'ESCAPE' ? 'Esc' : (special[last] && !shown ? key : label)).join('+');
    assert.equal(press(/^f\d+$/.test(key) ? key.toUpperCase() : key, code, ...held), expected, text);
  }
});
