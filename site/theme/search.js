// The search window, opened with / or Ctrl+K. It searches the sections in
// mdBook's index, which is only downloaded when the window first opens.

const Search = (() => {
  /** The sections of mdBook's index, ready to search. */
  function sections({ doc_urls, index }) {
    const { docs } = index.documentStore;
    const all = doc_urls.map((url, i) => {
      const { title, body, breadcrumbs } = docs[i];
      // mdBook counts the first heading as a section of the page it names.
      const first = !i || doc_urls[i - 1].split('#')[0] !== url.split('#')[0];
      return { url: first ? url.split('#')[0] : url, title, body, page: breadcrumbs.split(' » ')[0], first, titleText: title.toLowerCase(), bodyText: body.toLowerCase() };
    });
    // The home page only lists the others, which are found themselves.
    return all.filter(({ url, first }) => first || !url.startsWith('index.html'));
  }

  const starts = (text, at) => at === 0 || /[^\p{L}\p{N}]/u.test(text[at - 1]);

  /** How well a section fits, or 0 when it lacks a word. */
  function score(section, words, query) {
    let total = section.first ? 3 : 0;
    if (section.titleText === query) total += 200;
    for (const word of words) {
      const inTitle = section.titleText.indexOf(word);
      const inBody = section.bodyText.indexOf(word);
      if (inTitle < 0 && inBody < 0) return 0;
      if (inTitle >= 0) total += starts(section.titleText, inTitle) ? 60 : 25;
      if (inBody >= 0) total += (starts(section.bodyText, inBody) ? 10 : 4) + Math.min(section.bodyText.split(word).length - 2, 5);
    }
    return total;
  }

  /** The sections that have every word of `query`, best first. */
  function find(all, query, most = 14) {
    const text = query.trim().toLowerCase();
    const words = [...new Set(text.split(/\s+/).filter(Boolean))];
    if (!words.length) return { words, found: all.filter(section => section.first) };
    const found = all
      .map(section => ({ section, points: score(section, words, text) }))
      .filter(({ points }) => points)
      .sort((a, b) => b.points - a.points)
      .slice(0, most)
      .map(({ section }) => section);
    return { words, found };
  }

  /** A few words of a section, around the first place it matches. */
  function excerpt({ body, bodyText }, words, length = 170) {
    const at = Math.min(...words.map(word => bodyText.indexOf(word)).filter(i => i >= 0));
    const from = Number.isFinite(at) && at >= 50 ? body.lastIndexOf(' ', at - 35) + 1 : 0;
    const text = body.slice(from, from + length);
    const whole = from + length >= body.length ? text : `${text.slice(0, text.lastIndexOf(' '))}…`;
    return from ? `…${whole}` : whole;
  }

  return { sections, find, excerpt };
})();

if (typeof module !== 'undefined') module.exports = Search;
else {
  (() => {
    const dialog = document.querySelector('.search');
    const input = dialog.querySelector('input');
    const list = dialog.querySelector('[role=listbox]');
    const status = dialog.querySelector('[role=status]');
    let all = null;
    let chosen = 0;

    const escape = text => Code.highlight(text);
    function marked(text, words) {
      if (!words.length) return escape(text);
      const pattern = new RegExp(`(${words.map(word => word.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})`, 'gi');
      return text.split(pattern).map((part, i) => (i % 2 ? `<mark>${escape(part)}</mark>` : escape(part))).join('');
    }

    function choose(index) {
      const options = [...list.children];
      chosen = index;
      options.forEach((option, i) => option.setAttribute('aria-selected', i === index));
      options[index]?.scrollIntoView({ block: 'nearest' });
      if (options[index]) input.setAttribute('aria-activedescendant', options[index].id);
      else input.removeAttribute('aria-activedescendant');
    }

    function search() {
      if (!all) return;
      const { words, found } = Search.find(all, input.value);
      list.innerHTML = found
        .map((section, i) => `<a role="option" tabindex="-1" id="search-${i}" href="${escape(dialog.dataset.root + section.url)}"><b>${marked(section.title, words)}</b>${section.first ? '' : `<span class="page">${escape(section.page)}</span>`}${words.length ? `<span class="excerpt">${marked(Search.excerpt(section, words), words)}</span>` : ''}</a>`)
        .join('');
      status.textContent = found.length ? '' : `Nothing matches “${input.value.trim()}”. Try an option such as --env-var, or a word such as secrets.`;
      choose(0);
    }

    function load() {
      if (all || document.querySelector('.search-index')) return;
      const script = document.createElement('script');
      script.className = 'search-index';
      script.src = dialog.dataset.index;
      window.search = {};
      script.onload = () => {
        all = Search.sections(window.search);
        search();
      };
      script.onerror = () => {
        script.remove(); // So that opening the window tries again.
        status.textContent = "The search index couldn't be loaded. Check your connection and try again.";
      };
      status.textContent = 'Loading';
      document.head.append(script);
    }

    function open() {
      if (dialog.open) return;
      dialog.showModal();
      input.select();
      load();
      search();
    }

    input.addEventListener('input', search);
    input.addEventListener('keydown', event => {
      const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
      const count = list.children.length;
      if (step && count) {
        event.preventDefault();
        choose((chosen + step + count) % count);
      } else if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        const { ctrlKey, metaKey } = event;
        list.children[chosen]?.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ctrlKey, metaKey }));
      }
    });
    list.addEventListener('mousemove', ({ target }) => {
      const index = [...list.children].indexOf(target.closest('[role=option]'));
      if (index >= 0 && index !== chosen) choose(index);
    });
    dialog.addEventListener('click', event => {
      const option = event.target.closest('[role=option]');
      if (event.target === dialog || (option && !event.ctrlKey && !event.metaKey)) dialog.close();
    });
    document.querySelector('.find').addEventListener('click', open);
    addEventListener('keydown', event => {
      const slash = event.key === '/' && !event.ctrlKey && !event.metaKey && !event.altKey && !event.target.closest('input, textarea');
      const k = event.key.toLowerCase() === 'k' && (event.ctrlKey || event.metaKey) && !event.shiftKey && !event.altKey;
      if (slash || k) {
        event.preventDefault();
        open();
      }
    });
  })();
}
