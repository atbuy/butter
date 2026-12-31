//! `butter mock`, end to end.

mod support;

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const API: &str = r#"
openapi: 3.0.3
info: {title: Shop spec, version: "1"}
paths:
  /orders/{id}:
    get:
      summary: Get order
      responses:
        "200": {description: One, content: {application/json: {example: {id: 1}}}}
        "404": {description: None, content: {application/json: {example: {error: none}}}}
  /health:
    get: {summary: Health, responses: {"204": {description: Up}}}
"#;

const EXAMPLES: &str = r#"
[[example]]
name = "Created"
[example.request]
method = "POST"
url = "{{baseUrl}}/orders"
[example.response]
status = 201
[example.response.body]
type = "json"
content = '{"id": 7}'

[[example]]
name = "Out of stock"
[example.request]
method = "POST"
url = "{{baseUrl}}/orders"
[example.response]
status = 409
"#;

fn shop() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("api.yaml", API);
    write(
        "shop/collection.butter",
        "name = \"Shop\"\nspecification = \"../api.yaml\"\n",
    );
    write(
        "shop/orders/create.butter",
        "name = \"Create order\"\nmethod = \"POST\"\nurl = \"{{baseUrl}}/orders\"\n",
    );
    write("shop/orders/create.examples.toml", EXAMPLES);
    write(
        "shop/bare.butter",
        "name = \"Bare\"\nmethod = \"GET\"\nurl = \"{{baseUrl}}/bare\"\n",
    );
    dir
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = support::command();
    command
        .arg("mock")
        .args(args)
        .current_dir(dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env_remove("CLICOLOR_FORCE");
    command
}

fn fails(dir: &Path, args: &[&str]) -> String {
    let output = command(dir, args).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

struct Server {
    child: Child,
    lines: BufReader<ChildStdout>,
    /// The first line it printed.
    started: String,
    host: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(dir: &Path, args: &[&str]) -> Self {
        let mut child = command(dir, &[args, &["--port", "0"]].concat())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self {
            child,
            lines,
            started: String::new(),
            host: String::new(),
        };
        server.started = server.line();
        let (_, host) = server.started.split_once("http://").unwrap();
        let end = host.find(['"', '\n']).unwrap();
        server.host = host[..end].to_owned();
        server
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.lines.read_line(&mut line).unwrap();
        line
    }

    fn json(&mut self) -> Value {
        serde_json::from_str(&self.line()).unwrap()
    }

    /// The status and the body.
    fn ask(&self, request: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.host).unwrap();
        let (line, headers) = request.split_once('\n').unwrap_or((request, ""));
        write!(
            stream,
            "{line} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n\r\n"
        )
        .unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, body.split_whitespace().collect())
    }
}

#[test]
fn a_collection_answers_and_says_with_what() {
    let dir = shop();
    let mut server = Server::start(dir.path(), &["shop"]);
    assert!(server.started.starts_with("Shop on http://127.0.0.1:"));
    let count = server.line();
    assert_eq!(count, "4 requests, 3 with an answer. Stop with Ctrl+C.\n");
    assert_eq!(server.line(), "\n");

    assert_eq!(server.ask("POST /orders"), (201, "{\"id\":7}".to_owned()));
    assert_eq!(server.ask("GET /orders/5"), (200, "{\"id\":1}".to_owned()));
    assert_eq!(server.ask("GET /bare").0, 404);
    assert_eq!(server.ask("GET /order/5").0, 404);
    let mut said = || {
        let line = server.line();
        // Without the time.
        line[8..].split_whitespace().collect::<Vec<_>>().join(" ")
    };
    assert_eq!(said(), "POST /orders 201 Example, Created");
    assert_eq!(said(), "GET /orders/5 200 Specification");
    assert_eq!(
        said(),
        "GET /bare 404 Bare has no example, and isn't in an API description."
    );
    assert_eq!(
        said(),
        "GET /order/5 404 Nothing answers GET /order/5. The closest is GET /orders/{id}."
    );
}

