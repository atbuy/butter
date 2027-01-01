# Script API for Python

Everything Butter gives a script in `.py` files, beside Python itself. The same API is there [for JavaScript](javascript.md). To see scripts at work, start with [Scripts and tests](scripts.md).

```python
@test("lists open orders")
def _():
    expect(res.status).to.equal(200)
    assert len(res.body["orders"]) > 0
    vars.set("firstId", res.body["orders"][0]["id"])
```

Python scripts aren't sandboxed, so Butter asks before it runs a collection's scripts for the first time. Each has 10 seconds.

Names that are words of Python itself end in `_`, such as `not_` and `and_`.

<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->

## Tests and other functions

### `test(name, fn=None)`

Adds a test. Use it as `@test("name")` above a function, as `@test` alone (the function's name is the test's), or as `test("name", fn)`. Async functions are awaited.

### `skip(reason=None)`

Ends the test it is called in, which then counts as skipped, with the reason if you give one: it neither passes nor fails.

### `expect(value, message=None)`

Starts a check of `value`, such as `expect(res.status).to.equal(200)`. A failed check fails the test it is in, or the script.

### `interpolate(value)`

Fills in the `{{placeholders}}` of text, or of every string in data.

## Checks: `expect`

Checks follow `expect(value)`, joined with dots. These words only make a check read better: `to`, `be`, `been`, `is_`, `that`, `which`, `and_`, `has`, `have`, `with_`, `at`, `of`, `same`, `but`, `does`, `still`, `also`.

### `.not_`

Turns the checks after it around.

### `.deep`

Compares by value in `equal`.

### `.ok`

Checks the value is truthy; for a response, that its status is 200.

### `.true`

Checks the value is `True`.

### `.false`

Checks the value is `False`.

### `.none`

Checks the value is `None`.

Also written `null`.

### `.exist`

Checks the value isn't `None`.

### `.empty`

Checks text, a list or a dict has nothing in it.

### `.nan`

Checks the value is NaN.

### `.json`

Checks a response's body is JSON.

### `.equal(expected)`

Checks the value equals `expected`.

Also written `equals`, `eq`, `eql`.

### `.above(n)`

Checks the value, or its length after `length`, is above `n`.

Also written `gt`, `greater_than`.

### `.least(n)`

Checks the value is at least `n`.

Also written `gte`.

### `.below(n)`

Checks the value is below `n`.

Also written `lt`, `less_than`.

### `.most(n)`

Checks the value is at most `n`.

Also written `lte`.

### `.within(low, high)`

Checks the value is from `low` to `high`, both included.

### `.close_to(n, delta)`

Checks the value is within `delta` of `n`.

Also written `approximately`.

### `.a(kind)`

Checks the value's type: a class such as `dict`, or a name such as `"string"`, `"number"`, `"list"` or `"none"`.

Also written `an`, `instance_of`.

### `.one_of(options)`

Checks the value is one of `options`.

### `.satisfy(check)`

Checks `check(value)` returns something truthy.

### `.string(text)`

Checks the value holds `text`.

### `.match(pattern)`

Checks text matches a regular expression.

Also written `matches`.

### `.length(n)`

Checks the length is `n`; as a word, `length.above(2)` checks the length.

### `.length_of(n)`

Checks the length is `n`.

### `.include(item)`

Checks text holds `item`, a list has it, or a dict has its keys and values.

Also written `includes`, `contain`, `contains`.

### `.members(items)`

Checks a list has the same members as `items`, in any order; after `include`, that it has them.

### `.keys(*names)`

Checks a dict has the keys.

Also written `key`.

### `.property(path, value=…)`

Checks the value has a key or attribute at a path such as `"a.b[0]"`, and with `value`, that it holds it.

### `.raises(kind=Exception, pattern=None)`

Checks a function raises `kind`, with a message matching `pattern` when given.

Also written `throw`.

### `.status(code)`

Checks a response's status code.

### `.header(name, value=…)`

Checks a response has a header, and with `value`, its value.

### `.body(expected)`

Checks a response's body, as data or text.

### `.json_body(path=…, value=…)`

Checks a response's JSON body has a path, and with `value`, its value there.

