// A request to edit as a form or as its file, and to send to the sample shop.
//
// The file is the only copy: the form writes its changes into it, and is
// filled in from it.

window.Demos ??= {};

Demos.request = (() => {
  const METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'];
  const FILE = 'orders/create-order.butter';
  const NEW = {
    headers: { name: 'Accept-Language', value: 'en' },
    assertions: { check: 'res.body.status', expect: 'eq open' },
  };
  const LABELS = { name: 'name', value: 'value', check: 'what to check', expect: 'expected' };
  const CROSS = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18"/></svg>';
  const escape = text => Code.highlight(String(text));
  let demos = 0;

  /** Which lines of `after` are new since `before`, and how many are gone. */
  function changes(before, after) {
    const shared = Array.from({ length: before.length + 1 }, () => new Uint16Array(after.length + 1));
    for (let i = before.length - 1; i >= 0; i--) {
      for (let j = after.length - 1; j >= 0; j--) {
        shared[i][j] = before[i] === after[j] ? shared[i + 1][j + 1] + 1 : Math.max(shared[i + 1][j], shared[i][j + 1]);
      }
    }
    const added = new Set();
    for (let i = 0, j = 0; j < after.length; ) {
      if (i < before.length && before[i] === after[j]) {
        i++;
        j++;
      } else if (i < before.length && shared[i + 1][j] >= shared[i][j + 1]) {
        i++;
      } else {
        added.add(j++);
      }
    }
    return { added, removed: before.length - shared[0][0] };
  }

  const template = id => `
    <div class="request-form" role="group" aria-label="The request as a form">
      <div class="demo-bar"><span>Edit the request</span><button type="button" class="send" aria-keyshortcuts="Control+Enter">Send</button></div>
      <div class="request-fields">
        <div>
          <fieldset class="methods"><legend class="unseen">Method</legend>${METHODS.map(method => `<label class="${method.toLowerCase()}"><input type="radio" name="${id}-method" value="${method}">${method}</label>`).join('')}</fieldset>
          <input type="text" class="url" aria-label="URL" spellcheck="false" autocapitalize="off" autocomplete="off">
        </div>
        <div><p class="label">Headers</p><div data-list="headers"></div><button type="button" class="quiet" data-add="headers">Add a header</button></div>
        <div><p class="label">Checks on the response</p><div data-list="assertions"></div><button type="button" class="quiet" data-add="assertions">Add a check</button></div>
        <div><p class="label" id="${id}-body">JSON body</p><div class="editor small"><pre aria-hidden="true"></pre><textarea class="body" spellcheck="false" autocapitalize="off" aria-labelledby="${id}-body"></textarea></div></div>
      </div>
    </div>
    <div class="request-result">
      <div class="demo-bar tabs">
        <div role="tablist" aria-label="See the request as">${['File', 'Response', 'CI'].map((name, i) => `<button type="button" role="tab" id="${id}-tab-${i}" aria-controls="${id}-panel-${i}">${name}${i ? '<i></i>' : ''}</button>`).join('')}</div>
        <code>${FILE}</code>
      </div>
      <div role="tabpanel" id="${id}-panel-0" aria-labelledby="${id}-tab-0">
        <div class="editor"><pre aria-hidden="true"></pre><textarea class="file" spellcheck="false" autocapitalize="off" aria-label="The request file"></textarea></div>
        <div class="status"><span role="status"></span><button type="button" class="quiet undo" hidden>Undo changes</button></div>
      </div>
      <div role="tabpanel" id="${id}-panel-1" aria-labelledby="${id}-tab-1" tabindex="0" hidden></div>
      <div role="tabpanel" id="${id}-panel-2" aria-labelledby="${id}-tab-2" tabindex="0" hidden></div>
    </div>`;

  return (host, original) => {
    const id = `request-${++demos}`;
    host.classList.add('demo');
    host.innerHTML = `<div class="request">${template(id)}</div>`;
    const $ = selector => host.querySelector(selector);
    const $$ = selector => [...host.querySelectorAll(selector)];

    const file = $('.file');
    const url = $('.url');
    const body = $('.body');
    const fields = $('.request-fields');
    const tabs = $$('[role=tab]');
    const panels = $$('[role=tabpanel]');
    const originalLines = original.split('\n');
    let request; // As the file last said, when it could be read.
    let problem = null;
    let marked = new Set(); // Lines already buttered.
    let response = null;
    let sent = '';

    const sendable = () => JSON.stringify([request.method, request.url, request.body]);

    /** Draws an editor's text, coloured, behind its text area. */
    function draw(area, language, buttered = new Set(), fresh = () => false) {
      const lines = Code.highlight(area.value, language).split('\n');
      area.previousElementSibling.innerHTML = lines.map((line, i) => `<span class="line${buttered.has(i) ? ' buttered' : ''}${buttered.has(i) && fresh(i) ? ' fresh' : ''}">${line}</span>`).join('');
    }

    function drawFile() {
      const { added, removed } = changes(originalLines, file.value.split('\n'));
      const before = marked;
      draw(file, 'toml', added, i => !before.has(i));
      marked = added;
      const count = Math.max(added.size, removed);
      const status = $('.status');
      status.classList.toggle('problem', Boolean(problem));
      status.firstElementChild.textContent = problem ?? (count ? `${count} ${count === 1 ? 'line' : 'lines'} changed, as Git will show it` : 'Change something on either side');
      $('.undo').hidden = !count;
    }

    function drawForm() {
      for (const input of $$('.methods input')) input.checked = input.value === request.method;
      url.value = request.url;
      body.value = request.body;
      draw(body, 'json');
      for (const list of ['headers', 'assertions']) {
        $(`[data-list=${list}]`).innerHTML = request[list]
          .map((entry, i) => {
            const inputs = Object.keys(NEW[list]).map(key => `<input type="text" data-key="${key}" value="${escape(entry[key])}" spellcheck="false" autocapitalize="off" autocomplete="off" aria-label="${list === 'headers' ? 'Header' : 'Check'} ${i + 1}, ${LABELS[key]}">`);
            return `<div class="entry${entry.enabled ? '' : ' off'}" data-index="${i}">${inputs.join('')}<button type="button" class="remove" aria-label="Remove ${list === 'headers' ? 'header' : 'check'} ${i + 1}">${CROSS}</button></div>`;
          })
          .join('');
      }
    }

    function drawResults() {
      const [, responsePanel, ciPanel] = panels;
      const dots = $$('[role=tab] i');
      if (!response) {
        responsePanel.innerHTML = ciPanel.innerHTML = '<div class="nothing"><p>Send the request to see this.</p><button type="button" class="send">Send</button></div>';
        for (const dot of dots) dot.className = '';
        return;
      }
      const results = response.error ? [] : request.assertions.filter(entry => entry.enabled).map(entry => ({ ...entry, ...Assertions.check(entry.check, entry.expect, response) }));
      const { lines, code } = Shop.report(request, FILE, response, results);
      for (const dot of dots) {
        dot.className = code ? 'fail' : 'pass';
        dot.innerHTML = `<span class="unseen">${code ? ' failed' : ' passed'}</span>`;
      }

      if (response.error) {
        responsePanel.innerHTML = `<div class="summary"><b class="fail">Not sent</b></div><p class="message">${escape(response.error[0].toUpperCase() + response.error.slice(1))}.</p>`;
      } else {
        const again = sent === sendable() ? '' : '<button type="button" class="quiet again">Changed. Send again</button>';
        const checks = results.map(({ check, expect, passed, message }) => `<li><b class="${passed ? 'pass' : 'fail'}">${passed ? 'Passed' : 'Failed'}</b><span><code>${escape(`${check} ${expect}`)}</code>${passed ? '' : `<br>${escape(message)}`}</span></li>`);
        responsePanel.innerHTML = `
          <div class="summary"><b class="${response.status < 400 ? 'pass' : 'fail'}">${response.status} ${response.reason}</b><span>${response.time} ms</span><span>${response.size} B</span>${again}</div>
          ${checks.length ? `<ul class="checks">${checks.join('')}</ul>` : ''}
          ${response.body ? `<pre><code>${Code.highlight(response.body, 'json')}</code></pre>` : '<p class="message">The response has no body.</p>'}`;
      }

      const printed = lines.map(pieces => pieces.map(([text, kind]) => (kind ? `<span class="${kind}">${escape(text)}</span>` : escape(text))).join(''));
      ciPanel.innerHTML = `<pre><code><span class="dim">$</span> butter test . --env ci\n${printed.join('\n')}</code></pre><p class="exit"><b class="${code ? 'fail' : 'pass'}">Exit code ${code}</b> The job ${code ? 'fails' : 'passes'}.</p>`;
    }

    /** Takes in the file's text after any change. */
    function update({ form = false } = {}) {
      const { request: read, error, line } = RequestFile.read(file.value);
      problem = error ? `${line ? `Line ${line}: ` : ''}${error}` : null;
      // The form can't write into a file that can't be read.
      fields.inert = Boolean(problem);
      for (const button of $$('.send')) button.disabled = Boolean(problem);
      if (read) {
        request = read;
        if (form) drawForm();
        drawResults();
      }
      drawFile();
    }

    function edit(text, options) {
      file.value = text;
      update(options);
    }

    function choose(index, focus) {
      tabs.forEach((tab, i) => {
        tab.setAttribute('aria-selected', i === index);
        tab.tabIndex = i === index ? 0 : -1;
        panels[i].hidden = i !== index;
      });
      if (focus) tabs[index].focus();
    }

    function send() {
      const button = $('.request-form .send');
      if (problem || button.disabled) return;
      button.disabled = true;
      button.textContent = 'Sending';
      setTimeout(() => {
        button.textContent = 'Send';
        button.disabled = Boolean(problem);
        response = Shop.send(request);
        sent = sendable();
        drawResults();
        if (tabs[0].ariaSelected === 'true') choose(1);
        const result = $('.request-result');
        if (result.getBoundingClientRect().top > innerHeight - 160) {
          const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
          result.scrollIntoView({ behavior: still ? 'auto' : 'smooth', block: 'start' });
        }
      }, 380);
    }

    host.addEventListener('input', ({ target }) => {
      const entry = target.closest('.entry');
      if (target === file) update({ form: true });
      else if (target === url) edit(RequestFile.setField(file.value, 'url', url.value));
      else if (target.type === 'radio') edit(RequestFile.setField(file.value, 'method', target.value));
      else if (entry) edit(RequestFile.setEntry(file.value, entry.parentElement.dataset.list, Number(entry.dataset.index), target.dataset.key, target.value));
      else if (target === body) {
        edit(RequestFile.setBody(file.value, body.value));
        draw(body, 'json');
      }
    });

    host.addEventListener('click', ({ target }) => {
      const list = target.closest('[data-add]')?.dataset.add;
      const remove = target.closest('.remove');
      if (list) {
        edit(RequestFile.addEntry(file.value, list, NEW[list]), { form: true });
        $(`[data-list=${list}] .entry:last-child input:last-of-type`).select();
      } else if (remove) {
        const entry = remove.closest('.entry');
        const from = entry.parentElement.dataset.list;
        edit(RequestFile.removeEntry(file.value, from, Number(entry.dataset.index)), { form: true });
        $(`[data-add=${from}]`).focus();
      } else if (target.closest('.undo')) {
        edit(original, { form: true });
        file.focus({ preventScroll: true });
      } else if (target.closest('.send, .again')) {
        send();
      } else if (target.closest('[role=tab]')) {
        choose(tabs.indexOf(target.closest('[role=tab]')));
      }
    });

    host.addEventListener('keydown', event => {
      const tab = tabs.indexOf(event.target);
      const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
      if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        send();
      } else if (tab >= 0 && step) {
        event.preventDefault();
        choose((tab + step + tabs.length) % tabs.length, true);
      }
    });

    choose(0);
    edit(original, { form: true });
  };
})();
