
// expect(value): chained checks, such as expect(res.status).to.equal(200).
// Unknown words in a chain throw, so a typo never passes silently.

class AssertionError extends Error {
  constructor(message, details) {
    super(message);
    this.name = 'AssertionError';
    if (details) {
      this.hasExpected = true;
      this.expected = details.expected;
      this.actual = details.actual;
    }
  }
}

const typeOf = (value) => Object.prototype.toString.call(value).slice(8, -1).toLowerCase();

function deepEqual(a, b, seen = []) {
  if (Object.is(a, b)) return true;
  if (typeof a === 'number' && typeof b === 'number') return a === b;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false;
  const type = typeOf(a);
  if (type !== typeOf(b)) return false;
  if (type === 'date') return a.getTime() === b.getTime();
  if (type === 'regexp') return String(a) === String(b);
  if (seen.some(([x, y]) => x === a && y === b)) return true;
  seen.push([a, b]);
  if (type === 'map' || type === 'set') {
    if (a.size !== b.size) return false;
    const others = [...b];
    return [...a].every((x) => others.some((y) => deepEqual(x, y, seen)));
  }
  const keys = Object.keys(a);
  if (keys.length !== Object.keys(b).length) return false;
  return keys.every((k) => hasOwn(b, k) && deepEqual(a[k], b[k], seen));
}

function sizeOf(value) {
  if (typeof value === 'string' || Array.isArray(value)) return value.length;
  if (value instanceof Map || value instanceof Set) return value.size;
  if (value && typeof value.length === 'number') return value.length;
  throw new TypeError(`${inspect(value)} has no length`);
}

// Follows a path such as `a.b[0]`; `has` says whether the last step exists.
function nested(object, path) {
  const steps = pathSteps(path);
  let value = object;
  for (let i = 0; i < steps.length; i++) {
    if (value === null || value === undefined || !(steps[i] in Object(value))) {
      return { has: false, value: undefined };
    }
    value = value[steps[i]];
  }
  return { has: true, value };
}

function Assertion(subject, message) {
  this._self = this;
  this._subject = subject;
  this._flags = { message };
}
const proto = Assertion.prototype;

// Wraps an assertion so that reading a word it doesn't know throws.
function guard(target) {
  return new Proxy(target, {
    get(object, key, receiver) {
      if (typeof key === 'symbol' || key in object || key === 'then' || key === 'toJSON') {
        return Reflect.get(object, key, receiver);
      }
      throw new TypeError(`expect(…).${key} isn't a check Butter knows`);
    },
  });
}

function expect(subject, message) {
  return guard(new Assertion(subject, message));
}
expect.fail = (message) => {
  throw new AssertionError(message === undefined ? 'expect.fail() was called' : String(message));
};

// Passes when `ok`, or fails with "expected <subject> to <what>". `.not`
// turns it around.
function check(a, ok, what, details) {
  const negate = Boolean(a._flags.negate);
  if (Boolean(ok) !== negate) return;
  let text = `expected ${inspect(a._subject)} to ${negate ? 'not ' : ''}${what()}`;
  if (a._flags.message) text = `${a._flags.message}: ${text}`;
  throw new AssertionError(text, details);
}

const getter = (names, fn) => {
  for (const name of [].concat(names)) Object.defineProperty(proto, name, { get: fn, configurable: true });
};
// A word that checks on its own, such as `.true`.
const property = (names, fn) =>
  getter(names, function () {
    fn.call(this._self);
    return this;
  });
// A word that takes arguments, such as `.equal(1)`.
const method = (names, fn) => {
  for (const name of [].concat(names)) {
    proto[name] = function (...args) {
      fn.apply(this._self, args);
      return this;
    };
  }
};
// A word that is both: `.length.above(2)` and `.length(3)`, `.include(x)`
// and `.include.members([…])`.
const chainable = (names, fn, chain) =>
  getter(names, function () {
    const self = this._self;
    if (chain) chain.call(self);
    let wrapped;
    const call = (...args) => {
      fn.apply(self, args);
      return wrapped;
    };
    delete call.length;
    delete call.name;
    Object.setPrototypeOf(call, self);
    wrapped = guard(call);
    return wrapped;
  });

getter(['to', 'be', 'been', 'is', 'that', 'which', 'and', 'has', 'have', 'with', 'at', 'of', 'same', 'but', 'does', 'still', 'also'], function () {
  return this;
});
// Words that change how the next check works.
const flag = (name, value) =>
  getter(name, function () {
    this._self._flags[name === 'all' ? 'any' : name] = value;
    return this;
  });
