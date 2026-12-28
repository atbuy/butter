// Which value a variable gets, by the rules of crates/butter-core/src/vars.rs.
//
// Made from a code block with the text to fill in, and a table whose columns
// are the variable, the collection, one for each environment, and the folder.
// A value in italics is a secret.

const Variables = (() => {
  const NAME = /^[\p{Alphabetic}\p{N}_.$-]+$/u;
  const DEEPEST = 32;

  /** The value of `name` and the number of its layer; the last layer wins. */
  function find(name, layers) {
    const layer = layers.findLastIndex(values => Object.hasOwn(values, name));
    return layer < 0 ? null : { value: layers[layer][name], layer };
  }

  /** `text` with its `{{name}}` placeholders filled in, where they can be. */
  function resolve(text, layers, within = []) {
    return text.replace(/\{\{(?!\{)([\s\S]*?)\}\}/g, (placeholder, inner) => {
      const name = inner.trim();
      const found = NAME.test(name) && !within.includes(name) && within.length < DEEPEST && find(name, layers);
      return found ? resolve(found.value, layers, [...within, name]) : placeholder;
    });
  }

  return { find, resolve };
})();

if (typeof module !== 'undefined') module.exports = Variables;
else {
  window.Demos ??= {};

  Demos.variables = (() => {
    const MASK = '••••••••';
    let demos = 0;

    return (host, elements) => {
      const id = `variables-${++demos}`;
      const text = elements.find(element => element.matches('pre')).textContent.trimEnd();
      const table = elements.map(element => element.closest('table') ?? element.querySelector('table')).find(Boolean);
      const columns = [...table.tHead.rows[0].cells].slice(1).map(cell => cell.textContent.trim());
      const environments = columns.slice(1, -1);
      const names = [];
      const secrets = new Set();
      const values = columns.map(() => ({}));
      for (const row of table.tBodies[0].rows) {
        const [first, ...cells] = row.cells;
        const name = first.textContent.trim();
        names.push(name);
        cells.forEach((cell, i) => {
          if (cell.querySelector('em')) secrets.add(name);
          if (cell.textContent.trim()) values[i][name] = cell.querySelector('em') ? MASK : cell.textContent.trim();
        });
      }

      host.classList.add('demo');
      host.innerHTML = `
        <div class="demo-bar"><fieldset class="methods environments"><legend class="unseen">Environment</legend>${environments.map((name, i) => `<label><input type="radio" name="${id}" value="${i}"${i ? '' : ' checked'}>${Parts.escape(name)}</label>`).join('')}</fieldset></div>
        <div class="variables-demo">
          <div><p class="label">What you write</p><pre><code>${Code.highlight(text, 'http')}</code></pre></div>
          <div><p class="label">What Butter sends</p><pre class="lines" aria-live="polite"></pre></div>
          <div class="table-wrapper"><table><thead><tr><th scope="col">Variable</th><th scope="col">Collection</th><th scope="col">Environment</th><th scope="col">Folder</th></tr></thead><tbody></tbody></table></div>
        </div>`;
      const body = host.querySelector('tbody');
      const sent = host.querySelector('.lines');
      let environment = 0;
      let before = [];

      const layers = () => [values[0], values[1 + environment], values.at(-1)];

      function drawTable() {
        const places = ['collection', `${environments[environment]} environment`, 'folder'];
        body.innerHTML = names
          .map(name => {
            const cells = layers().map((layer, i) =>
              i === 1 && secrets.has(name)
                ? '<td><span class="secret">Secret</span></td>'
                : `<td><input type="text" data-layer="${i}" data-name="${name}" value="${Parts.escape(layer[name] ?? '')}" spellcheck="false" autocapitalize="off" autocomplete="off" aria-label="${name} in the ${Parts.escape(places[i])}"></td>`,
            );
            return `<tr><th scope="row"><code>${name}</code></th>${cells.join('')}</tr>`;
          })
          .join('');
      }

      function update() {
        const lines = Variables.resolve(text, layers()).split('\n');
        const coloured = Code.highlight(lines.join('\n'), 'http').split('\n');
        sent.innerHTML = coloured.map((line, i) => `<span class="line${before.length && before[i] !== lines[i] ? ' buttered fresh' : ''}">${line}</span>`).join('');
        before = lines;
        [...body.rows].forEach((row, i) => {
          const winner = Variables.find(names[i], layers())?.layer;
          [...row.cells].slice(1).forEach((cell, layer) => cell.classList.toggle('wins', layer === winner));
        });
      }

      host.addEventListener('input', ({ target }) => {
        if (target.type === 'radio') {
          environment = Number(target.value);
          drawTable();
        } else {
          const layer = layers()[target.dataset.layer];
          if (target.value) layer[target.dataset.name] = target.value;
          else delete layer[target.dataset.name];
        }
        update();
      });
      drawTable();
      update();
    };
  })();
}
