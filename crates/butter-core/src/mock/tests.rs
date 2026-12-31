use std::fmt::Write as _;
use std::fs;

use tempfile::TempDir;

use super::*;
use crate::http::Response;
use crate::local::LocalSettings;

const SPEC: &str = r##"
openapi: 3.1.0
info: { title: Shop, version: "1" }
servers: [{ url: "https://api.shop.test/v1" }]
paths:
  /orders:
    get:
      summary: List orders
      responses:
        "200": { description: All, content: { application/json: { example: [] } } }
    post:
      summary: Create order
      responses:
        "422": { description: Wrong, content: { application/json: { schema: { $ref: "#/components/schemas/Error" } } } }
        "201": { description: Created, content: { application/json: { schema: { $ref: "#/components/schemas/Order" } } } }
  /orders/latest:
    get:
      summary: Latest order
      responses:
        "200": { description: Latest, content: { application/json: { schema: { $ref: "#/components/schemas/Order" } } } }
  /orders/{id}:
    parameters: [{ name: id, in: path, required: true, schema: { type: integer } }]
    get:
      summary: Get order
      responses:
        "200": { description: One, content: { application/json: { schema: { $ref: "#/components/schemas/Order" } } } }
        "4XX": { description: Wrong, content: { application/json: { schema: { $ref: "#/components/schemas/Error" } } } }
    delete:
      summary: Cancel order
      responses:
        "204": { description: Gone }
  /reports/{name}.csv:
    get:
      summary: Report
      responses:
        default: { description: Any, content: { text/csv: { example: "a,b" } } }
components:
  schemas:
    Error: { type: object, required: [error], properties: { error: { type: string } } }
    Order:
      type: object
      required: [id, sku, placed]
      properties:
        id: { type: integer, readOnly: true }
        sku: { type: string }
        placed: { type: string, format: date-time }
        status: { enum: [open, paid] }
        tags: { type: array, items: { type: string } }
"##;

/// A collection made of files, each a path and its text.
struct Shop(TempDir);

