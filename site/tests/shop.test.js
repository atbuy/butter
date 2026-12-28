// The CI tab shows what `butter test` prints, times aside.
const test = require('node:test');
const assert = require('node:assert/strict');
const Assertions = require('../demos/assertions.js');
const RequestFile = require('../demos/request-file.js');
const Shop = require('../demos/shop.js');
const { quote } = require('../demos/toml.js');
const { serve, collection } = require('./butter.js');

const body = '{\n  "sku": "TPS-001",\n  "quantity": 3\n}';
const file = ({ method = 'POST', url = '{{baseUrl}}/orders', content = body, checks = [['res.status', 'eq 201'], ['res.body.total', 'eq 73.5']] }) =>
  `name = "Create order"\nmethod = "${method}"\nurl = "${url}"\n${checks.length ? `\nassertions = [\n${checks.map(([check, expect]) => `  { check = ${quote(check)}, expect = ${quote(expect)} },\n`).join('')}]\n` : ''}\n[body]\ntype = "json"\ncontent = '''\n${content}\n'''\n`;
const cases = {
  'all pass': {},
  'one fails': { content: body.replace('3', '5') },
  'one check': { checks: [['res.status', 'eq 201']] },
  'no checks': { checks: [] },
  'nothing there': { url: '{{baseUrl}}/nothing' },
  'nothing there, no checks': { url: '{{baseUrl}}/nothing', checks: [] },
  list: { method: 'GET' },
  'wrong method': { method: 'DELETE', checks: [] },
  delete: { method: 'DELETE', url: '{{baseUrl}}/orders/1042', checks: [] },
  update: { method: 'PUT', url: '{{baseUrl}}/orders/7', checks: [['res.status', 'eq 200'], ['res.body.id', 'eq 8']] },
  'broken body': { content: '{bad', checks: [] },
  'zero quantity': { content: body.replace('3', '0') },
  'missing variable': { url: '{{nope}}/orders' },
};
const timeless = text =>
  text
    .replace(/\s+[\d.]+ (ms|µs|s)\b/g, ' T')
    .replace(/ +/g, ' ')
    .replace(/ +$/gm, '')
    .trim();

test('the CI tab agrees with butter test', async t => {
  const url = await serve(t, request => {
    const { status, headers, body } = Shop.send({ ...request, url: `{{baseUrl}}${request.url}` });
    return { status, headers, body: body && JSON.stringify(JSON.parse(body)) };
  });
  const { write, run } = collection(t, url);
  for (const [name, options] of Object.entries(cases)) {
    const text = file(options);
    const { request } = RequestFile.read(text);
    const response = Shop.send(request);
    const results = response.error ? [] : request.assertions.map(entry => ({ ...entry, ...Assertions.check(entry.check, entry.expect, response) }));
    const { lines, code } = Shop.report(request, 'orders/create-order.butter', response, results);
    write(text);
    const real = await run('test', '.', '--env', 'ci');
    assert.equal(timeless(lines.map(pieces => pieces.map(([text]) => text).join('')).join('\n')), timeless(real.stdout), name);
    assert.equal(code, real.code, name);
  }
});
