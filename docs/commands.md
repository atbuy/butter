# Commands

Everything the `butter` command can do. `butter --help` prints the same on your terminal, `butter man` makes manual pages, and [Run tests in CI](ci.md) shows the command at work.

In the usage lines, `[…]` marks what you can leave out, and `<…>` what you fill in.

<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->

## butter run

Send a request, or every request in a folder, in collection order.

```sh
butter run [OPTIONS] <PATH>
```

### `run <PATH>`

A request file, or a folder whose requests are all sent; `@name` works too.

### `run --env <NAME>`

The environment to use, by name. Short form: `-e`.

### `run --env-var <NAME[=VALUE]>`

Set a variable, overriding every other value (repeatable). NAME alone takes the value of the environment variable NAME.

### `run --env-file <FILE>`

Set the variables in this file, one `NAME=VALUE` a line (repeatable).

### `run --check-spec`

Fail a request whose response isn't what the collection's specification says.

### `run --spec <FILE>`

Check responses against this OpenAPI or Swagger file instead.

### `run --also-check <NAME>`

Fail a request that wouldn't work with this environment's specification, without sending anything there (repeatable).

### `run --yes`

Send without asking, even with an environment that asks first.

### `run --timeout <TIME>`

Give up on a request after this long, such as 30s or 500ms.

### `run --no-follow`

Don't follow redirects.

### `run --max-redirects <N>`

The most redirects to follow. The default is `10`.

### `run --http1`

Use HTTP/1.1 even when a server offers HTTP/2.

### `run --insecure`

Skip TLS certificate checks. Short form: `-k`.

### `run --cacert <FILE>`

Also trust the certificate authorities in this PEM file.

### `run --cert <FILE>`

Show this client certificate to servers that ask: PEM (with its key, or see `--key`) or PKCS#12. A password is read from `BUTTER_CERT_PASSWORD`.

### `run --key <FILE>`

The private key of `--cert`, when it is in a file of its own.

### `run --proxy <URL>`

Send every request through this proxy: `http://`, `socks5://` or `socks5h://`, with user:password@ when it wants them.

### `run --no-proxy <HOSTS>`

Reach these hosts directly, not through the proxy: a list such as "localhost,.internal,10.0.0.0/8", or `*` for all.

### `run --python <PYTHON>`

The Python that runs Python scripts: butter (Butter's own environment), project (the collection's `.venv`), system, `pyenv[:VERSION]`, `conda:ENV`, or a path. The environment variable `BUTTER_PYTHON` sets it too.

### `run --allow-python`

Run the collection's Python scripts without asking. They aren't sandboxed: allow only collections you trust.

### `run --body`

Print each response body.

### `run --raw`

Print the raw request and response of every hop.

### `run --timeline`

Print every hop with its timing, and the dynamic values sent.

### `run --quiet`

Print only what `--body` and `--raw` ask for, and errors. Short form: `-q`.

### `run --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `run --bail`

Stop at the first request that fails.

### `run --print <LANGUAGE>`

Print each request as code instead of sending it: curl, httpie, fetch or python.

### `run --keep-vars`

With `--print`: keep variables as `{{name}}` instead of filling them in.

### `run --show-secrets`

With `--print`: fill in secret values too.

### `run`: examples

```sh
butter run users/get-user.bru --env local
butter run orders --env staging --env-var token=abc123
butter run users/get-user.bru -q --body | jq .name
butter run . --env ci --output json > results.json
butter run users/get-user.bru --env local --print curl
butter run @shop-api/orders --env local
```

### `run`: printing requests

`--print` writes each request as code that sends it, in place of sending it: a cURL or HTTPie command, JavaScript fetch, or Python requests. The headers and auth from its folders and collection are included. Variables are filled in, or kept as `{{name}}` with `--keep-vars`; secret values stay as their `{{name}}` unless `--show-secrets` is given. Anything the language can't send, such as Digest auth in fetch, is noted in a comment.

### `run`: scripts and tests

JavaScript scripts run around each request, in a sandbox with no file, network or process access, each phase limited to 10 seconds and 256 MiB:

| Name          | Meaning                                                                                                                                         |
|---------------|-------------------------------------------------------------------------------------------------------------------------------------------------|
| pre-request   | collection, then folders from the outside in, then the request; they can change it, or skip it                                                  |
| post-response | the request's, then its folders' from the inside out, then the collection's, after its post-response variables                                  |
| assertions    | the request's checks, such as `res.status` eq 200, with no script: after the post-response scripts                                              |
| tests         | collection, folders, request; each `test(...)` is listed with its result, failed ones with what was expected and skipped ones with their reason |

Scripts are the `<name>.pre.js`, `.post.js` and `.test.js` files beside a `.butter` file (`collection.*` and `folder.*` for those), or the script and tests blocks of a `.bru` file. Console output is shown under the request. Values scripts and post-response variables set carry over to the next requests of the run; an environment value set with `{ persist: true }` is saved to the environment's file. Scripts can also stop the run or choose the request that runs next. Python scripts, the `.pre.py`, `.post.py` and `.test.py` files beside a `.butter` file, run after the JavaScript ones of the same place, with the same API and the same 10 seconds, but not sandboxed: they run only once allowed. Butter asks at a terminal and keeps the answer for the collection; `--allow-python` runs them without asking. `--python` (or `BUTTER_PYTHON`) picks the Python: butter (an environment Butter makes for scripts, the default), project (the collection's `.venv`), system, `pyenv[:VERSION]`, `conda:ENV` or a path.

