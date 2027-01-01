
// The names scripts written for other API clients use, so they run
// unchanged: `bru` for `.bru` collections, and `pm`, its older `postman`
// object and `tests[…]` checks, and `insomnia`, for scripts kept from
// imported collections. They all work on the same request, response and
// variables as Butter's own API.

// The data file's row a collection run is on, when there is one.
const rowData = input.iteration?.data ?? {};

function nextRequest(name) {
  if (name === null) call('control', 'stop');
  else call('control', 'next', String(name));
}

const bru = {
  cwd: () => input.info.collectionDir,
  getCollectionName: () => input.info.collection,
  getEnvName: () => env.name,
  getProcessEnv: (name) => get('process', name),
  hasEnvVar: (name) => env.has(name),
  getEnvVar: (name) => env.get(name),
  setEnvVar: (name, value, options) => env.set(name, value, options),
  deleteEnvVar: (name) => env.unset(name),
  hasVar: (name) => get('runtime', name) !== undefined,
  getVar: (name) => get('runtime', name),
  setVar: (name, value) => set('runtime', name, value),
  deleteVar: (name) => set('runtime', name, undefined),
  deleteAllVars: () => call('clear'),
  getCollectionVar: (name) => get('collection', name),
  getFolderVar: (name) => get('folder', name),
  getRequestVar: (name) => get('request', name),
  interpolate,
  sleep: (ms) => new Promise((resolve) => addTimer(resolve, ms, [], false)),
  setNextRequest: nextRequest,
  runner: {
    setNextRequest: nextRequest,
    skipRequest: () => call('control', 'skip'),
    stopExecution: () => call('control', 'stop'),
  },
};

// A list of headers with the methods `pm` scripts call on one.
function headerList(entries) {
  const find = (name) => entries().find(([n]) => lower(n) === lower(name));
  return {
    get: (name) => find(name)?.[1],
    has: (name, value) => {
      const found = find(name);
      return Boolean(found) && (value === undefined || found[1] === value);
    },
    toObject: () => Object.fromEntries(entries()),
    all: () => entries().map(([key, value]) => ({ key, value })),
    each: (fn) => entries().forEach(([key, value]) => fn({ key, value })),
    count: () => entries().length,
  };
}

function scope(read, write) {
  return {
    get: (name) => get(read, name),
    set: (name, value) => set(write, name, value),
    unset: (name) => set(write, name, undefined),
    has: (name) => get(read, name) !== undefined,
    toObject: () => all(read),
    replaceIn: interpolate,
  };
}

