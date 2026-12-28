# Assertions

An assertion checks part of the response without a script. Add them on a request's Tests tab, or as [`assertions`](request-files.md#assertions) in its file. `check` says where to look, and `expect` holds an operator and a value:

<!-- demo: checks -->

```toml
assertions = [
  { check = "res.status", expect = "eq 200" },
  { check = "res.body.orders.length", expect = "gt 0" },
  { check = "res.body.orders[0].total", expect = "between 1, 100" },
]
```

## What to check

| `check`                                     | What it is                                       |
|---------------------------------------------|--------------------------------------------------|
| `res.status`                                | The status code                                  |
| `res.responseTime`                          | How long the response took, in milliseconds      |
| `res.body`                                  | The whole body                                   |
| `res.body.name`                             | A field of a JSON body                           |
| `res.body.items[0]`                         | An entry of a list, counted from 0               |
| `res.body["any key"]`                       | A field whose name has spaces or other characters |
| `res.body.items.length`                     | The length of a list or text                     |
| `res.headers.etag`                          | A header, whatever its capital letters           |
| `res.headers["content-type"]`               | The same, for any name                           |

## Values

- Values are read as JSON where they can be: `200`, `true`, `null`, `[1, 2]`. Anything else is text, which needs no quotes.
- Text and a number are equal when they read the same, so a header's `5` equals `5`.
- A value without an operator must be equal: `200` means `eq 200`.
- A value can hold `{{variables}}`.

## Operators

<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->

The examples all pass for this response, with status 200 and a `Content-Type` of `application/json; charset=utf-8`:

```json
{
  "id": 1043,
  "status": "open",
  "total": 73.5,
  "paid": false,
  "note": "",
  "coupon": null,
  "items": ["TPS-001", "TPS-002"]
}
```

| Operator      | Passes when the target is                                | Example `check`            | Example `expect`              |
|---------------|----------------------------------------------------------|----------------------------|-------------------------------|
| `eq`          | Equal to the value                                       | `res.status`               | `eq 200`                      |
| `neq`         | Not equal to the value                                   | `res.body.status`          | `neq closed`                  |
| `gt`          | Greater than the number                                  | `res.body.total`           | `gt 50`                       |
| `gte`         | The number or greater                                    | `res.body.items.length`    | `gte 2`                       |
| `lt`          | Less than the number                                     | `res.responseTime`         | `lt 500`                      |
| `lte`         | The number or less                                       | `res.body.total`           | `lte 73.5`                    |
| `in`          | One of a list                                            | `res.status`               | `in [200, 201]`               |
| `notIn`       | None of a list                                           | `res.body.status`          | `notIn ["closed", "lost"]`    |
| `contains`    | Text that holds the value, or a list that has it         | `res.body.items`           | `contains TPS-001`            |
| `notContains` | Text or a list without the value                         | `res.body.items`           | `notContains TPS-009`         |
| `length`      | This long, as text or a list                             | `res.body.items`           | `length 2`                    |
| `matches`     | Text that matches a regular expression                   | `res.body.items[0]`        | `matches ^TPS-\d+$`           |
| `notMatches`  | Text that doesn't match a regular expression             | `res.body.status`          | `notMatches \d`               |
| `startsWith`  | Text that starts with the value                          | `res.headers.content-type` | `startsWith application/json` |
| `endsWith`    | Text that ends with the value                            | `res.body.items[1]`        | `endsWith 002`                |
| `between`     | From the first number to the second, both included       | `res.status`               | `between 200, 299`            |
| `isEmpty`     | Text, a list or an object with nothing in it             | `res.body.note`            | `isEmpty`                     |
| `isNotEmpty`  | Text, a list or an object with something in it           | `res.body.items`           | `isNotEmpty`                  |
| `isNull`      | `null`                                                   | `res.body.coupon`          | `isNull`                      |
| `isUndefined` | Not in the response                                      | `res.body.error`           | `isUndefined`                 |
| `isDefined`   | In the response                                          | `res.body.id`              | `isDefined`                   |
| `isTruthy`    | Anything but `false`, `0`, `null`, empty text or nothing | `res.body.id`              | `isTruthy`                    |
| `isFalsy`     | `false`, `0`, `null`, empty text or nothing              | `res.body.paid`            | `isFalsy`                     |
| `isJson`      | A JSON object or list                                    | `res.body`                 | `isJson`                      |
| `isNumber`    | A number                                                 | `res.body.total`           | `isNumber`                    |
| `isString`    | Text                                                     | `res.body.status`          | `isString`                    |
| `isBoolean`   | `true` or `false`                                        | `res.body.paid`            | `isBoolean`                   |
| `isArray`     | A list                                                   | `res.body.items`           | `isArray`                     |

<!-- End of the part written from Butter's code -->
