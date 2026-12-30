// Draws the keys that the docs name, such as `Ctrl+Shift+G`, as the caps of a
// keyboard. The Markdown has them as code, so they read well on GitHub too.

const Keys = (() => {
  const NAMED = 'Up|Down|Left|Right|Home|End|Page Up|Page Down|Enter|Space|Tab|Esc|Delete|Backspace|F\\d{1,2}';
  const ALONE = new RegExp(`^(?:${NAMED}|[A-Z])$`);
  const HELD = new RegExp(`^((?:(?:Ctrl|Alt|Shift)\\+)+)(${NAMED}|\\S)$`);

  /** The keys in `text`, in order, or null if it is something else. */
  function split(text) {
    if (ALONE.test(text)) return [text];
    const [, held, last] = HELD.exec(text) ?? [];
    return last ? [...held.slice(0, -1).split('+'), last] : null;
  }

  /** Turns the keys written as code in `from` into caps. */
  function draw(from) {
    for (const code of from.querySelectorAll(':not(pre) > code')) {
      const keys = split(code.textContent);
      if (!keys) continue;
      const caps = document.createElement('kbd');
      caps.className = 'keys';
      keys.forEach((key, i) => {
        // Not seen, but there for copying, finding and screen readers.
        if (i) caps.append(Object.assign(document.createElement('span'), { textContent: '+' }));
        caps.append(Object.assign(document.createElement('kbd'), { textContent: key }));
      });
      code.replaceWith(caps);
      hold(caps);
    }
  }

  /** Keeps what touches the caps, such as parentheses, on the same line. */
  function hold(caps) {
    const { previousSibling: before, nextSibling: after } = caps;
    const start = before?.nodeType === Node.TEXT_NODE ? /\S*$/.exec(before.data)[0] : '';
    const end = after?.nodeType === Node.TEXT_NODE ? /^\S*/.exec(after.data)[0] : '';
    if (!start && !end) return;
    const line = document.createElement('span');
    line.className = 'unbroken';
    caps.replaceWith(line);
    line.append(start, caps, end);
    if (start) before.data = before.data.slice(0, -start.length);
    if (end) after.data = after.data.slice(end.length);
  }

  return { split, draw };
})();

if (typeof module !== 'undefined') module.exports = Keys;
