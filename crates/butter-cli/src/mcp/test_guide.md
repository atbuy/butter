# Writing tests in Butter

A test is worth having when it fails once the API breaks. Tests copied from a response only say that nothing changed, bugs included.

## Steps

1. Find out what the API should do: `get_specification`, the API's code, or the user. Note the status, content type, required fields, their types and limits.
2. Read the request with `get_request`. Keep the checks that are still right.
3. Send it with `send_request`, if you may, to see that it works at all.
4. Look at the answer's `specification` line, and compare the response with step 1 yourself: the check knows types and formats, not rules such as totals. When they differ, tell the user what you expected and what came. Don't write a test that accepts the difference.
5. Write the tests with `set_tests`, then run them with `run_tests`.
6. Call `check_tests`: it finds tests that would pass whatever the API answers. Correct those. `list_untested` says which operations are left.
7. Tell the user what is tested, what isn't, and what is unconfirmed.

When a response is all you have, put this above the tests that rest on it, and tell the user:

```js
// Unconfirmed: written from a response, not from the specification.
```

## What to check

- The exact status: `201` for a create, not "below 400".
- The content type.
- Required fields and their types, and values the request itself decides, such as the quantity that was ordered.
- Rules: totals add up, a list keeps to its limit, dates are in order, only the filtered status comes back.
- That private fields, such as a password, aren't in the response.

Don't check values that change by themselves (ids, times, counts of shared data) or that a list has an exact length unless the test made its data. Don't check the response time unless there is an agreed limit. Never put a secret or token in a test: use a variable.

## Assertions

Simple checks on one value. Each has a `check` and an `expect`:

| check | expect |
|---|---|
| `res.status` | `eq 201` |
| `res.headers.content-type` | `startsWith application/json` |
| `res.body.id` | `isNumber` |
| `res.body.items.length` | `between 1, 20` |
| `res.body.status` | `in ["open", "paid"]` |
| `res.body.password` | `isUndefined` |

Paths go into JSON: `res.body.items[0].id`, `res.body["any key"]`. A value can use `{{variables}}`.

Operators: `eq` `neq` `gt` `gte` `lt` `lte` `in` `notIn` `contains` `notContains` `length` `matches` `notMatches` `startsWith` `endsWith` `between` `isEmpty` `isNotEmpty` `isNull` `isUndefined` `isDefined` `isTruthy` `isFalsy` `isJson` `isNumber` `isString` `isBoolean` `isArray`

## JavaScript tests

For rules over several values:

```js
test("the total is the sum of the items", () => {
  const sum = res.body.items.reduce((all, item) => all + item.price * item.quantity, 0);
  expect(res.body.total).to.be.closeTo(sum, 0.001);
});

test("every order is open", () => {
  expect(res.body.orders).to.be.an("array").that.is.not.empty;
  for (const order of res.body.orders) expect(order.status).to.equal("open");
});
```

- `res.status`, `res.headers`, `res.body` (parsed when it is JSON) and `req` are there. `vars.get("name")` reads a variable.
- `expect` has the usual checks: `equal`, `eql`, `above`, `least`, `below`, `most`, `closeTo`, `within`, `a`, `include`, `match`, `property`, `members`, `keys`, `empty`, `not`, `deep`.
- A test over a list passes on an empty one: check first that it has something in it.
- Name a test after the rule it checks. One rule for each test.
- Scripts can't use files, the network or `require`. Python tests can't be written here.
