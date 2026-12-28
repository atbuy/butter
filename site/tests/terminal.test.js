// The run shown in the CI guide is what `butter test` prints, times aside.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { serve, collection } = require('./butter.js');

const timeless = text => text.replace(/[\d.]+ (?:ms|µs|s)\b/g, 'T').replace(/ +/g, ' ').trim();

test('the run in the CI guide is a real one', async t => {
  const guide = fs.readFileSync(path.join(__dirname, '../../docs/ci.md'), 'utf8');
  const [, command, shown] = /<!-- demo: terminal -->\s+```sh\nbutter (.*)\n```\s+```output\n([\s\S]*?)```/.exec(guide);

  const order = { id: 1043, sku: 'TPS-001', quantity: 3, total: 73.5, status: 'delivered' };
  const answers = {
    'POST /login': [200, { token: 'x'.repeat(74 - '{"token":""}'.length) }],
    'GET /orders': [200, { orders: [{ id: 1042, status: 'open' }] }],
    'POST /orders': [201, order],
  };
  const url = await serve(t, ({ method, url }) => {
    const [status, body] = answers[`${method} ${url}`];
    return { status, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  });
  const { folder, run } = collection(t, url);
  const write = (name, text) => fs.writeFileSync(path.join(folder, name), text);
  const request = (name, order, method, path, checks) =>
    `name = "${name}"\norder = ${order}\nmethod = "${method}"\nurl = "{{baseUrl}}${path}"\nassertions = [\n${checks.map(([check, expect]) => `  { check = "${check}", expect = "${expect}" },\n`).join('')}]\n`;
  fs.mkdirSync(path.join(folder, 'auth'));
  write('auth/login.butter', request('Log in', 1, 'POST', '/login', [['res.status', 'eq 200']]));
  write('orders/list-orders.butter', request('List orders', 1, 'GET', '/orders', [['res.status', 'eq 200'], ['res.body.orders.length', 'gt 0']]));
  write('orders/create-order.butter', request('Create order', 2, 'POST', '/orders', [['res.status', 'eq 201']]));
  write('orders/create-order.test.js', 'test("charges for every item", () => {\n  expect(res.body.total).to.equal(res.body.quantity * 24.5);\n});\n');

  const { stdout, code } = await run(...command.split(' '));
  assert.equal(code, 0);
  assert.equal(timeless(stdout), timeless(shown));
});
