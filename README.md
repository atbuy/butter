<p align="center">
  <img src="design/logo/logo.svg" alt="Butter logo: a melting stick of butter" width="120">
</p>

<h1 align="center">Butter</h1>

<p align="center">A fast, private HTTP client that keeps your requests as plain files.</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="https://atbuy.github.io/butter/">Documentation</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/main-dark.png">
  <img src="docs/images/main-light.png" alt="Butter with an API spec, a mock server and a collection of requests on the left, a request's query parameters in the middle and its JSON response on the right">
</picture>

Butter is a Linux desktop app for building, sending and testing HTTP requests, with a command line for scripts and CI.

- **Your requests are files.** Each one is a small text file in a folder you choose, ready to review and commit like code.
- **Private by design.** There is no account or telemetry, and Butter never looks for updates by itself unless you turn that on. It connects only for the requests you send, the Git commands you run and updates.
- **Fast and light.** It is a native app written in Rust that starts quickly and uses little memory.
- **One collection, app and CI.** The tests you run in the app run the same way with `butter test`.

## Install

On x86-64 Linux:

```sh
curl -sSfL https://atbuy.github.io/butter/install.sh | bash
```

This checks the latest release's signature and installs the `butter-app` desktop app and the `butter` command into `~/.local`. If you already have Butter, it is updated. To install by hand, build from source or remove Butter, see [installing Butter](docs/install.md).

## Get started

1. Open Butter from your app launcher, or run `butter-app`.
2. Choose **New collection…**, or **Import…** to bring in requests you already have.
3. Press `Ctrl+N` for a new request, type its URL and press `Ctrl+Enter` to send it.

## See it work

Use a variable in a request, send it and check its tests. Review the change in Git, send several requests at once, update the requests when the API's specification changes, then run the whole collection:

![A request's body gets a variable from the suggestions and is sent, and its tests pass. The Git panel shows the changed line, four requests sent together show their timings side by side, a changed API spec adds one request and updates another while keeping an edited value, and a run of the whole collection passes](docs/images/demo.gif)

## Requests you can read and review

This is a complete request file:

```toml
name = "Create order"
method = "POST"
url = "{{baseUrl}}/orders"

assertions = [
  { check = "res.status", expect = "eq 201" },
]

[body]
type = "json"
content = '''
{
  "sku": "TPS-001",
  "quantity": 3
}
'''
```

The built-in Git panel shows each change as a diff, and can commit, pull and push. Values marked secret stay in your system's keyring, not in these files, and Butter checks for secrets before each commit. [More about Git and secrets](docs/git.md)

## Test in the app and in CI

Add checks to a request without code, or write tests in JavaScript or Python:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/tests-dark.png">
  <img src="docs/images/tests-light.png" alt="A request's Tests tab with an assertion and two JavaScript tests, and beside it their passing results and a response that matches the API spec">
</picture>

The same tests in Python:

```python
@test("creates an open order")
def _():
    assert res.status == 201
    assert res.body["status"] == "open"

@test("charges for every item")
def _():
    assert res.body["total"] == res.body["quantity"] * 24.5
```

Run one request, a folder or the whole collection. The same tests run from a terminal or a CI job, with JUnit, HTML and JSON reports:

```sh
butter test . --env Staging --reporter junit=report.xml
```

More about [writing tests](docs/scripts.md) and [running them in CI](docs/ci.md)

Butter can also compare every response with your OpenAPI file, update your requests when it changes without losing your edits, list what no test covers, and find tests that would pass whatever the API answers. [Check against the specification](docs/specification.md)

## Build before the API is ready

Start a mock server, and Butter answers as your API would, from your saved examples and OpenAPI file. See each request your app sends and what answered it, and choose an error to see how your app copes:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/mock-dark.png">
  <img src="docs/images/mock-light.png" alt="The mock server's tab: every request with the answer it gets, Create order set to Out of stock, and beside them the requests received, the newest answered with 409 Conflict and its JSON body">
</picture>

`butter mock` does the same from a terminal or beside your tests in CI. [Mock server](docs/mock-server.md)

## Let AI agents help

Claude Code, opencode and Codex can send your requests and write their tests through Butter, as far as you allow: which environments, which hosts and which changes. Secrets stay hidden from them, and the app shows what they did and can ask you before each request. It is all off until you turn it on. [Using AI agents](docs/agents.md)

## Bring your collections

Import OpenAPI and Swagger descriptions, cURL commands, HAR files and collections from other API clients. Butter tells you about anything it couldn't carry over. You can export again at any time. [Formats and commands](docs/import-export.md)

## Also included

- **Authentication:** Basic, Bearer, API key, Digest, WSSE, AWS Signature v4, NTLM and client certificates
- **Environments:** variables at every level, and a color for each environment so you see where a request will go
- **Protection for production:** a password for an environment's secrets, or a question before anything is sent with it
- **Sending together:** select requests in the sidebar and send them at once, with their timings side by side
- **Comparing responses:** what differs between two requests, two environments or two sends, ignoring the fields you choose
- **Saved examples:** keep a response with its request, or write one by hand; Butter finds likely secrets and offers to hide them
- **Endpoint docs:** a request's Docs tab shows its Markdown, then its parameters, headers and body with their descriptions and types, and its saved examples
- **Responses:** JSON and XML indented, HTML pages as a safe preview, any file in hexadecimal, the raw messages, redirects, and DNS, connect, TLS and wait times
- **History:** past requests and responses, searchable and kept on your computer
- **Command palette:** `Ctrl+P` finds any request and runs any command
- **Keyboard:** shortcuts you can change, and Vim keys in the editors
- **Themes:** twelve, each in light and dark, or your own

## Documentation

The documentation is at **[atbuy.github.io/butter](https://atbuy.github.io/butter/)**, with search, examples to try and a reference for every file and command.

- [Installing](https://atbuy.github.io/butter/install.html)
- [Git and secrets](https://atbuy.github.io/butter/git.html)
- [Scripts and tests](https://atbuy.github.io/butter/scripts.html)
- [Check against the specification](https://atbuy.github.io/butter/specification.html)
- [Running tests in CI](https://atbuy.github.io/butter/ci.html)
- [AI agents](https://atbuy.github.io/butter/agents.html)
- [Import, export and convert](https://atbuy.github.io/butter/import-export.html)
- [Themes, shortcuts and history](https://atbuy.github.io/butter/customize.html)

## License

[MIT](LICENSE.md)
