// A sample response and assertions on it, both to edit. It starts with the
// assertions in the code block before it, which stays on the page.

window.Demos ??= {};

Demos.checks = (() => {
  const BODY = `{
  "orders": [
    { "id": 1043, "total": 73.5 },
    { "id": 1042, "total": 24.5 },
    { "id": 1041, "total": 49 }
  ]
}`;
  let demos = 0;

  return (host, [block]) => {
    const id = `checks-${++demos}`;
    const { items } = Toml.parse(block.textContent).entries.get('assertions');
    const rows = items.map(({ entries }) => [entries.get('check').value, entries.get('expect').value]);

    block.after(host);
    host.classList.add('demo');
    host.innerHTML = `<div class="checks-demo">
      <div>
        <p class="label" id="${id}-body">Sample response</p>
        <div class="field"><label for="${id}-status">Status</label><input type="text" inputmode="numeric" id="${id}-status" value="200"></div>
        ${Parts.editor(`class="body" aria-labelledby="${id}-body"`, true)}
      </div>
      <div>
        <p class="label">Assertions</p>
        <div class="rows"></div>
        <div class="total"><button type="button" class="quiet add">Add an assertion</button><span role="status"></span></div>
      </div>
    </div>`;
    const $ = selector => host.querySelector(selector);
    const status = $(`#${id}-status`);
    const body = $('.body');
    body.value = BODY;

    function check() {
      const response = { status: Number(status.value) || 0, time: 38, headers: { 'Content-Type': 'application/json' }, body: body.value };
      const results = rows.map(([target, expect]) => Assertions.check(target, expect, response));
      host.querySelectorAll('.result').forEach((line, i) => {
        const { passed, message } = results[i];
        line.innerHTML = passed ? '<b class="pass">Passed</b>' : `<b class="fail">Failed</b><span>${Parts.escape(message)}</span>`;
      });
      $('.total span').textContent = `${results.filter(result => result.passed).length} of ${rows.length} passed`;
      Parts.draw(body, 'json');
    }

    function draw() {
      $('.rows').innerHTML = rows
        .map((row, i) => {
          const inputs = row.map((text, j) => `<input type="text" data-part="${j}" value="${Parts.escape(text)}" spellcheck="false" autocapitalize="off" autocomplete="off" aria-label="Assertion ${i + 1}, ${j ? 'expected' : 'what to check'}">`);
          return `<div class="row" data-index="${i}"><div class="entry">${inputs.join('')}<button type="button" class="remove" aria-label="Remove assertion ${i + 1}">${Parts.CROSS}</button></div><p class="result"></p></div>`;
        })
        .join('');
      check();
    }

    host.addEventListener('input', ({ target }) => {
      const row = target.closest('.row');
      if (row) rows[row.dataset.index][target.dataset.part] = target.value;
      check();
    });
    host.addEventListener('click', ({ target }) => {
      if (target.closest('.add')) {
        rows.push(['res.body.orders[0].total', 'gt 50']);
        draw();
        $('.row:last-child input').select();
      } else if (target.closest('.remove')) {
        rows.splice(target.closest('.row').dataset.index, 1);
        draw();
        $('.add').focus();
      }
    });
    draw();
  };
})();
Demos.checks.keeps = true;
