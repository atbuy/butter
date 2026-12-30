# Check against the specification

When a collection comes from an OpenAPI or Swagger file, Butter can compare every response with what the file says, and list what your tests don't cover yet.

<!-- demo: terminal -->

```sh
butter test shop-api --env local --check-spec
```

```output
Shop API · local · 2 requests

  orders
    ✗ GET     List orders  200 OK               1 ms      68 B
        ✓ res.status eq 200
        ✗ res.body.orders[0].total matches the specification
          expected a number, got "73.50" (and 1 more like it)
    ✓ GET     Get order    200 OK               1 ms      40 B
        ✓ res.status eq 200
        ✓ the response matches the specification

2 requests: 1 passed, 1 failed · 312 ms
4 assertions: 3 passed, 1 failed

Failed
  ✗ orders / List orders: 1 assertion failed
```

<!-- end demo -->

## Which file it is

[Importing](import-export.md#import) an API description remembers its file, in the app and from the command line. It is the `specification` line of `collection.butter`, relative to the collection:

```toml
format = 1
name = "Shop API"
specification = "../openapi.yaml"
```

An import into a folder of a collection puts the line in that folder's `folder.butter`, for the requests inside. For a collection you already have, add the line yourself or import the file again: requests that are there stay as they are.

Collections of `.bru` or OpenCollection files have no place for the line that other programs would leave alone, so it is in `spec-sync.json`, the [sync file](#the-sync-file):

```json
{
  "format": 1,
  "specification": "../openapi.yaml",
  "operations": {}
}
```

When others wouldn't have the file, because it is outside the Git repository, Butter remembers it on your computer only.

Butter reads OpenAPI 3.0 and 3.1, and Swagger 2.0. It never fetches a specification: save one from the web as a file first. What a `$ref` points to in another file isn't checked, and a note says so.

## Comparing responses

`--check-spec` works with `butter run` and `butter test`. `--spec FILE` compares with another file.

```sh
butter run shop-api/orders/list-orders.butter --env local --check-spec
butter test shop-api --env ci --check-spec --reporter junit=junit.xml
```

A request is matched to its operation by method and path. These are compared:

| Part         | What has to fit                                                                       |
|--------------|---------------------------------------------------------------------------------------|
| Status       | It is documented, by itself, as a range such as `4XX`, or as `default`                |
| Content type | It is one of those documented for the status                                          |
| Headers      | Required ones are there, and values fit their schemas                                 |
| Body         | JSON fits its schema: types, required fields, allowed values, limits and formats      |

Each difference is reported as a check that failed, with the field it is about. When the same is wrong with every entry of a list, it is reported once.

A field marked `writeOnly`, such as a password, mustn't be in a response. Fields the schema doesn't mention are fine unless it says `additionalProperties: false`. A request the specification doesn't have gets a warning and still counts by its own tests.

### In the app

A collection with a specification has an **API spec** row above its requests, and so has a folder with its own. It opens a tab with every operation, what your requests and tests cover of it, and its parameters, body and responses. **Not tested** and **No request** narrow the list to what is left to do. **Add request** adds a missing one the way an import would. The specification is only read here; **Open in editor** opens its file.

When the file isn't there, **Choose file…** points to where it is now, and **Remove link** keeps the requests without a specification.

The app compares every response with the API spec, of a single request and in a run. The differences are under **API spec** in the response's **Tests** tab and count as failed tests. In a JSON body the values are underlined too: point at one to see what is wrong. When something is missing, the bracket that opens its object is underlined. **Show operation** goes to what the specification says about the operation.

A request the spec doesn't have is sent as usual, and so is every request when the file is missing. A run says once that the file can't be read.

To stop comparing, turn off **Check responses** in the **API spec** tab. The choice is for this collection on your computer. `butter run` and `butter test` compare only with `--check-spec`.

## What isn't tested

<!-- demo: terminal -->

```sh
butter spec untested shop-api
```

```output
POST    /orders       no tests
GET     /orders/{id}  not tested: 404
DELETE  /orders/{id}  no request

3 of 4 operations not fully tested
```

<!-- end demo -->

This lists operations with no request, with requests but no tests, and documented statuses that no test names. A status counts when an assertion on `res.status` has it after `eq` or `in`, or when a line of a test script has both the word `status` and the number. `default` isn't counted.

The command exits with 1 when something is missing, so a job can insist on full coverage. Give a folder to look at only that part.

## When the specification changes

<!-- demo: terminal -->

```sh
butter spec changes shop-api
```

```output
Shop API · ../openapi.yaml

  New
    POST    /orders/{id}/refunds   Refund an order

  Changed
    GET     /orders                List orders
        limit     20 → 50  edited, yours is 3
        currency  added, optional
    PATCH   /orders/{id}/shipment  Mark as shipped
        address  moved from /orders/{id}

  Removed
    PUT     /products/{sku}/price  Update price

1 new, 2 changed, 1 removed
```

<!-- end demo -->

This lists what the specification now says and your requests don't: new operations, changed addresses, parameters, headers and body fields, and operations that are gone. It changes nothing, and exits with 1 when there is something, so a job can tell you that a collection is out of date.

```sh
butter spec sync shop-api
```

This makes the changes:

- New operations get a request, in the folder of their tag.
- Values that changed are put into the requests. **A value you edited stays yours.**
- An operation that moved to another path keeps its request, when its `operationId` is the same.
- Requests of operations that are gone are kept. Delete them yourself if you don't need them.
- Tests, scripts, examples and anything you added aren't touched.

If a file can't be written, everything is put back as it was.

### The sync file

Butter tells your edits from the specification's changes by what the specification said last time. That is in `spec-sync.json`, beside the file that names the specification. Importing writes it, and so does `sync`. Commit it with the requests: whoever pulls them then has nothing left to sync. It holds only what the specification says, never your own values.

A value you kept is asked about again only when the specification changes it once more. Without the file, as in a collection imported by an older version, every difference is listed and `sync` keeps yours.

## Reading the specification

```sh
butter spec show shop-api
butter spec show shop-api/orders/create-order.butter
butter spec show shop-api --operation "POST /orders"
```

The first lists the operations and the request for each. The others print the part of the file about one operation, with every schema it uses.

[AI agents](agents.md) have the same checks.
