# Request files

A request is a `.butter` file, written in [TOML](https://toml.io). The app and the command line read the same files, and you can edit them by hand. Butter changes only the lines you change, so your comments and layout stay.

```toml
name = "Create order"
order = 2
method = "POST"
url = "{{baseUrl}}/orders"

headers = [
  { name = "Accept", value = "application/json" },
]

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

Only `method` is required to send a request. TOML needs `[body]` and `[auth]` to come after everything else.

Any text can hold `{{variables}}`: see [Variables](variables.md).

## The request

### `name`

The name shown in the app. Without one, it is the file's name.

### `order`

The request's place in its folder, a whole number. Requests with the lowest number come first, then those without one, by name.

### `method`

`"GET"`, `"POST"` or any other method.

### `url`

The address, with its query. A part of the path that starts with a colon, such as `:id`, is filled in from `path_params`.

```toml
method = "GET"
url = "{{baseUrl}}/orders/:id?expand=items"

path_params = [
  { name = "id", value = "1043" },
]
```

### `params`

The query parameters as the app lists them. **What is sent is the query in `url`**: when you edit a file by hand, change it there. `params` keeps what a URL can't hold, such as parameters that are switched off and descriptions.

```toml
method = "GET"
url = "{{baseUrl}}/orders?status=open"

params = [
  { name = "status", value = "open", description = "Only orders in this state" },
  { name = "cursor", value = "", enabled = false },
]
```

### `path_params`

The values of the `:name` parts of the path in `url`.

### `headers`

The headers to send. A header here replaces one with the same name from the [folder or collection](collection-files.md#headers).

```toml
method = "GET"
url = "{{baseUrl}}/orders"

headers = [
  { name = "Accept", value = "application/json" },
  { name = "X-Debug", value = "1", enabled = false },
]
```

### `vars`

Variables for this request only. They win over the ones from its folders, the environment and the collection.

```toml
method = "GET"
url = "{{baseUrl}}/orders?limit={{pageSize}}"

vars = [
  { name = "pageSize", value = "10" },
]
```

### `tags`

Labels for choosing which requests a run takes, as in `butter test --tag smoke`.

```toml
tags = ["smoke", "orders"]
```

### `docs`

Notes about the request in Markdown, shown on its Docs tab.

```toml
docs = '''
Lists orders, **newest first**.
'''
```

## Entries in a list

`params`, `path_params`, `headers`, `vars`, `captures`, `assertions` and form fields are lists with an entry a line. Every entry can also have:

| Field         | What it does                                                       |
|---------------|--------------------------------------------------------------------|
| `enabled`     | `false` keeps the entry in the file without using it               |
| `description` | What the entry is for                                              |
| `type`        | The kind of value it takes, such as `"integer"`, for your own notes |
| `required`    | `true` marks an entry the server needs                             |

## The response

### `assertions`

Checks on the response that need no script. `check` says where to look and `expect` what to find there: see [Assertions](assertions.md).

```toml
assertions = [
  { check = "res.status", expect = "eq 200" },
  { check = "res.body.orders.length", expect = "gt 0" },
]
```

### `captures`

Keeps part of the response in a variable, for the requests that follow. `from` is `res.status`, `res.body` with a path into its JSON, or a header.

```toml
captures = [
  { name = "token", from = "res.body.token" },
  { name = "firstId", from = "res.body.orders[0].id" },
  { name = "etag", from = "res.headers.etag" },
]
```

## The body

`[body]` has a `type`, which also sets the `Content-Type` header unless you set one yourself.

| `type`        | What is sent                          | Its fields             |
|---------------|---------------------------------------|------------------------|
| `"none"`      | No body                               |                        |
| `"json"`      | JSON                                  | `content`              |
| `"text"`      | Plain text                            | `content`              |
| `"xml"`       | XML                                   | `content`              |
| `"sparql"`    | A SPARQL query                        | `content`              |
| `"form"`      | A URL-encoded form                    | `fields`               |
| `"multipart"` | A form that can hold files            | `parts`                |
| `"graphql"`   | A GraphQL query and its variables     | `query`, `variables`   |
| `"file"`      | A file, as it is                      | `files`                |

### JSON, text, XML and SPARQL

`content` is the text to send. `'''` starts and ends text of several lines, in which nothing needs escaping.

```toml
[body]
type = "json"
content = '''
{
  "sku": "TPS-001",
  "quantity": 3
}
'''
```

### Forms

```toml
[body]
type = "form"
fields = [
  { name = "grant_type", value = "password" },
  { name = "username", value = "{{username}}" },
]
```

### Multipart forms and uploads

A part has a `value`, or `files` with paths relative to the collection's folder. `content_type` is optional.

```toml
[body]
type = "multipart"
parts = [
  { name = "title", value = "Receipt" },
  { name = "photo", files = ["files/receipt.jpg"], content_type = "image/jpeg" },
]
```

### GraphQL

`variables` is JSON, and can be left out.

```toml
method = "POST"
url = "{{baseUrl}}/graphql"

[body]
type = "graphql"
query = '''
query Order($id: ID!) {
  order(id: $id) { status total }
}
'''
variables = '''
{ "id": 1043 }
'''
```

### A file as the body

The first file that isn't switched off is sent, so you can keep several to choose from.

```toml
[body]
type = "file"
files = [
  { path = "files/orders.csv", content_type = "text/csv" },
  { path = "files/empty.csv", content_type = "text/csv", enabled = false },
]
```

## Authentication

`[auth]` has a `type` and its fields. Without `[auth]`, a request uses its folder's, or else the collection's. Keep passwords and tokens in [secret variables](collection-files.md#secrets), so that they are never in a file.

| `type`      | What it is                              | Its fields                                                                                           |
|-------------|-----------------------------------------|------------------------------------------------------------------------------------------------------|
| `"inherit"` | The folder's or collection's            |                                                                                                      |
| `"none"`    | None, whatever the folder has           |                                                                                                      |
| `"bearer"`  | A token in the `Authorization` header   | `token`                                                                                              |
| `"basic"`   | A user name and password                | `username`, `password`                                                                               |
| `"api_key"` | A key in a header or the query          | `key`, `value`, `placement`                                                                          |
| `"digest"`  | Digest                                  | `username`, `password`                                                                               |
| `"ntlm"`    | NTLM, always over HTTP/1.1              | `username`, `password`, `domain`                                                                     |
| `"wsse"`    | An `X-WSSE` header                      | `username`, `password`                                                                               |
| `"aws_v4"`  | AWS Signature Version 4                 | `access_key_id`, `secret_access_key`, `session_token`, `service`, `region`, `profile_name`           |

A request with `"oauth2"` keeps its fields, but Butter can't send it yet.

### Bearer token

```toml
[auth]
type = "bearer"
token = "{{token}}"
```

### Basic, Digest and WSSE

```toml
[auth]
type = "basic"
username = "{{username}}"
password = "{{password}}"
```

### API key

`placement` is `"header"` or `"query"`, and `key` the name of the header or parameter.

```toml
[auth]
type = "api_key"
key = "X-API-Key"
value = "{{apiKey}}"
placement = "header"
```

### AWS

Give the keys, or the name of a profile in `~/.aws/credentials` or `~/.aws/config`.

```toml
[auth]
type = "aws_v4"
service = "execute-api"
region = "eu-central-1"
profile_name = "staging"
```

## Scripts

Scripts are files beside the request, with its name:

| File                                           | When it runs                 |
|------------------------------------------------|------------------------------|
| `create-order.pre.js`, `create-order.pre.py`   | Before the request is sent   |
| `create-order.post.js`, `create-order.post.py` | After the response           |
| `create-order.test.js`, `create-order.test.py` | After the response, as tests |

See [Scripts and tests](scripts.md), and what scripts can use in [JavaScript](javascript.md) and [Python](python.md).

## Examples

Responses kept to show what an API answers are in a file of their own, such as `create-order.examples.toml` beside `create-order.butter`. Save one from a response in the app, or write it by hand. Sending never changes them.

```toml
[[example]]
name = "Created"
description = "A new order is open until it is paid."

[example.request]
method = "POST"
url = "{{baseUrl}}/orders"

[example.request.body]
type = "json"
content = '''
{ "sku": "TPS-001", "quantity": 3 }
'''

[example.response]
status = 201
headers = [
  { name = "Content-Type", value = "application/json" },
]

[example.response.body]
type = "json"
content = '''
{ "id": 1043, "status": "open", "total": 73.5 }
'''
```

A file can have several, each starting with `[[example]]`. The body of a response has the type `"json"`, `"text"`, `"xml"`, `"html"` or `"binary"`, which is written as Base64.
