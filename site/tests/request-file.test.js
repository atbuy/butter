// Reading and changing request files, against the real command.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const RequestFile = require('../demos/request-file.js');
const Toml = require('../demos/toml.js');
const { collection } = require('./butter.js');

const example = `# Used by the checkout page
name = "Create order"
method = "POST" # not PUT
url = "{{baseUrl}}/orders"

headers = [
  { name = "X-Request-Source", value = "checkout" }, # who asks
  { name = "X-Old", value = "1", enabled = false },
]

assertions = [{ check = "res.status", expect = "eq 201" }, { check = "res.body.total", expect = "eq 73.5" }]

# What to buy
[body]
type = "json"
content = '''
{
  "quantity": 3
}
'''
`;
const minimal = 'method = "GET"\nurl = "http://h"\n';

/** What `butter` makes of a file: the request it would send, or an error. */
async function real({ write, run }, text) {
  write(text);
  const { stdout, stderr } = await run('run', 'orders/create-order.butter', '--env', 'ci', '--print', 'fetch');
  const error = /^error: \S+?butter(?::(\d+))?: (.*)$/m.exec(stderr);
  return { code: stdout, error: error && { line: error[1] && Number(error[1]), message: error[2] } };
}

test('edits change only what they are about', () => {
  const lines = text => text.split('\n');
  const changed = (after, before = example) => {
    const old = new Set(lines(before));
    return lines(after).filter(line => !old.has(line));
  };
  const { setField, setEntry, addEntry, removeEntry, setBody } = RequestFile;

  assert.deepEqual(changed(setField(example, 'method', 'PUT')), ['method = "PUT" # not PUT']);
  assert.deepEqual(changed(setField(example, 'url', 'a"b\\')), ['url = "a\\"b\\\\"']);
  assert.deepEqual(changed(setEntry(example, 'headers', 0, 'value', 'cart')), ['  { name = "X-Request-Source", value = "cart" }, # who asks']);
  assert.deepEqual(changed(addEntry(example, 'headers', { name: 'A', value: 'b' })), ['  { name = "A", value = "b" },']);
  assert.deepEqual(changed(addEntry(example, 'assertions', { check: 'a', expect: 'b' })), [
    'assertions = [{ check = "res.status", expect = "eq 201" }, { check = "res.body.total", expect = "eq 73.5" }, { check = "a", expect = "b" }]',
  ]);
  assert.equal(removeEntry(example, 'headers', 0), example.replace(/.*who asks\n/, ''));
  assert.equal(removeEntry(example, 'assertions', 0), example.replace('{ check = "res.status", expect = "eq 201" }, ', ''));
  assert.equal(removeEntry(example, 'assertions', 1), example.replace(', { check = "res.body.total", expect = "eq 73.5" }', ''));
  assert.equal(setBody(example, '{}'), example.replace('{\n  "quantity": 3\n}', '{}'));

  // Adding the first and removing the last give back the same file.
  const added = addEntry(minimal, 'headers', { name: 'A', value: 'b' });
  assert.equal(added, `${minimal}\nheaders = [\n  { name = "A", value = "b" },\n]\n`);
  assert.equal(removeEntry(added, 'headers', 0), minimal);
  assert.equal(setBody(minimal, '{}'), `${minimal}\n[body]\ntype = "json"\ncontent = '''\n{}\n'''\n`);
});

