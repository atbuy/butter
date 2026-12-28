// Tooltips: what a word means, where a link leads, and what a name in a code
// block is for. explain.js knows what they say.

window.Tips = (() => {
  const root = document.querySelector('.search').dataset.root;

  /** Marks the parts of a highlighted block that have a tooltip. */
  function code(element, language) {
    for (const [start, length, key] of Explain.find(element.textContent, language)) {
      const nodes = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
      const range = document.createRange();
      let offset = 0;
      while (nodes.nextNode()) {
        const node = nodes.currentNode;
        const end = offset + node.length;
        if (start >= offset && start < end) range.setStart(node, start - offset);
        if (start + length > offset && start + length <= end) range.setEnd(node, start + length - offset);
        offset = end;
      }
      // One element around the whole name, whatever colours its parts have.
      const mark = document.createElement('span');
      mark.className = 'has-tip';
      mark.dataset.key = key;
      mark.append(range.extractContents());
      range.insertNode(mark);
      for (const rest of [mark.previousSibling, mark.nextSibling]) if (rest && !rest.textContent) rest.remove();
    }
  }

  // ----- The tooltip -----

  const tip = document.createElement('div');
  tip.className = 'tip';
  tip.id = 'tip';
  tip.setAttribute('role', 'tooltip');
  document.body.append(tip);
  let host = null;
  let timer = 0;

  /** A tooltip's kind and content, or nothing to say. */
  function fill({ dataset: { key, tip: label }, href }) {
    if (label) return ['label', Parts.escape(label)];
    const found = Explain.about(key ?? decodeURIComponent(href.split('/').pop()));
    if (!found || (!key && !found.text)) return null;
    const { title, text, url, page } = found;
    return ['card', `<b${key ? ' class="mono"' : ''}>${Parts.escape(title)}</b>${text ? `<p>${Parts.escape(text)}</p>` : ''}${key ? `<a href="${root + url}">${Parts.escape(page)}</a>` : ''}`];
  }

  function place() {
    // The line of the word that is nearest, for one broken over two.
    const box = host.getClientRects()[0];
    if (!box) return hide();
    const space = 13; // For the drip.
    const middle = box.left + box.width / 2;
    const left = Math.min(Math.max(middle - tip.offsetWidth / 2, 12), document.documentElement.clientWidth - tip.offsetWidth - 12);
    // Under buttons, over words, unless there is no room.
    const under = host.matches('button') && box.bottom + space + tip.offsetHeight < innerHeight;
    const above = !under && box.top - tip.offsetHeight - space > (document.querySelector('.top')?.offsetHeight ?? 0);
    tip.classList.toggle('above', above);
    tip.style.left = `${left + scrollX}px`;
    tip.style.top = `${(above ? box.top - tip.offsetHeight - space : box.bottom + space) + scrollY}px`;
    tip.style.setProperty('--tail', `${Math.min(Math.max(middle - left, 14), tip.offsetWidth - 14)}px`);
  }

  function show(target) {
    clearTimeout(timer);
    if (host === target) return;
    const content = fill(target);
    if (!content) return;
    timer = setTimeout(
      () => {
        host?.classList.remove('tipped');
        host = target;
        host.classList.add('tipped');
        if (!host.dataset.tip) host.setAttribute('aria-describedby', 'tip');
        tip.classList.remove('shown');
        [tip.dataset.kind, tip.innerHTML] = content;
        place();
        void tip.offsetWidth; // Starts from the place before it moves in.
        tip.classList.add('shown');
      },
      host ? 60 : 140,
    );
  }

  function hide(wait = 0) {
    clearTimeout(timer);
    timer = setTimeout(() => {
      host?.classList.remove('tipped');
      if (host && !host.dataset.tip) host.removeAttribute('aria-describedby');
      host = null;
      tip.classList.remove('shown');
    }, wait);
  }

  const HOSTS = '.has-tip, .term, [data-tip], article a[href]:not([href^="http"])';
  document.addEventListener('pointerover', ({ target, pointerType }) => {
    if (pointerType === 'touch') return;
    if (tip.contains(target)) return clearTimeout(timer);
    const next = target.closest?.(HOSTS);
    if (next) show(next);
    else if (host || timer) hide(130);
  });
  document.addEventListener('focusin', ({ target }) => (target.matches(HOSTS) && target.matches(':focus-visible') ? show(target) : tip.contains(target) || hide()));
  document.addEventListener('click', event => {
    const target = event.target.closest?.('.term, .has-tip');
    if (target) show(target);
    else if (!tip.contains(event.target) && host && !host.dataset.tip) hide();
  });
  addEventListener('keydown', event => event.key === 'Escape' && hide());
  addEventListener('scroll', () => host && place(), { passive: true });

  // `<abbr title="…">` in the text: a word that is explained.
  for (const word of document.querySelectorAll('article abbr[title]')) {
    word.dataset.tip = word.title;
    word.removeAttribute('title');
    word.classList.add('term');
    word.tabIndex = 0;
  }

  /** `refresh` shows a button's tooltip again after its text changed. */
  return { code, refresh: target => target === host && ((host = null), show(target)) };
})();