impl Shop {
    fn new() -> Self {
        let shop = Self(TempDir::new().unwrap());
        shop.write("collection.butter", "name = \"Shop\"\n");
        shop.write(
            "environments/Local.butter",
            "vars = [{ name = \"baseUrl\", value = \"http://localhost:8080\" }]\n",
        );
        shop.write(
            "environments/Live.butter",
            "vars = [{ name = \"baseUrl\", value = \"https://api.shop.test/v1/\" }]\n",
        );
        shop
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A request, and its examples: a name, an address and a status.
    fn request(&self, file: &str, method: &str, url: &str, examples: &[(&str, &str, u16)]) {
        self.write(
            &format!("{file}.butter"),
            &format!("name = \"{file}\"\nmethod = \"{method}\"\nurl = \"{url}\"\n"),
        );
        let mut text = String::new();
        for (name, url, status) in examples {
            write!(
                text,
                "[[example]]\nname = \"{name}\"\n\n[example.request]\nmethod = \"{method}\"\nurl = \"{url}\"\n\n\
                 [example.response]\nstatus = {status}\n\n[example.response.body]\ntype = \"json\"\ncontent = '{{\"is\":\"{name}\"}}'\n\n"
            )
            .unwrap();
        }
        if !examples.is_empty() {
            self.write(&format!("{file}.examples.toml"), &text);
        }
    }

    fn mock(&self) -> Mock {
        let collection = Collection::open(self.0.path()).unwrap();
        assert!(collection.problems.is_empty(), "{:?}", collection.problems);
        Mock::of(&collection, &Specifications::of(&collection))
    }

    fn with_spec(&self) -> Mock {
        self.write("shop.yaml", SPEC);
        let collection = Collection::open(self.0.path()).unwrap();
        Mock::of(&collection, &Specifications::one(specification(self)))
    }
}

fn specification(shop: &Shop) -> Specification {
    shop.write("shop.yaml", SPEC);
    Specification::read(&shop.0.path().join("shop.yaml")).unwrap()
}

fn ask<'a>(method: &'a str, target: &'a str) -> Received<'a> {
    Received {
        method,
        target,
        prefer: None,
    }
}

/// What answers: the example's name, or `spec`, and the status.
fn said(mock: &Mock, received: &Received<'_>) -> String {
    match mock.answer(received) {
        Ok(answer) => match answer.origin {
            Origin::Example(name) => format!("{name} {}", answer.status),
            Origin::Specification => format!("spec {}", answer.status),
        },
        Err(Unanswered::NoMatch { closest }) => format!(
            "no match, closest {}",
            closest.map_or("none", |ix| &mock.routes()[ix].name)
        ),
        Err(Unanswered::NoAnswer { route }) => format!("no answer, {}", mock.routes()[route].name),
        Err(Unanswered::NotFound { asked, .. }) => format!("no {asked}"),
    }
}

fn get(mock: &Mock, target: &str) -> String {
    said(mock, &ask("GET", target))
}

fn shop() -> Shop {
    let shop = Shop::new();
    let get = [
        ("Unknown", "{{baseUrl}}/orders/9999", 404),
        ("Paid", "{{baseUrl}}/orders/1042", 200),
        ("Any", "{{baseUrl}}/orders/{{orderId}}", 200),
    ];
    shop.request("get", "GET", "{{baseUrl}}/orders/:id", &get);
    shop.request("health", "GET", "{{baseUrl}}/health", &[]);
    shop
}

#[test]
fn the_example_of_the_same_address_answers_then_the_first_successful_one() {
    let mock = shop().mock();
    assert_eq!(get(&mock, "/orders/9999"), "Unknown 404");
    assert_eq!(get(&mock, "/orders/1042"), "Paid 200");
    assert_eq!(get(&mock, "/orders/7"), "Paid 200");
    assert_eq!(get(&mock, "/orders/7/"), "Paid 200");
    assert_eq!(get(&mock, "/health"), "no answer, health");
}

#[test]
fn what_answers_is_sent_whole() {
    let mock = shop().mock();
    let answer = mock.answer(&ask("GET", "/orders/9999")).unwrap();
    assert_eq!(answer.status, 404);
    assert_eq!(answer.reason, Reason::BestMatch);
    assert_eq!(answer.body, b"{\"is\":\"Unknown\"}");
    assert_eq!(
        answer.headers,
        [("Content-Type".to_owned(), "application/json".to_owned())]
    );
}

#[test]
fn an_example_with_more_of_the_query_goes_first() {
    let shop = Shop::new();
    let examples = [
        ("Second page", "{{baseUrl}}/orders?page=2", 200),
        ("All", "{{baseUrl}}/orders", 200),
        ("Second, paid", "{{baseUrl}}/orders?page=2&status=paid", 200),
        ("Any page", "{{baseUrl}}/orders?page={{page}}", 200),
    ];
    shop.request("list", "GET", "{{baseUrl}}/orders", &examples);
    let mock = shop.mock();
    assert_eq!(get(&mock, "/orders"), "All 200");
    assert_eq!(get(&mock, "/orders?page=2"), "Second page 200");
    assert_eq!(get(&mock, "/orders?status=paid&page=2"), "Second, paid 200");
    assert_eq!(get(&mock, "/orders?page=3"), "All 200");
}

#[test]
fn the_path_of_any_environment_may_be_there() {
    let mock = shop().mock();
    assert_eq!(get(&mock, "/v1/orders/9999"), "Unknown 404");
    assert_eq!(get(&mock, "/v2/orders/9999"), "no match, closest get");
    assert_eq!(get(&mock, "http://127.0.0.1:4010/orders/1042"), "Paid 200");
}

#[test]
fn a_chosen_answer_goes_before_the_best_and_is_kept_only_if_there() {
    let mut mock = shop().with_spec();
    assert!(mock.choose(0, Some(Choice::Example("Unknown".to_owned()))));
    assert_eq!(get(&mock, "/orders/1042"), "Unknown 404");
    let answer = mock.answer(&ask("GET", "/orders/1")).unwrap();
    assert_eq!(answer.reason, Reason::Chosen);
    assert!(!mock.choose(0, Some(Choice::Example("Lost".to_owned()))));
    assert_eq!(get(&mock, "/orders/1042"), "Unknown 404");
    assert!(mock.choose(0, Some(Choice::Status(418))));
    assert_eq!(get(&mock, "/orders/1042"), "spec 418");
    assert!(!mock.choose(0, Some(Choice::Status(500))));
    assert!(mock.choose(0, None));
    assert_eq!(get(&mock, "/orders/1042"), "Paid 200");
    assert!(!mock.choose(99, None));
}

#[test]
fn a_caller_gets_the_answer_it_asks_for_or_none() {
    let mut mock = shop().with_spec();
    mock.choose(0, Some(Choice::Example("Paid".to_owned())));
    let prefer = |target, prefer| {
        let prefer = Some(prefer);
        let method = "GET";
        said(
            &mock,
            &Received {
                method,
                target,
                prefer,
            },
        )
    };
    assert_eq!(prefer("/orders/1", "code=404"), "Unknown 404");
    assert_eq!(prefer("/orders/1", "respond-async, code=403"), "spec 403");
    assert_eq!(prefer("/orders/1", "example=\"unknown\""), "Unknown 404");
    assert_eq!(prefer("/orders/1", "code=500"), "no code=500");
    assert_eq!(
        prefer("/orders/1", "code=200, example=Unknown"),
        "no code=200, example=Unknown"
    );
    assert_eq!(prefer("/orders/9999", "respond-async"), "Paid 200");
}

#[test]
fn the_specification_answers_what_has_no_example() {
    let mock = shop().with_spec();
    // The words of the path go before a parameter.
    assert_eq!(get(&mock, "/orders/latest"), "spec 200");
    assert_eq!(get(&mock, "/v1/orders/latest"), "spec 200");
    assert_eq!(get(&mock, "/reports/may.csv"), "spec 200");
    assert_eq!(said(&mock, &ask("POST", "/orders")), "spec 201");
    let gone = mock.answer(&ask("DELETE", "/orders/7")).unwrap();
    assert_eq!((gone.status, gone.body.len()), (204, 0));
    assert_eq!(gone.headers, []);
    // Requests first, then the operations without one.
    let names: Vec<&str> = mock.routes().iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "get",
            "health",
            "List orders",
            "Create order",
            "Latest order",
            "Cancel order",
            "Report"
        ]
    );
    assert_eq!(mock.routes()[0].path, "/orders/{id}");
    assert_eq!(mock.routes()[6].path, "/reports/{name}.csv");
}

