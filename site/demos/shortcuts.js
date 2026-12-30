// Finds a shortcut in the tables of a page, by pressing it or by typing what
// it does. Keys are in the first column of each table.

const Shortcuts = (() => {
  const NAMES = { ' ': 'Space', PageUp: 'Page Up', PageDown: 'Page Down', Escape: 'Esc' };

  /** The shortcut being pressed, as the docs write it, or '' for only Ctrl. */
  function name({ key, code, ctrlKey, metaKey, altKey, shiftKey }) {
    if (['Control', 'Shift', 'Alt', 'AltGraph', 'Meta'].includes(key)) return '';
    // Letters by what they type, the rest by place, where Shift or Alt change it.
    const place = /^(?:Key|Digit|Numpad)(\w)$/.exec(code ?? '')?.[1];
    const last = /^[a-z]$/i.test(key) ? key.toUpperCase() : (place ?? NAMES[key] ?? key.replace(/^Arrow/, ''));
    return [(ctrlKey || metaKey) && 'Ctrl', altKey && 'Alt', shiftKey && 'Shift', last].filter(Boolean).join('+');
  }

  /** The same for `Ctrl+Shift+P`, `shift+ctrl+p` and `Shift + Ctrl + P`. */
  const normal = keys => keys.toLowerCase().split('+').map(key => key.trim()).sort().join('+');

  return { name, normal };
})();

if (typeof module !== 'undefined') module.exports = Shortcuts;
else {
  window.Demos ??= {};

  Demos.shortcuts = (() => {
    let demos = 0;

    return (host, elements) => {
      const id = `shortcuts-${++demos}`;
      // Each table, with the heading over it.
      const tables = elements.map(element => element.closest('table') ?? element.querySelector('table')).filter(Boolean);
      const groups = tables.map(table => {
        const block = table.closest('.table-wrapper') ?? table;
        const heading = block.previousElementSibling;
        return { block, heading: elements.includes(heading) && heading.matches('h2, h3, h4') ? heading : null, rows: [...table.tBodies[0].rows] };
      });
      const rows = groups.flatMap(group => group.rows);
      const keysOf = row => [...row.cells[0].querySelectorAll('code, .keys')].map(key => Shortcuts.normal(key.textContent));

      host.classList.add('shortcuts-demo');
      host.innerHTML = `
        <label for="${id}">Press a shortcut, or type what you want to do</label>
        <div><input type="text" id="${id}" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="Ctrl+E or environment"><button type="button" class="quiet" hidden>Show all</button></div>
        <p role="status"></p>`;
      const input = host.querySelector('input');
      const all = host.querySelector('button');
      const status = host.querySelector('p');

      function show(matches, pressed) {
        for (const row of rows) {
          row.hidden = !matches(row);
          row.classList.toggle('found', Boolean(pressed) && !row.hidden);
        }
        for (const { block, heading, rows } of groups) {
          block.hidden = rows.every(row => row.hidden);
          if (heading) heading.hidden = block.hidden;
        }
        const count = rows.filter(row => !row.hidden).length;
        const words = input.value.trim();
        all.hidden = !words;
        if (!words) status.textContent = '';
        else if (!count) status.textContent = pressed ? `Butter doesn't use ${pressed}` : `No shortcut matches “${words}”`;
        else if (pressed && count > 1) status.textContent = `${pressed} does ${count} things, depending on where you are`;
        else status.textContent = `${count} ${count === 1 ? 'shortcut' : 'shortcuts'}`;
      }

      function type() {
        const words = input.value.trim().toLowerCase().split(/\s+/);
        const keys = Shortcuts.normal(input.value);
        show(row => keysOf(row).includes(keys) || words.every(word => row.textContent.toLowerCase().includes(word)));
      }

      function clear() {
        input.value = '';
        type();
        input.focus();
      }

      input.addEventListener('input', type);
      input.addEventListener('keydown', event => {
        if (event.key === 'Escape') return clear();
        if (!(event.ctrlKey || event.metaKey || event.altKey || /^F\d+$/.test(event.key))) return;
        const name = Shortcuts.name(event);
        // Copying, pasting and undoing work here as anywhere.
        if (!name || /^Ctrl\+(?:Shift\+)?[ACVXYZ]$/.test(name)) return;
        const keys = Shortcuts.normal(name);
        const matches = row => keysOf(row).includes(keys);
        if (rows.some(matches)) {
          event.preventDefault();
          event.stopPropagation();
        }
        input.value = name;
        input.select();
        show(matches, name);
      });
      all.addEventListener('click', clear);
    };
  })();
  Demos.shortcuts.keeps = true;
}
