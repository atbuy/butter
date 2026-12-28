// What pages and demos share: code blocks, editors and tabs.

const Parts = (() => {
  const CROSS = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18"/></svg>';
  const escape = text => Code.highlight(String(text));

  /** Spreads butter over a code block, line by line, then lets it melt. */
  function spread(pre) {
    pre.querySelector('.spread')?.remove();
    const lines = pre.textContent.replace(/\n$/, '').split('\n').length;
    const butter = document.createElement('div');
    butter.className = 'spread';
    butter.setAttribute('aria-hidden', 'true');
    butter.style.width = `${pre.scrollWidth}px`;
    for (let i = 0; i < lines; i++) {
      const line = document.createElement('i');
      line.style.animationDelay = `${Math.min(i * 28, 420) + ((i * 37) % 50)}ms`;
      butter.append(line);
    }
    pre.prepend(butter);
    setTimeout(() => butter.remove(), 2400);
  }

  /** Puts a `$`, which is never copied, before each command. */
  function prompts(code, text) {
    if (/^#!|\[OPTIONS\]/m.test(text)) return; // A script, or how a command is written.
    const starts = Code.commands(text);
    const lines = code.innerHTML.split('\n');
    code.innerHTML = lines.map((line, i) => (line ? `<span class="${starts[i] ? 'prompt' : 'after-prompt'}"></span>${line}` : line)).join('\n');
  }

  /** Colours a `<pre><code class="language-…">` and gives it a copy button. */
  function dress(pre) {
    const code = pre.querySelector('code');
    const text = code.textContent;
    const language = /language-(\w+)/.exec(code.className)?.[1];
    code.innerHTML = Code.highlight(text, language);
    if (language === 'sh') prompts(code, text);
    Tips.code(code, language);

    const box = document.createElement('div');
    const copy = document.createElement('button');
    box.className = 'copy-box';
    copy.className = 'copy';
    copy.type = 'button';
    const face = (icon, label) => {
      copy.innerHTML = Icons(icon);
      copy.setAttribute('aria-label', label);
      copy.dataset.tip = label;
    };
    face('copy', 'Copy');
    copy.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(text.trimEnd());
        face('check', 'Copied');
        Tips.refresh(copy);
        spread(pre);
      } catch {
        face('copy', "Couldn't copy");
        Tips.refresh(copy);
      }
      setTimeout(() => face('copy', 'Copy'), 1500);
    });
    pre.replaceWith(box);
    box.append(pre, copy);
  }

  /** Fills `host` with a code block. */
  function show(host, text, language) {
    host.innerHTML = `<pre><code class="language-${language}">${escape(text)}</code></pre>`;
    dress(host.firstChild);
  }

  /** An editor: a text area with its text drawn, coloured, behind it. */
  function editor(attributes, small) {
    return `<div class="editor${small ? ' small' : ''}"><pre aria-hidden="true"></pre><textarea spellcheck="false" autocapitalize="off" ${attributes}></textarea></div>`;
  }

  /** Draws an editor's text. `mark` gives more classes for a line. */
  function draw(area, language, mark = () => '') {
    const lines = Code.highlight(area.value, language).split('\n');
    area.previousElementSibling.innerHTML = lines.map((line, i) => `<span class="line ${mark(i)}">${line}</span>`).join('');
  }

  /**
   * Makes the tabs in `list` choose between `panels`, or call `pick` where
   * they share one. Returns a function that chooses a tab.
   */
  function tabs(list, panels, pick = () => {}) {
    const all = [...list.querySelectorAll('[role=tab]')];
    const choose = (index, focus) => {
      all.forEach((tab, i) => {
        tab.setAttribute('aria-selected', i === index);
        tab.tabIndex = i === index ? 0 : -1;
        if (panels[i]) panels[i].hidden = i !== index;
      });
      if (focus) all[index].focus();
      pick(index);
    };
    list.addEventListener('click', ({ target }) => {
      const tab = target.closest('[role=tab]');
      if (tab) choose(all.indexOf(tab));
    });
    list.addEventListener('keydown', event => {
      const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
      if (!step) return;
      event.preventDefault();
      choose((all.indexOf(event.target.closest('[role=tab]')) + step + all.length) % all.length, true);
    });
    choose(0);
    return choose;
  }

  return { CROSS, escape, dress, show, editor, draw, tabs };
})();
