// A command and what it prints, played as it happens: once by itself when it
// comes into view, then whenever the reader asks. All of it is on the page from
// the start, and nothing plays by itself for a reader who wants less motion.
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
  let seen;

  const label = playing => (play.innerHTML = playing ? `${Icons('skip-forward')}Skip` : `${Icons('play')}Play`);
  const wait = ms => new Promise(done => setTimeout(done, ms));

  /** Hides what the run will bring. Search and screen readers still find it. */
  function clear() {
    code.style.clipPath = 'inset(0 100% 0 0)';
    printed.forEach(line => line.classList.add('waiting'));
  }

  function finish() {
    run++;
    seen?.disconnect();
    host.classList.remove('playing');
    code.style.clipPath = '';
    printed.forEach(line => line.classList.remove('waiting', 'came'));
    label(false);
  }

  async function start() {
    const mine = ++run;
    seen?.disconnect();
    host.classList.add('playing');
    label(true);
    clear();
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
  }

  play.addEventListener('click', () => (host.classList.contains('playing') ? finish() : start()));
  label(false);

  if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  // Empty as soon as an edge of it shows, so nothing is seen to vanish, and
  // typed once most of it is there, or most of the window is filled with it.
  seen = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    clear();
    if (entry.intersectionRatio >= 0.6 || entry.intersectionRect.height >= innerHeight * 0.6) start();
  }, { threshold: [0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6] });
  seen.observe(host);
  addEventListener('beforeprint', finish);
};
