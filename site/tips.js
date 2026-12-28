// Makes what the tooltips say, from the pages themselves: the start of every
// section, and the rows of the tables of operators and dynamic values.
// `site/mdbook.sh` runs it before each build.
const fs = require('node:fs');
const path = require('node:path');

const docs = path.join(__dirname, '../docs');
const LONGEST = 190;

/** Markdown as the words a reader sees. */
const plain = text =>
  text
    .replace(/<\/?[a-z][^>]*>/g, (tag, at) => (inCode(text, at) ? tag : ''))
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\*\*|`/g, '')
    .replace(/\\([^\w\s])/g, '$1')
    .replace(/\s+/g, ' ')
    .trim();
const inCode = (text, at) => text.slice(0, at).split('`').length % 2 === 0;

/** The id mdBook gives a heading. */
const slug = title =>
  title
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .replace(/\s/g, '-');

/** The first sentences that fit, or else as many words. */
function shorten(text) {
  if (text.length <= LONGEST) return text;
  const start = text.slice(0, LONGEST);
  const stop = start.lastIndexOf('. ');
  return stop > 50 ? start.slice(0, stop + 1) : `${start.slice(0, start.lastIndexOf(' ')).replace(/[,;:]$/, '')}…`;
}

/** What a section says in sentences and lists, without its code and tables. */
function prose(lines) {
  const parts = [];
  for (const block of lines.join('\n').replace(/^ *```[\s\S]*?^ *```$/gm, '').replace(/<!--[\s\S]*?-->/g, '').split(/\n\s*\n/)) {
    if (!block.trim() || /^\s*[|>]/.test(block)) continue;
    const items = block.split(/^\s*(?:[-*]|\d+\.) /m).map(plain).filter(Boolean);
    parts.push(/^\s*(?:[-*]|\d+\.) /.test(block) ? `${items.join('; ').replace(/\.;/g, ';').replace(/\.$/, '')}.` : items.join(' '));
  }
  const text = parts.join(' ');
  // What introduced the code or table that isn't here.
  return text.replace(/(?:^|(?<=\. ))(?:(?!\. ).)*:$/, last => (last === text ? `${last.slice(0, -1)}.` : '')).trim();
}

/** Every page's sections, by address: `[title, text, short form of an option]`. */
function sections() {
  const all = {};
  for (const file of fs.readFileSync(path.join(docs, 'SUMMARY.md'), 'utf8').matchAll(/\]\((\S+)\.md\)/g)) {
    const page = `${file[1] === 'README' ? 'index' : file[1]}.html`;
    const used = {};
    let title;
    let lines = [];
    let fenced = false;
    const end = () => {
      if (title === undefined) return;
      const text = prose(lines);
      const short = /\s*Short form: (-\w)\./.exec(text);
      const entry = [title, shorten(text.replace(short?.[0] ?? '', '').trim())];
      const id = slug(title);
      const count = (used[id] = (used[id] ?? -1) + 1);
      if (!all[page]) all[page] = entry;
      all[`${page}#${id}${count ? `-${count}` : ''}`] = short ? [...entry, short[1]] : entry;
    };
    for (const line of fs.readFileSync(path.join(docs, `${file[1]}.md`), 'utf8').split('\n')) {
      if (/^ *```/.test(line)) fenced = !fenced;
      const heading = !fenced && /^#{1,6} (.*)$/.exec(line);
      if (heading) {
        end();
        title = plain(heading[1]);
        lines = [];
      } else lines.push(line);
    }
    end();
  }
  return all;
}

/** The tables' rows, by name: `[name, text, address, section]`. */
function rows() {
  const all = {};
  const read = (page, section, take) => {
    const text = fs.readFileSync(path.join(docs, `${page}.md`), 'utf8');
    for (const line of text.split(`\n## ${section}\n`)[1].split('\n## ')[0].split('\n')) {
      const cells = line.split(/(?<!\\)\|/).slice(1, -1).map(plain);
      const name = cells.length > 1 && take(cells);
      if (name) all[cells[0]] = [cells[0], name, `${page}.html#${slug(section)}`, section];
    }
  };
  read('variables', 'Dynamic values', ([name, text]) => name.startsWith('{{$') && `${text}.`);
  read('assertions', 'Operators', ([name, text]) => /^[a-z]\w+$/.test(name) && `Passes when the target is: ${text[0].toLowerCase()}${text.slice(1)}.`);
  return all;
}

module.exports = { sections, rows };

if (require.main === module) {
  const file = path.join(__dirname, 'theme/tips-data.js');
  const text = `// Made by site/tips.js.\nconst TipsData = ${JSON.stringify({ sections: sections(), rows: rows() })};\nif (typeof module !== 'undefined') module.exports = TipsData;\n`;
  // Only when it differs, so that `serve` doesn't build again for nothing.
  if (!fs.existsSync(file) || fs.readFileSync(file, 'utf8') !== text) fs.writeFileSync(file, text);
}