#[test]
fn every_answer_of_a_specification_fits_it() {
    let shop = Shop::new();
    let specification = specification(&shop);
    let mock = Mock::of_specification(&specification);
    assert_eq!(mock.routes().len(), 6);
    for operation in specification.operations() {
        let target = operation.path.replace("{id}", "7").replace("{name}", "may");
        let answer = mock.answer(&ask(operation.method, &target)).unwrap();
        let response = Response {
            version: "HTTP/1.1".to_owned(),
            status: answer.status,
            reason: String::new(),
            headers: answer.headers,
            encoded_size: answer.body.len(),
            body: answer.body,
            decode_error: None,
        };
        let checked = specification.check(&operation, &response);
        assert!(checked.matches(), "{checked:?}");
    }
}

#[test]
fn a_request_for_one_id_answers_for_the_others_when_its_operation_is_known() {
    let shop = Shop::new();
    let unknown = [("Not there", "{{baseUrl}}/orders/9999", 404)];
    shop.request("a-unknown", "GET", "{{baseUrl}}/orders/9999", &unknown);
    let paid = [("Paid", "{{baseUrl}}/orders/1042", 200)];
    shop.request("b-paid", "GET", "{{baseUrl}}/orders/1042", &paid);
    let mock = shop.mock();
    assert_eq!(get(&mock, "/orders/1042"), "Paid 200");
    assert_eq!(get(&mock, "/orders/7"), "no match, closest none");
    let mock = shop.with_spec();
    // Not the failure, though it is first.
    assert_eq!(get(&mock, "/orders/7"), "Paid 200");
    assert_eq!(get(&mock, "/orders/9999"), "Not there 404");
}

#[test]
fn head_is_answered_as_get() {
    let mock = shop().mock();
    assert_eq!(said(&mock, &ask("HEAD", "/orders/1042")), "Paid 200");
    assert_eq!(
        said(&mock, &ask("POST", "/orders/1042")),
        "no match, closest get"
    );
}

#[test]
fn a_slip_names_the_closest_request() {
    let mock = shop().with_spec();
    assert_eq!(get(&mock, "/ordrs"), "no match, closest List orders");
    assert_eq!(get(&mock, "/helath"), "no match, closest health");
    assert_eq!(get(&mock, "/api/health"), "no match, closest health");
    assert_eq!(get(&mock, "/returns"), "no match, closest none");
    assert_eq!(get(&mock, "/"), "no match, closest none");
    assert_eq!(
        said(&mock, &ask("PUT", "/orders")),
        "no match, closest List orders"
    );
}

