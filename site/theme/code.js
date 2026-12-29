// Syntax highlighting for the docs' code blocks and, later, their demos.
//
// Each language is a list of [kind, pattern] in order of preference; the
// kinds are the `code-…` classes in site.css. It colours what these docs
// show, not every corner of a language.

const Code = (() => {
  const STRING = String.raw`"(?:[^"\\\n]|\\.)*"|'[^'\n]*'`;
  const VARIABLE = String.raw`\{\{[^}]*\}\}`;
  const COMMENT = String.raw`(?:^|(?<=\s))#.*`;
  const CALL = String.raw`\b\w+(?=\()`;
  const NUMBER = String.raw`\b\d[\d.]*\b`;
  // Where a command starts: a line, or after | ( and &&.
  const START = String.raw`^[ \t]*|[|(][ ]*|&&[ ]*`;

  const LANGUAGES = {
    toml: [
      ['variable', VARIABLE],
      ['comment', COMMENT],
      ['string', `'''|${STRING}`],
      ['keyword', String.raw`^\[+[\w.]+\]+`],
      ['property', String.raw`[\w-]+(?=\s*=)`],
      ['number', String.raw`\b(?:true|false|\d[\d.]*)\b`],
      ['mark', String.raw`[=,\[\]{}]`],
    ],
    json: [
      ['variable', VARIABLE],
      ['property', String.raw`"[^"\n]*"(?=\s*:)`],
      ['string', String.raw`"[^"\n]*"`],
      ['number', String.raw`-?\b\d[\d.]*\b|\b(?:true|false|null)\b`],
      ['mark', String.raw`[{}\[\],:]`],
    ],
    js: [
      ['comment', String.raw`//.*`],
      ['string', STRING + '|`[^`]*`'],
      ['keyword', String.raw`\b(?:await|async|const|let|if|else|return|for|of|new|true|false|null)\b|=>`],
      ['number', NUMBER],
      ['function', CALL],
    ],
    python: [
      ['comment', COMMENT],
      ['string', STRING],
      ['function', String.raw`^@\w+|${CALL}`],
      ['keyword', String.raw`\b(?:def|assert|import|from|if|else|return|for|in|True|False|None|and|or|not)\b`],
      ['number', NUMBER],
    ],
    sh: [
      ['comment', COMMENT],
      ['string', String.raw`${STRING}|https?://[^\s|]+`],
      ['variable', String.raw`\$\{?\w+\}?|\b[A-Z_]+(?==)|<[A-Z][^>\n]*>(?:\.\.\.)?|\[[A-Z]+\]`],
      ['mark', String.raw`\$\(|&&|\|\||[|)>;]|\\$`],
      ['keyword', String.raw`(?<=^[ \t]*|; |&& )(?:for|do|done|if|then|else|fi|while|in|export|exec|set)(?=[ ;]|$)|(?<=^for \w+ )in\b`],
      ['keyword', String.raw`(?<=${START})sudo(?= )|(?<=\b(?:butter|git|docker|cargo|gh|make|apt-get) )(?:attestation verify|[a-z][\w-]*)`],
      // Not on a line that goes on from a backslash.
      ['function', String.raw`(?<!\\\n[ \t]*)(?<=${START}|\bsudo |\b[A-Z_]+=\S* )[\w.~/][\w./~-]*`],
      ['property', String.raw`(?<=\s)--?[a-zA-Z][\w-]*`],
    ],
    // What `butter` prints.
    output: [
      ['string', String.raw`^\+ .*|✓|\b\d+ passed|\b[12]\d\d [A-Z][\w ]*?(?=  )`],
      ['fail', String.raw`✗|^not imported|^Found \d.*|\b\d+ failed|\b[45]\d\d [A-Z][\w ]*?(?=  )`],
      ['get', String.raw`\bGET\b`],
      ['post', String.raw`\b(?:POST|PUT|PATCH|DELETE)\b|^ +!(?= )|(?<=  )(?:no request|no tests|not tested: [\d, ]+)$`],
      ['title', String.raw`^(?:  )?[A-Za-z]\S*(?: [A-Z]+)?(?= ·|$)|^\S+:\d+:\d+|(?<=^Would import ).*?(?= from )|^  \S+(?= environment$)`],
      ['comment', String.raw`·.*|^/\S+$|\S*•+|\{\{\w+\}\}\S*| environment$|^ {14}.*|\b[\d.]+ (?:µs|ms|s|B|KB)\b`],
    ],
    http: [
      ['variable', VARIABLE],
      ['keyword', String.raw`^[A-Z]+(?= )`],
      ['property', String.raw`^[\w-]+(?=:)`],
      ['mark', String.raw`(?<=^[\w-]+):`],
      ['string', String.raw`https?://[^\s{]+`],
    ],
    yaml: [
      ['variable', String.raw`\$\{\{[^}]*\}\}`],
      ['comment', COMMENT],
      ['string', STRING],
      ['property', String.raw`[\w.-]+(?=:(?:\s|$))|(?<=^[ \t]*|\s)--[\w-]+`],
      ['number', String.raw`(?<=: )(?:true|false|\d[\d.]*)$`],
      ['string', String.raw`(?<=[\w-]: )[^\s"'\[{|>$][^#\n]*`],
      ['mark', String.raw`[\[\],]|^\s*-(?= )|[|>]-?$`],
    ],
  };

  const compiled = {};

  function escape(text) {
    return text.replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
  }

  function span(kind, text) {
    return `<span class="code-${kind}">${text}</span>`;
  }

  /** `text` as HTML, coloured when its language is known. */
  function highlight(text, language) {
    const rules = LANGUAGES[language];
    if (!rules) return escape(text);
    compiled[language] ??= new RegExp(rules.map(([, pattern]) => `(${pattern})`).join('|'), 'gm');
    let html = '';
    let at = 0;
    for (const match of text.matchAll(compiled[language])) {
      const [kind] = rules[match.slice(1).findIndex(group => group !== undefined)];
      let token = escape(match[0]);
      // Variables stand out inside strings too, as in the app.
      if (kind === 'string') token = token.replace(/\{\{.*?\}\}/g, name => span('variable', name));
      // And the shell's own, where double quotes let it fill them in.
      if (kind === 'string' && language === 'sh' && match[0][0] === '"') token = token.replace(/\$(?:\w+|\{\w+\})/g, name => span('variable', name));
      html += escape(text.slice(at, match.index)) + span(kind, token);
      at = match.index + match[0].length;
    }
    return html + escape(text.slice(at));
  }

  /** Which lines of a shell block start a command, rather than go on with one. */
  function commands(text) {
    const lines = text.split('\n');
    return lines.map((line, i) => /^[^\s#]/.test(line) && !/^(?:do|done|then|else|fi)\b/.test(line) && !lines[i - 1]?.endsWith('\\'));
  }

  return { highlight, commands, languages: Object.keys(LANGUAGES) };
})();

if (typeof module !== 'undefined') module.exports = Code;
