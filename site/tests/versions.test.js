// Several releases, made up in a repository of their own, become one site.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const root = path.join(__dirname, '../..');

test('every release gets its place, a menu and a note', t => {
  const repo = process.env.VERSIONS_SAMPLE ?? fs.mkdtempSync(path.join(os.tmpdir(), 'butter-versions-'));
  if (!process.env.VERSIONS_SAMPLE) t.after(() => fs.rmSync(repo, { recursive: true }));
  const run = (command, ...args) => execFileSync(command, args, { cwd: repo, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
  const git = (...args) => run('git', '-c', 'user.name=Test', '-c', 'user.email=test@example.com', '-c', 'commit.gpgsign=false', '-c', 'tag.gpgsign=false', '-c', 'core.hooksPath=/dev/null', ...args);
  const release = tag => (git('add', '-A'), git('commit', '-qm', tag, '--allow-empty'), git('tag', tag));

  git('init', '-q');
  fs.writeFileSync(path.join(repo, 'README.md'), 'From before there was a site.\n');
  release('v0.1.0');
  for (const folder of ['docs', 'site']) fs.cpSync(path.join(root, folder), path.join(repo, folder), { recursive: true });
  fs.writeFileSync(path.join(repo, '.gitignore'), '/target\n/site/theme/tips-data.js\n');
  fs.mkdirSync(path.join(repo, 'target'));
  fs.symlinkSync(path.join(root, 'target/tools'), path.join(repo, 'target/tools'));

  // Without shortcuts.md, which comes with the next one.
  const [summary, home] = ['docs/SUMMARY.md', 'docs/README.md'].map(name => path.join(repo, name));
  const whole = [summary, home].map(file => fs.readFileSync(file, 'utf8'));
  const shortcuts = fs.readFileSync(path.join(repo, 'docs/shortcuts.md'));
  const customize = path.join(repo, 'docs/customize.md');
  const linking = fs.readFileSync(customize, 'utf8');
  [summary, home].forEach((file, i) => fs.writeFileSync(file, whole[i].replace(/^- \[Shortcuts\].*\n/m, '')));
  fs.writeFileSync(customize, linking.replace('[Shortcuts](shortcuts.md)', 'Settings'));
  fs.rmSync(path.join(repo, 'docs/shortcuts.md'));
  release('v0.9.0');
  [summary, home].forEach((file, i) => fs.writeFileSync(file, whole[i]));
  fs.writeFileSync(customize, linking);
  fs.writeFileSync(path.join(repo, 'docs/shortcuts.md'), shortcuts);
  release('v0.10.0');
  release('v0.11.0-rc.1');

  run('site/mdbook.sh', 'build', 'site');
  const built = run('site/versions.py', 'target/versions');
  assert.match(built, /^Built main at \/butter\/main\/, 0\.10\.0 at \/butter\/, 0\.9\.0 at \/butter\/0\.9\.0\/$/m);
  run('site/tests/links.py', 'target/versions');

  const read = name => fs.readFileSync(path.join(repo, 'target/versions', name), 'utf8');
  // One install script, at the address every guide gives.
  assert.equal(read('install.sh'), fs.readFileSync(path.join(root, 'site/install.sh'), 'utf8'));
  const links = name => [...read(name).match(/<details class="versions">.*?<\/details>/s)[0].matchAll(/href="([^"]*)"( aria-current)?/g)].map(match => match[1] + (match[2] ? '*' : ''));
  assert.deepEqual(links('ci.html'), ['main/ci.html', 'ci.html*', '0.9.0/ci.html']);
  assert.deepEqual(links('0.9.0/ci.html'), ['../main/ci.html', '../ci.html', 'ci.html*']);
  // A page the other version doesn't have leads to its first one.
  assert.deepEqual(links('main/shortcuts.html'), ['shortcuts.html*', '../shortcuts.html', '../0.9.0/index.html']);

  assert.doesNotMatch(read('ci.html'), /class="version-note"|noindex/);
  assert.match(read('0.9.0/ci.html'), /about Butter v0\.9\.0, an older release\. <a href="\.\.\/ci\.html">Go to v0\.10\.0/);
  const names = name => [...read(name).matchAll(/<summary aria-label="Version ([^,]*), choose another">([^<]*)</g)].flatMap(match => match.slice(1));
  assert.deepEqual(names('ci.html'), ['v0.10.0', 'v0.10.0']);
  assert.deepEqual(names('main/ci.html'), ['main', 'main']);
  // The yellow header's own colors reach the home page of every version.
  for (const place of ['', '0.9.0/', 'main/']) {
    assert.match(read(`${place}index.html`), /\.home \.versions summary \{[^}]*color: var\(--crust\)/);
    assert.doesNotMatch(read(`${place}ci.html`), /\.home \.versions/);
  }
  assert.match(read('main/ci.html'), /about the main branch/);
  for (const name of ['0.9.0/ci.html', 'main/ci.html']) assert.match(read(name), /name="robots" content="noindex"/);
  // What is shown with a shared link leads to the same version.
  const shared = (name, property) => read(name).match(new RegExp(`property="og:${property}" content="([^"]*)"`))?.[1];
  assert.equal(shared('ci.html', 'title'), 'Run tests in CI - Butter');
  assert.equal(shared('ci.html', 'description'), 'Get the butter command, pass it secrets and publish reports.');
  assert.equal(shared('index.html', 'url'), 'https://atbuy.github.io/butter/');
  assert.equal(shared('0.9.0/ci.html', 'url'), 'https://atbuy.github.io/butter/0.9.0/ci.html');
  assert.equal(shared('main/ci.html', 'image'), 'https://atbuy.github.io/butter/main/images/social.png');
  assert.equal(shared('404.html', 'title'), undefined);
  assert.ok(fs.existsSync(path.join(repo, 'target/versions/404.html')));
  assert.ok(!fs.existsSync(path.join(repo, 'target/versions/0.9.0/404.html')));
});

test('the main branch alone has no menu', () => {
  const page = fs.readFileSync(path.join(root, 'target/site/ci.html'), 'utf8');
  assert.match(page, /<!-- version menu -->/);
  assert.match(page, /<!-- version note -->/);
});