test('butter reads edited files as the form shows them', async t => {
  const butter = collection(t, 'http://h');
  // Comments, missing commas, sections and empty lists in odd places.
  const starts = [
    example,
    minimal,
    'method = "GET"\nurl = "http://h"',
    `${minimal}headers = []\n`,
    `${minimal}headers = [\n  # none yet\n]\n`,
    `${minimal}headers = [ { name = "A", value = "1" } ]\n`,
    `${minimal}headers = [\n  { name = "A", value = "1" } # last\n]\n`,
    `${minimal}headers = [\n  { name = "A" },\n  { name = "B", value = '2' } ]\n`,
    `${minimal}\n[body]\n`,
    `${minimal}\n[body]\ntype = "none"\n`,
    `${minimal}\n[body]\ntype = "json"\ncontent = "{}"\n`,
    `${minimal}\n[body]\ntype = "json"\n# last\n`,
  ];
  const odd = ['plain', 'a "quote" and \\ slash', "'''", 'tab\tand é 🧈', ''];
  let edits = 0;
  for (const start of starts) {
    const { request } = RequestFile.read(start);
    const tries = [];
    for (const value of odd) {
      tries.push([RequestFile.setField(start, 'url', value), { url: value }]);
      tries.push([RequestFile.setBody(start, value), { body: value }]);
      tries.push([RequestFile.setBody(start, `${value}\n${value}`), { body: `${value}\n${value}` }]);
      tries.push([RequestFile.addEntry(start, 'headers', { name: 'N', value }), { headers: [...request.headers, { name: 'N', value, enabled: true }] }]);
      request.headers.forEach((_, i) => {
        tries.push([RequestFile.setEntry(start, 'headers', i, 'value', value), { headers: request.headers.map((h, j) => (i === j ? { ...h, value } : h)) }]);
      });
    }
    request.headers.forEach((_, i) => {
      tries.push([RequestFile.removeEntry(start, 'headers', i), { headers: request.headers.filter((_, j) => j !== i) }]);
    });
    for (const [text, expected] of tries) {
      const { request: after, error } = RequestFile.read(text);
      assert.equal(error, undefined, text);
      const bare = r => ({ ...r, headers: r.headers.map(({ line, ...h }) => h), assertions: r.assertions.map(({ line, ...a }) => a) });
      assert.deepEqual(bare(after), bare({ ...request, ...expected }), text);
      const { error: butterError, code } = await real(butter, text);
      assert.equal(butterError, null, `${butterError?.message}\n${text}`);
      for (const { name, value, enabled } of after.headers) {
        assert.equal(code.includes(`${JSON.stringify(name)}: ${JSON.stringify(value)}`), enabled, `${name}: ${value}\n${text}\n${code}`);
      }
      edits++;
    }
  }
  assert.ok(edits > 200, `only ${edits} edits tried`);
});

test('butter finds the same mistakes on the same lines', async t => {
  const butter = collection(t, 'http://h');
  // Butter's own words.
  const same = ['method = 3\n', 'method = "A B"\n', 'method = "GET"\nheaders = "x"\n', 'method = "GET"\nheaders = ["x"]\n', 'method = "GET"\nheaders = [\n  { name = "A", enabled = 1 },\n]\n', 'method = "GET"\nbody = 1\n', 'method = "GET"\nurl = 1\n'];
  for (const text of same) {
    const { error, line } = RequestFile.read(text);
    const { error: butterError } = await real(butter, text);
    assert.deepEqual({ message: error, line }, butterError && { message: butterError.message, line: butterError.line }, text);
  }
  // Not TOML: friendlier words, but refused all the same.
  const broken = ['method = GET\n', 'method = "GET\n', 'method "GET"\n', 'method = "GET"\nmethod = "PUT"\n', 'method = "GET" url = "x"\n', 'method = "GET"\nheaders = [\n  { name = "A" }\n  { name = "B" }\n]\n', 'method = "GET"\nheaders = [{ name = "A" ]\n', "method = \"GET\"\n[body]\ncontent = '''\nx\n", 'method = "GET"\n[body]\n[body]\n', 'method = "\\q"\n', 'method = 01\n', '= 1\n', 'method = "GET"\n[body\n'];
  for (const text of broken) {
    const { error } = RequestFile.read(text);
    const { error: butterError } = await real(butter, text);
    assert.ok(error, `the demo reads\n${text}`);
    assert.match(butterError?.message ?? '', /^not valid TOML/, text);
  }
  // Fine in both.
  for (const text of ['"method" = \'GET\'\n', 'method = """\\\n  GET"""\n', 'body.type = "none"\nmethod = "GET"\n', 'method = "GET"\n[[headers]]\nname = "A"\n[[headers]]\nname = "B"\n', 'other = [1, 2.5, true, 2026-12-28, 0xff]\nmethod = "GET"\n', 'method = "GET"\r\nurl = "x"\r\n'.replaceAll('\r', '')]) {
    assert.equal(RequestFile.read(text).error, undefined, text);
    assert.equal((await real(butter, text)).error, null, text);
  }
});

test("Butter's own request files", () => {
  const crates = path.join(__dirname, '../../crates');
  const files = fs
    .readdirSync(crates, { recursive: true })
    .filter(file => file.endsWith('.butter') && !file.includes('node_modules') && fs.statSync(path.join(crates, file)).isFile());
  assert.ok(files.length > 5, `only ${files.length} files found`);
  for (const file of files) {
    const text = fs.readFileSync(path.join(crates, file), 'utf8');
    assert.doesNotThrow(() => Toml.parse(text), file);
  }
});