## The request: `req`

The request about to be sent. Changes a pre-request script makes to it are sent.

### `req.name`

The request's name.

### `req.method`

The method, such as `GET`. Can be set.

### `req.url`

The URL, with its `{{placeholders}}`. Can be set.

### `req.headers`

The headers, as a dict. Names match ignoring case in the methods.

### `req.body`

The body: JSON as data, a form as a dict of fields, other bodies as text. Can be set.

### `req.timeout`

The time limit in milliseconds, or `None`.

### `req.max_redirects`

How many redirects are followed, or `None`.

### `req.get_header(name, default=None)`

A header's value, by name in any case.

### `req.set_header(name, value)`

Sets a header, replacing one with the same name in any case.

### `req.set_headers(headers)`

Replaces all the headers with those of a dict.

### `req.delete_header(name)`

Removes a header.

### `req.set_timeout(ms)`

Sets the time limit for this send, in milliseconds.

### `req.set_max_redirects(count)`

Sets how many redirects are followed; 0 follows none.

## The response: `res`

The response. Called with a path, it reads the body: `res("items[0].id")`. There is none before the request is sent.

### `res.status`

The status code, such as 200.

### `res.status_text`

The status text, such as `OK`.

### `res.headers`

The headers, by lower-case name. `set-cookie` is a list.

### `res.body`

The body: JSON as data, anything else as text.

### `res.time`

How long the response took, in milliseconds.

### `res.size`

The body's size in bytes.

### `res.get_header(name, default=None)`

A header's value, by name in any case.

### `res.text()`

The body as text.

### `res.json()`

The body parsed as JSON; raises `ValueError` when it isn't JSON.

## Variables: `vars`

Variables: reads what `{{name}}` gives, and sets values that last for the rest of the run.

### `vars.get(name, default=None)`

What `{{name}}` would give: a value set in this run, the data row's, the request's, its folders', the environment's or the collection's. `vars["name"]` reads it too.

### `vars.set(name, value)`

Sets a value for the rest of the run, above every other. `vars["name"] = value` sets it too.

### `vars.has(name)`

Whether `{{name}}` has a value; `"name" in vars` asks the same.

### `vars.unset(name)`

Removes a value set in this run.

### `vars.interpolate(value)`

Fills in the `{{placeholders}}` of text, or of every string in data.

### `vars.to_dict()`

Every variable and its value.

### `vars.collection(name)`

A collection variable's value.

### `vars.folder(name)`

A folder variable's value.

### `vars.request(name)`

A request variable's value.

### `vars.process(name)`

A variable of Butter's own process environment.

### `vars.clear()`

Removes every value set in this run.

## The environment: `env`

The chosen environment's variables.

### `env.name`

The environment's name, or `None`.

### `env.get(name, default=None)`

An environment variable's value. `env["name"]` reads it too.

### `env.set(name, value, persist=False)`

Sets an environment variable for this run. With `persist=True` it is saved to the environment's file, or the secret store for a secret.

### `env.has(name)`

Whether the environment has the variable.

### `env.unset(name, persist=False)`

Removes an environment variable, from its file too with `persist=True`.

### `env.to_dict()`

The environment's variables and their values.

## The collection run: `runner`

The collection run this send is in.

### `runner.iteration`

The round of the run, from 0.

### `runner.iterations`

How many rounds the run has.

### `runner.data`

The data file's row for this round, as a dict.

### `runner.skip_request()`

Skips this request: it isn't sent. In a pre-request script.

### `runner.stop()`

Stops the collection run after this request.

### `runner.set_next_request(name)`

The request to run next, by name; `None` stops the run.

## The collection: `collection`

The collection.

### `collection.name`

The collection's name.

### `collection.dir`

The collection's folder.

## Logs: `console`

Writes lines to the request's logs.

### `console.log(...values)`

Writes a line to the logs. Data is written as indented JSON.

### `console.info(...values)`

Writes an info line to the logs.

### `console.warn(...values)`

Writes a warning to the logs.

### `console.error(...values)`

Writes an error line to the logs.

### `console.debug(...values)`

Writes a debug line to the logs.

<!-- End of the part written from Butter's code -->
