// The same value wins, and fills the same places, as in the real command.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Variables = require('../demos/variables.js');
const { quote } = require('../demos/toml.js');
const { collection } = require('./butter.js');

test('variables agree with butter', async t => {
  const { folder, write, run } = collection(t, 'http://h');
  // Every way three layers can have a name or not, then values with values.
  const layers = [{}, {}, {}];
  const texts = [];
  for (let bits = 0; bits < 8; bits++) {
    layers.forEach((layer, i) => {
      if (bits & (1 << i)) layer[`v${bits}`] = `layer${i}`;
    });
    texts.push(`{{v${bits}}}`);
  }
  Object.assign(layers[0], { host: 'collection', url: '{{host}}/{{version}}', version: 'v1', self: 'x{{self}}', ping: '{{pong}}', pong: '{{ping}}', empty: 'below', 'with.dot-and_$': 'odd', é: 'accent' });
  Object.assign(layers[1], { host: 'environment', deep: '{{url}}?{{missing}}' });
  Object.assign(layers[2], { version: 'v2', empty: '' });
  texts.push(...['{{url}}', '{{deep}}', '{{ host }}', '{{{host}}}', '{{self}}', '{{ping}}', '{{empty}}', '{{a b}}', '{{}}', '{{host', 'host}}', '{{with.dot-and_$}}', '{{é}}', '{{toString}}', '{{host}}{{version}}', '{{no {{host}}']);

  const vars = values => `vars = [\n${Object.entries(values).map(([name, value]) => `  { name = ${quote(name)}, value = ${quote(value)} },\n`).join('')}]\n`;
  fs.writeFileSync(path.join(folder, 'collection.butter'), `format = 1\nname = "P"\n${vars(layers[0])}`);
  fs.writeFileSync(path.join(folder, 'environments/ci.butter'), vars(layers[1]));
  fs.writeFileSync(path.join(folder, 'orders/folder.butter'), vars(layers[2]));
  write(`name = "A"\nmethod = "GET"\nurl = "http://h"\nheaders = [\n${texts.map((text, i) => `  { name = "X-${i}", value = ${quote(text)} },\n`).join('')}]\n`);

  const { stdout } = await run('run', 'orders/create-order.butter', '--env', 'ci', '--print', 'fetch');
  texts.forEach((text, i) => {
    const real = new RegExp(`"X-${i}": (".*"),`).exec(stdout);
    assert.ok(real, `${text} is missing from\n${stdout}`);
    assert.equal(Variables.resolve(text, layers), JSON.parse(real[1]), text);
  });
});
