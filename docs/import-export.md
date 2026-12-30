# Import, export and convert

## Import

Choose **Import…** on the start screen or press `Ctrl+Alt+I`. From the command line:

```sh
butter import openapi.yaml --into shop-api
butter import capture.har --into shop-api --host api.example.com
```

Butter reads:

- OpenAPI 3.0 and 3.1, and Swagger 2.0 descriptions
- cURL commands, which you can also paste into the URL field
- <abbr title="HTTP Archive: requests and responses saved from a browser's network tools">HAR</abbr> files
- collections, environments and workspaces exported from other API clients

It reports anything it couldn't convert, and `butter import` then exits with an error.

Add `--dry-run` to see what would be imported without writing anything:

<!-- demo: terminal -->

```sh
butter import openapi.yaml --into shop-api --dry-run
```

```output
Would import 4 requests in 2 folders and 1 environment from an OpenAPI 3.0 description into the new collection shop-api/ (.butter files)
  Orders/
    GET     List orders  {{baseUrl}}/orders
    POST    Create order  {{baseUrl}}/orders
    GET     Get order  {{baseUrl}}/orders/:id
  Products/
    GET     List products  {{baseUrl}}/products
  api.example.com environment

not imported  OpenID Connect auth isn't supported: its settings are kept, but requests using it won't send until it is.
              Orders / Create order
```

<!-- end demo -->

Import a newer version of an API description into the same collection to add its new operations and keep your edits.

With `--dry-run` you see first what the update would add, and which of your requests to review:

```sh
butter import openapi.yaml --into shop-api --dry-run
```

```output
Would update “Shop API” from an OpenAPI 3.0 description: 1 request added; 4 requests already there, 1 to review
Collection: /home/you/code/shop-api
  Orders/
    POST    Refund order  {{baseUrl}}/orders/:id/refund

changed   The description now has the query parameter since: the request is kept as it is, for you to review.
          Orders / List orders
left out  The environment api.example.com is already there and is kept as it is.
```

Butter remembers which file an API description was, to [compare responses with it](specification.md).

### Use a collection's name

`@name` stands for a collection's folder, so you can import into it from anywhere. This imports the description a server publishes into the collection called Shop API:

```sh
butter import http://localhost:8000/openapi.json --into @shop-api
```

Butter remembers the address, to [fetch it again](specification.md#from-an-address) when you ask.

Butter knows the names of the collections you have opened in the app, and of those you made or imported into from the command line with `new`, `import` or `convert --into`. `butter list` shows them with their paths.

Case and punctuation don't matter: `@shop-api` and `"@Shop API"` find the same collection. `@shop-api/orders` is a folder inside it. Names also work with `run`, `test`, `export`, `convert`, `check-secrets` and `spec`.

When two collections share a name, such as after `convert --into` made a copy, Butter lists both paths and you give the one you mean. For a folder that is really called `@shop`, write `./@shop`.

### Examples

Example responses come along. From an API description, each response of an operation becomes an example of its request. When the description gives no example body, Butter makes one from the schema and says so in the example's description. A newer version adds examples for responses that had none and leaves yours alone.

### Descriptions

What an API description says about parameters, headers and form fields is kept with each of them: the description, the type and whether it is required. The fields of a JSON or XML body become a table in the request's docs. A newer version fills in descriptions that are empty and leaves yours alone. Exporting to OpenAPI writes them all back.

Collection files and workspace exports have one description for each parameter, header and form field. Butter reads it and writes it, with the type and whether it is required in front: `Integer, required. The most to return.` HAR files and cURL commands have no descriptions.

## Export

```sh
butter export shop-api --to openapi --out shop.yaml
```

A collection, or one folder of it, exports to:

| `--to`           | What you get                                      |
|------------------|---------------------------------------------------|
| `openapi`        | An OpenAPI 3.1 description                        |
| `collection`     | A collection file, format 2.1                     |
| `workspace`      | A workspace export, version 5                     |
| `bru`            | A folder of `.bru` files                          |
| `opencollection` | A folder of [OpenCollection](https://www.opencollection.com) files |

> [!NOTE]
> Secret values are left out unless you add `--include-secrets`.

Examples are exported to every format except `workspace`, which has no place for them.

## Copy as code

A request can be copied as cURL, HTTPie, JavaScript `fetch` or Python code from the copy button beside Send. `butter run --print` does the same from the command line. Secret values stay as their names unless you add `--show-secrets`:

<!-- demo: terminal -->

```sh
butter run shop-api/orders/create-order.butter --env local --print curl
```

```output
curl http://localhost:8080/orders \
  --header 'Content-Type: application/json' \
  --header 'Authorization: Bearer {{token}}' \
  --data-raw '{ "sku": "TPS-001", "quantity": 3 }'
```

<!-- end demo -->

## File formats

Butter stores a collection as `.butter` files, `.bru` files or OpenCollection YAML. It edits each format in place and changes only the lines you changed.

To move a collection to another of these formats:

```sh
butter convert shop-api --to butter --dry-run
```

This lists anything that can't go across. Run it again without `--dry-run` to convert.

Examples are kept where each format has a place for them: in `example` blocks of a `.bru` file, in the `examples` list of an OpenCollection file, and in a file beside the request in Butter's own format, such as `create-order.examples.toml` beside `create-order.butter`.