#[test]
fn examples_that_cannot_be_read_are_a_problem_and_the_rest_answers() {
    let shop = shop();
    let list = [("All", "{{baseUrl}}/orders", 200)];
    shop.request("list", "GET", "{{baseUrl}}/orders", &list);
    let collection = Collection::open(shop.0.path()).unwrap();
    // Broken after the collection was read.
    shop.write("list.examples.toml", "[[example]\n");
    let mock = Mock::of(&collection, &Specifications::default());
    assert_eq!(mock.problems().len(), 1, "{:?}", mock.problems());
    assert!(mock.problems()[0].contains("list.examples.toml"));
    assert_eq!(get(&mock, "/orders"), "no answer, list");
    assert_eq!(get(&mock, "/orders/1042"), "Paid 200");
}

#[test]
fn a_specification_that_cannot_be_read_is_a_problem() {
    let shop = shop();
    let mut local = LocalSettings::default();
    local.set_specification(Path::new(""), Some("/nonexistent/shop.yaml"));
    local.save(shop.0.path()).unwrap();
    let mock = shop.mock();
    assert_eq!(mock.problems().len(), 1, "{:?}", mock.problems());
    assert_eq!(get(&mock, "/orders/1042"), "Paid 200");
}

#[test]
fn only_what_can_be_sent_is_sent() {
    let shop = Shop::new();
    shop.request("logo", "GET", "{{baseUrl}}/logo", &[]);
    shop.write(
        "logo.examples.toml",
        r#"
[[example]]
name = "Logo"

[example.request]
method = "GET"
url = "{{baseUrl}}/logo"

[example.response]
status = 101
headers = [
  { name = "Content-Type", value = "image/png" },
  { name = "Content-Length", value = "999" },
  { name = "content-encoding", value = "gzip" },
  { name = "Access-Control-Allow-Origin", value = "https://shop.test" },
  { name = "Set-Cookie", value = "••••••" },
  { name = "Not a name", value = "x" },
  { name = "X-Off", value = "x", enabled = false },
  { name = "X-Total", value = "3" },
]

[example.response.body]
type = "binary"
content = '''
iVBO
Rw==
'''
"#,
    );
    let answer = shop.mock().answer(&ask("GET", "/logo")).unwrap();
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, b"\x89PNG");
    let names: Vec<&str> = answer.headers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Content-Type", "X-Total"]);
}

#[test]
fn a_hidden_secret_is_sent_as_text_a_header_can_have() {
    let shop = Shop::new();
    let examples = [("••••••", "{{baseUrl}}/login", 200)];
    shop.request("login", "POST", "{{baseUrl}}/login", &examples);
    let answer = shop.mock().answer(&ask("POST", "/login")).unwrap();
    assert_eq!(answer.body, b"{\"is\":\"hidden\"}");
}

#[test]
fn an_address_is_split_where_its_path_starts() {
    let parts = |url| path::parts(url).unwrap();
    assert_eq!(
        parts("{{baseUrl}}/a/:id?b=/c"),
        ("{{baseUrl}}", "/a/:id?b=/c")
    );
    assert_eq!(parts("{{baseUrl}}a/1"), ("{{baseUrl}}", "a/1"));
    assert_eq!(parts("{{host}}:{{port}}/a"), ("{{host}}:{{port}}", "/a"));
    assert_eq!(
        parts("https://{{sub}}shop.test/a"),
        ("https://{{sub}}shop.test", "/a")
    );
    assert_eq!(
        parts("shop.test?to=http://b/c"),
        ("shop.test", "?to=http://b/c")
    );
    assert_eq!(parts("{{scheme}}://é.test"), ("{{scheme}}://é.test", ""));
    assert_eq!(parts("{{open/a"), ("{{open/a", ""));
    assert_eq!(parts("/a"), ("", "/a"));
    assert_eq!(path::parts("  "), None);
}

#[test]
fn encoded_paths_are_the_same_as_plain_ones() {
    let shop = Shop::new();
    let examples = [("Café", "{{baseUrl}}/shops/Café 1?q=a+b", 200)];
    shop.request("shop", "GET", "{{baseUrl}}/shops/{{name}}", &examples);
    let mock = shop.mock();
    assert_eq!(get(&mock, "/shops/Caf%C3%A9%201?q=a%20b"), "Café 200");
    assert_eq!(get(&mock, "/shops/%FF%2F"), "Café 200");
    assert_eq!(mock.routes()[0].path, "/shops/{name}");
}
