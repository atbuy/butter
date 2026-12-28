// Checks assertions as crates/butter-core/src/assertions.rs does. The tests
// compare the two.

const Assertions = (() => {
  const VERBS = { eq: 'to equal', neq: 'not to equal', gt: 'to be greater than', gte: 'to be at least', lt: 'to be less than', lte: 'to be at most', in: 'to be one of', notIn: 'not to be one of', contains: 'to contain', notContains: 'not to contain', length: 'to have length', matches: 'to match', notMatches: 'not to match', startsWith: 'to start with', endsWith: 'to end with', between: 'to be between', isEmpty: 'to be empty', isNotEmpty: 'not to be empty', isNull: 'to be null', isUndefined: 'to be undefined', isDefined: 'to be defined', isTruthy: 'to be truthy', isFalsy: 'to be falsy', isJson: 'to be JSON (an object or a list)', isNumber: 'to be a number', isString: 'to be text', isBoolean: 'to be true or false', isArray: 'to be a list' };
  const isObj = v => v !== null && typeof v === 'object' && !Array.isArray(v);
  const show = v => JSON.stringify(v);
  const text = v => typeof v === 'string' ? v : show(v);
  const literal = s => {
    s = s.trim();
    if (s.length > 1 && s.startsWith("'") && s.endsWith("'")) return s.slice(1, -1);
    try { return JSON.parse(s); } catch { return s; }
  };
  const deep = (a, b) => {
    if (a === b) return true;
    if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((x, i) => deep(x, b[i]));
    if (isObj(a) && isObj(b)) { const k = Object.keys(a); return k.length === Object.keys(b).length && k.every(x => x in b && deep(a[x], b[x])); }
    return false;
  };
  const scalar = v => typeof v === 'number' || typeof v === 'boolean';
  const equal = (a, b) => {
    if (typeof a === 'string' && scalar(b)) return a.trim() === String(b);
    if (typeof b === 'string' && scalar(a)) return b.trim() === String(a);
    return deep(a, b);
  };
  const number = v => typeof v === 'number' ? v : typeof v === 'string' && v.trim() !== '' && !isNaN(v) ? Number(v) : null;
  const list = s => { const v = literal(s); return Array.isArray(v) ? v : s.split(',').map(literal); };
  const empty = v => v === null || v === '' || (Array.isArray(v) && !v.length) || (isObj(v) && !Object.keys(v).length);
  const len = v => typeof v === 'string' ? [...v].length : Array.isArray(v) ? v.length : isObj(v) ? Object.keys(v).length : null;

  function steps(path) {
    const out = []; let rest = path;
    while (rest) {
      let m = rest.match(/^\.([^.[\]]+)/) || rest.match(/^\["([^"]*)"\]/);
      if (m) out.push(m[1]);
      else if ((m = rest.match(/^\[(\d+)\]/))) out.push(Number(m[1]));
      else return null;
      rest = rest.slice(m[0].length);
    }
    return out;
  }
  function evaluate(target, res) {
    const bad = () => { throw Error(`\`${target}\` can't be checked: use res.status, res.responseTime, res.body with a path, or res.headers.name`); };
    if (target === 'res.status') return res.status;
    if (target === 'res.responseTime') return res.time;
    if (target.startsWith('res.headers')) {
      const s = steps(target.slice(11));
      const map = Object.fromEntries(Object.entries(res.headers).map(([k, v]) => [k.toLowerCase(), v]));
      if (!s || s.length > 1 || typeof s[0] === 'number') bad();
      return s.length ? map[s[0].toLowerCase()] : map;
    }
    const s = target.startsWith('res.body') ? steps(target.slice(8)) : null;
    if (!s) bad();
    let v;
    try { v = JSON.parse(res.body); } catch { if (!s.length) return res.body; throw Error('the response body is not JSON'); }
    for (const k of s) {
      if (typeof k === 'number') v = Array.isArray(v) ? v[k] : undefined;
      else if (isObj(v)) v = Object.hasOwn(v, k) ? v[k] : undefined;
      else if (k === 'length' && (Array.isArray(v) || typeof v === 'string')) v = len(v);
      else v = undefined;
      if (v === undefined) return undefined;
    }
    return v;
  }
  function compare(op, a, s) {
    if (op === 'isUndefined') return a === undefined;
    if (op === 'isDefined') return a !== undefined;
    if (a === undefined) return ['neq', 'notIn', 'notContains', 'notMatches', 'isFalsy', 'isEmpty'].includes(op);
    const want = literal(s);
    const nums = () => {
      const x = number(a), y = number(want);
      if (x === null) throw Error(`${show(a)} is not a number`);
      if (y === null) throw Error(`\`${s}\` is not a number`);
      return [x, y];
    };
    const has = () => Array.isArray(a) ? a.some(i => equal(i, want)) : isObj(a) ? text(want) in a : text(a).includes(text(want));
    const re = () => {
      let src = typeof want === 'string' ? want : s;
      if (src.length > 1 && src.startsWith('/') && src.endsWith('/')) src = src.slice(1, -1);
      try { return new RegExp(src); } catch { throw Error(`\`${s}\` is not a valid pattern`); }
    };
    switch (op) {
      case 'eq': return equal(a, want);
      case 'neq': return !equal(a, want);
      case 'gt': { const [x, y] = nums(); return x > y; }
      case 'gte': { const [x, y] = nums(); return x >= y; }
      case 'lt': { const [x, y] = nums(); return x < y; }
      case 'lte': { const [x, y] = nums(); return x <= y; }
      case 'in': return list(s).some(i => equal(a, i));
      case 'notIn': return !list(s).some(i => equal(a, i));
      case 'contains': return has();
      case 'notContains': return !has();
      case 'length': {
        if (!/^\+?\d+$/.test(text(want).trim())) throw Error(`\`${s}\` is not a length`);
        if (len(a) === null) throw Error(`${show(a)} has no length`);
        return len(a) === Number(text(want));
      }
      case 'matches': return re().test(text(a));
      case 'notMatches': return !re().test(text(a));
      case 'startsWith': return text(a).startsWith(text(want));
      case 'endsWith': return text(a).endsWith(text(want));
      case 'between': {
        const b = list(s).map(number).filter(n => n !== null);
        if (b.length !== 2) throw Error(`\`${s}\` isn't two numbers, such as \`1, 10\``);
        const n = number(a);
        if (n === null) throw Error(`${show(a)} is not a number`);
        return b[0] <= n && n <= b[1];
      }
      case 'isEmpty': return empty(a);
      case 'isNotEmpty': return !empty(a);
      case 'isNull': return a === null;
      case 'isTruthy': return !!a;
      case 'isFalsy': return !a;
      case 'isJson': return typeof a === 'object' && a !== null;
      case 'isNumber': return typeof a === 'number';
      case 'isString': return typeof a === 'string';
      case 'isBoolean': return typeof a === 'boolean';
      case 'isArray': return Array.isArray(a);
    }
  }
  function split(value) {
    value = value.trim();
    const m = value.match(/^(\S+)\s*([\s\S]*)$/);
    return m && Object.hasOwn(VERBS, m[1]) ? [m[1], m[2].trim()] : ['eq', value];
  }
  /** Whether `target` in the response is as `value` says, and why not. */
  function check(target, value, res) {
    const [op, want] = split(value);
    try {
      const a = evaluate(target.trim(), res);
      if (compare(op, a, want)) return { passed: true };
      return { passed: false, message: `expected ${a === undefined ? 'undefined' : show(a)} ${VERBS[op]}${op.startsWith('is') ? '' : ' ' + show(literal(want))}` };
    } catch (e) { return { passed: false, message: e.message }; }
  }
  return { check, operators: Object.keys(VERBS) };
})();
if (typeof module !== 'undefined') module.exports = Assertions;
