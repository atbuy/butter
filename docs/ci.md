# Running a collection's tests in CI

`butter test` runs a collection's requests with their scripts, assertions and tests, the same way the app's collection runner does, and writes reports your CI system can show. Its exit code fails the job when a request fails.

<!-- demo: command -->

```sh
butter test . --env ci --env-var token --reporter junit=reports/junit.xml
```

Use paths in CI, not [`@name`](import-export.md#use-a-collections-name): a fresh machine knows no collection names.

## Getting `butter`

- **Static binary.** Each release has `butter-x86_64-linux.tar.gz`: one file with no libraries to install, for any x86-64 Linux.

  ```sh
  curl -sSfL https://github.com/atbuy/butter/releases/latest/download/butter-x86_64-linux.tar.gz | tar -xz
  sudo mv butter-x86_64-linux/butter /usr/local/bin/
  ```

- **Container image.** `ghcr.io/atbuy/butter`, tagged `latest` and with each version, such as `0.2` and `0.2.0`. It is Alpine with `butter`, `git` and the usual certificate authorities, and its entry point is `butter`:

  ```sh
  docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/work" ghcr.io/atbuy/butter test . --env ci
  ```

  `--user` makes the reports yours rather than root's. CI systems that run their own commands in the image, such as GitLab and GitHub Actions container jobs, replace the entry point, so call `butter` in the script as shown below.

- **From source.** `cargo build --release -p butter-cli` gives `target/release/butter`. Add `--target x86_64-unknown-linux-musl --features static` for a static binary.

## Secrets

There is no keyring in CI, so secret values come from the job:

- `--env-var NAME` sets the variable `NAME` to the value of the environment variable of the same name, which is where CI systems put their secrets. The value never appears on the command line, so it stays out of logs and process lists.
- `--env-var NAME=VALUE` gives a value directly.
- `--env-file FILE` reads a `.env` file of `NAME=VALUE` lines.

These values win over the environment's, the folders' and the requests'. When the environment marks a variable as secret, its value is hidden in the terminal and in every report.

An environment that you [protect with a password](variables.md#protecting-an-environment-with-a-password) is protected on your machine only, so jobs run as before.

## Python scripts

> [!WARNING]
> Python scripts aren't sandboxed: they can do anything your account can. Allow only collections you trust.

Python scripts run only once they are allowed. At a terminal, `butter test` asks the first time and keeps the answer for the collection on that machine; in CI, pass `--allow-python`. Without it, a collection with Python scripts stops the job before anything is sent.

`--python`, or the `BUTTER_PYTHON` variable, picks the Python that runs them:

| Value             | Python                                                                      |
|-------------------|-----------------------------------------------------------------------------|
| `butter`          | An environment Butter makes for its scripts the first time it needs it. The default. |
| `project`         | The collection's `.venv`, or one in a folder above it.                      |
| `system`          | `python3` on the `PATH`.                                                    |
| `pyenv[:VERSION]` | A pyenv version, or the one `.python-version` names.                        |
| `conda:ENV`       | A conda environment.                                                        |
| a path            | That interpreter.                                                           |

In CI, `--python system` uses the job's Python, and `--python project` the `.venv` your packages are installed in. The container image has no Python: install it first, such as with `apk add python3`.

## Reports

Give `--reporter` once for each report:

| Format   | What it is                                                                                           |
|----------|------------------------------------------------------------------------------------------------------|
| `pretty` | Readable lines as the run goes, with the failures listed again at the end.                           |
| `junit`  | <abbr title="A file format for test results that nearly every CI system reads">JUnit XML</abbr>, which CI systems show as test results: a suite for each request, a case for each check.   |
| `html`   | One self-contained page, to keep as an artifact: the summary, and each failed request with its checks, console output and response. |
| `json`   | Every request with its response, checks and script output, and the totals, for your own tools.       |

`--reporter FORMAT=FILE` writes to a file and makes its folder when needed. Readable lines are printed while the run goes unless another report goes to standard output.

This is a run as `pretty` prints it:

<!-- demo: terminal -->

```sh
butter test . --env ci
```

```output
Shop API · ci · 3 requests

  auth
    ✓ POST    Log in        200 OK             785 µs      74 B
        ✓ res.status eq 200
  orders
    ✓ GET     List orders   200 OK             394 µs      40 B
        ✓ res.status eq 200
        ✓ res.body.orders.length gt 0
    ✓ POST    Create order  201 Created        245 µs      74 B
        ✓ res.status eq 201
        ✓ charges for every item

3 requests: 3 passed · 23 ms
4 assertions: 4 passed
1 test: 1 passed
```

<!-- end demo -->

## Choosing requests

```sh
butter test . --tag smoke                         # requests tagged smoke
butter test . --tag smoke,auth --exclude-tag slow
butter test orders                                # one folder
butter test . --include 'orders/**' --exclude '**/*-admin.butter'
```

Tags are set on the request's Docs tab in the app, or in its file: `tags = ["smoke"]` in a `.butter` file, or a `tags: [ smoke ]` list in the meta block of a `.bru` file.

## Comparing with the specification

`--check-spec` fails a request whose response isn't what the collection's OpenAPI file says, and `butter spec untested` lists what no test covers. See [Check against the specification](specification.md).

## Checking the tests themselves

`--check-tests` also fails tests that would pass whatever the API answers. See [Tests that can't fail](scripts.md#tests-that-cant-fail).

## Testing an app without its API

`butter mock shop-api -- npm test` runs your app's tests with a server that answers as the API would, and exits as they do. See [Mock server](mock-server.md#beside-your-tests).

## Rounds and data files

`--iterations 5` runs the requests five times. `--data rows.csv` runs them once for each row of a CSV file, whose first line names the columns, or of a JSON file holding a list of objects. A row's values fill `{{placeholders}}` and are there for scripts as iteration data. `--delay 200ms` waits between requests, and `--bail` stops at the first failure.

`--at-once 8` keeps up to eight requests on their way at the same time, across rounds too, which makes a long run much shorter. Each request then starts from the values known when the run starts: what one captures or a script sets isn't there for the others, and scripts can't choose the next request. Leave it out for requests that need a token or an id from an earlier one. Reports list the requests in the usual order either way. With `--bail`, no more requests are sent after a failure, and those already on their way finish.

## Exit codes

| Code | Meaning                                                                                                     |
|------|-------------------------------------------------------------------------------------------------------------|
| 0    | Every request passed.                                                                                       |
| 1    | A request failed a check, got a 4xx or 5xx response with no checks to expect it, or a script failed.        |
| 2    | Wrong usage, a broken request file, no request matched the filters, a file that can't be read or written, or sending or Python scripts that weren't allowed. |
| 3    | A request got no response: DNS, connection, TLS or timeout.                                                 |

## GitHub Actions

```yaml
name: API tests

on: [push, pull_request]

jobs:
  api:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Install butter
        run: |
          curl -sSfL https://github.com/atbuy/butter/releases/latest/download/butter-x86_64-linux.tar.gz | tar -xz
          echo "$PWD/butter-x86_64-linux" >> "$GITHUB_PATH"

      - name: Run the tests
        env:
          token: ${{ secrets.TOKEN }}
        run: >-
          butter test apis/shop --env ci --env-var token
          --reporter junit=reports/junit.xml
          --reporter html=reports/report.html

      - name: Keep the reports
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: api-test-reports
          path: reports/
```

## GitLab CI

```yaml
api-tests:
  image:
    name: ghcr.io/atbuy/butter:latest
    entrypoint: [""]
  script:
    - >-
      butter test apis/shop --env ci --env-var token
      --reporter junit=reports/junit.xml
      --reporter html=reports/report.html
  artifacts:
    when: always
    paths:
      - reports/
    reports:
      junit: reports/junit.xml
```

`token` is a CI/CD variable of the project, marked masked, named as the collection's variable.
