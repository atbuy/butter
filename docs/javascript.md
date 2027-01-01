# Script API for JavaScript

Everything Butter gives a script in `.js` files, beside JavaScript itself. The same API is there [for Python](python.md). To see scripts at work, start with [Scripts and tests](scripts.md).

```js
test("lists open orders", () => {
  expect(res.status).to.equal(200);
  expect(res.body.orders).to.have.length.above(0);
  vars.set("firstId", res.body.orders[0].id);
});
```

Scripts run in a sandbox: they can't read files, use the network or start programs. Each has 10 seconds and 256 MiB of memory.

<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->

## Tests and other functions

### `test(name, fn)`

Adds a test named `name`: it passes when `fn` returns, or its promise resolves, without throwing.

### `skip(reason?)`

Ends the test it is called in, which then counts as skipped, with the reason if you give one: it neither passes nor fails.

### `expect(value, message?)`

Starts a check of `value`, such as `expect(res.status).to.equal(200)`. A failed check fails the test it is in, or the script.

### `setTimeout(fn, ms, ...args)`

Calls `fn` once after `ms` milliseconds, within the script's time limit.

### `setInterval(fn, ms, ...args)`

Calls `fn` every `ms` milliseconds until cleared.

### `clearTimeout(id)`

Cancels a `setTimeout`.

### `clearInterval(id)`

Cancels a `setInterval`.

### `btoa(text)`

Encodes Latin-1 text as base64.

### `atob(base64)`

Decodes base64 to text.

## Checks: `expect`

Checks follow `expect(value)`, joined with dots. These words only make a check read better: `to`, `be`, `been`, `is`, `that`, `which`, `and`, `has`, `have`, `with`, `at`, `of`, `same`, `but`, `does`, `still`, `also`.

### `.not`

Turns the checks after it around.

### `.deep`

Compares by value, not identity, in `equal`, `include`, `property` and `members`.

### `.nested`

Lets `property` and `include` take a path such as `"a.b[0]"`.

### `.own`

`property` and `include` look only at the object's own keys.

### `.any`

`keys` passes when the value has any of the keys.

### `.all`

`keys` passes only when the value has all of the keys, and no others.

### `.ok`

Checks the value is truthy.

### `.true`

Checks the value is `true`.

### `.false`

Checks the value is `false`.

### `.null`

Checks the value is `null`.

### `.undefined`

Checks the value is `undefined`.

### `.NaN`

Checks the value is `NaN`.

### `.finite`

Checks the value is a finite number.

### `.exist`

Checks the value is neither `null` nor `undefined`.

### `.empty`

Checks text, a list, a map or a set has nothing in it, or an object has no keys.

### `.json`

Checks a response's body is JSON.

### `.equal(expected)`

Checks the value is `expected` (with `deep`, equal by value).

Also written `equals`, `eq`.

### `.eql(expected)`

Checks the value equals `expected` by value, as `deep.equal`.

Also written `eqls`.

### `.above(n)`

Checks the value, or its length after `length`, is above `n`.

Also written `gt`, `greaterThan`.

### `.least(n)`

Checks the value is at least `n`.

Also written `gte`, `greaterThanOrEqual`.

### `.below(n)`

Checks the value is below `n`.

Also written `lt`, `lessThan`.

### `.most(n)`

Checks the value is at most `n`.

Also written `lte`, `lessThanOrEqual`.

### `.within(low, high)`

Checks the value is from `low` to `high`, both included.

### `.closeTo(n, delta)`

Checks the value is within `delta` of `n`.

Also written `approximately`.

### `.a(type)`

Checks the value's type: `"string"`, `"number"`, `"object"`, `"array"`, `"null"` and so on.

Also written `an`.

### `.instanceof(constructor)`

Checks the value was made by `constructor`.

Also written `instanceOf`.

### `.oneOf(list)`

Checks the value is one of those in `list`.

### `.satisfy(fn)`

Checks `fn(value)` returns something truthy.

Also written `satisfies`.

### `.include(item)`

Checks text holds `item`, a list has it, or an object has its keys and values.

Also written `includes`, `contain`, `contains`.

### `.string(text)`

Checks the value holds `text`.

### `.match(pattern)`

Checks text matches a regular expression.

Also written `matches`.

### `.length(n)`

Checks the length is `n`; as a word, `length.above(2)` checks the length.

### `.lengthOf(n)`

Checks the length is `n`.

### `.property(name, value?)`

Checks the value has a property, and with `value`, that it holds it.

### `.ownProperty(name, value?)`

Checks the value has a property of its own.

Also written `haveOwnProperty`.

### `.nestedProperty(path, value?)`

Checks the value has a property at a path such as `"a.b[0]"`.

### `.keys(...names)`

Checks the object's keys: all of them by default, any of them after `any`.

Also written `key`.

### `.members(list)`

Checks a list has the same members as `list`, in any order; after `include`, that it has them.

### `.throw(expected?, message?)`

Checks a function throws, and what: an error type, text it holds or a pattern.

Also written `throws`, `Throw`.

### `.status(code)`

Checks a response's status code.

### `.header(name, value?)`

Checks a response has a header, and with `value`, its value.

### `.body(expected)`

Checks a response's body, as data or text.

Also written `withBody`.

### `.jsonBody(path?, value?)`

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

