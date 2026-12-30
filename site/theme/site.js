// What every page of the docs does: colours code, copies it, draws keys,
// follows the reader's place in the page, and switches between light and dark.
// Pages are complete without it.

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
  // The version menu closes like any other.
  const versions = document.querySelector('.versions');
  addEventListener('click', ({ target }) => versions?.contains(target) || versions?.removeAttribute('open'));
  versions?.addEventListener('focusout', ({ relatedTarget }) => {
    if (relatedTarget && !versions.contains(relatedTarget)) versions.open = false;
  });
  versions?.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || !versions.open) return;
    versions.open = false;
    versions.firstElementChild.focus();
  });

  const current = all('a', pages).find(link => link.pathname === location.pathname);
  current?.setAttribute('aria-current', 'page');

  if (content) Keys.draw(content);

  // A comment such as `<!-- demo: request -->` turns what follows it into
  // something to try: the next element, or all of them up to `<!-- end demo -->`.
  // Without scripts, or on GitHub, they stay as they are.
  const comments = document.createTreeWalker(content, NodeFilter.SHOW_COMMENT);
  const marks = [];
  while (comments.nextNode()) marks.push(comments.currentNode);
  marks.forEach((mark, i) => {
    const demo = Demos[/^ demo: (\w+) $/.exec(mark.data)?.[1]];
    if (!demo) return;
    const end = marks[i + 1]?.data === ' end demo ' ? marks[i + 1] : mark.nextElementSibling?.nextSibling;
    const elements = [];
    for (let node = mark.nextSibling; node && node !== end; node = node.nextSibling) {
      if (node.nodeType === Node.ELEMENT_NODE) elements.push(node);
    }
    const host = document.createElement('div');
    mark.after(host);
    demo(host, elements);
    // What the demo hasn't taken into itself.
    if (!demo.keeps) for (const element of elements) if (!host.contains(element)) element.remove();
  });

  // Icons: for each page, on links to other sites and on notes.
  for (const link of all('.pages a, .directory li > a:first-child')) {
    link.insertAdjacentHTML('afterbegin', Icons.page(/([\w-]+)\.html$/.exec(link.pathname)?.[1]));
  }
  for (const link of all('article a[href^="https://"]')) link.insertAdjacentHTML('beforeend', Icons('external-link'));
  for (const title of all('.blockquote-tag-title')) {
    const [, kind] = /blockquote-tag-(\w+)/.exec(title.parentElement.className);
    title.innerHTML = Icons.note(kind) + title.textContent.trim();
  }

  // Back to the top, once the reader has left it.
  const up = document.createElement('button');
  up.type = 'button';
  up.className = 'up';
  up.innerHTML = `${Icons('arrow-up')}Back to top`;
  up.addEventListener('click', () => {
    scrollTo({ top: 0, behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
    content?.focus({ preventScroll: true });
  });
  document.body.append(up);
  const far = () => up.classList.toggle('shown', scrollY > 200);
  addEventListener('scroll', far, { passive: true });
  far();

  const edge = document.querySelector('.drips');
  if (edge) Demos.drips(edge);

  for (const code of all('pre > code[class*=language-]', content)) {
    if (!code.closest('.demo')) Parts.dress(code.parentElement);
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