### `run`: protected environments

The secrets of an environment protected with a password in Butter's app can't be used here: give them all with `--env-var` or `--env-file`, or nothing is sent. Butter then asks before sending anything but GET, HEAD and OPTIONS requests. The protection is on this machine only, so CI isn't affected.

### `run`: asking before sending

An environment set in Butter's app to confirm before sending asks here too, once for the whole run. With no terminal to ask in, nothing is sent unless `--yes` is given. `--print` never asks, as it sends nothing.

### `run`: dynamic values

`{{$uuid}}`, `{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt}}`, `{{$randomEmail}}` and others are made new wherever they appear, each send. A variable with the same name is used instead. `--timeline` and JSON output list the values each request was sent with.

### `run`: authentication

Each request uses its own auth, or its folder's or collection's.

| Name                   | Meaning                                                                                                                                                               |
|------------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Basic, Bearer, API key | set a header or a query parameter                                                                                                                                     |
| Digest, NTLM           | answer the server's 401 challenge and send again; NTLM always uses HTTP/1.1                                                                                           |
| WSSE                   | sets the X-WSSE header                                                                                                                                                |
| AWS Signature v4       | signs the finished request; a named profile is read from `~/.aws/credentials` or `~/.aws/config`, or the files in `AWS_SHARED_CREDENTIALS_FILE` and `AWS_CONFIG_FILE` |
| OAuth 2.0              | not supported yet: the request isn't sent                                                                                                                             |

`--raw` shows every header each request was sent with.

### `run`: certificates

Servers are checked against the system's trusted certificates, and any given with `--cacert`. A trusted certificate is accepted as the server's own even when it was made as its own authority, as most self-signed ones are. CA files, certificates trusted and servers whose checks are skipped in Butter's app for a collection apply here too; they are kept on this machine in the collection's `.butter/local.json`. `-k` skips every check.

### `run`: client certificates

Servers that ask for a client certificate are shown the one set for them in Butter's app, its password taken from the collection's secret store. `--cert` shows another to every server instead; the password of an encrypted key or a PKCS#12 file is read from `BUTTER_CERT_PASSWORD`.

### `run`: proxies

Requests go through the proxy set for the collection in Butter's app, or else the one the environment sets: `https_proxy` or `HTTPS_PROXY` for `https://` URLs, `http_proxy` for `http://` ones, `ALL_PROXY` for both when they aren't set, and `NO_PROXY` for the hosts reached directly. Those proxies never take localhost. `--proxy` sends every request through another; its password can be given in the URL or in `BUTTER_PROXY_PASSWORD`. `--no-proxy` lists hosts reached directly: names (and their subdomains), addresses, ranges such as 10.0.0.0/8, any with :port, or `*` for all.

| Name         | Meaning                                                                                                     |
|--------------|-------------------------------------------------------------------------------------------------------------|
| `http://`    | an HTTP proxy: plain requests are given to it, `https://` ones go through a tunnel (CONNECT); Basic sign-in |
| `socks5://`  | a SOCKS5 proxy; Butter looks the host up                                                                    |
| `socks5h://` | a SOCKS5 proxy that looks the host up itself                                                                |

### `run`: exit codes

| Code | Meaning                                                                                                                                                       |
|------|---------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 0    | every request passed: its assertions and tests when it has any, otherwise a 1xx, 2xx or 3xx response                                                          |
| 1    | a request failed an assertion or test, got a 4xx or 5xx response with no assertions or tests to check it, could not be prepared, or one of its scripts failed |
| 2    | wrong usage, the collection or environment can't be used, or sending or Python scripts weren't allowed                                                        |
| 3    | a request got no response: DNS, connection, TLS or timeout                                                                                                    |

## butter test

Run a collection's tests, for CI: reports, filters, rounds and data files.

```sh
butter test [OPTIONS] [PATH]
```

### `test [PATH]`

The collection, a folder of it, or one request file; `@name` works too. The default is `.`.

### `test --env <NAME>`

The environment to use, by name. Short form: `-e`.

### `test --env-var <NAME[=VALUE]>`

Set a variable, overriding every other value (repeatable). NAME alone takes the value of the environment variable NAME.

### `test --env-file <FILE>`

Set the variables in this file, one `NAME=VALUE` a line (repeatable).

### `test --check-spec`

Fail a request whose response isn't what the collection's specification says.

### `test --spec <FILE>`

Check responses against this OpenAPI or Swagger file instead.

### `test --also-check <NAME>`

Fail a request that wouldn't work with this environment's specification, without sending anything there (repeatable).

### `test --yes`

Send without asking, even with an environment that asks first.

### `test --timeout <TIME>`

Give up on a request after this long, such as 30s or 500ms.

### `test --no-follow`

