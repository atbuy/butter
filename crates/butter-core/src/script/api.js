// Butter's script API. This runs once per run, inside the prelude function,
// which is given `host` (calls into Butter), `input` (the request, response
// and run, as JSON) and `unsupported` (API names Butter doesn't provide).

input = JSON.parse(input);
unsupported = JSON.parse(unsupported);

const call = (op, ...args) => host(op, JSON.stringify(args));
const RESPONSE = Symbol('response');
const hasOwn = (object, key) => Object.prototype.hasOwnProperty.call(object, key);
const lower = (text) => String(text).toLowerCase();

// Values as text, for logs and failed checks. `max` is roughly how long the
// text may get; longer values are cut short with an ellipsis.
function inspect(value, max = 300) {
  let left = max;
  const seen = [];
  const leaf = (text) => {
    left -= text.length;
    return text;
  };
  const key = (k) => (/^[A-Za-z_$][\w$]*$/.test(k) ? k : quote(k));
  const show = (v, depth) => {
    if (left <= 0) return '…';
    switch (typeof v) {
      case 'string':
        return leaf(quote(v.length > left ? `${v.slice(0, Math.max(left, 20))}…` : v));
      case 'number':
        return leaf(Object.is(v, -0) ? '-0' : String(v));
      case 'bigint':
        return leaf(`${v}n`);
      case 'boolean':
      case 'symbol':
      case 'undefined':
        return leaf(String(v));
      case 'function':
        if (v[RESPONSE]) return leaf(responseText(v[RESPONSE]));
        return leaf(v.name ? `[Function ${v.name}]` : '[Function]');
    }
    if (v === null) return leaf('null');
    if (v[RESPONSE]) return leaf(responseText(v[RESPONSE]));
    if (seen.includes(v)) return leaf('[Circular]');
    const type = typeOf(v);
    if (type === 'date') return leaf(Number.isNaN(v.getTime()) ? 'Invalid Date' : v.toISOString());
    if (type === 'regexp') return leaf(String(v));
    if (v instanceof Error) return leaf(`${v.name}: ${v.message}`);
    if (depth >= 4) return leaf(Array.isArray(v) ? '[Array]' : '[Object]');

    let entries;
    let prefix = '';
    let [open, close] = ['{', '}'];
    if (Array.isArray(v)) {
      [open, close] = ['[', ']'];
      entries = v.slice(0, 100).map((x) => [null, x]);
    } else if (type === 'set') {
      prefix = `Set(${v.size}) `;
      entries = [...v].slice(0, 100).map((x) => [null, x]);
    } else if (type === 'map') {
      prefix = `Map(${v.size}) `;
      entries = [...v].slice(0, 100).map(([k, x]) => [`${show(k, depth + 1)} =>`, x]);
    } else {
      entries = Object.keys(v).slice(0, 100).map((k) => [`${key(k)}:`, v[k]]);
    }
    const total = Array.isArray(v) ? v.length : type === 'set' || type === 'map' ? v.size : Object.keys(v).length;
    seen.push(v);
    const parts = [];
    for (const [label, x] of entries) {
      if (left <= 0) break;
      parts.push(label === null ? show(x, depth + 1) : `${label} ${show(x, depth + 1)}`);
    }
    seen.pop();
    if (parts.length < total) parts.push(`… ${total - parts.length} more`);
    return parts.length ? `${prefix}${open} ${parts.join(', ')} ${close}` : `${prefix}${open}${close}`;
  };
  return show(value, 0);
}

