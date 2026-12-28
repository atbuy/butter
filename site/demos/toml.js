// Reads TOML and keeps where every value is, so that a form can change one
// value and leave the rest of the file, comments included, as it was.

const Toml = (() => {
  class TomlError extends Error {
    constructor(text, at, message) {
      super(message);
      this.line = text.slice(0, at).split('\n').length;
    }
  }

  const ESCAPES = { b: '\b', t: '\t', n: '\n', f: '\f', r: '\r', e: '\x1b', '"': '"', '\\': '\\' };
  const INTEGER = /^(?:[+-]?(?:0|[1-9](?:_?\d)*)|0x[\da-fA-F](?:_?[\da-fA-F])*|0o[0-7](?:_?[0-7])*|0b[01](?:_?[01])*)$/;
  const FLOAT = /^[+-]?(?:(?:0|[1-9](?:_?\d)*)(?:\.\d(?:_?\d)*)?(?:[eE][+-]?\d(?:_?\d)*)?|inf|nan)$/;
  const DATE = /^(?:\d{4}-\d\d-\d\d(?:[Tt ]\d\d:\d\d(?::\d\d(?:\.\d+)?)?(?:[Zz]|[+-]\d\d:\d\d)?)?|\d\d:\d\d(?::\d\d(?:\.\d+)?)?)$/;

  const table = (start, end) => ({ type: 'table', entries: new Map(), start, end });

  /**
   * The file as a table. Each value has a `type`, its place as `start` and
   * `end`, and a `value`, `items` or `entries` by its type.
   */
  function parse(text) {
    let at = 0;

    const fail = (message, where = at) => {
      throw new TomlError(text, where, message);
    };
    const blank = () => {
      while (text[at] === ' ' || text[at] === '\t') at++;
    };
    const comment = () => {
      if (text[at] === '#') while (at < text.length && text[at] !== '\n') at++;
    };
    const blankLines = () => {
      for (;;) {
        blank();
        comment();
        if (text[at] !== '\n') return;
        at++;
      }
    };

    function escape() {
      const c = text[++at];
      const digits = { x: 2, u: 4, U: 8 }[c];
      if (digits) {
        const hex = text.slice(at + 1, at + 1 + digits);
        const code = parseInt(hex, 16);
        if (!new RegExp(`^[\\da-fA-F]{${digits}}$`).test(hex) || code > 0x10ffff || (code >= 0xd800 && code < 0xe000)) fail('that escape is not a character');
        at += digits + 1;
        return String.fromCodePoint(code);
      }
      if (!Object.hasOwn(ESCAPES, c ?? '')) fail(`\\${c ?? ''} is not an escape`);
      at++;
      return ESCAPES[c];
    }

    function string() {
      const start = at;
      const quote = text[at];
      const long = text.startsWith(quote.repeat(3), at);
      const close = long ? quote.repeat(3) : quote;
      let value = '';
      at += close.length;
      if (long && text[at] === '\n') at++;
      while (!text.startsWith(close, at)) {
        const c = text[at];
        if (c === undefined || (c === '\n' && !long)) fail(`the text has no closing ${close}`, start);
        if ((c < ' ' && c !== '\t' && c !== '\n') || c === '\x7f') fail('control characters must be escaped');
        if (c === '\\' && quote === '"') {
          const ending = long && /^\\[ \t]*\n\s*/.exec(text.slice(at));
          if (ending) at += ending[0].length;
          else value += escape();
        } else {
          value += c;
          at++;
        }
      }
      // Up to two quotes may touch the closing ones.
      while (long && text[at + 3] === quote && at + 3 < text.length) {
        value += quote;
        at++;
      }
      at += close.length;
      return { type: 'string', long, value, start, end: at };
    }

    function key() {
      const start = at;
      if (text[at] === '"' || text[at] === "'") {
        const { long, value } = string();
        if (long) fail('a name must be on one line', start);
        return value;
      }
      const [name] = /^[\w-]*/.exec(text.slice(at));
      if (!name) fail('expected a name');
      at += name.length;
      return name;
    }

    function path() {
      const names = [key()];
      for (blank(); text[at] === '.'; blank()) {
        at++;
        blank();
        names.push(key());
      }
      return names;
    }

    /** `name = value`, into `into`. */
    function pair(into) {
      const start = at;
      const names = path();
      if (text[at] !== '=') fail('expected = after the name');
      at++;
      blank();
      const last = names.pop();
      for (const name of names) {
        if (!into.entries.has(name)) into.entries.set(name, table(start, start));
        into = into.entries.get(name);
        if (into.type !== 'table') fail(`${name} already has a value`, start);
      }
      if (into.entries.has(last)) fail(`${last} is set twice`, start);
      into.entries.set(last, value());
    }

    function array() {
      const start = at++;
      const items = [];
      for (;;) {
        blankLines();
        if (text[at] === ']') break;
        if (at >= text.length) fail('the list has no closing ]', start);
        if (items.length && !items.at(-1).comma) fail('expected , between the entries');
        items.push(value());
        blankLines();
        if (text[at] === ',') {
          items.at(-1).comma = at;
          at++;
        }
      }
      at++;
      return { type: 'array', items, start, end: at };
    }

    function inlineTable() {
      const result = table(at++, 0);
      let comma = true;
      for (;;) {
        blankLines();
        if (text[at] === '}') break;
        if (at >= text.length) fail('the entry has no closing }', result.start);
        if (!comma) fail('expected , between the fields');
        pair(result);
        blankLines();
        comma = text[at] === ',';
        if (comma) at++;
      }
      result.end = ++at;
      return result;
    }

    function value() {
      const c = text[at];
      if (c === '"' || c === "'") return string();
      if (c === '[') return array();
      if (c === '{') return inlineTable();
      const start = at;
      const [word] = /^(?:\d{4}-\d\d-\d\d \d\d:[\d:.+Zz-]+|[^\s,\]}#=]*)/.exec(text.slice(at));
      at += word.length;
      if (word === 'true' || word === 'false') return { type: 'boolean', value: word === 'true', start, end: at };
      if (INTEGER.test(word) || FLOAT.test(word)) return { type: 'number', value: Number(word.replaceAll('_', '')), start, end: at };
      if (DATE.test(word)) return { type: 'date', value: word, start, end: at };
      return fail(word ? `text needs quotes, such as "${word}"` : 'expected a value', start);
    }

    const root = table(0, text.length);
    const headers = new Set();
    let into = root;
    for (blankLines(); at < text.length; blankLines()) {
      if (text[at] === '[') {
        const start = at;
        const list = text[at + 1] === '[';
        at += list ? 2 : 1;
        blank();
        const names = path();
        const close = list ? ']]' : ']';
        if (!text.startsWith(close, at)) fail(`expected ${close}`);
        at += close.length;
        const id = JSON.stringify(names);
        const last = names.pop();
        into = root;
        for (const name of names) {
          if (!into.entries.has(name)) into.entries.set(name, table(start, start));
          into = into.entries.get(name);
          if (into.type === 'array') into = into.items.at(-1);
          if (into?.type !== 'table') fail(`${name} already has a value`, start);
        }
        const existing = into.entries.get(last);
        const section = table(start, at);
        if (list) {
          if (existing && !existing.sections) fail(`${last} already has a value`, start);
          if (existing) existing.items.push(section);
          else into.entries.set(last, { type: 'array', sections: true, items: [section], start, end: at });
        } else {
          if (existing && (existing.type !== 'table' || headers.has(id) || text[existing.start] !== '[')) fail(`${last} is set twice`, start);
          headers.add(id);
          if (!existing) into.entries.set(last, section);
        }
        into = list ? section : (existing ?? section);
      } else {
        pair(into);
      }
      blank();
      comment();
      if (at < text.length && text[at] !== '\n') fail('expected a new line');
    }
    return root;
  }

  /** `value` as text on one line, escaped as Butter does. */
  function quote(value) {
    const escaped = value.replace(/["\\\x00-\x1f\x7f-\x9f]/g, c => ({ '"': '\\"', '\\': '\\\\', '\n': '\\n', '\t': '\\t', '\r': '\\r' })[c] ?? `\\u${c.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`);
    return `"${escaped}"`;
  }

  /** `value` as text on lines of its own, as Butter writes bodies. */
  function quoteLines(value) {
    if (!/'''|[\x00-\x08\x0b-\x1f\x7f-\x9f]/.test(value)) return `'''\n${value}\n'''`;
    const escaped = value.split('\n').map(line => quote(line).slice(1, -1)).join('\n');
    return `"""\n${escaped}\n"""`;
  }

  return { parse, quote, quoteLines, TomlError };
})();

if (typeof module !== 'undefined') module.exports = Toml;