Don't follow redirects.

### `test --max-redirects <N>`

The most redirects to follow. The default is `10`.

### `test --http1`

Use HTTP/1.1 even when a server offers HTTP/2.

### `test --insecure`

Skip TLS certificate checks. Short form: `-k`.

### `test --cacert <FILE>`

Also trust the certificate authorities in this PEM file.

### `test --cert <FILE>`

Show this client certificate to servers that ask: PEM (with its key, or see `--key`) or PKCS#12. A password is read from `BUTTER_CERT_PASSWORD`.

### `test --key <FILE>`

The private key of `--cert`, when it is in a file of its own.

### `test --proxy <URL>`

Send every request through this proxy: `http://`, `socks5://` or `socks5h://`, with user:password@ when it wants them.

### `test --no-proxy <HOSTS>`

Reach these hosts directly, not through the proxy: a list such as "localhost,.internal,10.0.0.0/8", or `*` for all.

### `test --python <PYTHON>`

The Python that runs Python scripts: butter (Butter's own environment), project (the collection's `.venv`), system, `pyenv[:VERSION]`, `conda:ENV`, or a path. The environment variable `BUTTER_PYTHON` sets it too.

### `test --allow-python`

Run the collection's Python scripts without asking. They aren't sandboxed: allow only collections you trust.

### `test --check-tests`

Also fail tests that would pass whatever the API answers.

### `test --reporter <FORMAT[=FILE]>`

A report to write: pretty, json, junit or html, to FILE or else standard output (repeatable). Without any, pretty. Short form: `-r`.

### `test --quiet`

In the pretty report, list only requests that fail. Short form: `-q`.

### `test --include <PATTERN>`

Run only request files that match this pattern, such as `'orders/**'` (repeatable).

### `test --exclude <PATTERN>`

Leave out request files that match this pattern (repeatable).

### `test --tag <TAG>`

Run only requests with one of these tags (repeatable, or a list such as smoke,auth).

### `test --exclude-tag <TAG>`

Leave out requests with any of these tags (repeatable, or a list).

### `test --bail`

Stop at the first request that fails.

### `test --iterations <N>`

Run the requests this many times. Short form: `-n`. The default is `1`.

### `test --delay <TIME>`

Wait this long between requests, such as 200ms or 1s.

### `test --at-once <N>`

Send up to this many requests at the same time. The default is `1`.

### `test --data <FILE>`

Run the requests once for each row of this CSV or JSON file.

### `test`: examples

```sh
butter test
butter test apis/shop --env ci --reporter junit=reports/junit.xml
butter test . --env staging --tag smoke --bail
butter test . --env ci --env-var token -r html=report.html -r json=report.json
butter test orders --data orders.csv --delay 200ms
butter test . --tag smoke --at-once 8
butter test . --env local --check-tests
butter test . --include 'orders/**' --exclude '**/*-slow.butter'
butter test @shop-api --env staging
```

### `test`: what runs

Every request in PATH, in the order the app's tree shows them, with its scripts, assertions and tests, exactly as in the app's collection runner. Values scripts and captures set carry over to the next requests.

### `test`: reports

`--reporter` FORMAT writes a report to standard output, `--reporter` `FORMAT=FILE` to a file (its folder is made when needed). Give it several times for several reports. Readable lines are printed while the run goes, unless another report goes to standard output.

| Name   | Meaning                                                                                                                        |
|--------|--------------------------------------------------------------------------------------------------------------------------------|
| pretty | readable lines, colored on a terminal, and the failures again at the end                                                       |
| json   | one JSON document: every request with its response, checks and script output, and the totals                                   |
| junit  | JUnit XML, which CI systems show as test results: a suite for each request, a test case for each assertion and test            |
| html   | one self-contained page to keep as a CI artifact: the summary, and each request that failed with its checks, logs and response |

Secret values are hidden in every report.

### `test`: choosing requests

`--include` and `--exclude` take patterns for request files, relative to the collection: `*` and `?` within one folder or name, `**` for any folders. A pattern that matches a folder takes everything in it. `--tag` runs requests with any of the tags given, `--exclude-tag` leaves them out. Tags are set in the request file:

```toml
.butter  tags = ["smoke", "orders"]
.bru     tags: [ smoke, orders ] in the meta block, one a line
```

### `test`: rounds and data files

`--iterations` N runs the requests N times. `--data` FILE runs them once for each row of a CSV file (its first line names the columns) or a JSON file (a list of objects). A row's values fill `{{placeholders}}`, winning over the environment, folder and request variables, and scripts read them as iteration data. `--delay` waits between two requests.

### `test`: checking the tests

`--check-tests` runs each request's assertions and JavaScript tests again on changed copies of its response: another status, a missing field, another type, other values. Nothing more is sent. A test that passes on all of them can't notice a broken API, and fails the request. What no test notices is a warning. Python tests aren't checked.

### `test`: several at once

`--at-once` N keeps up to N requests on their way at the same time, across rounds too. Each then starts from the values known when the run starts: what one request captures or sets isn't there for the others, and scripts can't choose the next request. Reports keep the usual order.

### `test`: secrets in CI

