// The files beside a request, to pick from a list. Made from the paragraphs
// and code blocks it replaces: each paragraph starts with the name of the file
// in the block after it.

window.Demos ??= {};

Demos.files = (() => {
  let demos = 0;

  return (host, elements) => {
    const id = `files-${++demos}`;
    const files = elements.filter(element => element.matches('pre')).map(block => ({ block, about: block.previousElementSibling }));
    host.classList.add('demo');
    host.innerHTML = `<div class="files-demo">
      <div role="tablist" aria-label="Files" aria-orientation="vertical">${files.map(({ about }, i) => `<button type="button" role="tab" id="${id}-tab-${i}" aria-controls="${id}-panel-${i}">${Parts.escape(about.querySelector('code').textContent)}</button>`).join('')}</div>
      <div>${files.map((_, i) => `<div role="tabpanel" id="${id}-panel-${i}" aria-labelledby="${id}-tab-${i}"></div>`).join('')}</div>
    </div>`;
    const panels = [...host.querySelectorAll('[role=tabpanel]')];
    files.forEach(({ block, about }, i) => {
      panels[i].append(about, block);
      Parts.dress(block);
    });
    Parts.tabs(host.querySelector('[role=tablist]'), panels);
  };
})();