flag('deep', true);
flag('nested', true);
flag('own', true);
flag('any', true);
flag('all', false);
getter('not', function () {
  this._self._flags.negate = !this._self._flags.negate;
  return this;
});

const same = (a, x, y) => (a._flags.deep ? deepEqual(x, y) : x === y || (Number.isNaN(x) && Number.isNaN(y)));

// The number a comparison looks at: the length after `.length`.
function measured(a) {
  const value = a._flags.doLength ? sizeOf(a._subject) : a._subject;
  if (typeof value !== 'number' && typeOf(value) !== 'date') {
    throw new TypeError(`expected ${inspect(value)} to be a number or a date`);
  }
  return value;
}
const compared = (a, value, what) => `${a._flags.doLength ? `have a length ${what} (it is ${value})` : `be ${what}`}`;

property('ok', function () {
  if (this._subject?.[RESPONSE]) statusCheck(this, (s) => s === 200, 'be OK (status 200)');
  else check(this, this._subject, () => 'be truthy');
});
property('true', function () {
  check(this, this._subject === true, () => 'be true');
});
property('false', function () {
  check(this, this._subject === false, () => 'be false');
});
property('null', function () {
  check(this, this._subject === null, () => 'be null');
});
property('undefined', function () {
  check(this, this._subject === undefined, () => 'be undefined');
});
property('NaN', function () {
  check(this, Number.isNaN(this._subject), () => 'be NaN');
});
property('finite', function () {
  check(this, Number.isFinite(this._subject), () => 'be a finite number');
});
property('exist', function () {
  check(this, this._subject !== null && this._subject !== undefined, () => 'exist');
});
property('empty', function () {
  const s = this._subject;
  const type = typeOf(s);
  let size;
  if (typeof s === 'string' || Array.isArray(s)) size = s.length;
  else if (type === 'map' || type === 'set') size = s.size;
  else if (type === 'object') size = Object.keys(s).length;
  else throw new TypeError(`.empty needs a string, array, map, set or object, not ${inspect(s)}`);
  check(this, size === 0, () => 'be empty');
});

method(['equal', 'equals', 'eq'], function (expected) {
  const value = this._flags.doLength ? sizeOf(this._subject) : this._subject;
  const what = this._flags.doLength ? 'have a length of' : this._flags.deep ? 'deeply equal' : 'equal';
  check(this, same(this, value, expected), () => `${what} ${inspect(expected)}`, { expected, actual: value });
});
method(['eql', 'eqls'], function (expected) {
  check(this, deepEqual(this._subject, expected), () => `deeply equal ${inspect(expected)}`, {
    expected,
    actual: this._subject,
  });
});
method(['above', 'gt', 'greaterThan'], function (n) {
  const v = measured(this);
  check(this, v > n, () => compared(this, v, `above ${inspect(n)}`));
});
method(['least', 'gte', 'greaterThanOrEqual'], function (n) {
  const v = measured(this);
  check(this, v >= n, () => compared(this, v, `at least ${inspect(n)}`));
});
method(['below', 'lt', 'lessThan'], function (n) {
  const v = measured(this);
  check(this, v < n, () => compared(this, v, `below ${inspect(n)}`));
});
method(['most', 'lte', 'lessThanOrEqual'], function (n) {
  const v = measured(this);
  check(this, v <= n, () => compared(this, v, `at most ${inspect(n)}`));
});
method('within', function (low, high) {
  const v = measured(this);
  check(this, v >= low && v <= high, () => compared(this, v, `within ${inspect(low)}..${inspect(high)}`));
});
method(['closeTo', 'approximately'], function (n, delta) {
  check(this, Math.abs(this._subject - n) <= delta, () => `be within ${inspect(delta)} of ${inspect(n)}`);
});

chainable(['a', 'an'], function (type) {
  const wanted = lower(type);
  const article = /^[aeiou]/.test(wanted) ? 'an' : 'a';
  check(this, typeOf(this._subject) === wanted, () => `be ${article} ${wanted}`, {
    expected: wanted,
    actual: typeOf(this._subject),
  });
});
method(['instanceof', 'instanceOf'], function (constructor) {
  check(this, this._subject instanceof constructor, () => `be an instance of ${constructor?.name || inspect(constructor)}`);
});
method('oneOf', function (list) {
  check(this, list.some((x) => same(this, this._subject, x)), () => `be one of ${inspect(list)}`);
});
method(['satisfy', 'satisfies'], function (fn) {
  check(this, fn(this._subject), () => `satisfy ${inspect(fn)}`);
});