There is no keyring in CI, so give secret values with `--env-var` NAME, which sets the variable NAME to the value of the environment variable of the same name and keeps it out of the command line, or with `--env-file` FILE, a `.env` file of `NAME=VALUE` lines. These values win over every other and are hidden in all output when the environment marks the variable secret.

### `test`: protected environments

The secrets of an environment protected with a password in Butter's app can't be used here: give them all with `--env-var` or `--env-file`, or nothing is sent. Butter then asks before sending anything but GET, HEAD and OPTIONS requests. The protection is on this machine only, so CI isn't affected.

### `test`: asking before sending

An environment set in Butter's app to confirm before sending asks here too, once for the whole run. With no terminal to ask in, nothing is sent unless `--yes` is given. The setting stays on this machine, so CI never asks.

### `test`: Python scripts

Python scripts aren't sandboxed, so they run only once allowed: Butter asks at a terminal and keeps the answer for the collection, and in CI `--allow-python` runs them. `--python` (or `BUTTER_PYTHON`) picks the Python: butter (an environment Butter makes for scripts, the default), project (the collection's `.venv`), system, `pyenv[:VERSION]`, `conda:ENV` or a path.

### `test`: exit codes

| Code | Meaning                                                                                                                                                                                             |
|------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 0    | every request passed: its assertions and tests when it has any, otherwise a 1xx, 2xx or 3xx response                                                                                                |
| 1    | a request failed an assertion or test, got a 4xx or 5xx response with no assertions or tests to check it, could not be prepared, or one of its scripts failed                                       |
| 2    | wrong usage, a broken request file, no request matched the filters, the collection, environment or data file can't be used, a report can't be written, or sending or Python scripts weren't allowed |
| 3    | a request got no response: DNS, connection, TLS or timeout                                                                                                                                          |

## butter mock

Answer as the API would, from saved examples and the specification.

Starts a server on this computer that answers the requests of a collection, or the operations of an OpenAPI or Swagger file, for an app you are making or testing. Nothing is sent to the real API.

```sh
butter mock [OPTIONS] [PATH] [-- <COMMAND>...]
```

### `mock [PATH]`

The collection, or an OpenAPI or Swagger file; `@name` works too. The default is `.`.

### `mock --port <PORT>`

The port to answer on; 0 for any that is free. Short form: `-p`. The default is `4010`.

### `mock --delay <TIME>`

Wait before each answer, such as 400ms or 1.5s. The default is `0`.

### `mock --answer <REQUEST=ANSWER>`

Always give this answer to a request: the name or status of an example, or a status the specification has. Can be given more than once.

### `mock --spec <FILE>`

Use this API description instead of the one the collection names.

### `mock --lan`

Let other devices in your network use it, such as a phone.

### `mock --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `mock -- <COMMAND>...`

Run this command beside the server, and stop with it.

### `mock`: examples

```sh
butter mock shop-api
butter mock openapi.yaml
butter mock shop-api --port 8080 --delay 400ms
butter mock shop-api --answer "Create order=Out of stock"
butter mock shop-api --answer "GET /orders/{id}=404"
butter mock shop-api -- npm test
```

### `mock`: which answer

The example saved from the same address, with the same query, comes first. Then the first example of the request that succeeded, or its first. Without examples, it is the first successful response of the specification, by its own example or made from its schemas. A request nothing fits gets a 404 that names the closest one.

### `mock`: another answer

`--answer` sets it until the server stops. A single request can ask for one with a Prefer header: `code=404` for a status, or `example=` and the name of an example.

### `mock`: while it runs

Examples and requests you change are read again within a second or two. Paths work with and without that of the API's address, such as /v1. Pages in a browser may read the answers, whatever address they are at. A value hidden in an example is sent as `hidden`.

### `mock`: beside a command

What follows `--` runs once the server answers, with its address in the `BUTTER_MOCK_URL` environment variable. When the command ends the server stops, and the exit code is the command's. The log goes to standard error.

### `mock`: output for scripts

`--output` json prints a document per line: first one with the url, then one for each request.

### `mock`: exit codes

| Code | Meaning                                                                               |
|------|---------------------------------------------------------------------------------------|
| 2    | the collection or file can't be read, the port is in use, or the command can't be run |
| 130  | it was stopped with Ctrl+C                                                            |

## butter new

Make a new, empty collection.

```sh
butter new [OPTIONS] <PATH>
```

### `new <PATH>`

The folder to make it in: a new folder, or an empty one.

### `new --name <NAME>`

The collection's name. The default is the folder's name.

### `new --format <FORMAT>`

How requests are stored. The default is `butter`.

| Value            | Meaning                             |
|------------------|-------------------------------------|
| `butter`         | Butter's own `.butter` files (TOML) |
| `bru`            | `.bru` files                        |
| `opencollection` | OpenCollection `.yml` files (YAML)  |

### `new`: examples

```sh
butter new my-api
butter new apis/shop --name "Shop API"
butter new legacy --format bru
butter new portable --format opencollection
```

### `new`: exit codes

| Code | Meaning                                                                       |
|------|-------------------------------------------------------------------------------|
| 0    | the collection was made                                                       |
| 2    | the folder has files in it, is inside another collection, or can't be written |

