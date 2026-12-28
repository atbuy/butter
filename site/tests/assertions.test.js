// Every kind of assertion on every kind of value, against the real command.
const test = require('node:test');
const assert = require('node:assert/strict');
const Assertions = require('../demos/assertions.js');
const { quote } = require('../demos/toml.js');
const { serve, collection } = require('./butter.js');

const response = {
  status: 201,
  headers: { 'Content-Type': 'application/json', 'X-Num': '5' },
  body: JSON.stringify({ status: 'open', quantity: 3, total: 73.5, none: null, yes: true, zero: 0, empty: '', tags: ['a', 'b', 3], big: [], o: { k: 1 }, n: '42', orders: [{ id: 1043, total: 73.5 }] }),
};
const targets = [
  ...['res.status', 'res.headers.content-type', 'res.headers["X-Num"]', 'res.body', 'res.nope'],
  ...['status', 'quantity', 'total', 'none', 'yes', 'zero', 'empty', 'tags', 'tags.length', 'tags[1]', 'big', 'o', 'n', 'missing', 'orders[0].total', 'status.length'].map(path => `res.body.${path}`),
];
const values = [
  ...['eq 201', '201', 'eq open', "eq 'open'", 'eq "open"', 'eq null', 'eq true', 'neq 3', 'gt 10', 'gte 3', 'lt 100', 'lte 0', ''],
  ...['in 3, open, 42', 'in [3, 73.5]', 'notIn a, b', 'contains a', 'contains 3', 'contains k', 'notContains pen', 'length 3', 'length x'],
  ...['matches ^o.*n$', 'matches /\\d+/', 'notMatches z', 'matches (', 'startsWith o', 'endsWith n', 'between 1, 50', 'between 5'],
  ...['isEmpty', 'isNotEmpty', 'isNull', 'isUndefined', 'isDefined', 'isTruthy', 'isFalsy', 'isJson', 'isNumber', 'isString', 'isBoolean', 'isArray'],
];

test('assertions agree with butter', async t => {
  for (const operator of Assertions.operators) assert.ok(values.some(value => value.split(' ')[0] === operator), `${operator} is not tested`);

  const url = await serve(t, () => response);
  const { write, run } = collection(t, url);
  const cases = targets.flatMap(check => values.map(expect => ({ check, expect })));
  write(`name = "A"\nmethod = "GET"\nurl = "{{baseUrl}}"\nassertions = [\n${cases.map(c => `  { check = ${quote(c.check)}, expect = ${quote(c.expect)} },\n`).join('')}]\n`);
  const { stdout } = await run('test', '.', '--env', 'ci', '-r', 'json');

  const find = value => {
    if (Array.isArray(value) && value[0]?.target) return value;
    return value && typeof value === 'object' ? Object.values(value).map(find).find(Boolean) : undefined;
  };
  const real = find(JSON.parse(stdout));
  assert.equal(real.length, cases.length);
  // The demo leaves out the pattern parser's drawing of where it stopped.
  const first = message => message?.replace(/(is not a valid pattern): [\s\S]*/, '$1') ?? null;
  cases.forEach(({ check, expect }, i) => {
    const mine = Assertions.check(check, expect, response);
    assert.deepEqual({ passed: mine.passed, message: mine.message ?? null }, { passed: real[i].passed, message: first(real[i].message) }, `${check} ${expect}`);
  });
});