function urlParts() {
  const m = /^(?:([a-z][a-z0-9+.-]*):\/\/)?([^/?#]*)([^?#]*)(?:\?([^#]*))?/i.exec(req.url);
  return { host: m[2], path: m[3] || '/', query: m[4] ?? '' };
}

const BODY_MODES = { json: 'raw', text: 'raw', xml: 'raw', sparql: 'raw', form: 'urlencoded', multipart: 'formdata', graphql: 'graphql', file: 'file' };
const rawBody = () => (typeof req.body === 'string' ? req.body : JSON.stringify(req.body, null, 2));

function addHeader(header) {
  if (typeof header === 'string') {
    const colon = header.indexOf(':');
    if (colon < 0) throw new TypeError(`"${header}" isn't a header: expected "Name: value"`);
    req.setHeader(header.slice(0, colon).trim(), header.slice(colon + 1).trim());
  } else {
    req.setHeader(header.key, header.value);
  }
}

const urlObject = {
  toString: () => req.url,
  getHost: () => urlParts().host,
  getPath: () => urlParts().path,
  getQueryString: () => urlParts().query,
  update: (url) => {
    req.url = String(url);
  },
};

const pmRequest = {
  get name() {
    return request.name;
  },
  get method() {
    return req.method;
  },
  set method(method) {
    req.setMethod(method);
  },
  get url() {
    return urlObject;
  },
  set url(url) {
    req.url = String(url);
  },
  headers: Object.assign(
    headerList(() => Object.entries(req.headers)),
    { add: addHeader, upsert: addHeader, remove: (name) => req.deleteHeader(name) },
  ),
  body: {
    get mode() {
      return BODY_MODES[request.bodyMode];
    },
    get raw() {
      return rawBody();
    },
    set raw(text) {
      req.body = String(text);
    },
    get urlencoded() {
      return request.bodyMode === 'form' ? Object.entries(req.body).map(([key, value]) => ({ key, value })) : undefined;
    },
    get graphql() {
      return request.bodyMode === 'graphql' ? req.body : undefined;
    },
    update: (body) => {
      if (typeof body === 'string') req.body = body;
      else if (body?.mode === 'raw') req.body = String(body.raw);
      else throw new TypeError('pm.request.body.update needs text or { mode: "raw", raw }');
    },
    toString: rawBody,
  },
};

let pmResponse;
if (res) {
  const r = input.response;
  pmResponse = {
    code: r.status,
    status: r.statusText,
    responseTime: r.time,
    responseSize: r.size,
    headers: headerList(() => r.headers),
    json: res.json,
    text: res.text,
    get to() {
      return expect(pmResponse).to;
    },
    [RESPONSE]: r,
  };
}

const environment = Object.assign(scope('environment', 'environment'), {
  get name() {
    return env.name;
  },
  clear: () => Object.keys(env.toObject()).forEach((name) => env.unset(name)),
});

const pm = {
  test,
  expect,
  environment,
  collectionVariables: scope('collection', 'collection'),
  variables: scope('any', 'runtime'),
  // There is no global layer: globals are runtime variables.
  globals: scope('runtime', 'runtime'),
  iterationData: {
    get: (name) => (hasOwn(rowData, name) ? rowData[name] : undefined),
    has: (name) => hasOwn(rowData, name),
    toObject: () => ({ ...rowData }),
    toJSON: () => ({ ...rowData }),
  },
  info: {
    requestName: request.name,
    eventName: input.phase === 'pre-request' ? 'prerequest' : 'test',
    iteration: input.iteration?.index ?? 0,
    iterationCount: input.iteration?.count ?? 1,
  },
  request: pmRequest,
  response: pmResponse,
  execution: {
    setNextRequest: nextRequest,
    skipRequest: () => call('control', 'skip'),
  },
};
pm.test.skip = test.skip;

const insomnia = Object.create(pm, {
  baseEnvironment: { value: scope('collection', 'collection'), enumerable: true },
});

const postman = {
  setNextRequest: nextRequest,
  getEnvironmentVariable: (name) => env.get(name),
  setEnvironmentVariable: (name, value) => env.set(name, value),
  clearEnvironmentVariable: (name) => env.unset(name),
  getGlobalVariable: (name) => get('runtime', name),
  setGlobalVariable: (name, value) => set('runtime', name, value),
  clearGlobalVariable: (name) => set('runtime', name, undefined),
  getResponseHeader: (name) => res?.getHeader(name),
};

// `tests["name"] = condition` records a test.
const legacyTests = new Proxy(
  {},
  {
    set(target, name, value) {
      target[name] = value;
      test(String(name), () => {
        if (!value) throw new AssertionError(`expected ${inspect(value)} to be truthy`);
      });
      return true;
    },
  },
);

// Parts of the APIs Butter doesn't provide throw a clear error when used.
const roots = { bru, req, res, pm };
for (const path of unsupported) {
  const steps = path.split('.');
  let object = roots[steps[0]];
  for (const step of steps.slice(1, -1)) object = object?.[step];
  if (object === null || (typeof object !== 'object' && typeof object !== 'function')) continue;
  Object.defineProperty(object, steps[steps.length - 1], {
    get() {
      throw new Error(`${path} isn't supported in Butter scripts`);
    },
    configurable: true,
  });
}

// Reading a name an API object doesn't have throws, instead of giving
// undefined and failing somewhere later.
function strict(object, name) {
  return new Proxy(object, {
    get(target, key, receiver) {
      if (typeof key === 'symbol' || key in target || key === 'then' || key === 'toJSON') {
        return Reflect.get(target, key, receiver);
      }
      throw new TypeError(`${name}.${key} isn't available in Butter scripts`);
    },
  });
}

const globals = {
  console,
  setTimeout: (fn, ms, ...args) => addTimer(fn, ms, args, false),
  setInterval: (fn, ms, ...args) => addTimer(fn, ms, args, true),
  clearTimeout: clearTimer,
  clearInterval: clearTimer,
  atob,
  btoa,
  require: (name) => {
    throw new Error(`require(${inspect(name)}) isn't supported: Butter scripts can't load modules`);
  },
  req: strict(req, 'req'),
  res: res && strict(res, 'res'),
  vars,
  env,
  test,
  skip,
  expect,
  bru: strict(bru, 'bru'),
  pm: strict(pm, 'pm'),
  insomnia: strict(insomnia, 'insomnia'),
  postman: strict(postman, 'postman'),
  tests: legacyTests,
};
if (res) {
  Object.assign(globals, {
    responseBody: input.response.body,
    responseCode: { code: res.status, name: res.statusText },
    responseHeaders: Object.fromEntries(input.response.headers),
    responseTime: res.time,
  });
}
for (const [name, value] of Object.entries(globals)) {
  if (value !== undefined) {
    Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
  }
}
