// The sample shop the docs' requests are "sent" to, and what `butter test`
// prints about them. Nothing leaves the page. The tests compare the report
// with the real command's.

const Shop = (() => {
  const REASONS = {
    200: 'OK',
    201: 'Created',
    204: 'No Content',
    400: 'Bad Request',
    404: 'Not Found',
    405: 'Method Not Allowed',
    422: 'Unprocessable Entity',
  };
  const PRICE = 24.5;

  function respond(status, body) {
    return {
      status,
      reason: REASONS[status],
      time: 38,
      headers: { 'Content-Type': 'application/json' },
      body: body === undefined ? '' : JSON.stringify(body, null, 2),
      size: body === undefined ? 0 : JSON.stringify(body).length,
    };
  }

  /** The shop's answer to a request, or `{ error }` when it can't be sent. */
  function send({ method, url, body }) {
    const filled = url.replaceAll('{{baseUrl}}', 'https://shop.example.com');
    const missing = /\{\{[^}]*\}\}/.exec(filled)?.[0];
    if (missing) return { error: `the URL can't be used while ${missing} has no value`, missing };
    let path;
    try {
      path = new URL(filled).pathname;
    } catch {
      return { error: `"${filled}" is not a complete URL` };
    }

    const id = Number(/^\/orders\/(\d+)$/.exec(path)?.[1] ?? 0);
    if (path !== '/orders' && !id) return respond(404, { error: `There is nothing at ${path}` });
    if (method === 'GET') {
      if (id) return respond(200, { id, status: 'open', total: PRICE });
      return respond(200, {
        orders: [
          { id: 1043, status: 'open', total: 3 * PRICE },
          { id: 1042, status: 'open', total: PRICE },
        ],
      });
    }
    if (method === 'DELETE' && id) return respond(204);
    if (!(id ? ['PUT', 'PATCH'] : ['POST']).includes(method)) return respond(405, { error: `${path} doesn't take ${method}` });

    let order;
    try {
      order = JSON.parse(body);
    } catch {
      return respond(400, { error: "The body isn't valid JSON" });
    }
    const quantity = order?.quantity;
    if (!Number.isInteger(quantity) || quantity < 1) return respond(422, { error: 'quantity must be a whole number above 0' });
    return respond(id ? 200 : 201, { id: id || 1044, status: 'open', sku: order.sku, quantity, total: quantity * PRICE });
  }

  const count = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;
  const outcome = (passed, total) => (passed === total ? `${passed} passed` : `${passed} passed, ${total - passed} failed`);

  /**
   * What `butter test . --env ci` prints for one request, as lines of
   * [text, kind] pieces, and its exit code. `results` are the assertions'.
   */
  function report(request, file, response, results) {
    const lines = [[['Shop API', 'title'], [' · ci']], []];
    const passed = results.filter(result => result.passed).length;
    const ok = !response.error && (results.length ? passed === results.length : response.status < 400);
    const mark = good => (good ? ['✓', 'pass'] : ['✗', 'fail']);
    const start = [['  '], mark(ok), [` ${request.method.toUpperCase().padEnd(7)} ${request.name}  `]];

    if (response.error) {
      lines.push([...start, [response.error, 'fail']], [[`      ${file}`, 'dim']]);
      if (response.missing) lines.push([[`      ! ${response.missing} has no value in the URL. Add it to an environment or the collection's variables.`]]);
      return { lines, code: 1 };
    }
    const status = `${response.status} ${response.reason}`.padEnd(16);
    lines.push([...start, [status, response.status < 400 ? 'pass' : 'warn'], [`${`${response.time} ms`.padStart(9)}${`${response.size} B`.padStart(10)}`, 'dim']]);
    for (const { check, expect, line, passed, message } of results) {
      lines.push([['      '], mark(passed), [` ${check} ${expect}`]]);
      if (!passed) lines.push([[`        ${message}`]], [[`        ${file}:${line}`, 'dim']]);
    }
    if (results.length) {
      lines.push([], [[`1 request: ${outcome(Number(ok), 1)} · 55 ms`]], [[`${count(results.length, 'assertion')}: ${outcome(passed, results.length)}`]]);
    }
    return { lines, code: ok ? 0 : 1 };
  }

  return { send, report };
})();

if (typeof module !== 'undefined') module.exports = Shop;
