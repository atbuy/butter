# Variables

Write `{{name}}` anywhere in a request, and Butter fills in the variable's value when it sends the request: in the URL, headers, body, authentication and assertions. A value can hold other variables.

<!-- demo: variables -->

```http
GET {{ordersUrl}}?limit={{pageSize}}
Authorization: Bearer {{token}}
```

| Variable     | Collection                          | Local                   | Staging                           | Production                | Folder |
|--------------|-------------------------------------|-------------------------|-----------------------------------|---------------------------|--------|
| `baseUrl`    |                                     | `http://localhost:8080` | `https://api.staging.example.com` | `https://api.example.com` |        |
| `apiVersion` | `v1`                                |                         |                                   |                           |        |
| `ordersUrl`  | `{{baseUrl}}/{{apiVersion}}/orders` |                         |                                   |                           |        |
| `pageSize`   | `50`                                |                         |                                   |                           | `20`   |
| `token`      |                                     | *secret*                | *secret*                          | *secret*                  |        |

<!-- end demo -->

## Which value wins

When several places have a variable of the same name, the first of these is used:

1. a value given on the command line, with `--env-var` or `--env-file`
2. a value set while requests run, by a script or by `captures`
3. the row of a data file, in a run with one
4. the request
5. its folders, the innermost first
6. the environment, with its secrets
7. the collection

An entry that is switched off doesn't count, and an empty value does.

## Where variables are set