The headers, as an object. Names match ignoring case in the methods.

### `req.body`

The body: JSON as data, a form as an object of fields, other bodies as text. Can be set.

### `req.timeout`

The time limit in milliseconds, when one is set.

### `req.maxRedirects`

How many redirects are followed, when set.

### `req.getName()`

The request's name.

### `req.getUrl()`

The URL.

### `req.setUrl(url)`

Changes the URL.

### `req.getMethod()`

The method.

### `req.setMethod(method)`

Changes the method.

### `req.getHeader(name)`

A header's value, by name in any case; `undefined` when there is none.

### `req.getHeaders()`

The headers, as an object.

### `req.setHeader(name, value)`

Sets a header, replacing one with the same name in any case.

### `req.setHeaders(headers)`

Replaces all the headers with those of an object.

### `req.deleteHeader(name)`

Removes a header.

### `req.deleteHeaders(names)`

Removes the headers named in a list.

### `req.getBody()`

The body, as `req.body` gives it.

### `req.setBody(value)`

Changes the body. Data is sent as JSON for a JSON body.

### `req.getTimeout()`

The time limit in milliseconds.

### `req.setTimeout(ms)`

Sets the time limit for this send, in milliseconds.

### `req.getMaxRedirects()`

How many redirects are followed.

### `req.setMaxRedirects(count)`

Sets how many redirects are followed; 0 follows none.

## The response: `res`

The response. Called with a path, it reads the body: `res("items[0].id")`. There is none before the request is sent.

### `res.status`

The status code, such as 200.

### `res.statusText`

The status text, such as `OK`.

### `res.headers`

The headers, by lower-case name. `set-cookie` is a list.

### `res.body`

The body: JSON as data, anything else as text.

### `res.time`

How long the response took, in milliseconds.

### `res.responseTime`

How long the response took, in milliseconds.

### `res.size`

The body's size in bytes.

### `res.getStatus()`

The status code.

### `res.getStatusText()`

The status text.

### `res.getHeader(name)`

A header's value, by name in any case.

### `res.getHeaders()`

The headers, by lower-case name.

### `res.getBody()`

The body, as `res.body` gives it.

### `res.getResponseTime()`

How long the response took, in milliseconds.

### `res.getSize()`

The sizes in bytes: `{ header, body, total }`.

### `res.text()`

The body as text.

### `res.json()`

The body parsed as JSON; throws when it isn't JSON.

## Variables: `vars`

Variables: reads what `{{name}}` gives, and sets values that last for the rest of the run.

### `vars.get(name)`

What `{{name}}` would give: a value set in this run, the data row's, the request's, its folders', the environment's or the collection's.

### `vars.set(name, value)`

Sets a value for the rest of the run, above every other. Data keeps its type.

### `vars.has(name)`

Whether `{{name}}` has a value.

### `vars.unset(name)`

Removes a value set in this run.

### `vars.interpolate(value)`

Fills in the `{{placeholders}}` of text, or of every string in data.

### `vars.toObject()`

Every variable and its value.

## The environment: `env`

The chosen environment's variables.

### `env.name`

The environment's name; `undefined` without one.

### `env.get(name)`

An environment variable's value.

### `env.set(name, value, { persist? })`

Sets an environment variable for this run. With `{ persist: true }` it is saved to the environment's file, or the secret store for a secret.

### `env.has(name)`

Whether the environment has the variable.

### `env.unset(name, { persist? })`

Removes an environment variable, from its file too with `{ persist: true }`.

### `env.toObject()`

The environment's variables and their values.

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

## Scripts from `.bru` collections: `bru`

The API of scripts in `.bru` collections, on the same request, response and variables.

### `bru.cwd()`

The collection's folder.

### `bru.getCollectionName()`

The collection's name.

### `bru.getEnvName()`

The environment's name.

### `bru.getProcessEnv(name)`

A variable of Butter's own process environment.

### `bru.hasEnvVar(name)`

Whether the environment has the variable.

### `bru.getEnvVar(name)`

An environment variable's value.

### `bru.setEnvVar(name, value, { persist? })`

Sets an environment variable; `{ persist: true }` saves it.

### `bru.deleteEnvVar(name)`

Removes an environment variable.

### `bru.hasVar(name)`

Whether a runtime value is set.

### `bru.getVar(name)`

A runtime value.

### `bru.setVar(name, value)`

Sets a runtime value for the rest of the run.

### `bru.deleteVar(name)`

Removes a runtime value.

### `bru.deleteAllVars()`

Removes every runtime value.

### `bru.getCollectionVar(name)`

A collection variable's value.

### `bru.getFolderVar(name)`

A folder variable's value.

### `bru.getRequestVar(name)`

A request variable's value.

### `bru.interpolate(value)`

Fills in `{{placeholders}}`.

### `bru.sleep(ms)`

A promise that resolves after `ms` milliseconds: `await bru.sleep(500)`.

### `bru.setNextRequest(name)`

In a collection run, the request to run next, by name; `null` stops the run.

Controls the collection run.

### `bru.runner.setNextRequest(name)`

The request to run next, by name.

### `bru.runner.skipRequest()`

Skips this request: it isn't sent. In a pre-request script.

### `bru.runner.stopExecution()`

Stops the collection run after this request.

<!-- End of the part written from Butter's code -->