function quote(text) {
  const escaped = text
    .replace(/\\/g, '\\\\')
    .replace(/'/g, "\\'")
    .replace(/\n/g, '\\n')
    .replace(/\r/g, '\\r')
    .replace(/\t/g, '\\t');
  return `'${escaped}'`;
}

const responseText = (r) => `response ${r.status}${r.statusText ? ` ${r.statusText}` : ''}`;

// What console.log shows: text as it is, JSON data as indented JSON.
function logText(value) {
  if (typeof value === 'string') return value;
  const type = value === null ? 'null' : typeOf(value);
  if ((type === 'object' || type === 'array') && !value[RESPONSE]) {
    try {
      return JSON.stringify(value, null, 2);
    } catch {
      // Cycles and BigInts: fall through to inspect.
    }
  }
  return inspect(value, 100000);
}

const console = {};
for (const level of ['log', 'info', 'warn', 'error', 'debug']) {
  console[level] = (...args) => {
    call('log', level, args.map(logText).join(' '));
  };
}
console.dir = console.log;

// Timers. The host runs them, in order of when they are due, once the
// script's own code and promise callbacks are done.
const timers = [];
let lastTimer = 0;
function addTimer(fn, ms, args, repeat) {
  if (typeof fn !== 'function') throw new TypeError('timers need a function to call');
  const delay = Math.max(0, Number(ms) || 0);
  lastTimer += 1;
  timers.push({ id: lastTimer, at: Date.now() + delay, delay, fn, args, repeat });
  return lastTimer;
}
function clearTimer(id) {
  const at = timers.findIndex((t) => t.id === id);
  if (at >= 0) timers.splice(at, 1);
}
// Runs the timer due first, waiting for it. Returns false when there is none.
function runTimer() {
  if (!timers.length) return false;
  let next = 0;
  for (let i = 1; i < timers.length; i++) {
    if (timers[i].at < timers[next].at) next = i;
  }
  const timer = timers[next];
  const wait = timer.at - Date.now();
  if (wait > 0) call('sleep', wait);
  if (Date.now() < timer.at) return true;
  if (timer.repeat) timer.at += Math.max(1, timer.delay);
  else timers.splice(next, 1);
  timer.fn(...timer.args);
  return true;
}

const BASE64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
function btoa(text) {
  text = String(text);
  let out = '';
  for (let i = 0; i < text.length; i += 3) {
    const [a, b, c] = [0, 1, 2].map((k) => (i + k < text.length ? text.charCodeAt(i + k) : -1));
    if (a > 255 || b > 255 || c > 255) {
      throw new TypeError('btoa: the text has characters outside Latin-1');
    }
    const n = (a << 16) | (Math.max(b, 0) << 8) | Math.max(c, 0);
    out += BASE64[(n >> 18) & 63] + BASE64[(n >> 12) & 63];
    out += (b < 0 ? '=' : BASE64[(n >> 6) & 63]) + (c < 0 ? '=' : BASE64[n & 63]);
  }
  return out;
}
function atob(text) {
  text = String(text).replace(/[\t\n\f\r ]/g, '');
  if (text.length % 4 === 0) text = text.replace(/==?$/, '');
  if (text.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(text)) {
    throw new TypeError('atob: the text is not valid base64');
  }
  let out = '';
  let bits = 0;
  let value = 0;
  for (const ch of text) {
    value = (value << 6) | BASE64.indexOf(ch);
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out += String.fromCharCode((value >> bits) & 255);
      value &= (1 << bits) - 1;
    }
  }
  return out;
}

// Variables. Scopes: any (what {{name}} would give), runtime, environment,
// collection, folder, request and process (process.env).
function get(scope, name) {
  const value = call('get', scope, String(name));
  return value === undefined ? undefined : JSON.parse(value);
}
function set(scope, name, value, persist = false) {
  if (typeof value === 'function' || typeof value === 'symbol') {
    throw new TypeError(`can't store ${inspect(value)} in a variable`);
  }
  if (value !== undefined && value !== null && scope !== 'runtime') {
    value = typeof value === 'string' ? value : (JSON.stringify(value) ?? String(value));
  }
  call('set', scope, String(name), value === undefined ? null : value, Boolean(persist));
}
const all = (scope) => JSON.parse(call('keys', scope));
// Fills in {{name}} placeholders, in text or in every string inside data.
function interpolate(value) {
  if (typeof value === 'string') return call('interpolate', value);
  if (Array.isArray(value)) return value.map(interpolate);
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, interpolate(v)]));
  }
  return value;
}

const vars = {
  get: (name) => get('any', name),
  set: (name, value) => set('runtime', name, value),
  has: (name) => get('any', name) !== undefined,
  unset: (name) => set('runtime', name, undefined),
  interpolate,
  toObject: () => all('any'),
};

const env = {
  get name() {
    return input.info.environment ?? undefined;
  },
  get: (name) => get('environment', name),
  set: (name, value, options) => set('environment', name, value, options?.persist),
  has: (name) => get('environment', name) !== undefined,
  unset: (name, options) => set('environment', name, undefined, options?.persist),
  toObject: () => all('environment'),
};

// The request. Headers are an object; names match ignoring case.
const request = input.request;
const fixedBody = ['multipart', 'file', 'unknown'].includes(request.bodyMode);
let requestBody = scriptBody(request.bodyMode, request.body);
const initialBody = JSON.stringify(requestBody);
if (fixedBody) deepFreeze(requestBody);