chainable(
  ['include', 'includes', 'contain', 'contains'],
  function (value) {
    const s = this._subject;
    let ok;
    if (typeof s === 'string') ok = s.includes(String(value));
    else if (Array.isArray(s)) ok = s.some((x) => same(this, x, value));
    else if (s instanceof Set || s instanceof Map) ok = [...s.values()].some((x) => same(this, x, value));
    else if (s !== null && typeof s === 'object') {
      if (value === null || typeof value !== 'object') {
        throw new TypeError(`.include on an object needs an object of properties, not ${inspect(value)}`);
      }
      ok = Object.keys(value).every((k) => k in s && same(this, s[k], value[k]));
    } else {
      throw new TypeError(`.include needs a string, array, set, map or object, not ${inspect(s)}`);
    }
    check(this, ok, () => `include ${inspect(value)}`);
  },
  function () {
    this._flags.contains = true;
  },
);
method('string', function (text) {
  check(this, String(this._subject).includes(text), () => `contain ${inspect(text)}`);
});
method(['match', 'matches'], function (pattern) {
  check(this, pattern.test(String(this._subject)), () => `match ${pattern}`);
});

const lengthOf = function (n) {
  const size = sizeOf(this._subject);
  check(this, size === n, () => `have a length of ${n} (it is ${size})`, { expected: n, actual: size });
};
chainable('length', lengthOf, function () {
  this._flags.doLength = true;
});
method('lengthOf', lengthOf);

const hasProperty = function (name, ...value) {
  const s = this._subject;
  const f = this._flags;
  if (s === null || s === undefined) throw new TypeError(`${inspect(s)} has no properties`);
  let has;
  let found;
  if (f.nested) ({ has, value: found } = nested(s, name));
  else {
    has = f.own ? hasOwn(Object(s), name) : name in Object(s);
    found = has ? s[name] : undefined;
  }
  const kind = `${f.deep ? 'deep ' : ''}${f.own ? 'own ' : ''}${f.nested ? 'nested ' : ''}property ${inspect(name)}`;
  if (value.length) {
    const [expected] = value;
    check(this, has && same(this, found, expected), () => `have ${kind} of ${inspect(expected)}${has ? ` (it is ${inspect(found)})` : ''}`, {
      expected,
      actual: found,
    });
  } else {
    check(this, has, () => `have ${kind}`);
  }
  this._subject = found;
};
method('property', hasProperty);
method(['ownProperty', 'haveOwnProperty'], function (...args) {
  this._flags.own = true;
  hasProperty.apply(this, args);
});
method('nestedProperty', function (...args) {
  this._flags.nested = true;
  hasProperty.apply(this, args);
});

method(['keys', 'key'], function (...args) {
  let wanted = args;
  if (args.length === 1 && Array.isArray(args[0])) [wanted] = args;
  else if (args.length === 1 && args[0] !== null && typeof args[0] === 'object') wanted = Object.keys(args[0]);
  wanted = wanted.map(String);
  const s = this._subject;
  const actual = s instanceof Map || s instanceof Set ? [...s.keys()].map(String) : Object.keys(Object(s));
  const f = this._flags;
  let ok;
  let kind;
  if (f.any) [ok, kind] = [wanted.some((k) => actual.includes(k)), 'any of the keys'];
  else if (f.contains) [ok, kind] = [wanted.every((k) => actual.includes(k)), 'the keys'];
  else [ok, kind] = [wanted.length === actual.length && wanted.every((k) => actual.includes(k)), 'exactly the keys'];
  check(this, ok, () => `have ${kind} ${wanted.map((k) => inspect(k)).join(', ')}`);
});
method('members', function (list) {
  const s = this._subject;
  if (!Array.isArray(s) || !Array.isArray(list)) throw new TypeError('.members needs two arrays');
  const inSubject = (x) => s.some((y) => same(this, x, y));
  const ok = this._flags.contains
    ? list.every(inSubject)
    : list.length === s.length && list.every(inSubject) && s.every((x) => list.some((y) => same(this, x, y)));
  check(this, ok, () => `${this._flags.contains ? 'include the members' : 'have the same members as'} ${inspect(list)}`);
});