## butter list

List the collections Butter knows by name.

```sh
butter list [OPTIONS]
```

### `list --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `list`: examples

```sh
butter list
butter list --output json
butter run @shop-api/orders --env local
```

### `list`: exit codes

| Code | Meaning                                        |
|------|------------------------------------------------|
| 0    | the collections were listed, or none are known |
| 2    | wrong usage                                    |

## butter import

Import an OpenAPI file, cURL commands, a HAR file or another collection.

```sh
butter import [OPTIONS] <FILE|URL>...
```

### `import <FILE|URL>...`

The files to import, or - for standard input: cURL commands, a HAR file, a collection file with its environment files, a workspace export, or an OpenAPI or Swagger description, which can also be the address of one.

### `import --into <DIR>`

A collection or one of its folders, or a new folder for a new collection; `@name` works for a collection that is there.

### `import --format <FORMAT>`

How a new collection stores requests. The default is butter.

| Value            | Meaning                             |
|------------------|-------------------------------------|
| `butter`         | Butter's own `.butter` files (TOML) |
| `bru`            | `.bru` files                        |
| `opencollection` | OpenCollection `.yml` files (YAML)  |

### `import --name <NAME>`

A new collection's name. The default is the imported collection's, or the file's name.

### `import --host <HOST>`

HAR: only requests to this host, such as api.example.com or localhost:8080 (repeatable).

### `import --type <KIND>`

HAR: only requests of this kind (repeatable): fetch, document, script, stylesheet, image, font, media, websocket or other.

### `import --dry-run`

Show what would be imported without writing anything.

### `import --report <FILE>`

Also save the report of what was left out or changed to this file.

### `import --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `import`: examples

```sh
butter import shop.json dev.json prod.json
butter import workspace.yaml --into apis/shop --format bru
butter import openapi.yaml --into apis/shop
butter import http://localhost:8000/openapi.json --into @shop-api
butter import session.har --type fetch --host api.shop.test
butter import session.har --into shop/recorded --dry-run
wl-paste | butter import - --into my-api
butter import calls.sh --into my-api --report import-report.txt
```

### `import`: what is read

Each file is recognized by what it holds.

| Name              | Meaning                                                                                                                                                                                                                                                                                                                                                                                         |
|-------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| cURL commands     | one or more, as copied from a browser or written for bash, Windows' cmd or PowerShell; each URL becomes a request. Shell variables become `{{process.env.NAME}}`.                                                                                                                                                                                                                               |
| HAR files         | one request per entry, in a folder per host when there are several. Responses and timings aren't imported, and requests repeated with the same method, URL and body are imported once.                                                                                                                                                                                                          |
| Collection files  | format 2.0 and 2.1, with folders, auth, variables and scripts at every level. Give their environment files after them to import those too.                                                                                                                                                                                                                                                      |
| Workspace exports | version 4 (JSON or YAML) and 5 (YAML): folders, requests, the base environment as the collection's variables, and the other environments.                                                                                                                                                                                                                                                       |
| API descriptions  | OpenAPI 3.0 and 3.1, Swagger 2.0: a request per operation, in a folder per tag, with examples or bodies made from the schemas. Each server becomes an environment with its baseUrl, and the security schemes the collection's auth, with credentials as secrets to fill in. Only references inside the file are followed. One fetched from an address keeps it, for `butter spec sync --fetch`. |

### `import`: where it goes

`--into` names a collection, or one of its folders, to add the requests to, or a new or empty folder to make a collection in. Without it a new collection is made next to the file, named after the imported collection or the file. Added to an existing collection, an imported collection gets a folder of its own, holding its settings. Values marked secret go to the collection's secret store, never into its files.

### `import`: updating from an API description

Import a newer version where the first one went (`--into` the collection, or the folder it made) and only operations with no request yet are added. The requests already there are kept as they are, edits included; those whose operation gained parameters or body fields, and those whose operation is gone, are listed to review. `--dry-run` shows all of that without writing.

### `import`: the report

| Name               | Meaning                                                                    |
|--------------------|----------------------------------------------------------------------------|
| not imported       | something the source meant to send has no place in Butter                  |
| changed            | carried over in another form; the same is sent                             |
| left out           | not needed, such as options that only change what curl prints              |
| kept, not used yet | kept as written, but Butter doesn't use it yet, such as OAuth 2.0 settings |

### `import`: exit codes

| Code | Meaning                                                                |
|------|------------------------------------------------------------------------|
| 0    | everything was imported                                                |
| 1    | imported, but something couldn't be carried over (see the report)      |
| 2    | the source can't be read or imported, or the destination can't be used |

## butter convert

Convert a collection between Butter's format, `.bru` files and OpenCollection.

```sh
butter convert [OPTIONS] --to <FORMAT> <DIR>
```

### `convert <DIR>`

The collection folder; `@name` works too.

### `convert --to <FORMAT>`

The format to convert to.

| Value            | Meaning                             |
|------------------|-------------------------------------|
| `butter`         | Butter's own `.butter` files (TOML) |
| `bru`            | `.bru` files                        |
| `opencollection` | OpenCollection `.yml` files (YAML)  |