// The body as scripts see it: JSON as data when it parses, a form as an
// object of fields.
function scriptBody(mode, body) {
  const parse = (text) => {
    try {
      return JSON.parse(text);
    } catch {
      return text;
    }
  };
  if (mode === 'json') return parse(body);
  if (mode === 'form') return Object.fromEntries(body);
  if (mode === 'graphql') return { query: body.query, variables: body.variables.trim() ? parse(body.variables) : body.variables };
  return body;
}

function deepFreeze(value) {
  if (value && typeof value === 'object') {
    Object.values(value).forEach(deepFreeze);
    Object.freeze(value);
  }
}

function checkBody(value) {
  const mode = request.bodyMode;
  if (fixedBody) throw new TypeError(`req.body: a ${mode} body can't be changed from a script`);
  const isObject = value !== null && typeof value === 'object' && !Array.isArray(value);
  if (mode === 'form' && !isObject) {
    throw new TypeError('req.body: a form body must be an object of fields');
  }
  if (mode === 'graphql' && !isObject) {
    throw new TypeError('req.body: a GraphQL body must be { query, variables }');
  }
}

const headerKey = (name) => Object.keys(req.headers).find((k) => lower(k) === lower(name));

const req = {
  get name() {
    return request.name;
  },
  method: request.method,
  url: request.url,
  headers: Object.fromEntries(request.headers),
  get body() {
    return requestBody;
  },
  set body(value) {
    checkBody(value);
    requestBody = value;
  },
  timeout: request.timeout ?? undefined,
  maxRedirects: request.maxRedirects ?? undefined,

  getName: () => request.name,
  getUrl: () => req.url,
  setUrl: (url) => {
    req.url = String(url);
  },
  getMethod: () => req.method,
  setMethod: (method) => {
    req.method = String(method).toUpperCase();
  },
  getHeader: (name) => {
    const key = headerKey(name);
    return key === undefined ? undefined : req.headers[key];
  },
  getHeaders: () => req.headers,
  setHeader: (name, value) => {
    req.headers[headerKey(name) ?? String(name)] = String(value);
  },
  setHeaders: (headers) => {
    for (const key of Object.keys(req.headers)) delete req.headers[key];
    for (const [name, value] of Object.entries(headers ?? {})) req.setHeader(name, value);
  },
  deleteHeader: (name) => {
    const key = headerKey(name);
    if (key !== undefined) delete req.headers[key];
  },
  deleteHeaders: (names) => {
    for (const name of names) req.deleteHeader(name);
  },
  getBody: () => req.body,
  setBody: (value) => {
    req.body = value;
  },
  getTimeout: () => req.timeout,
  setTimeout: (ms) => {
    req.timeout = count('req.setTimeout', ms);
  },
  getMaxRedirects: () => req.maxRedirects,
  setMaxRedirects: (n) => {
    req.maxRedirects = count('req.setMaxRedirects', n);
  },
};

function count(what, value) {
  const n = Number(value);
  if (!Number.isFinite(n) || n < 0) throw new RangeError(`${what}: ${inspect(value)} isn't a number of 0 or more`);
  return Math.round(n);
}

// The response, after sending. `res(path)` reads a path in the body.
let res;
if (input.response) {
  const r = input.response;
  const headers = {};
  for (const [name, value] of r.headers) {
    const key = lower(name);
    if (key === 'set-cookie') (headers[key] ??= []).push(value);
    else headers[key] = hasOwn(headers, key) ? `${headers[key]}, ${value}` : value;
  }
  let parsed;
  let isParsed = false;
  const body = () => {
    if (!isParsed) {
      isParsed = true;
      try {
        parsed = r.body === '' ? '' : JSON.parse(r.body);
      } catch {
        parsed = r.body;
      }
    }
    return parsed;
  };
  const headerBytes = r.headers.reduce((n, [name, value]) => n + name.length + value.length + 4, 0);

  res = (path) => query(body(), path);
  Object.defineProperties(res, {
    status: { value: r.status, enumerable: true },
    statusText: { value: r.statusText, enumerable: true },
    headers: { value: headers, enumerable: true },
    body: { get: body, enumerable: true },
    time: { value: r.time, enumerable: true },
    responseTime: { value: r.time },
    size: { value: r.size, enumerable: true },
    [RESPONSE]: { value: r },
  });
  Object.assign(res, {
    getStatus: () => r.status,
    getStatusText: () => r.statusText,
    getHeader: (name) => headers[lower(name)],
    getHeaders: () => headers,
    getBody: body,
    getResponseTime: () => r.time,
    getSize: () => ({ header: headerBytes, body: r.size, total: headerBytes + r.size }),
    text: () => r.body,
    json: () => {
      try {
        return JSON.parse(r.body);
      } catch (e) {
        throw new SyntaxError(`the response body isn't JSON: ${e.message}`);
      }
    },
  });
}

