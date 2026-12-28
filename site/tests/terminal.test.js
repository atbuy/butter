// The runs shown in the guides are what `butter` prints, times aside.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { serve, collection } = require('./butter.js');

const timeless = text => text.replace(/[\d.]+ (?:ms|µs|s)\b/g, 'T').replace(/ +/g, ' ').trim();

/** The command a guide's terminal shows, and what it prints there. */
function guide(name) {
  const text = fs.readFileSync(path.join(__dirname, `../../docs/${name}.md`), 'utf8');
  const [, command, printed] = /<!-- demo: terminal -->\s+```sh\nbutter (.*)\n```\s+```output\n([\s\S]*?)```/.exec(text);
  return { args: command.split(' '), printed };
}

test('the run in the CI guide is a real one', async t => {
  const { args, printed } = guide('ci');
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

  const { stdout, code } = await run(...args);
  assert.equal(code, 0);
  assert.equal(timeless(stdout), timeless(printed));
});

test('the secrets in the Git guide are found', async t => {
  const { args, printed } = guide('git');
  const { folder, run, shell } = collection(t, 'https://shop:hunter2-staging@staging.example.com');
  fs.renameSync(path.join(folder, 'environments/ci.butter'), path.join(folder, 'environments/staging.butter'));
  // In parts, so that this file has nothing that looks like a token.
  const token = ['ghp', 'aB3dE6gH9jK2mN5pQ8sT1vW4xY7zC0fR3uL6'].join('_');
  fs.writeFileSync(
    path.join(folder, 'orders/list-orders.butter'),
    `name = "List orders"\nmethod = "GET"\nurl = "{{baseUrl}}/orders"\n\nheaders = [\n  { name = "Authorization", value = "Bearer ${token}" },\n]\n`,
  );
  assert.equal((await shell('git init -q . && git add -A')).code, 0);
  const { stdout, stderr, code } = await run(...args);
  assert.equal(code, 1);
  assert.equal((stdout + stderr).trim(), printed.trim());
});

test('the import in its guide is a real one', async t => {
  const { args, printed } = guide('import-export');
  const { folder, run } = collection(t, '');
  const operation = (tag, summary, more) => ({ tags: [tag], summary, responses: { 200: { description: 'Done' } }, ...more });
  const description = {
    openapi: '3.0.3',
    info: { title: 'Shop API', version: '1.0' },
    servers: [{ url: 'https://api.example.com' }],
    components: { securitySchemes: { login: { type: 'openIdConnect', openIdConnectUrl: 'https://login.example.com/' } } },
    paths: {
      '/orders': { get: operation('Orders', 'List orders'), post: operation('Orders', 'Create order', { security: [{ login: [] }] }) },
      '/orders/{id}': { get: operation('Orders', 'Get order', { parameters: [{ name: 'id', in: 'path', required: true, schema: { type: 'integer' } }] }) },
      '/products': { get: operation('Products', 'List products') },
    },
  };
  // JSON is YAML too.
  fs.writeFileSync(path.join(folder, 'openapi.yaml'), JSON.stringify(description));
  const { stdout, stderr, code } = await run(...args);
  assert.equal(code, 1);
  assert.equal((stdout + stderr).trim(), printed.trim());
  assert.ok(!fs.existsSync(path.join(folder, 'shop-api')));
});