### `convert --into <DIR>`

Write the converted collection to this new or empty folder, leaving the original as it is.

### `convert --dry-run`

Show what would change without writing anything.

### `convert --force`

Convert even when something can't be carried over.

### `convert --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `convert`: examples

```sh
butter convert apis/shop --to butter
butter convert apis/shop --to bru --dry-run
butter convert apis/shop --to opencollection
butter convert apis/shop --to butter --into apis/shop-butter
butter convert @shop-api --to bru --dry-run
```

### `convert`: formats

| Name           | Meaning                                                                                |
|----------------|----------------------------------------------------------------------------------------|
| butter         | Butter's own `.butter` files (TOML), with scripts in `.js` and `.py` files beside them |
| bru            | `.bru` files                                                                           |
| opencollection | OpenCollection `.yml` files (YAML), an open format other API clients read too          |

### `convert`: what changes

Every request, folder, collection and environment file is written in the new format, in the same folder under the same name, and the old file is removed, so the change reads file by file in Git. Scripts move between the files' own blocks and the `.js` files beside `.butter` files. Secret values stay in the secret store, and `.butter/local.json` and other files are left alone.

### `convert`: into a new folder

With `--into` the collection is written to a new folder instead, its other files and secret values copied along, and the original is left as it is.

### `convert`: nothing lost unseen

Each new file is read back before anything is written. When something can't go into the other format, nothing is written unless `--force` is given.

### `convert`: the report

| Name             | Meaning                                                                                          |
|------------------|--------------------------------------------------------------------------------------------------|
| not carried over | something the new format can't hold, such as blocks or keys Butter doesn't read                  |
| changed          | carried over in another form, such as comments dropped                                           |
| left out         | not used, such as settings for an auth not chosen                                                |
| kept, not used   | kept in its own file, but not used in the new format, such as Python scripts beside `.bru` files |

### `convert`: exit codes

| Code | Meaning                                                                                       |
|------|-----------------------------------------------------------------------------------------------|
| 0    | converted, with everything carried over                                                       |
| 1    | something can't be carried over: nothing was written, or with `--force`, converted without it |
| 2    | the collection can't be converted, or the new folder can't be used                            |

## butter export

Export a collection, or a folder of it, to another format.

```sh
butter export [OPTIONS] --to <FORMAT> --out <PATH> <DIR>
```

### `export <DIR>`

The collection's folder, or a folder inside it; `@name` works too.

### `export --to <FORMAT>`

The format to export to.

| Value            | Meaning                              |
|------------------|--------------------------------------|
| `bru`            | `.bru` files, in a folder            |
| `opencollection` | OpenCollection files, in a folder    |
| `workspace`      | A workspace export, version 5 (YAML) |
| `collection`     | A collection file, format 2.1 (JSON) |
| `openapi`        | An OpenAPI 3.1 description           |

### `export --out <PATH>`

The file to write, `-` for standard output, or for `.bru` and OpenCollection files a new or empty folder.

### `export --include-secrets`

Write secret values too, as plain text.

### `export --force`

Replace files that are there already.

### `export --output <FORMAT>`

Output format of the summary. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `export`: examples

```sh
butter export apis/shop --to openapi --out shop.yaml
butter export apis/shop/orders --to collection --out orders.json
butter export apis/shop --to workspace --out - > shop.yaml
butter export apis/shop --to bru --out ../shop-bru --include-secrets
butter export apis/shop/orders --to opencollection --out ../orders
butter export @shop-api --to openapi --out shop.yaml
```

### `export`: formats

| Name           | Meaning                                                                                                                  |
|----------------|--------------------------------------------------------------------------------------------------------------------------|
| bru            | `.bru` files, in a new or empty folder                                                                                   |
| opencollection | OpenCollection `.yml` files, in a new or empty folder                                                                    |
| workspace      | a workspace export, version 5 (YAML)                                                                                     |
| collection     | a collection file, format 2.1 (JSON), with a file for each environment beside it, named like shop.local.environment.json |
| openapi        | an OpenAPI 3.1 description: YAML, or JSON when the file name ends in `.json`                                             |

### `export`: a folder

Give a folder inside the collection to export only what it holds. It goes out as a collection of its own, with the headers, auth, variables and scripts it inherits made its own, and the collection's environments.

### `export`: secrets

Secret values are left out: their variables are written empty, to fill in. With `--include-secrets` they are written into the file as plain text, or, for `.bru` and OpenCollection files, copied to the new collection's secret store.

### `export`: the report

| Name         | Meaning                                                                        |
|--------------|--------------------------------------------------------------------------------|
| not exported | something the format can't hold, such as scripts in an OpenAPI description     |
| changed      | exported in another form, such as headers of folders written into each request |
| left out     | not part of the format, such as credentials in an OpenAPI description          |

### `export`: exit codes

| Code | Meaning                                                      |
|------|--------------------------------------------------------------|
| 0    | exported, with everything in it                              |
| 1    | exported, but something couldn't go into the format (listed) |
| 2    | the collection can't be read, or the export can't be written |