method(['throw', 'throws', 'Throw'], function (expected, message) {
  const fn = this._subject;
  if (typeof fn !== 'function') throw new TypeError(`.throw needs a function, not ${inspect(fn)}`);
  let threw = false;
  let error;
  try {
    fn();
  } catch (e) {
    threw = true;
    error = e;
  }
  if (typeof expected === 'string' || expected instanceof RegExp) [expected, message] = [undefined, expected];
  const text = error instanceof Error ? error.message : String(error);
  let ok = threw;
  if (ok && typeof expected === 'function') ok = error instanceof expected;
  if (ok && typeof message === 'string') ok = text.includes(message);
  if (ok && message instanceof RegExp) ok = message.test(text);
  const kind = typeof expected === 'function' ? `throw ${expected.name || 'an error'}` : 'throw';
  const with_ = message === undefined ? '' : ` with a message matching ${inspect(message)}`;
  check(this, ok, () => `${kind}${with_}${threw ? ` (it threw ${inspect(error)})` : ''}`);
  this._subject = error;
});

// Checks on a response: expect(res).to.have.status(200).
function response(a) {
  const r = a._subject?.[RESPONSE];
  if (!r) throw new TypeError(`expected a response, not ${inspect(a._subject)}`);
  return r;
}
function statusCheck(a, test, what) {
  const r = response(a);
  check(a, test(r.status), () => what);
}
method('status', function (code) {
  const r = response(this);
  if (typeof code === 'string') {
    check(this, r.statusText === code, () => `have status ${inspect(code)}`, { expected: code, actual: r.statusText });
  } else {
    check(this, r.status === code, () => `have status ${code}`, { expected: code, actual: r.status });
  }
});
const statuses = {
  success: [(s) => s >= 200 && s < 300, 'be a success (2xx)'],
  info: [(s) => s >= 100 && s < 200, 'be informational (1xx)'],
  redirection: [(s) => s >= 300 && s < 400, 'be a redirection (3xx)'],
  clientError: [(s) => s >= 400 && s < 500, 'be a client error (4xx)'],
  serverError: [(s) => s >= 500 && s < 600, 'be a server error (5xx)'],
  error: [(s) => s >= 400 && s < 600, 'be an error (4xx or 5xx)'],
  accepted: [(s) => s === 202, 'be accepted (202)'],
  badRequest: [(s) => s === 400, 'be a bad request (400)'],
  unauthorized: [(s) => s === 401, 'be unauthorized (401)'],
  forbidden: [(s) => s === 403, 'be forbidden (403)'],
  notFound: [(s) => s === 404, 'be not found (404)'],
  rateLimited: [(s) => s === 429, 'be rate limited (429)'],
};
for (const [name, [test, what]] of Object.entries(statuses)) {
  property(name, function () {
    statusCheck(this, test, what);
  });
}
method('header', function (name, ...value) {
  const r = response(this);
  const found = r.headers.find(([n]) => lower(n) === lower(name));
  if (value.length) {
    const [expected] = value;
    check(this, found && found[1] === expected, () => `have header ${inspect(name)} of ${inspect(expected)}`, {
      expected,
      actual: found?.[1],
    });
  } else {
    check(this, found, () => `have header ${inspect(name)}`);
  }
});
const parseBody = (r) => {
  try {
    return { ok: true, value: JSON.parse(r.body) };
  } catch {
    return { ok: false };
  }
};
property('json', function () {
  check(this, parseBody(response(this)).ok, () => 'have a JSON body');
});
method(['body', 'withBody'], function (...expected) {
  const r = response(this);
  if (!expected.length) {
    check(this, r.body.length > 0, () => 'have a body');
    return;
  }
  const [want] = expected;
  if (want instanceof RegExp) check(this, want.test(r.body), () => `have a body matching ${want}`);
  else if (typeof want === 'string') check(this, r.body === want, () => `have the body ${inspect(want)}`, { expected: want, actual: r.body });
  else {
    const body = parseBody(r);
    check(this, body.ok && deepEqual(body.value, want), () => `have the body ${inspect(want)}`, { expected: want, actual: body.value });
  }
});
method('jsonBody', function (...args) {
  const body = parseBody(response(this));
  if (!args.length || !body.ok) {
    check(this, body.ok, () => 'have a JSON body');
    return;
  }
  const [path, ...value] = args;
  if (typeof path !== 'string') {
    check(this, deepEqual(body.value, path), () => `have the JSON body ${inspect(path)}`, { expected: path, actual: body.value });
    return;
  }
  const { has, value: found } = nested(body.value, path);
  if (value.length) {
    check(this, has && deepEqual(found, value[0]), () => `have ${inspect(value[0])} at ${inspect(path)} in its body`, {
      expected: value[0],
      actual: found,
    });
  } else {
    check(this, has, () => `have ${inspect(path)} in its body`);
  }
});
