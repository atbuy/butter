# Scripts and tests

## Checks without code

An assertion compares part of the response with what you expect. Add them on a request's Tests tab, or in its file:

<!-- demo: checks -->

```toml
assertions = [
  { check = "res.status", expect = "eq 200" },
  { check = "res.body.orders", expect = "length 3" },
]
```

[Assertions](assertions.md) has every operator.

A request can also keep part of its response in a variable, such as a token for the requests that follow:

```toml
captures = [
  { name = "token", from = "res.body.token" },
]
```

## Scripts

Scripts are JavaScript or Python, with the same API in both. They run before the request, after the response or as tests, and can belong to the collection, a folder or a single request.

In a `.butter` collection they are files beside the request:

| File                   | When it runs                 |
|------------------------|------------------------------|
| `create-order.pre.js`  | Before the request is sent   |
| `create-order.post.js` | After the response           |
| `create-order.test.js` | After the response, as tests |

Python scripts end in `.py` instead.

<!-- demo: files -->

`create-order.butter` is the request itself:

```toml
name = "Create order"
method = "POST"
url = "{{baseUrl}}/orders"

[body]
type = "json"
content = '''
{
  "sku": "TPS-001",
  "quantity": 3
}
'''
```

`create-order.pre.js` runs before the request is sent:

```js
req.setHeader("X-Request-Id", vars.interpolate("{{$guid}}"));
```

`create-order.test.js` tests the response:

```js
test("creates an open order", () => {
  expect(res.status).to.equal(201);
  expect(res.body.status).to.equal("open");
});

test("charges for every item", () => {
  const { quantity, total } = res.body;
  expect(total).to.equal(quantity * 24.5);
});
```

`create-order.test.py` has the same tests in Python:

```python
@test("creates an open order")
def _():
    assert res.status == 201
    assert res.body["status"] == "open"

@test("charges for every item")
def _():
    assert res.body["total"] == res.body["quantity"] * 24.5
```

<!-- end demo -->

`expect` works in Python too: `expect(res.status).to.equal(201)`. Everything scripts can use is listed for [JavaScript](javascript.md) and [Python](python.md).

## Tests that differ between environments

When only the expected value differs, put it in a variable of each environment. The same check then runs everywhere:

```toml
assertions = [
  { check = "res.body.orders", expect = "length {{orderCount}}" },
]
```

To keep requests out of one environment, such as those that change data in production, give them a tag in their file:

```toml
tags = ["writes"]
```

Then leave that tag out there:

```sh
butter test shop-api --env Production --exclude-tag writes
```

For a test that makes sense in one environment only, skip it in the others:

```js
test("returns the sample orders", () => {
  if (env.name !== "Staging") skip("only Staging has the sample orders");
  expect(res.body.orders[0].id).to.equal(1043);
});
```

Or in Python:

```python
@test("returns the sample orders")
def _():
    if env.name != "Staging":
        skip("only Staging has the sample orders")
    assert res.body["orders"][0]["id"] == 1043
```

If you rename the environment, change the name here too, or the test is skipped everywhere.

## Skipping a test

`skip("reason")` ends the test it is called in. The test neither passes nor fails: it's shown as skipped, with the reason, in the app, the terminal and every report. The reason can be left out.

Imported scripts can also skip a test with `test.skip("name", fn)` or `pm.test.skip("name", fn)`.

When a request has no assertions and all its tests are skipped, its status decides, as for a request without tests: 400 and above fails.

## Tests that can't fail

Some tests pass whatever the API answers: `expect(res).to.exist`, `res.status` with `gt 0`, or an `expect` in a `try` that swallows the error. The first test here is one of them:

```js
test("the order is there", () => {
  expect(res).to.exist;
});

test("the order is open", () => {
  expect(res.body.id).to.equal(1043);
  expect(res.body.status).to.equal("open");
});
```

`--check-tests` finds it:

<!-- demo: terminal -->

```sh
butter test shop-api/orders/get-order.butter --env local --check-tests
```

```output
Shop API · local

  ✗ GET     Get order  200 OK               1 ms      40 B
      ! no test notices when res.body.total is missing
      ✓ res.status eq 200
      ✗ “the order is there” can fail
        it passed on all 49 changed responses, so it can't notice a broken API
      ✓ the order is there
      ✓ the order is open

1 request: 0 passed, 1 failed · 352 ms
2 assertions: 1 passed, 1 failed
2 tests: 2 passed
```

<!-- end demo -->

After each response, Butter runs the request's assertions and JavaScript tests again on changed copies of it: another status, fields that are missing or have another type, other values, empty and longer lists, other headers. Nothing more is sent, and nothing the scripts save is kept. A test that passes on every copy fails the request.

Butter also warns, with a `!`, about changes that no test notices. That may be fine: not every field needs a test.

Tests that fail on the response as it is aren't judged, and while there are any, the warnings are left out. Python tests aren't either, as they aren't sandboxed. When a request's tests need more than 10 seconds for this, a note says so and none is called weak.

## Python

Python scripts can run in Butter's own environment, the project's `.venv`, the system's Python, a pyenv version, a conda environment or any interpreter you pick.

> [!WARNING]
> Python scripts aren't sandboxed: they can do anything your account can. Butter asks before it runs a collection's Python scripts for the first time. Allow only collections you trust.

## Help while you type

The editors complete and explain Butter's API and your variables. For everything else they use a language server you already have, such as Pyright, python-lsp-server or typescript-language-server. Butter never downloads one.

## The collection runner

Press `Ctrl+Shift+Enter`, or choose **Run** in a folder's menu, to run requests in the sidebar's order with their scripts and tests. You can:

- repeat the run, wait between requests, or send several at once
- stop at the first failure
- run once for each row of a CSV or JSON file, whose values fill `{{placeholders}}`
- open any result for its response, tests and logs
- run only the requests that failed again

To run the same tests from a terminal or a CI job, see [running tests in CI](ci.md).

## Sending several requests at once

Select requests in the sidebar with `Ctrl` or `Shift` and a click, or with `Shift+Down`, then press `Ctrl+Enter`. They are sent at the same time, and one tab shows each request's status, time and size, with bars that show what overlapped and what was slowest. Select a row for its response.

`Ctrl+Alt+Enter` sends the current request several times at once.

## Comparing two responses

To compare two responses, you can:

- select two requests in the sidebar and press `Ctrl+Enter`
- press `Ctrl+Alt+E` to send the current request in two environments
- press `Ctrl+Alt+6` to compare the response shown with the one from the last time you sent the request
- after sending three or more requests at once, select two of the results with `Ctrl` and a click, or with `Shift+Down`

The two are shown side by side, or in one column, with their differences marked. JSON is compared by its structure, so the order of its keys and its spacing don't count as differences. `Up` and `Down` go from one difference to the next.

Some fields change on every send, such as a timestamp. Choose **Ignore** on such a line and that field no longer counts for this request. What you ignore is kept in `.butter/local.json`, which Git ignores.
