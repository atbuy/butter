# Mock server

`butter mock` answers as your API would, from the examples saved in a collection and its OpenAPI file. Use it to build an app before the API is ready, without a network, or to see how the app copes with an error.

<!-- demo: terminal -->

```sh
butter mock shop-api
```

```output
Shop API on http://127.0.0.1:4010
4 requests. Stop with Ctrl+C.

14:02:11  GET     /orders/1042             200  Example, Paid order
14:02:12  POST    /orders                  201  Example, Created
14:02:15  GET     /orders                  200  Specification
14:02:19  GET     /ordrs                   404  Nothing answers GET /ordrs. The closest is GET /orders.
```

<!-- end demo -->

Point your app to that address instead of the real API. Nothing is sent to the real one. Each request shows what answered it.

An OpenAPI or Swagger file is enough too, without a collection:

```sh
butter mock openapi.yaml
```

## Which answer

The first of these that there is:

1. What the request [asks for](#ask-for-an-answer).
2. The answer you [chose](#choose-an-answer).
3. The example saved from the same address. If its address has a query, the request must have it too.
4. The request's first example that succeeded, or its first one.
5. The first successful response in the specification, by its own example or made from its schemas.

Otherwise it is a 404 that says why, and names the closest request when it looks like a typing mistake.

The path of your API's address, such as `/v1` in `https://api.example.com/v1`, may be there or not. A path that matches word for word goes before one with a parameter: `/orders/latest` before `/orders/{id}`.

An answer made from a schema has values that suit each field's name and keep to its limits: a product's `name` is "Desk lamp", and a `createdAt` is a date. They are the same every time. Examples in the specification always go before them.

Answers don't depend on the body that was sent, so GraphQL requests to one address all get the same one. Values hidden in an example, such as a token, are sent as `hidden`.

## Choose an answer

To see what your app does when something goes wrong, give the request and the answer:

```sh
butter mock shop-api --answer "Create order=Out of stock"
butter mock shop-api --answer "GET /orders/{id}=404" --delay 400ms
```

The request is its name, or its method and path. The answer is the name or the status of an example, or a status in the specification. `--delay` makes every answer wait, as over a slow network.

## Ask for an answer

A test can ask for the answer it needs with a `Prefer` header, while other requests get the usual one:

```sh
curl http://127.0.0.1:4010/orders/1042 -H "Prefer: code=404"
curl http://127.0.0.1:4010/orders -X POST -H "Prefer: example=Out of stock"
```

If there is no such answer, it is a 404 that says so.

## While it runs

Save a request or an example, and the next answers use it within a second or two. If a file can't be read, a warning says so.

Pages in a browser may read the answers from any address, so the app you are making can be on another port.

Only your computer can reach the server. To try the app on a phone in the same network, add `--lan`, which also prints the address to use there. Anyone in that network can then read the answers.

## Beside your tests

Give a command after `--`, and it runs with the server beside it:

```sh
butter mock shop-api -- npm test
```

The command starts once the server answers. When it ends, the server stops, and the exit code is the command's, so a failed test fails the job in CI too. The log goes to standard error, apart from what the command prints.

The address is in the `BUTTER_MOCK_URL` environment variable. If your app reads it from another one, set that in a shell. With `--port 0`, several can run at once:

```sh
butter mock shop-api --port 0 -- sh -c 'API_URL=$BUTTER_MOCK_URL npm test'
```

## In scripts

`--port 0` takes any free port, and `--output json` prints a line for each event. The first has the address:

```json
{"event":"started","name":"Shop API","url":"http://127.0.0.1:41873","urls":["http://127.0.0.1:41873"],"requests":4,"answered":4}
```

All options are in [`butter mock`](commands.md#butter-mock).
