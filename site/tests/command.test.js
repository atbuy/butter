// `butter` accepts every command the builder can make.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Command = require('../demos/command.js');
const { serve, collection } = require('./butter.js');

const SWITCHES = ['smoke', 'bail', 'together', 'python', 'junit', 'html', 'json'];
const REPORTS = { junit: 'junit.xml', html: 'report.html', json: 'report.json' };

/** The text of a folded YAML block, `>-`, whose first line holds `butter test`. */
function folded(yaml) {
  const lines = yaml.split('\n');
  const from = lines.findIndex(line => line.trim().startsWith('butter test'));
  const indent = /^ */.exec(lines[from])[0];
  assert.match(lines[from - 1], /(?:run:|-) >-$/);
  const rest = lines.slice(from);
  const end = rest.findIndex(line => !line.startsWith(indent));
  const block = rest.slice(0, end).map(line => line.slice(indent.length));
  // YAML keeps the line breaks around lines indented further.
  for (const line of block) assert.doesNotMatch(line, /^\s|^$/);
  return block.join(' ');
}

test('butter runs every command', async t => {
  const url = await serve(t, () => ({ status: 200, headers: {}, body: '' }));
  const { folder, write, shell } = collection(t, url);
  write('name = "A"\nmethod = "GET"\nurl = "{{baseUrl}}/{{token}}"\ntags = ["smoke"]\n');

  const cases = [];
  for (let bits = 0; bits < 2 ** SWITCHES.length; bits++) {
    const on = Object.fromEntries(SWITCHES.map((key, i) => [key, Boolean(bits & (1 << i))]));
    cases.push({ path: bits % 2 ? '.' : 'orders', env: 'ci', secret: 'token', ...on });
  }
  // Names that a shell would take apart.
  for (const name of ['-orders', "it's $HOME", 'a b', '`x`;&', 'ünï', '"q"', '#x', '*']) {
    fs.cpSync(path.join(folder, 'orders'), path.join(folder, name), { recursive: true });
    fs.copyFileSync(path.join(folder, 'environments/ci.butter'), path.join(folder, 'environments', `${name}.butter`));
    cases.push({ path: name, env: name, secret: 'token' });
  }
  cases.push({ path: '', env: 'ci', secret: 'token' });

  const run = async options => {
    const command = Command.terminal(options);
    const inline = command.replaceAll(' \\\n  ', ' ');
    assert.equal(folded(Command.github(options)), inline);
    assert.equal(folded(Command.gitlab(options)), inline);
    const { code, stdout, stderr } = await shell(command, { token: 'from-the-job' });
    assert.equal(code, 0, `${command}\n${stdout}${stderr}`);
  };
  const queue = [...cases];
  // Reports are written to one folder, so only their names are checked after.
  await Promise.all(Array.from({ length: 4 }, async () => { while (queue.length) await run(queue.pop()); }));
  for (const file of Object.values(REPORTS)) assert.ok(fs.existsSync(path.join(folder, 'reports', file)), file);
});

test('the guide shows what the builder starts with', () => {
  const guide = fs.readFileSync(path.join(__dirname, '../../docs/ci.md'), 'utf8');
  const options = { path: 'apis/shop', env: 'ci', secret: 'token', junit: true, html: true };
  assert.ok(guide.includes(`\`\`\`yaml\n${Command.github(options)}\`\`\``), 'GitHub Actions');
  assert.ok(guide.includes(`\`\`\`yaml\n${Command.gitlab(options)}\`\`\``), 'GitLab CI');
});

test('names an environment variable can have', () => {
  for (const name of ['token', '_A1', 'API_TOKEN']) assert.ok(Command.isName(name), name);
  for (const name of ['', '1a', 'a-b', 'a b', 'a=b', '$(x)', 'a\nb']) assert.ok(!Command.isName(name), name);
});
