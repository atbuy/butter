// A command and what it prints, which can be played as it happens. All of it
// is on the page from the start; playing is the reader's choice.
window.Demos ??= {};

Demos.terminal = (host, [command, output]) => {
  const text = command.textContent.trim();
  const lines = Code.highlight(output.textContent.trimEnd(), 'output').split('\n');
  host.className = 'demo terminal';
  host.innerHTML = `<div class="demo-bar"><span>${Icons('terminal')}Terminal</span><button type="button" class="quiet play"></button></div><div class="typed"></div><pre class="printed" tabindex="0" aria-label="What it prints">${lines.map(line => `<span class="line">${line || ' '}</span>`).join('')}</pre>`;
  Parts.show(host.querySelector('.typed'), text, 'sh');
  const code = host.querySelector('.typed code');
  const printed = [...host.querySelectorAll('.printed .line')];
  const play = host.querySelector('.play');
  let run = 0;

  const label = playing => (play.innerHTML = playing ? `${Icons('skip-forward')}Skip` : `${Icons('play')}Play`);
  const wait = ms => new Promise(done => setTimeout(done, ms));

  function finish() {
    run++;
    host.classList.remove('playing');
    code.style.clipPath = '';
    printed.forEach(line => line.classList.remove('waiting', 'came'));
    label(false);
  }

  play.addEventListener('click', async () => {
    if (host.classList.contains('playing')) return finish();
    const mine = ++run;
    host.classList.add('playing');
    label(true);
    printed.forEach(line => line.classList.add('waiting'));
    const caret = document.createElement('i');
    caret.className = 'caret';
    // Uncovers the finished line a letter at a time, so colours never jump.
    for (let i = 0; i <= text.length; i++) {
      code.style.clipPath = `inset(0 calc(100% - ${i + 2}ch) 0 0)`;
      await wait(16 + ((i * 37) % 26));
      if (mine !== run) return;
    }
    await wait(260);
    for (const line of printed) {
      if (mine !== run) return;
      line.classList.replace('waiting', 'came');
      await wait(/[✓✗]\s+(?:GET|POST)/.test(line.textContent) ? 230 : 55);
    }
    if (mine === run) finish();
  });
  label(false);
};