## butter check-secrets

Look for secrets in what a commit would take, or in a collection's files.

```sh
butter check-secrets [OPTIONS] [DIR]
```

### `check-secrets [DIR]`

The collection or folder to check; `@name` works too. The default is `.`.

### `check-secrets --staged`

Check what is staged for the next commit, in the whole repository.

### `check-secrets --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

### `check-secrets`: examples

```sh
butter check-secrets --staged
butter check-secrets apis/shop
butter check-secrets apis/shop --output json
```

### `check-secrets`: what is looked for

| Name              | Meaning                                                                                                                                                                                                                           |
|-------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Secret values     | the values of the collection's secret variables, as kept on this machine, wherever they turn up                                                                                                                                   |
| Credentials       | AWS, GitHub, GitLab, Slack, Stripe and Google keys and tokens, secret API keys (sk-...), private keys, JSON Web Tokens, bearer and basic credentials, passwords in URLs. Variables in their place, such as `{{token}}`, are fine. |
| Per-machine files | anything in a `.butter` folder, such as secrets.json and local.json, which never belongs in a repository                                                                                                                          |

### `check-secrets`: what is read

With `--staged`, the lines the staged changes add, in every staged file of the repository: what the next commit would take. Lines already committed aren't checked again. Without it, the files of DIR that a commit could take: those Git knows and those it doesn't ignore. Outside Git, every file in DIR, apart from hidden folders and `node_modules`.

### `check-secrets`: ignored findings

Findings ignored in the app's Git panel are passed over here too, on the same machine. Values are never printed whole.

### `check-secrets`: as a pre-commit hook

Save this as `.git/hooks/pre-commit` and make it executable:

```sh
#!/bin/sh
exec butter check-secrets --staged
```

### `check-secrets`: exit codes

| Code | Meaning                                                             |
|------|---------------------------------------------------------------------|
| 0    | nothing found                                                       |
| 1    | something was found (listed)                                        |
| 2    | DIR can't be read, or `--staged` was given outside a Git repository |

## butter spec

Compare a collection with the API description it was made from.

```sh
butter spec [OPTIONS] <COMMAND>
```

### `spec`: examples

```sh
butter spec untested shop-api
butter spec show shop-api
butter spec show shop-api/orders/create-order.butter
butter spec show shop-api --operation "POST /orders"
butter spec changes shop-api
butter spec sync shop-api
butter spec sync shop-api --fetch
butter spec sync shop-api --fetch --env Staging
butter spec compare shop-api Staging Local
butter test shop-api --check-spec
butter test shop-api --env Local --also-check Staging
```

### `spec`: which specification

The file an OpenAPI or Swagger import came from. It is the `specification` line of collection.butter, or of a folder.butter for the requests inside: a path relative to the collection. Collections of `.bru` or OpenCollection files have it in spec-sync.json. When the file is outside the repository, it is remembered on this machine only. `--spec` gives another one.

### `spec`: a specification from an address

The line can be an address too, such as `{{baseUrl}}/openapi.json`. sync `--fetch` gets it and keeps a copy in the collection, to commit; everything else uses the copy, so nothing but `--fetch` needs a connection. When the address has variables, each environment has a copy of its own: `--check-spec` compares a response with the one of the environment it came from, and `--also-check` with the one of another, which gets no request. The requests follow one of them, named by the `specification_environment` line. Only the address is asked for: the collection's headers and auth aren't sent.

### `spec`: what counts as tested

A documented status counts when an assertion on `res.status` names it with eq or in, or when a line of a test script that speaks of a status does.

### `spec`: what sync does

It adds requests for new operations and puts changed values into those that are there. A value you edited stays yours, a request is never deleted, and tests, scripts and examples aren't touched. What the specification said is kept in spec-sync.json, to commit with the requests: that is how the next sync tells your edits from its changes.

### `spec`: what compare marks

What stops those who call the first environment once it has the second's version: something gone or moved, something new they must send, a value that is no longer accepted, or an answer that isn't what it was. The rest is listed too, and doesn't fail.

### `spec`: exit codes

| Code | Meaning                                                                 |
|------|-------------------------------------------------------------------------|
| 0    | everything is tested, nothing changed or breaks callers, or it was done |
| 1    | something isn't tested, changed or breaks callers (listed)              |
| 2    | there is no specification, or a file can't be read or written           |

## butter spec untested

List the operations and statuses no test covers.

```sh
butter spec untested [OPTIONS] [PATH]
```

### `spec untested [PATH]`

The collection, or a folder of it; `@name` works too. The default is `.`.

### `spec untested --spec <FILE>`

Use this specification rather than the collection's.

### `spec untested --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

## butter spec show

List the operations, or show what the specification says about one.

```sh
butter spec show [OPTIONS] [PATH]
```

### `spec show [PATH]`

The collection, a folder, or the request whose operation to show; `@name` works too. The default is `.`.

### `spec show --operation <OPERATION>`

The operation to show, such as "POST /orders", or its operationId.

### `spec show --spec <FILE>`

Use this specification rather than the collection's.

## butter spec changes

List what changed in the specification and isn't in the requests.

