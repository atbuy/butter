//! Requests and their responses compared with the API descriptions of other
//! environments than the one they were sent to.

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use butter_core::collection::Collection;
use butter_core::history::RunResult;
use butter_core::http::{Client, Options};
use butter_core::prepare::Reach;
use butter_core::runner::{Event, Ran, Runner, Settings, Verdict};
use butter_core::script::Limits;
use butter_core::secrets::{MemoryStore, SecretStore as _};
use butter_core::sending::{Memory, PythonAccess};
use butter_core::specification::{Elsewhere, Fit, Others};

const TOKEN: &str = "s3cr3t-token-value";

/// A server that answers every request with this status and JSON.
fn serve(status: u16, answer: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let answer = answer.to_owned();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut data = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let text = String::from_utf8_lossy(&data).to_ascii_lowercase();
                let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let mut lines = head.lines();
                    let length = lines.find_map(|l| l.strip_prefix("content-length:"));
                    body.len() >= length.map_or(0, |l| l.trim().parse().unwrap())
                });
                if whole {
                    break;
                }
                match stream.read(&mut chunk) {
                    Ok(n) if n > 0 => data.extend_from_slice(&chunk[..n]),
                    _ => break,
                }
            }
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    base
}

struct Sent {
    ran: Ran,
}

impl Sent {
    fn elsewhere(&self) -> &Elsewhere {
        let [one] = self.ran.report.elsewhere.as_slice() else {
            panic!("{:?}", self.ran.report.elsewhere);
        };
        one
    }

    /// Each difference on a line, those that break with a `!`.
    fn told(&self) -> Vec<String> {
        let all = self.elsewhere().differences.iter();
        all.map(|one| {
            let mark = if one.breaks { "!" } else { " " };
            format!("{mark} {} {}", one.place, one.message)
        })
        .collect()
    }
}

/// Sends the request in `request` to Local, whose spec is `local`, and
/// compares it with the spec of Staging.
fn send(request: &str, answer: (u16, &str), local: &str, staging: &str) -> Sent {
    send_with(request, answer, local, staging, false)
}