#[test]
fn answers_can_be_chosen_by_name_or_status() {
    let dir = shop();
    let args = [
        "shop",
        "-o",
        "json",
        "--answer",
        "create order=out of stock",
        "--answer",
        "GET /orders/{any}=404",
    ];
    let mut server = Server::start(dir.path(), &args);
    let started: Value = serde_json::from_str(&server.started).unwrap();
    assert_eq!(started["event"], "started");
    assert_eq!(
        (&started["requests"], &started["answered"]),
        (&4.into(), &3.into())
    );

    assert_eq!(server.ask("POST /orders").0, 409);
    assert_eq!(server.ask("GET /orders/5").0, 404);
    assert_eq!(server.ask("POST /orders\nPrefer: code=201").0, 201);
    let line = server.json();
    assert_eq!(line["request"], "Create order");
    assert_eq!(line["file"], "orders/create.butter");
    assert_eq!(
        (&line["from"], &line["example"]),
        (&"example".into(), &"Out of stock".into())
    );
    assert_eq!(line["reason"], "chosen");
    let line = server.json();
    assert_eq!(
        (&line["from"], &line["status"]),
        (&"specification".into(), &404.into())
    );
    assert_eq!(server.json()["reason"], "asked");
}

#[test]
fn a_specification_alone_is_enough() {
    let dir = shop();
    let mut server = Server::start(dir.path(), &["api.yaml"]);
    assert!(server.started.starts_with("Shop spec on http://"));
    assert_eq!(server.line(), "2 requests. Stop with Ctrl+C.\n");
    assert_eq!(server.ask("GET /health"), (204, String::new()));
}

#[test]
fn changed_files_are_read_again() {
    let dir = shop();
    let server = Server::start(dir.path(), &["shop", "--answer", "Create order=Created"]);
    let becomes = |request: &str, wanted: u16| {
        let started = Instant::now();
        while server.ask(request).0 != wanted {
            assert!(started.elapsed() < Duration::from_secs(20), "{request}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let examples = dir.path().join("shop/orders/create.examples.toml");
    fs::write(&examples, EXAMPLES.replace("201", "202")).unwrap();
    becomes("POST /orders", 202);
    // Neither half an edit nor a new folder gets in the way.
    fs::write(&examples, "[[example").unwrap();
    fs::create_dir(dir.path().join("shop/new")).unwrap();
    becomes("POST /orders", 404);
    let request = "name = \"New\"\nmethod = \"POST\"\nurl = \"{{baseUrl}}/orders\"\n";
    fs::write(dir.path().join("shop/new/new.examples.toml"), EXAMPLES).unwrap();
    fs::write(dir.path().join("shop/new/new.butter"), request).unwrap();
    becomes("POST /orders", 201);
}

#[test]
fn what_cannot_be_used_is_said() {
    let dir = shop();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let said = fails(dir.path(), &["shop", "--port", &port]);
    let start = format!("error: port {port} is in use by another program: use --port ");
    assert!(said.starts_with(&start), "{said}");

    let choose = |answer| fails(dir.path(), &["shop", "--answer", answer]);
    assert_eq!(
        choose("Create order=Lost"),
        "error: Create order has no answer `Lost`; it has: Created, Out of stock\n"
    );
    assert_eq!(
        choose("Get order=500"),
        "error: Get order has no answer `500`; it has: 200, 404\n"
    );
    assert_eq!(
        choose("Bare=200"),
        "error: Bare has no answers to choose from: save an example of it\n"
    );
    assert_eq!(
        choose("Nope=200"),
        "error: there is no request `Nope` to answer: give its name, or its method and path such as \"GET /orders/{id}\"\n"
    );
    assert!(choose("Nope").contains("expected REQUEST=ANSWER"));
    assert_eq!(
        fails(dir.path(), &["nothing"]),
        "error: `nothing` does not exist\n"
    );
    let request = fails(dir.path(), &["shop/bare.butter"]);
    assert!(
        request.contains("isn't an API description Butter reads"),
        "{request}"
    );
    let both = fails(dir.path(), &["api.yaml", "--spec", "api.yaml"]);
    assert!(both.contains("--spec goes with a collection"), "{both}");
}