- **For a collection, folder or request:** in `vars`, in [its file](collection-files.md#settings-for-the-requests-inside) or in the app.
- **For an environment:** in [the environment's file](collection-files.md#environments), or with `Ctrl+Shift+E`.
- **From a response:** with [`captures`](request-files.md#captures). The value lasts until the run ends or, in the app, until you close the collection.
- **From a script:** with `vars.set("name", value)`, in [JavaScript](javascript.md) or [Python](python.md).
- **On the command line:** with `butter run --env-var name=value`.

```toml
vars = [
  { name = "pageSize", value = "20" },
  { name = "ordersUrl", value = "{{baseUrl}}/orders" },
]
```

## Confirming before a request is sent

For an environment you don't want to send to by accident, such as production, turn on **Confirm before sending** in the environment editor (`Ctrl+Shift+E`). The app then asks before it sends a request with that environment, and so do `butter run` and `butter test`, once for the whole run:

```output
Send POST https://staging.shop.example/orders with Staging? [y/N]
```

With no terminal to ask in, such as in a script, the commands send nothing and exit with code 2. Pass `--yes` to send without being asked. The setting is kept on your machine and isn't committed, so it doesn't affect CI or your teammates.

## Protecting an environment with a password

Secrets are kept in your keyring, which any program you run can read. For an environment where that isn't enough, such as production, choose **Protect…** in the environment editor (`Ctrl+Shift+E`) and give a password. Its secrets are then encrypted with the password and removed from the keyring. The password isn't stored anywhere.

- **In the app,** you type the password when you send a request with the environment or want to see its secrets. It locks again after 15 minutes, when you quit Butter, or when you choose **Lock now**. A request that only reads (`GET`, `HEAD` or `OPTIONS`) is sent straight away, and the app asks before it sends any other.
- **On the command line,** `butter run` and `butter test` can't use the secrets and send nothing, even while the environment is unlocked in the app. Give every secret yourself, with `--env-var` or `--env-file`, to run them. They too ask before sending anything that doesn't only read, unless you pass `--yes`.
- **In CI** and for your teammates nothing changes: the protection is kept on your machine and isn't committed.

Only variables marked as secret are protected. The rest are in the environment's file for anyone to read, so mark every token and password as secret. A copy of a secret somewhere else, such as in a `.env` file, your shell's variables or the Git history, isn't protected either.

> [!WARNING]
> Nobody can recover a forgotten password. Delete the environment, make it again and enter its secrets again.

To change the password or stop protecting the environment, use the **Protected** menu in the environment editor. Both need the password. A protected environment stays protected when you rename it, and a duplicate has the same password.

## Names

A name can have letters, digits, `_`, `-`, `.` and `$`. Capital letters matter: `{{baseUrl}}` and `{{baseurl}}` are different variables.

A variable that has no value is left as it is written, so you can see it in what was sent, and Butter warns you about it.

## The process environment

`{{process.env.NAME}}` gives a value from the `.env` file in the collection's folder, or else the environment variable `NAME` that Butter was started with.

## Dynamic values

These are made new each time they are filled in, so two in one request differ. A variable of the same name is used instead.

<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->

| Placeholder                 | What it gives                                      |
|-----------------------------|----------------------------------------------------|
| `{{$uuid}}`                 | A random UUID (version 4)                          |
| `{{$guid}}`                 | A random UUID (version 4)                          |
| `{{$randomUUID}}`           | A random UUID (version 4)                          |
| `{{$timestamp}}`            | The Unix time now, in seconds                      |
| `{{$isoTimestamp}}`         | The time now in ISO 8601, in UTC with milliseconds |
| `{{$randomInt}}`            | A whole number from 0 to 1000                      |
| `{{$randomBoolean}}`        | true or false                                      |
| `{{$randomAlphaNumeric}}`   | One letter or digit                                |
| `{{$randomNanoId}}`         | A random 21-character ID                           |
| `{{$randomPassword}}`       | 15 random letters and digits                       |
| `{{$randomHexColor}}`       | A color such as #3fa2c4                            |
| `{{$randomColor}}`          | A color name                                       |
| `{{$randomIP}}`             | An IPv4 address                                    |
| `{{$randomIPV6}}`           | An IPv6 address                                    |
| `{{$randomMACAddress}}`     | A MAC address                                      |
| `{{$randomSemver}}`         | A version such as 4.12.3                           |
| `{{$randomFirstName}}`      | A first name                                       |
| `{{$randomLastName}}`       | A last name                                        |
| `{{$randomFullName}}`       | A first and last name                              |
| `{{$randomUserName}}`       | A user name such as ada.lovelace42                 |
| `{{$randomEmail}}`          | An email address                                   |
| `{{$randomExampleEmail}}`   | An email address at example.com, .net or .org      |
| `{{$randomPhoneNumber}}`    | A phone number such as 555-301-4482                |
| `{{$randomCity}}`           | A city                                             |
| `{{$randomStreetName}}`     | A street name                                      |
| `{{$randomStreetAddress}}`  | A street address                                   |
| `{{$randomCountry}}`        | A country                                          |
| `{{$randomCountryCode}}`    | A two-letter country code                          |
| `{{$randomLatitude}}`       | A latitude                                         |
| `{{$randomLongitude}}`      | A longitude                                        |
| `{{$randomCompanyName}}`    | A company name                                     |
| `{{$randomDomainName}}`     | A domain name                                      |
| `{{$randomDomainWord}}`     | A word for a domain name                           |
| `{{$randomDomainSuffix}}`   | A domain suffix such as com                        |
| `{{$randomUrl}}`            | An https URL                                       |
| `{{$randomProtocol}}`       | http or https                                      |
| `{{$randomWord}}`           | A word                                             |
| `{{$randomWords}}`          | A few words                                        |
| `{{$randomLoremWord}}`      | A lorem ipsum word                                 |
| `{{$randomLoremWords}}`     | Three lorem ipsum words                            |
| `{{$randomLoremSentence}}`  | A lorem ipsum sentence                             |
| `{{$randomLoremParagraph}}` | A few lorem ipsum sentences                        |
| `{{$randomPrice}}`          | A price such as 42.99                              |
| `{{$randomCurrencyCode}}`   | A currency code such as EUR                        |
| `{{$randomDatePast}}`       | A time in the past year, in ISO 8601               |
| `{{$randomDateFuture}}`     | A time in the next year, in ISO 8601               |
| `{{$randomWeekday}}`        | A day of the week                                  |
| `{{$randomMonth}}`          | A month                                            |
| `{{$randomFileName}}`       | A file name such as report.pdf                     |
| `{{$randomFileExt}}`        | A file extension such as pdf                       |
| `{{$randomMimeType}}`       | A media type such as application/pdf               |
| `{{$randomUserAgent}}`      | A browser user agent                               |

<!-- End of the part written from Butter's code -->
