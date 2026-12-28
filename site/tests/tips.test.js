// Tooltips say what the pages say, and lead to where they say it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Tips = require('../tips.js');
const Explain = require('../theme/explain.js');
const Icons = require('../theme/icons.js');

const root = path.join(__dirname, '../..');
const docs = path.join(root, 'docs');
const site = path.join(root, 'target/site');
const pages = [...fs.readFileSync(path.join(docs, 'SUMMARY.md'), 'utf8').matchAll(/\]\((\S+)\.md\)/g)].map(match => match[1]);
/** What is found in a block, as `name: title`. */
const found = (text, language) => Explain.find(text, language).map(([start, length, key]) => `${text.slice(start, start + length)}: ${Explain.about(key).title}`);

test('every section of the built site has its text, under its own address', () => {
  const window = { search: {} };
  const file = fs.readdirSync(site).find(name => /^searchindex-.*\.js$/.test(name));
  new Function('window', fs.readFileSync(path.join(site, file), 'utf8'))(window);
  const { doc_urls, index } = window.search;
  const sections = Tips.sections();
  assert.ok(doc_urls.length > 400);
  doc_urls.forEach((url, i) => assert.equal(sections[url]?.[0], index.documentStore.docs[i].title, url));
  for (const url of Object.keys(sections)) assert.ok(!url.includes('#') || doc_urls.includes(url), `${url} is on no page`);
});

test('texts are short and have no Markdown left', () => {
  const texts = [...Object.values(Tips.sections()).map(([title, text]) => [title, text]), ...Object.values(Tips.rows())];
  for (const [title, text] of texts) {
    assert.ok(text.length <= 191, title);
    assert.doesNotMatch(text, /`|\*\*|\]\(|<\/|:$|\[!/, title);
  }
});

test('names are found whole', () => {
  assert.deepEqual(found('butter run orders -e staging | tee --env', 'sh'), ['butter run: butter run', '-e: run --env <NAME>']);
  assert.deepEqual(found('git commit --amend', 'sh'), []);
  assert.deepEqual(found('req.setHeader("a", "{{$guid}}");', 'js'), ['req.setHeader: req.setHeader(name, value)', '{{$guid}}: {{$guid}}']);
  assert.deepEqual(found('method = "GET"\nassertions = [\n  { check = "res.status", expect = "eq 200" },\n]', 'toml'), ['method: method', 'assertions: assertions', 'eq: eq']);
});

test('every option of butter in the docs is one it has', () => {
  let options = 0;
  for (const page of pages) {
    const text = fs.readFileSync(path.join(docs, `${page}.md`), 'utf8');
    for (const [, block] of text.matchAll(/^ *```sh\n([\s\S]*?)^ *```$/gm)) {
      const names = Explain.find(block, 'sh').map(([start, length]) => block.slice(start, start + length));
      for (const [line] of block.replace(/\\\n/g, ' ').matchAll(/\bbutter +(?:run|test|new|import|convert|export|check-secrets)\b[^|\n#]*/g)) {
        for (const [option] of line.matchAll(/(?<=\s)--?[a-z][\w-]*/g)) {
          assert.ok(names.includes(option), `${option} in ${page}.md: ${line}`);
          options++;
        }
      }
    }
  }
  assert.ok(options > 30, `only ${options} found`);
});

test('every page and note has an icon', () => {
  for (const page of pages.filter(page => page !== 'README')) assert.match(Icons.page(page), /<(?:path|rect|circle)/, page);
  for (const kind of ['note', 'tip', 'important', 'warning', 'caution']) assert.doesNotMatch(Icons.note(kind), /undefined/, kind);
  const scripts = ['theme', 'demos'].flatMap(folder => fs.readdirSync(path.join(root, 'site', folder)).filter(name => name.endsWith('.js')).map(name => path.join(root, 'site', folder, name)));
  for (const file of scripts) {
    for (const [, name] of fs.readFileSync(file, 'utf8').matchAll(/\bIcons\('([\w-]+)'\)/g)) assert.doesNotMatch(Icons(name), /undefined/, name);
  }
});