fn send_with(
    request: &str,
    (status, answer): (u16, &str),
    local: &str,
    staging: &str,
    counted: bool,
) -> Sent {
    let dir = tempfile::tempdir().unwrap();
    let base = serve(status, answer);
    let write = |name: &str, text: &str| {
        let file = dir.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    write(
        "collection.butter",
        "format = 1\nspecification = \"{{base}}/openapi.json\"\nspecification_environment = \"Local\"\n",
    );
    let environment = |base: &str| {
        format!(
            "vars = [\n  {{ name = \"base\", value = \"{base}\" }},\n]\nsecrets = [\"token\"]\n"
        )
    };
    write("environments/Local.butter", &environment(&base));
    // Nothing may be sent there.
    write(
        "environments/Staging.butter",
        &environment("http://127.0.0.1:9"),
    );
    write("spec-copy.Local.yaml", local);
    write("spec-copy.Staging.yaml", staging);
    write("it.butter", &format!("name = \"It\"\n{request}"));
    fs::write(dir.path().join("photo.png"), [0, 159, 146, 150]).unwrap();

    let collection = Collection::open(dir.path()).unwrap();
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
    let store = MemoryStore::new();
    store.set("Local", "token", TOKEN).unwrap();
    let mut others = Others::of(&collection, Some("Local"), ["Staging"]);
    assert!(others.missing().is_empty(), "{:?}", others.missing());
    if counted {
        others = others.counted();
    }
    let runner = Runner {
        collection: &collection,
        start: Path::new(""),
        environment: collection.environment("Local"),
        secrets: &store,
        overrides: None,
        client: &Client::new(),
        options: &Options::default(),
        limits: Limits::default(),
        settings: &Settings::default(),
        cancel: &Arc::new(AtomicBool::new(false)),
        python: PythonAccess::Undecided,
        reach: Reach::Everything,
        specifications: None,
        others: Some(&others),
        compared_with: None,
        check_tests: false,
        before_each: None,
    };
    let mut ran = None;
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(runner.run(&mut Memory::new(), |event| {
            if let Event::Done(done) = event {
                ran = Some(*done);
            }
        }));
    Sent { ran: ran.unwrap() }
}

fn api(paths: &str) -> String {
    format!("openapi: 3.1.0\ninfo: {{title: Shop, version: '2.4'}}\npaths:\n{paths}")
}

const OK: &str = "responses: {'200': {description: x}}";

/// `GET /orders/{id}` with these parameters.
fn get(parameters: &str) -> String {
    api(&format!(
        "  /orders/{{id}}: {{get: {{parameters: [{parameters}], {OK}}}}}\n"
    ))
}

/// `POST /orders` with this body.
fn post(content: &str, more: &str) -> String {
    api(&format!(
        "  /orders: {{post: {{requestBody: {{required: true, content: {{{content}}}}}, {OK}}}}}\n{more}"
    ))
}

const NONE: [&str; 0] = [];

#[test]
fn a_response_is_compared_and_fails_nothing() {
    let answer = |kind: &str| {
        api(&format!(
            "  /orders: {{get: {{responses: {{'200': {{description: x, content: {{application/json: {{schema: {{type: array, items: {{type: object, properties: {{total: {{type: {kind}}}}}}}}}}}}}}}}}}}}}\n"
        ))
    };
    let request = "method = \"GET\"\nurl = \"{{base}}/orders\"\n";
    let body = r#"[{"total": 73.5}, {"total": 9}]"#;
    let sent = send(request, (200, body), &answer("number"), &answer("string"));
    assert_eq!(
        sent.told(),
        ["! res.body[0].total expected text, got 73.5 (and 1 more like it)"]
    );
    let one = sent.elsewhere();
    assert_eq!(
        (one.environment.as_str(), one.version.as_deref()),
        ("Staging", Some("2.4"))
    );
    assert!(!one.fits());
    assert_eq!(sent.ran.verdict(), Verdict::Passed);
    assert_eq!(sent.ran.assertion_counts(), (0, 0));
    // What a run keeps of it.
    let kept = |sent: &Sent| RunResult::new(&sent.ran, None).elsewhere;
    let staging = |differences| Fit {
        environment: "Staging".to_owned(),
        differences,
        unsure: false,
    };
    assert_eq!(kept(&sent), [staging(1)]);

    let same = send(request, (200, body), &answer("number"), &answer("number"));
    assert_eq!(same.told(), NONE);
    assert!(same.elsewhere().fits());
    assert_eq!(kept(&same), [staging(0)]);
}

#[test]
fn a_difference_counts_when_asked() {
    let request = "method = \"GET\"\nurl = \"{{base}}/orders/7\"\n";
    let own = get("");
    let strict = get("{name: team, in: query, required: true, schema: {type: string}}");
    let sent = send_with(request, (200, "{}"), &own, &strict, true);
    assert_eq!(sent.ran.verdict(), Verdict::Failed);
    assert_eq!(sent.ran.report.elsewhere, Vec::<Elsewhere>::new());
    let [failed] = sent.ran.report.assertions.as_slice() else {
        panic!("{:?}", sent.ran.report.assertions);
    };
    assert_eq!(
        failed.label(),
        "req.query.team matches Staging's specification"
    );
    assert_eq!(failed.message.as_deref(), Some("is missing"));

    // One without tests counts by its status still.
    let fits = send_with(
        request,
        (500, "{}"),
        &own,
        &api("  /orders/{id}: {get: {responses: {default: {description: x}}}}\n"),
        true,
    );
    assert_eq!(fits.ran.verdict(), Verdict::Failed);
    // What is sent for nothing is only said.
    let extra = "method = \"GET\"\nurl = \"{{base}}/orders/7?page=2\"\n";
    let sent = send_with(extra, (200, "{}"), &own, &own, true);
    assert_eq!(sent.ran.verdict(), Verdict::Passed);
    assert_eq!(
        sent.ran.warnings,
        ["req.query.page isn't in Staging's specification"]
    );
}

#[test]
fn parameters_are_read_as_their_types() {
    let request = "method = \"GET\"\nurl = \"{{base}}/orders/x7?limit=500&sort=up&open=yes&tag=1&tag=b&ids=1,2,c&page=2&f[a]=1&n=5\"\nheaders = [\n  { name = \"X-Team\", value = \"blue\" },\n  { name = \"Cookie\", value = \"seen=often\" },\n]\n";
    let staging = get("\
{name: id, in: path, required: true, schema: {type: integer}}, \
{name: limit, in: query, schema: {anyOf: [{type: integer, maximum: 100}, {type: 'null'}]}}, \
{name: sort, in: query, schema: {type: string, enum: [newest, oldest]}}, \
{name: open, in: query, schema: {type: boolean}}, \
{name: tag, in: query, schema: {type: array, items: {type: integer}}}, \
{name: ids, in: query, explode: false, schema: {type: array, items: {type: integer}}}, \
{name: f, in: query, style: deepObject, schema: {type: object}}, \
{name: n, in: query, schema: {type: [integer, string]}}, \
{name: X-Team, in: header, schema: {type: integer}}, \
{name: X-Trace, in: header, required: true, schema: {type: string}}, \
{name: Authorization, in: header, required: true, schema: {type: string}}, \
{name: seen, in: cookie, schema: {type: integer}}");
    let sent = send(request, (200, "{}"), &get(""), &staging);
    let mut told = sent.told();
    told.sort();
    assert_eq!(
        told,
        [
            "  req.query.page isn't in the specification",
            "! req.cookies.seen expected a whole number, got \"often\"",
            "! req.headers.x-team expected a whole number, got \"blue\"",
            "! req.headers.x-trace is missing",
            "! req.path.id expected a whole number, got \"x7\"",
            "! req.query.ids[2] expected a whole number, got \"c\"",
            "! req.query.limit expected at most 100, got 500",
            "! req.query.open expected true or false, got \"yes\"",
            "! req.query.sort expected one of \"newest\", \"oldest\", got \"up\"",
            "! req.query.tag[1] expected a whole number, got \"b\"",
        ]
    );
}

/// A JSON body as a request file has it.
fn json(body: &str) -> String {
    format!(
        "method = \"POST\"\nurl = \"{{{{base}}}}/orders\"\n\n[body]\ntype = \"json\"\ncontent = '''\n{body}\n'''\n"
    )
}

#[test]
fn a_json_body_is_compared_field_by_field() {
    let staging = post(
        "application/json: {schema: {$ref: '#/components/schemas/New'}}",
        "components: {schemas: {New: {allOf: [{type: object, required: [sku, id, note], properties: {sku: {type: string}, id: {type: integer, readOnly: true}, note: {type: string}}}, {type: object, properties: {quantity: {type: integer}, to: {type: object, properties: {city: {type: string}}}}}]}}}\n",
    );
    let local = post("application/json: {}", "");
    let body =
        r#"{"sku": "TPS", "quantity": "3", "currency": "EUR", "to": {"city": "Oslo", "zip": 1}}"#;
    let sent = send(&json(body), (200, "{}"), &local, &staging);
    assert_eq!(
        sent.told(),
        [
            "! req.body.note is missing",
            "! req.body.quantity expected a whole number, got \"3\"",
            "  req.body.to.zip isn't in the specification",
            "  req.body.currency isn't in the specification",
        ]
    );
    // Shut to other fields, one breaks; open to them, it is fine.
    let shape = |more: &str| {
        post(
            &format!(
                "application/json: {{schema: {{type: object, properties: {{a: {{}}}}{more}}}}}"
            ),
            "",
        )
    };
    let extra = json(r#"{"a": 1, "b": 2}"#);
    let sent = send(
        &extra,
        (200, "{}"),
        &local,
        &shape(", additionalProperties: false"),
    );
    assert_eq!(sent.told(), ["! req.body.b isn't in the specification"]);
    let sent = send(
        &extra,
        (200, "{}"),
        &local,
        &shape(", additionalProperties: true"),
    );
    assert_eq!(sent.told(), NONE);
}

#[test]
fn a_field_of_any_shape_that_fits_is_known() {
    let local = post("application/json: {}", "");
    let staging = post(
        "application/json: {schema: {anyOf: [{type: object, properties: {a: {type: integer}}}, {type: object, properties: {b: {type: integer}}}]}}",
        "",
    );
    let sent = send(&json(r#"{"a": 1, "b": 2}"#), (200, "{}"), &local, &staging);
    assert_eq!(sent.told(), NONE);
    let sent = send(&json(r#"{"a": 1, "c": 2}"#), (200, "{}"), &local, &staging);
    assert_eq!(sent.told(), ["  req.body.c isn't in the specification"]);
}

#[test]
fn a_body_that_is_missing_or_of_another_type_is_told() {
    let local = post("application/json: {}", "");
    let form = post(
        "application/x-www-form-urlencoded: {schema: {type: object}}",
        "",
    );
    let sent = send(&json("{}"), (200, "{}"), &local, &form);
    assert_eq!(
        sent.told(),
        [
            "! req.headers.content-type expected application/x-www-form-urlencoded, got application/json"
        ]
    );
    let bare = "method = \"POST\"\nurl = \"{{base}}/orders\"\n";
    let sent = send(bare, (200, "{}"), &local, &local);
    assert_eq!(sent.told(), ["! req.body is missing"]);
    let without = api(&format!("  /orders: {{post: {{{OK}}}}}\n"));
    let sent = send(&json("{}"), (200, "{}"), &local, &without);
    assert_eq!(sent.told(), ["  req.body isn't in the specification"]);
}

#[test]
fn an_operation_that_isnt_there_wouldnt_work() {
    let request = "method = \"GET\"\nurl = \"{{base}}/orders/recent\"\n";
    let local = api(&format!("  /orders/recent: {{get: {{{OK}}}}}\n"));
    // One that is like it isn't taken for it.
    let staging = api(&format!("  /orders/{{id}}: {{get: {{{OK}}}}}\n"));
    let sent = send(request, (200, "{}"), &local, &staging);
    assert_eq!(
        sent.told(),
        ["! GET /orders/recent isn't in the specification"]
    );
    // Its parameters may be called something else.
    let sent = send(
        "method = \"GET\"\nurl = \"{{base}}/orders/7\"\n",
        (200, "{}"),
        &staging,
        &api(&format!("  /orders/{{order}}: {{get: {{{OK}}}}}\n")),
    );
    assert_eq!(sent.told(), NONE);
    // Nobody knows of this one.
    let sent = send(
        "method = \"GET\"\nurl = \"{{base}}/health\"\n",
        (200, "{}"),
        &local,
        &staging,
    );
    assert_eq!(sent.told(), NONE);
    assert_eq!(sent.elsewhere().notes.len(), 1);
}

#[test]
fn secrets_are_never_told() {
    // Longer than what is shown of a value, so that it would be cut short.
    let staging = post(
        "application/json: {schema: {type: object, properties: {key: {type: integer}, long: {type: integer}}}}",
        "",
    )
    .replace(
        "post: {",
        "post: {parameters: [{name: q, in: query, schema: {type: integer}}, {name: X-Key, in: header, schema: {type: integer}}], ",
    );
    let long = format!("{}{{{{token}}}}", "x".repeat(70));
    let request = json(&format!(r#"{{"key": "{{{{token}}}}", "long": "{long}"}}"#)).replace(
        "/orders\"\n",
        "/orders?q={{token}}\"\nheaders = [\n  { name = \"X-Key\", value = \"{{token}}\" },\n]\n",
    );
    let answer = format!(r#"{{"echo": "{TOKEN}"}}"#);
    let sent = send(
        &request,
        (200, &answer),
        &post("application/json: {}", ""),
        &staging,
    );
    let told = sent.told().join("\n");
    assert_eq!(told.lines().count(), 4, "{told}");
    assert!(told.contains("••••••"), "{told}");
    for part in [TOKEN, "s3cr3t", "s3cr"] {
        assert!(!told.contains(part), "{told}");
    }

    // One that is only known of later is hidden from the report.
    let mut report = sent.ran.report.clone();
    report.elsewhere[0].differences[0].message = "got \"later\"".to_owned();
    report.elsewhere[0].notes = vec!["later".to_owned()];
    let masked = report.masked(&["later".to_owned()], "***");
    let one = &masked.elsewhere[0];
    assert_eq!(one.differences[0].message, "got \"***\"");
    assert_eq!(one.notes, ["***"]);
}

#[test]
fn forms_are_compared_as_the_objects_they_stand_for() {
    let schema = "{type: object, required: [title, photo, note], properties: {title: {type: string, maxLength: 3}, copies: {type: integer}, tags: {type: array, items: {type: string}}, photo: {type: string, format: binary}, note: {type: string}}}";
    let expected = [
        "! req.body.note is missing",
        "! req.body.title expected at most 3 characters, got \"Receipt\"",
        "! req.body.copies expected a whole number, got \"two\"",
        "  req.body.more isn't in the specification",
    ];
    let local = post("'*/*': {}", "");
    let parts = "method = \"POST\"\nurl = \"{{base}}/orders\"\n\n[body]\ntype = \"multipart\"\nparts = [\n  { name = \"title\", value = \"Receipt\" },\n  { name = \"copies\", value = \"two\" },\n  { name = \"tags\", value = \"a\" },\n  { name = \"tags\", value = \"b\" },\n  { name = \"photo\", files = [\"photo.png\"] },\n  { name = \"more\", value = \"1\" },\n]\n";
    let staging = post(&format!("multipart/form-data: {{schema: {schema}}}"), "");
    let sent = send(parts, (200, "{}"), &local, &staging);
    assert_eq!(sent.told(), expected);

    let form = parts
        .replace("multipart", "form")
        .replace("parts = [", "fields = [")
        .replace("files = [\"photo.png\"]", "value = \"x\"");
    let staging = post(
        &format!("application/x-www-form-urlencoded: {{schema: {schema}}}"),
        "",
    );
    let sent = send(&form, (200, "{}"), &local, &staging);
    assert_eq!(sent.told(), expected);
}

#[test]
fn swagger_has_ways_of_its_own() {
    let swagger = |parameters: &str| {
        format!(
            "swagger: '2.0'\ninfo: {{title: Shop, version: '1'}}\nconsumes: [application/json]\npaths:\n  /orders: {{post: {{parameters: [{parameters}], {OK}}}}}\n"
        )
    };
    let staging = swagger(
        "{name: ids, in: query, type: array, items: {type: integer}}, {name: it, in: body, required: true, schema: {type: object, required: [sku], properties: {sku: {type: string}}}}",
    );
    let request = json(r#"{"other": 1}"#).replace("/orders", "/orders?ids=1,b");
    let local = post("application/json: {}", "");
    let sent = send(&request, (200, "{}"), &local, &staging);
    assert_eq!(
        sent.told(),
        [
            "! req.query.ids[1] expected a whole number, got \"b\"",
            "! req.body.sku is missing",
            "  req.body.other isn't in the specification",
        ]
    );
    let staging = swagger("{name: copies, in: formData, type: integer}")
        .replace("application/json", "application/x-www-form-urlencoded");
    let form = "method = \"POST\"\nurl = \"{{base}}/orders\"\n\n[body]\ntype = \"form\"\nfields = [\n  { name = \"copies\", value = \"two\" },\n]\n";
    let sent = send(form, (200, "{}"), &post("'*/*': {}", ""), &staging);
    assert_eq!(
        sent.told(),
        ["! req.body.copies expected a whole number, got \"two\""]
    );
}
