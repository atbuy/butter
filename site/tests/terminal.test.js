// The runs shown in the guides are what `butter` prints, times aside.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { serve, collection } = require('./butter.js');

const timeless = text => text.replace(/[\d.]+ (?:ms|µs|s)\b/g, 'T').replace(/ +/g, ' ').trim();

/**
 * The command a guide's terminal shows, and what it prints there. `start`
 * chooses among several terminals.
 */
function guide(name, start = '') {
  const text = fs.readFileSync(path.join(__dirname, `../../docs/${name}.md`), 'utf8');
  const shown = [...text.matchAll(/<!-- demo: terminal -->\s+```sh\nbutter (.*)\n```\s+```output\n([\s\S]*?)```/g)];
  const [, command, printed] = shown.find(([, command]) => command.startsWith(start)) ?? assert.fail(`${name}.md has no terminal for butter ${start}`);
  return { command, args: command.split(' '), printed };
}

/** The shop the newer guides use, with its API running: its folder and how to run `butter` beside it. */
async function shop(t) {
  const json = body => ({ status: 200, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const url = await serve(t, ({ url }) =>
    url === '/orders' ? json({ orders: [{ id: 1043, total: '73.50' }, { id: 1042, total: '24.50' }] }) : json({ id: 1043, status: 'open', total: 73.5 }));
  const made = collection(t, url);
  const at = (...names) => path.join(made.folder, ...names);
  const write = (name, text) => fs.writeFileSync(at('shop-api', name), text);
  for (const name of ['orders', 'environments']) fs.mkdirSync(at('shop-api', name), { recursive: true });
  write('collection.butter', 'format = 1\nname = "Shop API"\nspecification = "../openapi.yaml"\n');
  write('environments/local.butter', `vars = [\n  { name = "baseUrl", value = "${url}" },\n]\n\nsecrets = ["token"]\n`);
  const number = { type: 'number' };
  const order = { type: 'object', required: ['id', 'total'], properties: { id: { type: 'integer' }, total: number } };
  const answer = (description, schema) => ({ description, ...(schema && { content: { 'application/json': { schema } } }) });
  const description = {
    openapi: '3.0.3',
    info: { title: 'Shop API', version: '1.0' },
    paths: {
      '/orders': {
        get: { responses: { 200: answer('The orders', { type: 'object', properties: { orders: { type: 'array', items: order } } }) } },
        post: { responses: { 201: answer('Created'), 422: answer('Not valid') } },
      },
      '/orders/{id}': {
        get: { responses: { 200: answer('The order', order), 404: answer('No such order') } },
        delete: { responses: { 204: answer('Cancelled') } },
      },
    },
  };
  fs.writeFileSync(at('openapi.yaml'), JSON.stringify(description));
  const expect = status => `assertions = [\n  { check = "res.status", expect = "eq ${status}" },\n]\n`;
  write('orders/list-orders.butter', `name = "List orders"\norder = 1\nmethod = "GET"\nurl = "{{baseUrl}}/orders"\n${expect(200)}`);
  write('orders/get-order.butter', `name = "Get order"\norder = 2\nmethod = "GET"\nurl = "{{baseUrl}}/orders/1043"\n${expect(200)}`);
  return { ...made, url, write };
}

test('the update in the install guide is a real one', async t => {
  const { command, printed } = guide('install', 'update');
  const url = await serve(t, () => ({ status: 302, headers: { Location: '/atbuy/butter/releases/tag/v0.3.0' }, body: '' }));
  const { shell } = collection(t, url);
  const run = await shell(`butter ${command}`, { BUTTER_TEST_VERSION: '0.2.1', BUTTER_TEST_RELEASES: `${url}/atbuy/butter/releases` });
  assert.equal(run.stdout.replace(url, 'https://github.com').trim(), printed.trim());
  assert.equal(run.code, 1);
});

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

test('the specification guide compares real responses', async t => {
  const { args, printed } = guide('specification', 'test');
  const { run } = await shop(t);
  const { stdout, code } = await run(...args);
  assert.equal(code, 1);
  assert.equal(timeless(stdout), timeless(printed));
});

test('the specification guide lists what is really untested', async t => {
  const { args, printed } = guide('specification', 'spec untested');
  const { run, write } = await shop(t);
  write('orders/create-order.butter', 'name = "Create order"\nmethod = "POST"\nurl = "{{baseUrl}}/orders"\n');
  const { stdout, code } = await run(...args);
  assert.equal(code, 1);
  assert.equal(stdout.trim(), printed.trim());
});

test('the specification guide compares two real versions', async t => {
  const { args, printed } = guide('specification', 'spec compare');
  const { run, url, write } = await shop(t);
  write('collection.butter', 'format = 1\nname = "Shop API"\nspecification = "{{baseUrl}}/openapi.json"\nspecification_environment = "Local"\n');
  const text = { type: 'string' };
  const operation = (summary, more = {}, answer = { type: 'object' }) => ({
    summary,
    operationId: summary,
    ...more,
    responses: { 200: { description: 'Done', content: { 'application/json': { schema: answer } } } },
  });
  const orders = total => ({ type: 'object', properties: { orders: { type: 'array', items: { type: 'object', properties: { total } } } } });
  const limit = value => ({ name: 'limit', in: 'query', schema: { type: 'integer', default: value } });
  const versions = {
    Staging: ['2.4', {
      '/orders': { get: operation('List orders', { parameters: [limit(20)] }, orders(text)) },
      '/orders/{id}': { patch: operation('Mark as shipped') },
      '/products/{sku}/price': { put: operation('Update price') },
    }],
    Local: ['2.5', {
      '/orders': { get: operation('List orders', { parameters: [limit(50), { name: 'currency', in: 'query', schema: text }] }, orders({ type: 'number' })) },
      '/orders/{id}/shipment': { patch: operation('Mark as shipped') },
      '/orders/{id}/refunds': { post: operation('Refund an order') },
    }],
  };
  for (const [name, [version, paths]] of Object.entries(versions)) {
    write(`environments/${name}.butter`, `vars = [\n  { name = "baseUrl", value = "${url}" },\n]\n`);
    write(`spec-copy.${name}.json`, JSON.stringify({ openapi: '3.1.0', info: { title: 'Shop API', version }, paths }));
  }
  const { stdout, code } = await run(...args);
  assert.equal(code, 1);
  assert.equal(stdout.trim(), printed.trim());
});

test('the weak test in the scripts guide is found', async t => {
  const { args, printed } = guide('scripts', 'test');
  const { run, write } = await shop(t);
  const [, script] = /```js\n(test\("the order is there"[\s\S]*?)```/.exec(fs.readFileSync(path.join(__dirname, '../../docs/scripts.md'), 'utf8'));
  write('orders/get-order.test.js', script);
  const { stdout, code } = await run(...args);
  assert.equal(code, 1);
  assert.equal(timeless(stdout), timeless(printed));
});

test('the request in the export guide is printed as code', async t => {
  const { args, printed } = guide('import-export', 'run');
  const { run, url, write } = await shop(t);
  write('orders/create-order.butter', `name = "Create order"
method = "POST"
url = "{{baseUrl}}/orders"

[body]
type = "json"
content = '{ "sku": "TPS-001", "quantity": 3 }'

[auth]
type = "bearer"
token = "{{token}}"
`);
  const { stdout, code } = await run(...args);
  assert.equal(code, 0);
  assert.equal(stdout.replace(url, 'http://localhost:8080').trim(), printed.trim());
});

test('the agents guide connects an agent as shown', async t => {
  const { command, printed } = guide('agents', 'mcp setup');
  const { folder, shell } = collection(t, '');
  const home = path.join(folder, 'home');
  fs.mkdirSync(path.join(home, '.codex'), { recursive: true });
  fs.mkdirSync(path.join(home, '.local/state/butter'), { recursive: true });
  fs.writeFileSync(path.join(home, '.local/state/butter/agents.json'), '{"version": 1, "enabled": true}');
  // It asks only at a terminal, which `script` gives it.
  const { stdout, code } = await shell(`echo y | script -qec 'butter ${command}' /dev/null`, {
    HOME: home,
    XDG_CONFIG_HOME: path.join(home, '.config'),
    XDG_DATA_HOME: path.join(home, '.local/share'),
    XDG_STATE_HOME: path.join(home, '.local/state'),
    CODEX_HOME: '',
  });
  assert.equal(code, 0);
  const lines = text => text.replaceAll('\r', '').replaceAll(home, '/home/ada').trim();
  // The terminal may show the answer before the question.
  assert.equal(lines(stdout).replace(/^y\n/, '').replace('[y/N] ✓', '[y/N] y\n✓'), lines(printed));
  assert.match(fs.readFileSync(path.join(home, '.codex/config.toml'), 'utf8'), /\[mcp_servers\.butter\]/);
});

test('the mock server guide shows real answers', async t => {
  const { args, printed } = guide('mock-server');
  const { start, write } = await shop(t);
  const example = (name, method, path, status) =>
    `[[example]]\nname = "${name}"\n\n[example.request]\nmethod = "${method}"\nurl = "{{baseUrl}}${path}"\n\n[example.response]\nstatus = ${status}\n`;
  write('orders/create-order.butter', 'name = "Create order"\nmethod = "POST"\nurl = "{{baseUrl}}/orders"\n');
  write('orders/create-order.examples.toml', example('Created', 'POST', '/orders', 201));
  write('orders/get-order.examples.toml', example('Paid order', 'GET', '/orders/1042', 200));
  const line = start(...args, '--port', '0');
  const got = [await line(), await line(), await line()];
  const url = got[0].match(/http:\S+/)[0];
  for (const [method, path] of [['GET', '/orders/1042'], ['POST', '/orders'], ['GET', '/orders'], ['GET', '/ordrs']]) {
    await (await fetch(url + path, { method })).text();
    got.push(await line());
  }
  const plain = text => text.replace(/127\.0\.0\.1:\d+/, 'HOST').replace(/^\d\d:\d\d:\d\d/gm, 'TIME').trim();
  assert.equal(plain(got.join('\n')), plain(printed));
});
