# Check against the specification

When a collection comes from an OpenAPI or Swagger description, Butter can compare every response with what it says, and list what your tests don't cover yet.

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

Butter reads OpenAPI 3.0 and 3.1, and Swagger 2.0. What a `$ref` points to in another file isn't checked, and a note says so.

## From an address

Many frameworks write the specification themselves and serve it with the API: FastAPI has it at `/openapi.json`. Import that address while the API runs:

```sh
butter import http://localhost:8000/openapi.json --into shop-api
```

The collection keeps the address, with a variable of your environment where its value fits, and a copy of the specification:

```toml
specification = "{{baseUrl}}/openapi.json"
specification_environment = "Local"
```

Commit the copy with the requests. Everything uses it, so tests work without a connection and in CI. Butter only fetches the specification again when you ask:

```sh
butter spec sync shop-api --fetch
```

This fetches it, then changes the requests [as below](#when-the-specification-changes).

Only the address is requested. The collection's headers and auth aren't sent, because the address may be someone else's. If the specification needs a login, save it as a file, or put a secret variable in the address.

### One for each environment

When the address has a variable, each environment has its own copy. Fetch another one with its name:

```sh
butter spec sync shop-api --fetch --env Staging
butter test shop-api --env Staging --check-spec
```

A response is compared with the specification of the environment it came from. An API you are still changing on your computer can then differ from staging without failing its tests.

The requests follow one environment, the one in `specification_environment`. Fetching for another only refreshes its copy. An environment without a copy is compared with the one the requests follow.

The copies are beside the file that names the specification: `spec-copy.Local.json`, `spec-copy.Staging.json`, or `spec-copy.json` when the address has no variables.

### Operation IDs in FastAPI

FastAPI makes each `operationId` from the function's name and its path, so the ID changes when the path does. Butter still recognizes the operation when its method and name are the same and no other fits. To have IDs that stay, make them from the name alone:

```python
from fastapi import FastAPI
from fastapi.routing import APIRoute


def operation_id(route: APIRoute) -> str:
    return route.name


app = FastAPI(generate_unique_id_function=operation_id)
```

Each function then needs a name of its own.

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

**API spec** is the first row above a collection's requests. Without a specification, open it to add one: choose a **File**, or enter the **Address** the API serves it at and press **Sync**. Your requests stay as they are, and **Changes** lists what the specification has and they don't. A folder has a row when it has a specification of its own.

With a specification, the row opens a tab with every operation, what your requests and tests cover of it, and its parameters, body and responses. **Not tested** and **No request** narrow the list to what is left to do. **Add request** adds a missing one the way an import would. The specification is only read here; **Open in editor** opens its file.

When the file isn't there, **Choose file…** points to where it is now, and **Remove link** keeps the requests without a specification.

The app compares every response with the API spec, of a single request and in a run. The differences are under **API spec** in the response's **Tests** tab and count as failed tests. In a JSON body the values are underlined too: point at one to see what is wrong. When something is missing, the bracket that opens its object is underlined. **Show operation** goes to what the specification says about the operation.

When the spec comes from an address, **Sync** fetches it again with the environment you have chosen, and the tab shows that environment's spec. **Source** lists all environments with the version each has, and **Requests follow** picks the one your requests are made from. When the API can't be reached, the tab says so and the copy is used. Then it opens **Changes** when the requests differ from it.

**Compare** puts the specs of two environments beside each other: what changes for callers of the first when it gets the version of the second. **Breaks** marks what can break them, and **Breaks callers** leaves out the rest. The button between the two swaps them. It compares the copies from the last sync and changes nothing. [Compare two environments](#compare-two-environments) does the same in the terminal.

**Source** is also where you exchange a file for an address, or the other way around. **Import** takes either too, and makes the requests at the same time. That is also how a folder gets a spec of its own.

A request the spec doesn't have is sent as usual, and so is every request when the file is missing. A run says once that the file can't be read.

To stop comparing, turn off **Check responses** in the **API spec** tab. The choice is for this collection on your computer. `butter run` and `butter test` compare only with `--check-spec`.

## Check with another environment

`--also-check NAME` tells whether a request that works in one environment would work in another. The request is sent only to the environment you give with `--env`; what was sent and what came back are compared with the other one's saved specification.

```sh
butter test shop-api --env Local --also-check Staging
```

```output
Shop API · Local
Also checked with Staging's specification, version 2.4, fetched 3 hours ago

  ✗ GET     List orders  200 OK              12 ms     468 B
      ✗ res.body.orders[0].total matches Staging's specification
        expected text, got 73.5

1 request: 0 passed, 1 failed · 31 ms
1 assertion: 0 passed, 1 failed
```

It works with `butter run` and `butter test`, with or without `--check-spec`, and can be given more than once. A request fails when:

- the other specification doesn't have its operation
- a parameter or field it needs is missing, or what was sent doesn't fit
- the response doesn't fit, as with `--check-spec`

In the app, open a response's **Tests** tab and choose under **Other environments**. The response that is already there is compared at once, and so is every one after it. What differs is orange, with **Sent** or **Response** beside it, and the tab shows how many there are. It never fails a test. **No spec** marks an environment that wasn't synced yet. The choice is for this request on your computer, and turning off **Check responses** turns this off too.

To check several requests at once, choose under **Also check with** in the results of requests sent together, or in the runner. The choice is shared by both, for this collection on your computer, and is added to what each request has of its own. Each row then has a tick or the number of differences; select it to see them, or click the number to go straight to the **Tests** tab. A dash means that not everything could be compared, for example because the other specification has no such operation and yours doesn't either. A run kept in the history shows what it was compared with.

Something you send that the other specification doesn't know is only mentioned, as most servers ignore it. Auth isn't compared, and secrets are hidden. Each environment needs a copy of its own: see [One for each environment](#one-for-each-environment).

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

## Compare two environments

<!-- demo: terminal -->

```sh
butter spec compare shop-api Staging Local
```

```output
Shop API · Staging 2.4 → Local 2.5

  Different
    GET     /orders                List orders
        limit           query  20 if left out → 50 if left out
        currency        query  added: string, optional
        orders[].total  200    string → number                  breaks callers
    PATCH   /orders/{id}/shipment  Mark as shipped
        path  moved from /orders/{id}  breaks callers

  Only in Staging
    PUT     /products/{sku}/price  Update price  breaks callers

  Only in Local
    POST    /orders/{id}/refunds   Refund an order

4 operations differ, 3 break callers of Staging
```

<!-- end demo -->

This is what changes for those who call Staging once it gets the version on your computer. Turn the names around to see it from the other side. It needs a specification with [a copy for each environment](#one-for-each-environment), reads only those copies and changes nothing.

What stops callers is marked with **breaks callers**, and then the command exits with 1, so a job can check it before a release. Everything else is only listed:

| Part       | Breaks callers                                                                                           | Only listed                                      |
|------------|----------------------------------------------------------------------------------------------------------|--------------------------------------------------|
| Operations | One is gone, or moved to another path                                                                    | A new one, or one that is now deprecated         |
| Sent       | Something new is required; a type, value or format is no longer accepted; a limit is tighter             | New optional ones, those that are gone, defaults |
| Answers    | A field is gone, may be missing or may be null; it has another type; a status that means success is gone | New fields, allowed values and statuses          |
| Auth       | A way to log in is gone                                                                                  | A new way                                        |

An operation that moved is recognized by its `operationId`, or by its method and name when no other fits. Descriptions, examples, the order things are in and the names of schemas aren't compared. `--output json` prints the same for a script.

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
- An operation that moved to another path keeps its request, when its `operationId` is the same, or its method and name are and no other operation fits.
- Requests of operations that are gone are kept. Delete them yourself if you don't need them.
- Tests, scripts, examples and anything you added aren't touched.

If a file can't be written, everything is put back as it was.

### Choosing in the app

The **API spec** row in the sidebar counts the operations that differ, and the tab lists them under **Changes**. The same choices are made for you as with `butter spec sync`, and you can change each one:

- Untick a new or changed operation to leave it for later. It stays in the list.
- For each value of a changed one, pick **Yours** or **Spec**.
- Tick one that was removed to delete its request.

The button says what it will do, such as **Add 1, update 2, keep 1**, and nothing changes before you press it. **Undo** in the message that follows puts every file back, unless you edited one of them since.

With an address, **Changes** is always about the environment your requests follow, whichever one is chosen.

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
