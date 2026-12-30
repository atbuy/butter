# Collection, folder and environment files

A collection is a folder on your disk. Its folders are the ones you see in the app, and any folder with a `collection.butter` in it is a collection:

| File or folder                  | What it holds                                                |
|---------------------------------|--------------------------------------------------------------|
| `collection.butter`             | The collection's name, and settings for all its requests     |
| `environments/staging.butter`   | The variables of the environment called staging              |
| `orders/folder.butter`          | The folder's name and settings; optional                     |
| `orders/create-order.butter`    | A [request](request-files.md)                                |
| `orders/create-order.test.js`   | A [script](request-files.md#scripts) of that request         |
| `.env`                          | Values for [`{{process.env.NAME}}`](variables.md#the-process-environment) |
| `.butter/`                      | [Settings for your computer only](#settings-for-your-computer-only), ignored by Git |

## The collection

`collection.butter` can be as short as its first two lines.

```toml
format = 1
name = "Shop API"

headers = [
  { name = "Accept", value = "application/json" },
]

vars = [
  { name = "apiVersion", value = "v1" },
]

docs = '''
The shop's public API.
'''

[auth]
type = "bearer"
token = "{{token}}"
```

### `format`

The version of the file format, `1`.

### `ignore`

Folders that aren't part of the collection. A name leaves out every folder called that; a path such as `tools/fixtures` only that one. Without `ignore`, they are `node_modules` and `.git`.

```toml
format = 1
name = "Shop API"
ignore = ["node_modules", ".git", "tools/fixtures"]
```

### `specification`

The OpenAPI or Swagger file the requests come from, relative to the collection. Importing one writes the line. Responses can be [compared with it](specification.md).

```toml
format = 1
name = "Shop API"
specification = "../openapi.yaml"
```

It can also be an address, such as `{{baseUrl}}/openapi.json`. `specification_environment` then names the environment whose specification the requests follow. The copies in `spec-copy.*` files belong to it: see [From an address](specification.md#from-an-address).

A folder can have its own, in `folder.butter`, for the requests inside. It is relative to the collection too.

## Folders

`folder.butter` gives a folder a name of its own, a place among the others, and settings for the requests inside. A folder without the file works too.

```toml
name = "Orders"
order = 2

vars = [
  { name = "pageSize", value = "20" },
]
```

### `order`

The folder's place among the folders beside it, a whole number. Folders without one come last, by name.

## Settings for the requests inside

These work the same in `collection.butter` and in `folder.butter`, and are written as in a [request file](request-files.md).

### `name`

The name shown in the app.

### `headers`

Sent with every request inside. A folder's header replaces the collection's of the same name, and a request's replaces both.

### `vars`

Variables for every request inside. The closest one wins: see [which value wins](variables.md#which-value-wins).

### `captures`

Variables to take from the response of every request inside.

### `auth`

Used by every request inside that has no `[auth]` of its own. A folder can have `type = "none"` to stop using the collection's.

### `docs`

Notes in Markdown, shown with the folder or collection.

### Scripts for every request

Scripts named `collection.pre.js` or `folder.test.py` run for every request inside, with the same endings as a [request's scripts](request-files.md#scripts).

## Environments

Each file in `environments` is an environment, named after the file. Choose one in the app with `Ctrl+E`, or with `butter run --env staging`.

```toml
vars = [
  { name = "baseUrl", value = "https://api.staging.example.com" },
  { name = "username", value = "ada" },
  { name = "debug", value = "true", enabled = false },
]

secrets = ["password", "token"]

color = "#d97706"
```

### `secrets`

The names of variables whose values are never written to a file. You type the values in the app, and they are kept in your system's keyring or, when none is running, in an encrypted file that Git ignores. In CI, [pass them](ci.md#secrets) to the command.

A secret that is switched off is written as a table:

```toml
secrets = ["token", { name = "oldToken", enabled = false }]
```

### `color`

A color for the environment, such as `"#d97706"`, so that production doesn't look like staging in the app.

## Settings for your computer only

What only fits your own computer isn't in these files. Butter keeps it in the `.butter` folder of the collection or with your account's settings, never in Git. In the app, open the collection's settings for:

- **Certificates:** client certificates for servers that ask for one, more certificate authorities to trust, and servers whose certificates aren't checked
- **Proxy:** the system's proxy, none, or one of the collection's own
- **Python:** which Python runs the scripts
- **Agents:** what [AI agents](agents.md#what-agents-may-do) may do

The environment editor has two more: [asking before a request is sent](variables.md#confirming-before-a-request-is-sent) and [protecting an environment with a password](variables.md#protecting-an-environment-with-a-password).

On the same computer, `butter` follows all of this except the choice of Python, which it takes from `--python`. In CI, give it what it needs as [options](commands.md#butter-test), such as `--cert`, `--cacert` and `--proxy`.