// The steps of a path such as `items[0].name` or `['odd key'].x`.
function pathSteps(path) {
  path = String(path);
  if (/\.\.|\[\?|\*/.test(path)) {
    throw new Error(`"${path}" uses query syntax Butter doesn't support; use a path such as "items[0].id"`);
  }
  return (path.match(/[^.[\]]+|\[\d+\]|\['[^']*'\]|\["[^"]*"\]/g) ?? []).map((step) => {
    if (/^\[\d+\]$/.test(step)) return Number(step.slice(1, -1));
    return step.startsWith('[') ? step.slice(2, -2) : step;
  });
}

function query(value, path) {
  if (path === undefined || path === '') return value;
  for (const step of pathSteps(path)) {
    if (value === undefined || value === null) return undefined;
    value = value[step];
  }
  return value;
}

// Thrown by `skip`, to leave the test it is in. Its message is for a
// `skip` outside a test, which is an error.
class Skipped extends Error {
  constructor(reason) {
    super('skip() only works inside a test');
    this.reason = reason === undefined || reason === null ? '' : String(reason);
  }
}
function skip(reason) {
  throw new Skipped(reason);
}

// Tests. A test may be async, or take a `done` callback.
let testCount = 0;
const pendingTests = new Map();
function test(name, fn) {
  const index = testCount++;
  name = String(name);
  const report = (error) => {
    pendingTests.delete(index);
    if (error instanceof Skipped) call('test', { index, name, skipped: error.reason });
    else call('test', { index, name, failure: error === undefined ? null : failure(error) });
  };
  if (typeof fn !== 'function') {
    report(new TypeError('test() needs a function'));
    return;
  }
  let result;
  try {
    result = fn.length > 0 ? new Promise((resolve, reject) => fn((e) => (e ? reject(e) : resolve()))) : fn();
  } catch (e) {
    report(e);
    return;
  }
  if (result && typeof result.then === 'function') {
    pendingTests.set(index, name);
    result.then(
      () => report(),
      (e) => report(e ?? new Error('the test failed')),
    );
  } else {
    report();
  }
}
test.skip = (name) => call('test', { index: testCount++, name: String(name), skipped: '' });

function failure(error) {
  if (!(error instanceof Error)) return { message: `threw ${inspect(error)}`, stack: '' };
  const named = error.name && error.name !== 'Error' && error.name !== 'AssertionError';
  const out = { message: named ? `${error.name}: ${error.message}` : error.message, stack: error.stack ?? '' };
  if (error instanceof AssertionError && error.hasExpected) {
    out.expected = inspect(error.expected, 10000);
    out.actual = inspect(error.actual, 10000);
  }
  return out;
}

// What the run came to, for the host.
function finish() {
  const out = {
    method: String(req.method),
    url: String(req.url),
    headers: Object.entries(req.headers ?? {})
      .filter(([, v]) => v !== undefined && v !== null)
      .map(([n, v]) => [n, String(v)]),
    timeout: Number.isFinite(req.timeout) ? req.timeout : null,
    maxRedirects: Number.isFinite(req.maxRedirects) ? req.maxRedirects : null,
  };
  if (JSON.stringify(requestBody) !== initialBody) out.body = renderBody(requestBody);
  return JSON.stringify({ request: out, unfinished: [...pendingTests] });
}

// A body a script set, written out as the request will store it.
function renderBody(value) {
  const asText = (v) => (typeof v === 'string' ? v : (JSON.stringify(v) ?? String(v)));
  const asJson = (v) => JSON.stringify(v, null, 2) ?? 'null';
  switch (request.bodyMode) {
    case 'none':
      if (value === undefined || value === null) return 'none';
      return typeof value === 'string' ? { text: value } : { json: asJson(value) };
    case 'json':
      return typeof value === 'string' ? { text: value } : { json: asJson(value) };
    case 'form':
      return { fields: Object.entries(value).map(([name, v]) => [name, asText(v)]) };
    case 'graphql': {
      const { query, variables } = value;
      return {
        graphql: {
          query: query === undefined ? null : asText(query),
          variables: variables === undefined ? null : typeof variables === 'string' ? variables : asJson(variables),
        },
      };
    }
    default:
      return { text: asText(value) };
  }
}
