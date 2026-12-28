// Searching the built site finds the place that describes something.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Search = require('../theme/search.js');

const site = path.join(__dirname, '../../target/site');
const window = { search: {} };
const file = fs.readdirSync(site).find(name => /^searchindex-.*\.js$/.test(name));
new Function('window', fs.readFileSync(path.join(site, file), 'utf8'))(window);
const all = Search.sections(window.search);
const urls = query => Search.find(all, query).found.map(section => section.url);

test('the best section comes first', () => {
  const best = {
    'exit code': 'ci.html#exit-codes',
    '--env-file': 'commands.html#run---env-file-file',
    '--bail': 'commands.html#run---bail',
    getHeader: 'javascript.html#reqgetheadername',
    json_body: 'python.html#json_bodypath-value',
    startsWith: 'assertions.html#operators',
    path_params: 'request-files.html#path_params',
    'ctrl+shift+enter': 'shortcuts.html#requests',
    $randomEmail: 'variables.html#dynamic-values',
    captures: 'request-files.html#captures',
    'which value wins': 'variables.html#which-value-wins',
    gitlab: 'ci.html#gitlab-ci',
    uninstall: 'install.html#uninstall',
    'merge conflicts': 'git.html#merge-conflicts',
    themes: 'customize.html#themes',
    'CI python': 'ci.html#python-scripts',
  };
  for (const [query, url] of Object.entries(best)) assert.equal(urls(query)[0], url, query);
});

test('results have every word, and nothing means every page', () => {
  assert.deepEqual(urls('secrets nosuchword'), []);
  assert.ok(urls('secret').length > 2);
  const pages = urls('');
  assert.ok(pages.includes('ci.html') && pages.includes('index.html'));
  assert.ok(pages.every(url => !url.includes('#')));
});

test('excerpts show the match', () => {
  for (const query of ['--env-file', 'junit', 'glibc', 'bail']) {
    const { words, found } = Search.find(all, query);
    assert.ok(found.length, query);
    for (const section of found) {
      const seen = `${section.title} ${Search.excerpt(section, words)}`.toLowerCase();
      assert.ok(seen.includes(query), `${query} in ${section.url}`);
    }
  }
});
