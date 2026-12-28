// What every page of the docs does: colours code, copies it, follows the
// reader's place in the page, and switches between light and dark. Pages are
// complete without it.

(() => {
  const root = document.documentElement;
  const all = (selector, from = document) => [...from.querySelectorAll(selector)];
  const content = document.querySelector('main');

  // Light and dark: the system's, until the reader picks one.
  document.querySelector('.theme').addEventListener('click', () => {
    const now = root.dataset.theme ?? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
    root.dataset.theme = now === 'dark' ? 'light' : 'dark';
    try {
      localStorage.setItem('butter-theme', root.dataset.theme);
    } catch {
      // Kept for this page only.
    }
  });

  // The page list on narrow screens.
  const menu = document.querySelector('.menu');
  const pages = document.querySelector('.pages');
  const showPages = open => {
    pages.classList.toggle('open', open);
    menu.setAttribute('aria-expanded', open);
  };
  menu.addEventListener('click', () => showPages(!pages.classList.contains('open')));
  addEventListener('keydown', event => {
    if (event.key === 'Escape' && pages.classList.contains('open')) {
      showPages(false);
      menu.focus();
    }
  });
  const current = all('a', pages).find(link => link.pathname === location.pathname);
  current?.setAttribute('aria-current', 'page');

  // A comment such as `<!-- demo: request -->` turns the code block after it
  // into something to try. Without scripts, or on GitHub, it stays a block.
  const comments = document.createTreeWalker(content, NodeFilter.SHOW_COMMENT);
  const marks = [];
  while (comments.nextNode()) marks.push(comments.currentNode);
  for (const mark of marks) {
    const demo = Demos[/^ demo: (\w+) $/.exec(mark.data)?.[1]];
    const block = mark.nextElementSibling;
    if (!demo || !block) continue;
    const host = document.createElement('div');
    demo(host, block.textContent);
    block.replaceWith(host);
  }
  const edge = document.querySelector('.drips');
  if (edge) Demos.drips(edge);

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

  for (const code of all('pre > code[class*=language-]', content)) {
    const language = /language-(\w+)/.exec(code.className)?.[1];
    const text = code.textContent;
    code.innerHTML = Code.highlight(text, language);

    const pre = code.parentElement;
    const box = document.createElement('div');
    const copy = document.createElement('button');
    box.className = 'copy-box';
    copy.className = 'copy';
    copy.type = 'button';
    copy.textContent = 'Copy';
    copy.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(text.trimEnd());
        copy.textContent = 'Copied';
        spread(pre);
      } catch {
        copy.textContent = "Couldn't copy";
      }
      setTimeout(() => (copy.textContent = 'Copy'), 1500);
    });
    pre.replaceWith(box);
    box.append(pre, copy);
  }

  // On this page, with the section being read marked.
  const here = document.querySelector('.here');
  const sections = all('article h2[id]');
  if (here && sections.length > 1) {
    const title = document.createElement('p');
    title.textContent = 'On this page';
    here.append(title);
    const links = sections.map(section => {
      const link = document.createElement('a');
      link.href = `#${section.id}`;
      link.textContent = section.textContent;
      here.append(link);
      return link;
    });
    const mark = () => {
      const line = parseFloat(getComputedStyle(root).scrollPaddingTop) + 24;
      const current = sections.findLastIndex(section => section.getBoundingClientRect().top < line);
      links.forEach((link, i) => link.classList.toggle('on', i === Math.max(current, 0)));
    };
    addEventListener('scroll', mark, { passive: true });
    mark();
  }

  // The section a link leads to.
  function land() {
    const target = document.getElementById(decodeURIComponent(location.hash.slice(1)));
    if (!target?.matches('article :is(h2, h3, h4)')) return;
    target.classList.remove('landed');
    void target.offsetWidth; // Starts the animation over.
    target.classList.add('landed');
  }
  addEventListener('hashchange', land);
  // Again when the link points where the page already is.
  document.addEventListener('click', event => {
    if (event.target.closest('a')?.hash && event.target.closest('a').href === location.href) land();
  });
  land();
})();