```sh
butter spec changes [OPTIONS] [PATH]
```

### `spec changes [PATH]`

The collection, or a folder with a specification of its own; `@name` works too. The default is `.`.

### `spec changes --spec <FILE>`

Use this specification rather than the collection's.

### `spec changes --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

## butter spec sync

Bring the requests in step with the specification.

```sh
butter spec sync [OPTIONS] [PATH]
```

### `spec sync [PATH]`

The collection, or a folder with a specification of its own; `@name` works too. The default is `.`.

### `spec sync --spec <FILE>`

Use this specification rather than the collection's.

### `spec sync --fetch`

First fetch the specification from its address.

### `spec sync --env <NAME>`

With `--fetch`: fetch it with this environment. The requests only change when it is the one they follow. Short form: `-e`.

### `spec sync --yes`

With `--fetch`: don't ask, even with an environment that asks first.

## butter spec compare

Compare the specifications of two environments.

Lists what changes for those who call FROM when it gets the version of TO, and marks what breaks them. Only the copies kept in the collection are read, and nothing is changed.

```sh
butter spec compare [OPTIONS] [PATH] <FROM> <TO>
```

### `spec compare <FROM> <TO>...`

The two environments. Before them, the collection or a folder with a specification of its own, if that isn't the current one; `@name` works too.

### `spec compare --output <FORMAT>`

Output format. Short form: `-o`. The default is `pretty`.

| Value    | Meaning                        |
|----------|--------------------------------|
| `pretty` | Readable, colored lines        |
| `json`   | One JSON document, for scripts |

## butter mcp

Let AI agents use Butter, as far as you allow in the app.

```sh
butter mcp [OPTIONS]
butter mcp <COMMAND>
```

### `mcp --dir <DIR>`

Look for collections in this folder. The default is `.`.

### `mcp`: examples

```sh
butter mcp setup
butter mcp setup claude-code
butter mcp setup codex --remove
```

### `mcp`: what it does

Without setup, this is the server an agent starts and talks to over standard input and output (the Model Context Protocol). You don't run it yourself. It uses the collection in the folder it is started in, or in one below it.

### `mcp`: what agents may do

Nothing until you turn AI agents on in the app's settings. Then, for each collection, its Agents settings say which environments they may send with, to which hosts, and what they may change. No command changes that.

### `mcp`: exit codes

| Code | Meaning                                                           |
|------|-------------------------------------------------------------------|
| 0    | the agent went away, or setup is done                             |
| 2    | AI agents are turned off, or an agent's settings can't be changed |

## butter mcp setup

Add Butter to an agent's settings, showing the change first.

```sh
butter mcp setup [OPTIONS] [AGENT]
```

### `mcp setup [AGENT]`

The agent to add Butter to. The default is each one found, asking first.

One of `claude-code`, `opencode`, `codex`.

### `mcp setup --remove`

Remove Butter from the agent's settings.

### `mcp setup --yes`

Make the change without asking.

## butter update

Update Butter to its latest release.

Asks GitHub for the latest release, downloads it, checks its signature and puts it in place of the installed one: the app and the command, or only the command if that is what you have. If anything fails, the old version stays. Butter doesn't look for updates at any other time.

`butter upgrade` does the same.

```sh
butter update [OPTIONS]
```

### `update --check`

Only say whether a newer release is out.

### `update`: examples

```sh
butter update
butter update --check
sudo /usr/local/bin/butter update
```

### `update`: your own builds

A build from source can be newer than the latest release. It is then left as it is.

### `update`: exit codes

| Code | Meaning                                                           |
|------|-------------------------------------------------------------------|
| 0    | Butter was updated, or is up to date                              |
| 1    | the update failed; with `--check`, a newer release is out         |
| 2    | this copy of Butter can't update itself, or the command was wrong |
| 3    | there was no usable response                                      |

## butter completions

Print a shell completion script.

```sh
butter completions [OPTIONS] <SHELL>
```

### `completions <SHELL>`

The shell to complete for.

One of `bash`, `elvish`, `fish`, `powershell`, `zsh`.

### `completions`: examples

```sh
butter completions bash > ~/.local/share/bash-completion/completions/butter
butter completions zsh > ~/.zfunc/_butter    (with fpath+=(~/.zfunc) in ~/.zshrc)
butter completions fish > ~/.config/fish/completions/butter.fish
```

## butter man

Print a manual page.

```sh
butter man [OPTIONS] [COMMAND]
```

### `man [COMMAND]`

A command to print the page of, such as `run` or `spec-show`.

### `man`: examples

```sh
butter man | man -l -
butter man run > butter-run.1
```

## Options of every command

### `butter --color <COLOR>`

When to use colors. The default is `auto`.

| Value    | Meaning                                              |
|----------|------------------------------------------------------|
| `auto`   | When writing to a terminal, unless `NO_COLOR` is set |
| `always` | Even when writing to a file or a pipe                |
| `never`  | Plain text only                                      |

### `butter --help`

Print help: `-h` for a short version. After a command, help for that command.

### `butter --version`

Print Butter's version. Short form: `-V`.

<!-- End of the part written from Butter's code -->
