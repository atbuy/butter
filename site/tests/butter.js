// Runs the real `butter` on a small collection, for the tests that compare
// the demos with it. `make site-check` builds it first.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');
const { execFile, spawn } = require('node:child_process');
const readline = require('node:readline');

const root = path.join(__dirname, '../..');
const command = process.env.BUTTER ?? path.join(process.env.CARGO_TARGET_DIR ?? path.join(root, 'target'), 'debug/butter');

// No session bus, so that nobody's keyring is reached.
const quiet = { ...process.env, NO_COLOR: '1', DBUS_SESSION_BUS_ADDRESS: 'unix:path=/nonexistent/bus' };

/** A server that answers with `respond(request)`, closed when `t` ends. */
async function serve(t, respond) {
  const server = http.createServer((incoming, outgoing) => {
    let body = '';
    incoming.on('data', part => (body += part));
    incoming.on('end', () => {
      const { status, headers, body: answer } = respond({ method: incoming.method, url: incoming.url, body });
      outgoing.writeHead(status, headers);
      outgoing.end(answer);
    });
  });
  await new Promise(ready => server.listen(0, '127.0.0.1', ready));
  t.after(() => server.close());
  return `http://127.0.0.1:${server.address().port}`;
}

/** A collection with one request in `orders/`, removed when `t` ends. */
function collection(t, baseUrl) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'butter-site-'));
  t.after(() => fs.rmSync(folder, { recursive: true }));
  fs.mkdirSync(path.join(folder, 'orders'));
  fs.mkdirSync(path.join(folder, 'environments'));
  fs.writeFileSync(path.join(folder, 'collection.butter'), 'format = 1\nname = "Shop API"\n');
  fs.writeFileSync(path.join(folder, 'environments/ci.butter'), `vars = [\n  { name = "baseUrl", value = "${baseUrl}" },\n]\n`);
  const file = path.join(folder, 'orders/create-order.butter');
  const run = (...args) =>
    new Promise((resolve, reject) => {
      execFile(command, args, { cwd: folder, maxBuffer: 1e8, env: quiet }, (error, stdout, stderr) => {
        if (error && typeof error.code !== 'number') reject(error);
        else resolve({ code: error?.code ?? 0, stdout, stderr });
      });
    });
  /** Runs a shell script in the collection's folder, with `butter` on the path. */
  const shell = (script, env) =>
    new Promise(resolve => {
      const PATH = `${path.dirname(command)}:${process.env.PATH}`;
      execFile('sh', ['-c', script], { cwd: folder, maxBuffer: 1e8, env: { ...quiet, ...env, PATH } }, (error, stdout, stderr) => {
        resolve({ code: error?.code ?? 0, stdout, stderr });
      });
    });
  /** Runs `butter` until `t` ends. Each call of the function returned waits for its next line. */
  const start = (...args) => {
    const child = spawn(command, args, { cwd: folder, env: quiet, stdio: ['ignore', 'pipe', 'inherit'] });
    t.after(() => child.kill());
    const lines = readline.createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    return async () => (await lines.next()).value;
  };
  return { folder, write: text => fs.writeFileSync(file, text), run, shell, start };
}

module.exports = { serve, collection };
