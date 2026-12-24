<p align="center">
  <img src="design/logo/logo.svg" alt="Butter logo: a melting stick of butter" width="140">
</p>

<h1 align="center">Butter</h1>

<p align="center">A fast, Git-friendly HTTP client.</p>

---

Butter is a desktop app and command-line tool for building, sending and testing HTTP requests. It is built on a Rust core, starts quickly, and stays light on memory. Requests are stored as plain text files that you can review and commit like code, and secrets never end up in them.

## Features

- **Plain-text collections.** Each request is a readable file in a folder you control, so changes show up as clean diffs. Collections are stored in Butter's own format, as `.bru` files, or as [OpenCollection](https://www.opencollection.com) YAML, an open format other API clients read too; whichever it is, Butter edits it in place and changes only the lines you changed.
- **Secrets stay out of Git.** Variables marked secret keep only their name in the file. The value is kept in your OS keyring, or encrypted in the collection's git-ignored `.butter/secrets.json` when no keyring is running, and Butter points out plain values that look like a token or password.
- **Git built in.** The Git panel (Ctrl+Shift+G) lists what changed, staged and not, with a diff for each file that marks the words that changed. Stage, unstage or discard whole files or single hunks, commit or amend with Ctrl+Enter, and fetch, pull or push while the progress shows, with a Stop button. A request changed on both sides of a merge is shown field by field, so you take the URL from one side and the headers from the other; other files open as text. Before a commit, the staged changes are checked for secrets: values of your secret variables, keys and tokens, passwords in URLs, and Butter's per-machine files. Each finding can be unstaged, turned into a secret variable in place, or ignored from then on. Passwords Git asks for are asked in a dialog and never kept, and every git command Butter runs is listed in the panel. The status bar shows the branch and what is left to push or pull, the tree marks new, changed and conflicted requests, and a request's history shows the commits that changed it. Butter runs your own `git`, so credentials, SSH keys, hooks and settings work as in the terminal, and a collection can be one folder of a larger repository.
- **Import and export.** OpenAPI, cURL and HAR, and collections from other API clients, with a report of anything that couldn't be converted. A collection, or one folder of it, exports to an OpenAPI 3.1 description, the collection and workspace formats other API clients read, or `.bru` files, with secret values left out unless you ask for them.
- **See exactly what happened.** The raw request and response, every redirect hop with its status and timing, and a breakdown of DNS, connect, TLS and wait times.
- **Request history.** Every request you send is kept on your computer with its response, grouped by day and searchable. Open one to see what came back, or restore it into its editor. A collection run is kept as one entry, and opens with every result as it was. Secret values are masked before anything is written, and history can be switched off in Settings.
- **Authentication.** Basic, Bearer, API key, Digest, OAuth 2.0, AWS Signature v4, NTLM and client certificates, inherited from collection to folder to request.
- **Variables and environments.** Collection, environment, folder and request variables, plus values set before a request or captured from its response. Environments can have a colour, shown in the header so you always see where a request will go.
- **Scripts and tests.** JavaScript or Python, with the same API, before the request, after the response and as tests, at the collection, folder and request levels. Python runs in Butter's own environment, the project's `.venv`, the system's Python, a pyenv version, a conda environment or any interpreter you pick, and Butter asks before it runs a collection's Python scripts for the first time. The script editors complete Butter's API and your variables as you type and explain each name, and use a language server you already have installed, such as Pyright, python-lsp-server or typescript-language-server, for the rest: packages installed in the chosen Python complete too. Butter never downloads one.
- **Collection runner.** Run a folder or the whole collection (Ctrl+Shift+Enter, or Run in a folder's menu) in the tree's order, with its scripts, assertions and tests. Repeat it a number of times, wait between requests, stop at the first failure, or run it once for each row of a CSV or JSON data file, whose values fill `{{placeholders}}`. Results come in as each request finishes; click one for its response, tests and logs, stop the run at any time, or run only the requests that failed again. Requests can carry tags, such as `smoke`, to choose them in CI.
- **Keyboard first.** Shortcuts you can change by pressing the new keys, a command palette, Vim keys in the editors, and a choice of tabs, a preview tab, or no tabs at all.
- **Themes.** Butter, Slate, Sage and Plum, each in light and dark. Add your own as a JSON file in `~/.config/butter/themes`, giving only the colours you want to change.
- **Command line.** `butter run` sends a request or a folder and shows what came back, or with `--print` writes its requests as cURL, HTTPie, fetch or Python code instead of sending them. `butter test` runs a collection's tests in CI, as the app's runner does: JUnit XML, HTML and JSON reports, several at once; requests chosen by folder, file pattern or tag; iterations and data files; and secrets taken from the job's environment ([running tests in CI](docs/ci.md)). `butter import` brings in cURL commands, HAR files, OpenAPI and Swagger descriptions, and collections, environments and workspaces exported from other API clients, and exits with an error when something couldn't be carried over. Importing a newer version of an API description adds its new operations and keeps your edits. `butter convert` moves a collection between Butter's format, `.bru` files and OpenCollection, and tells you first if anything can't go across. `butter export` writes a collection or folder to another format, to a file or standard output. `butter check-secrets --staged` runs the same secret check as a pre-commit hook or in CI, and exits with an error when something is found.

## Install

On Linux, with Rust 1.100 or newer:

```sh
make install                          # into ~/.local
sudo make install PREFIX=/usr/local   # or for every user
```

This installs the `butter-app` desktop app with its launcher entry and icon, and the `butter` command with its manual pages and shell completions. `make uninstall`, with the same `PREFIX`, removes them.

For CI, each release has a static `butter` binary for Linux, and the container image `ghcr.io/atbuy/butter`; see [running tests in CI](docs/ci.md).

## Built with

- [Rust](https://www.rust-lang.org/)

## License

Butter is released under the [MIT License](LICENSE.md).
