// A request's `.butter` file: what it says, by Butter's own rules (see
// crates/butter-core/src/collection/butter_map.rs), and edits to it that
// change nothing else. Covers what the docs' editable request shows; other
// fields are left alone.

const RequestFile = (() => {
  const { parse, quote, quoteLines } = typeof require === 'undefined' ? Toml : require('./toml.js');

  const LISTS = { headers: ['name', 'value'], assertions: ['check', 'expect'] };

  /**
   * The request in `text`, or `{ error, line }` for the first problem.
   * `unsupported` marks a file that is fine for Butter but not for the demo.
   */
  function read(text) {
    const lineAt = at => text.slice(0, at).split('\n').length;
    const problems = [];
    const problem = (node, error) => problems.push({ error, line: node && lineAt(node.start) });

    let root;
    try {
      root = parse(text);
    } catch (error) {
      if (!error.line) throw error;
      return { error: error.message, line: error.line };
    }

    const string = (table, key) => {
      const node = table.entries.get(key);
      if (!node) return undefined;
      if (node.type === 'string') return node.value;
      problem(node, `\`${key}\` must be text`);
      return undefined;
    };
    const list = key => {
      const node = root.entries.get(key);
      const [first, second] = LISTS[key];
      if (!node) return [];
      if (node.type !== 'array') {
        problem(node, `\`${key}\` must be a list, such as \`${key} = [ … ]\``);
        return [];
      }
      return node.items.map(item => {
        if (item.type !== 'table') {
          problem(item, `each entry of \`${key}\` must be a table, such as \`{ ${first} = "…", ${second} = "…" }\``);
          return null;
        }
        const name = string(item, first);
        if (name === undefined && !item.entries.has(first)) problem(item, key === 'headers' ? 'an entry of `headers` has no `name`' : 'an assertion has no `check`');
        const enabled = item.entries.get('enabled');
        if (enabled && enabled.type !== 'boolean') problem(enabled, '`enabled` must be true or false');
        return { [first]: name ?? '', [second]: string(item, second) ?? '', enabled: enabled?.value ?? true, line: lineAt(item.start) };
      });
    };

    const request = { name: string(root, 'name') ?? '', method: string(root, 'method') ?? '', url: string(root, 'url') ?? '', headers: list('headers'), assertions: list('assertions'), body: '' };
    if (!root.entries.has('method')) problem(null, 'the request has no method, such as `method = "GET"`');
    else if (root.entries.get('method').type === 'string' && !/^[\w!#$%&'*+.^`|~-]+$/.test(request.method)) problem(root.entries.get('method'), `\`${request.method}\` is not an HTTP method`);

    let unsupported = false;
    const body = root.entries.get('body');
    if (body && body.type !== 'table') {
      problem(body, '`body` must be a table, such as `[body]`');
    } else if (body) {
      const type = string(body, 'type') ?? '';
      if (type === 'json') request.body = withoutLastBreak(body.entries.get('content'), string(body, 'content') ?? '');
      else if (type && type !== 'none') {
        unsupported = true;
        problem(body.entries.get('type'), `this demo only shows JSON bodies, not \`${type}\``);
      }
    }
    if (problems.length) {
      const [first] = problems.sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
      return { ...first, ...(unsupported && problems.length === 1 && { unsupported }) };
    }
    return { request };
  }

  // Butter ends long text with a line break of its own before the quotes.
  function withoutLastBreak(node, value) {
    return node?.long && value.endsWith('\n') ? value.slice(0, -1) : value;
  }

  const splice = (text, start, end, by) => text.slice(0, start) + by + text.slice(end);

  /** Where a new field goes: after the last of `names` that the file has. */
  function after(text, root, names) {
    const ends = names.map(name => root.entries.get(name)?.end ?? 0);
    const at = Math.max(...ends);
    if (!at) return 0;
    const line = text.indexOf('\n', at);
    return line < 0 ? text.length : line;
  }

  function insert(text, at, field) {
    if (at) return splice(text, at, at, `\n${field}`);
    return text ? `${field}\n${text}` : `${field}\n`;
  }

  /** Sets `method` or `url`. */
  function setField(text, key, value) {
    const root = parse(text);
    const node = root.entries.get(key);
    if (node) return splice(text, node.start, node.end, quote(value));
    return insert(text, after(text, root, key === 'url' ? ['name', 'method'] : ['name']), `${key} = ${quote(value)}`);
  }

  /** Sets one field of one entry of `headers` or `assertions`. */
  function setEntry(text, list, index, key, value) {
    const entry = parse(text).entries.get(list).items[index];
    const node = entry.entries.get(key);
    if (node) return splice(text, node.start, node.end, quote(value));
    const last = Math.max(...[...entry.entries.values()].map(n => n.end));
    return splice(text, last, last, `, ${key} = ${quote(value)}`);
  }

  function addEntry(text, list, values) {
    const root = parse(text);
    const node = root.entries.get(list);
    const entry = `{ ${LISTS[list].map(key => `${key} = ${quote(values[key])}`).join(', ')} }`;
    if (!node) {
      const at = after(text, root, ['name', 'method', 'url', ...(list === 'assertions' ? ['headers'] : [])]);
      return insert(text, at, `${at ? '\n' : ''}${list} = [\n  ${entry},\n]`);
    }
    const last = node.items.at(-1);
    if (!last) return splice(text, node.start + 1, node.end - 1, `${text.slice(node.start + 1, node.end - 1).trimEnd()}\n  ${entry},\n`);
    const end = last.comma === undefined ? last.end : last.comma + 1;
    if (text.slice(last.end, node.end).includes('\n')) {
      // After the last entry's own comment, at its indentation.
      const line = text.indexOf('\n', end);
      const indent = /[ \t]*$/.exec(text.slice(0, last.start))[0];
      const added = splice(text, line, line, `\n${indent}${entry},`);
      return last.comma === undefined ? splice(added, last.end, last.end, ',') : added;
    }
    return splice(text, last.end, end, `, ${entry}`);
  }

  function removeEntry(text, list, index) {
    const node = parse(text).entries.get(list);
    const item = node.items[index];
    if (node.items.length === 1 && !text.slice(node.start, item.start).includes('#') && !text.slice(item.end, node.end).includes('#')) {
      // The whole list, with the empty line before it.
      const from = text.lastIndexOf('\n', node.start) + 1;
      const line = text.indexOf('\n', node.end);
      const start = text.slice(0, from).endsWith('\n\n') ? from - 1 : from;
      return splice(text, start, line < 0 ? text.length : line + 1, '');
    }
    const from = text.lastIndexOf('\n', item.start) + 1;
    const end = item.comma === undefined ? item.end : item.comma + 1;
    const rest = /^[ \t]*(?:#.*)?\n/.exec(text.slice(end));
    if (!text.slice(from, item.start).trim() && rest) return splice(text, from, end + rest[0].length, '');
    const next = node.items[index + 1];
    if (next) return splice(text, item.start, next.start, '');
    return splice(text, index ? node.items[index - 1].end : item.start, end, '');
  }

  /** Sets the JSON body. */
  function setBody(text, value) {
    const body = parse(text).entries.get('body');
    const content = body?.entries.get('content');
    if (content) return splice(text, content.start, content.end, content.long || value.includes('\n') ? quoteLines(value) : quote(value));
    const field = `content = ${quoteLines(value)}`;
    if (body) {
      const type = body.entries.get('type');
      if (type) return insert(splice(text, type.start, type.end, '"json"'), type.start + 6, field);
      const line = text.indexOf('\n', body.end);
      return insert(text, line < 0 ? text.length : line, `type = "json"\n${field}`);
    }
    return `${text.trimEnd()}\n\n[body]\ntype = "json"\n${field}\n`;
  }

  return { read, setField, setEntry, addEntry, removeEntry, setBody };
})();

if (typeof module !== 'undefined') module.exports = RequestFile;
