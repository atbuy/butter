// Puts a `butter test` command together, for a terminal or a CI system.

const Command = (() => {
  /** `text` as one word for a POSIX shell. */
  function quote(text) {
    return /^~?[\w./:=@%+,-]+$/.test(text) ? text : `'${text.replaceAll("'", `'\\''`)}'`;
  }

  /** Whether an environment variable can have this name. */
  const isName = text => /^[A-Za-z_]\w*$/.test(text);

  /**
   * The command, one line for the run and one for each report. `options` has
   * `path`, `env` and `secret` as text, and true or false for the others.
   */
  function lines({ path, env, secret, smoke, bail, together, python, junit, html, json }) {
    const run = ['butter test', quote(path?.startsWith('-') ? `./${path}` : path || '.')];
    if (env) run.push(env.startsWith('-') ? quote(`--env=${env}`) : `--env ${quote(env)}`);
    if (secret) run.push(`--env-var ${secret}`);
    if (smoke) run.push('--tag smoke');
    if (bail) run.push('--bail');
    if (together) run.push('--at-once 8');
    if (python) run.push('--allow-python');
    const reports = [junit && 'junit=reports/junit.xml', html && 'html=reports/report.html', json && 'json=reports/report.json'];
    return [run.join(' '), ...reports.filter(Boolean).map(report => `--reporter ${report}`)];
  }

  const terminal = options => lines(options).join(' \\\n  ');

  function github(options) {
    const command = lines(options);
    const secret = options.secret ? `        env:\n          ${options.secret}: \${{ secrets.${options.secret.toUpperCase()} }}\n` : '';
    const reports = `
      - name: Keep the reports
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: api-test-reports
          path: reports/
`;
    return `name: API tests

on: [push, pull_request]

jobs:
  api:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Install butter
        run: |
          curl -sSfL https://github.com/atbuy/butter/releases/latest/download/butter-x86_64-linux.tar.gz | tar -xz
          echo "$PWD/butter-x86_64-linux" >> "$GITHUB_PATH"

      - name: Run the tests
${secret}        run: >-
          ${command.join('\n          ')}
${command.length > 1 ? reports : ''}`;
  }

  function gitlab(options) {
    const command = lines(options);
    const junit = '    reports:\n      junit: reports/junit.xml\n';
    const reports = `  artifacts:
    when: always
    paths:
      - reports/
${options.junit ? junit : ''}`;
    // The image has no Python of its own.
    const python = options.python ? '    - apk add python3\n' : '';
    return `api-tests:
  image:
    name: ghcr.io/atbuy/butter:latest
    entrypoint: [""]
  script:
${python}    - >-
      ${command.join('\n      ')}
${command.length > 1 ? reports : ''}`;
  }

  return { terminal, github, gitlab, isName };
})();

if (typeof module !== 'undefined') module.exports = Command;
else {
  window.Demos ??= {};

  Demos.command = (() => {
    const TEXTS = [['path', 'Collection or folder', 'apis/shop'], ['env', 'Environment', 'ci'], ['secret', 'Secret variable', 'token']];
    const REPORTS = [['junit', 'JUnit, for CI', true], ['html', 'HTML page', true], ['json', 'JSON']];
    const RUN = [['smoke', 'Only requests tagged smoke'], ['bail', 'Stop at the first failure'], ['together', 'Send 8 at once'], ['python', 'Allow Python scripts']];
    const PLACES = [['Terminal', 'terminal', 'sh'], ['GitHub Actions', 'github', 'yaml'], ['GitLab CI', 'gitlab', 'yaml']];
    let demos = 0;

    return host => {
      const id = `command-${++demos}`;
      const boxes = list => list.map(([key, label, on]) => `<label class="box"><input type="checkbox" data-key="${key}"${on ? ' checked' : ''}>${label}</label>`).join('');
      host.classList.add('demo');
      host.innerHTML = `
        <div class="options">
          <div class="texts">${TEXTS.map(([key, label, value]) => `<div><label class="label" for="${id}-${key}">${label}</label><input type="text" id="${id}-${key}" data-key="${key}" value="${value}" spellcheck="false" autocapitalize="off" autocomplete="off"></div>`).join('')}</div>
          <p class="fail" role="status" id="${id}-problem"></p>
          <fieldset><legend class="label">Reports</legend>${boxes(REPORTS)}</fieldset>
          <fieldset><legend class="label">The run</legend>${boxes(RUN)}</fieldset>
        </div>
        <div class="demo-bar tabs"><div role="tablist" aria-label="Where it runs">${PLACES.map(([name], i) => `<button type="button" role="tab" id="${id}-tab-${i}" aria-controls="${id}-panel">${name}</button>`).join('')}</div></div>
        <div class="command" role="tabpanel" id="${id}-panel"></div>`;
      const panel = host.querySelector('.command');
      const secret = host.querySelector('[data-key=secret]');
      let place = 0;

      function update() {
        const options = {};
        for (const input of host.querySelectorAll('[data-key]')) options[input.dataset.key] = input.type === 'checkbox' ? input.checked : input.value.trim();
        const bad = options.secret && !Command.isName(options.secret);
        secret.setAttribute('aria-invalid', Boolean(bad));
        secret.setAttribute('aria-describedby', `${id}-problem`);
        host.querySelector(`#${id}-problem`).textContent = bad ? 'A secret comes from an environment variable, whose name has only letters, digits and _' : '';
        if (bad) return;
        const [, make, language] = PLACES[place];
        Parts.show(panel, Command[make](options), language);
        panel.setAttribute('aria-labelledby', `${id}-tab-${place}`);
      }

      Parts.tabs(host.querySelector('[role=tablist]'), [], index => {
        place = index;
        update();
      });
      host.addEventListener('input', update);
    };
  })();
}
