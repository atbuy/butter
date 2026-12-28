// Highlighting must never change what the code says.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Code = require('../theme/code.js');

const docs = path.join(__dirname, '../../docs');
const plain = html =>
  html.replace(/<\/?span[^>]*>/g, '').replace(/&#(\d+);/g, (_, code) => String.fromCharCode(code));
const kinds = (text, language) =>
  [...Code.highlight(text, language).matchAll(/<span class="code-(\w+)">(.*?)<\/span>/g)].map(m => `${m[1]}:${plain(m[2])}`);

test('every code block in the docs keeps its text and has a known language', () => {
  let blocks = 0;
  for (const file of fs.readdirSync(docs, { recursive: true }).filter(f => f.endsWith('.md'))) {
    const text = fs.readFileSync(path.join(docs, file), 'utf8');
    for (const [, language, code] of text.matchAll(/^ *```(\w*)\n([\s\S]*?)^ *```$/gm)) {
      assert.ok(Code.languages.includes(language), `${file} has a block in "${language}"`);
      assert.equal(plain(Code.highlight(code, language)), code, file);
      blocks++;
    }
  }
  assert.ok(blocks > 20, `only ${blocks} blocks found`);
});

test('markup in code stays text', () => {
  const code = '<script>alert("&")</script>';
  for (const language of [...Code.languages, 'unknown']) {
    const html = Code.highlight(code, language);
    assert.ok(!html.includes('<script'), language);
    assert.equal(plain(html), code);
  }
});

test('shell commands', () => {
  assert.deepEqual(kinds('sudo PREFIX=/usr/local ./install.sh  # for all', 'sh'), [
    'keyword:sudo', 'variable:PREFIX', 'function:./install.sh', 'comment:# for all',
  ]);
  assert.deepEqual(kinds('butter test . --env ci | tee out', 'sh'), [
    'function:butter', 'keyword:test', 'property:--env', 'mark:|', 'function:tee',
  ]);
  assert.deepEqual(kinds('apt-get install a \\\n  b', 'sh'), ['function:apt-get', 'keyword:install', 'mark:\\']);
});

test('variables stand out inside strings', () => {
  assert.match(Code.highlight('url = "{{baseUrl}}/orders"', 'toml'), /code-string">&#34;<span class="code-variable">\{\{baseUrl\}\}</);
});
