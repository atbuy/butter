// Finds what a code block has that the reference pages explain: commands and
// their options, script functions, fields, operators and dynamic values.

const Explain = (() => {
  const { sections, rows } = typeof TipsData === 'undefined' ? require('./tips-data.js') : TipsData;
  const byTitle = new Map();
  for (const [url, [title]] of Object.entries(sections)) {
    const page = url.split('.html')[0];
    byTitle.set(`${page} ${title}`, url);
    // `req.getHeader(name)` is found as `req.getHeader`, `run --env <NAME>` as `run --env`.
    const short = `${page} ${title.replace(/[(<[].*$/, '').trim()}`;
    if (!byTitle.has(short)) byTitle.set(short, url);
  }
  const at = (page, name) => byTitle.get(`${page} ${name}`);

  function* shell(text) {
    let command = '';
    for (const match of text.matchAll(/\bbutter +([a-z][\w-]*)|(?<=\s)--?[a-zA-Z][\w-]*|\||(?<!\\)\n/g)) {
      const [word, name] = match;
      if (name) {
        command = name;
        if (at('commands', `butter ${name}`)) yield [match.index, word.length, at('commands', `butter ${name}`)];
      } else if (word === '|' || word === '\n') command = '';
      else if (command) {
        const url = word.startsWith('--') ? at('commands', `${command} ${word}`) : shorts.get(`${command} ${word}`);
        if (url) yield [match.index, word.length, url];
      }
    }
  }
  const shorts = new Map();
  for (const [url, [title, , short]] of Object.entries(sections)) if (short) shorts.set(`${title.split(' ')[0]} ${short}`, url);

  function* script(text, page) {
    for (const match of text.matchAll(/\b(?:req|res|vars|env|console|bru|runner|collection)\.\w+|\b(?:test|expect|interpolate)(?=\()|(?<=\bexpect\([^\n]*)\.\w+/g)) {
      const url = at(page, match[0]);
      if (url) yield [match.index, match[0].length, url];
    }
  }

  function* fields(text) {
    const page = /^(?:format|secrets|color|ignore) = /m.test(text) ? 'collection-files' : 'request-files';
    for (const match of text.matchAll(/^\w+(?= = [^\n])|^\[(?:body|auth)\]/gm)) {
      const name = { '[body]': 'The body', '[auth]': 'Authentication' }[match[0]] ?? match[0];
      const inTable = /^\[/m.test(text.slice(0, match.index));
      const url = !inTable && (at(page, name) ?? at('request-files', name));
      if (url) yield [match.index, match[0].length, url];
    }
    for (const match of text.matchAll(/(?<=expect = ")\w+/g)) if (rows[match[0]]) yield [match.index, match[0].length, match[0]];
  }

  function* dynamic(text) {
    for (const match of text.matchAll(/\{\{\$\w+\}\}/g)) if (rows[match[0]]) yield [match.index, match[0].length, match[0]];
  }

  const LANGUAGES = { sh: shell, toml: fields, js: text => script(text, 'javascript'), python: text => script(text, 'python') };

  /** Each name as `[start, length, key]`, whose key `about` knows. */
  const find = (text, language) => [...(LANGUAGES[language]?.(text) ?? []), ...dynamic(text)];

  /** What there is to say about a key or an address: its name, text and where to read more. */
  function about(key) {
    if (rows[key]) {
      const [title, text, url, page] = rows[key];
      return { title, text, url, page };
    }
    const [title, text] = sections[key] ?? [];
    return title && { title, text, url: key, page: sections[key.split('#')[0]][0] };
  }

  return { find, about };
})();

if (typeof module !== 'undefined') module.exports = Explain;
