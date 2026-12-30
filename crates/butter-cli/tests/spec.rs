//! `butter spec`, and `--check-spec`, end to end.

mod support;

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::Output;

const API: &str = r#"
openapi: 3.0.3
info: {title: Shop, version: "1"}
servers: [{url: "http://HOST"}]
paths:
  /orders:
    get:
      summary: List orders
      responses:
        "200": {description: Orders, content: {application/json: {schema: {type: array, items: {type: object, properties: {id: {type: integer}}}}}}}
  /me:
    get: {summary: Me, responses: {"200": {description: Me}}}
"#;

fn butter(dir: &Path, args: &[&str]) -> Output {
    support::command()
        .args(args)
        .current_dir(dir)
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env_remove("CLICOLOR_FORCE")
        .output()
        .unwrap()
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A folder with `api.yaml`, whose server gives an order a wrong id, and
/// the collection `shop` imported from it.
fn shop() -> tempfile::TempDir {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let body = r#"[{"id": "7"}]"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("api.yaml"), API.replace("HOST", &host)).unwrap();
    let output = butter(dir.path(), &["import", "api.yaml", "--into", "shop"]);
    assert!(output.status.success(), "{}", err(&output));
    assert!(
        out(&output).contains("Specification: ../api.yaml"),
        "{}",
        out(&output)
    );
    dir
}

fn environment(dir: &Path) -> String {
    let file = fs::read_dir(dir.join("shop/environments")).unwrap().next();
    let path = file.unwrap().unwrap().path();
    path.file_stem().unwrap().to_string_lossy().into_owned()
}

#[test]
fn a_response_that_differs_fails_the_run() {
    let dir = shop();
    let env = environment(dir.path());
    let without = butter(dir.path(), &["test", "shop", "--env", &env]);
    assert!(without.status.success(), "{}", out(&without));
    let args = [
        "test",
        "shop",
        "--env",
        &env,
        "--check-spec",
        "--reporter",
        "pretty",
        "--reporter",
        "junit=j.xml",
    ];
    let output = butter(dir.path(), &args);
    let shown = out(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}{}", err(&output));
    assert!(
        shown.contains("✗ res.body[0].id matches the specification"),
        "{shown}"
    );
    assert!(
        shown.contains(r#"expected a whole number, got "7""#),
        "{shown}"
    );
    assert!(
        shown.contains("1 passed, 1 failed") || shown.contains("1 failed"),
        "{shown}"
    );
    let junit = fs::read_to_string(dir.path().join("j.xml")).unwrap();
    assert!(junit.contains("matches the specification"), "{junit}");

    // `butter run` too, with a file of one's own.
    let output = butter(
        dir.path(),
        &["run", "shop", "--env", &env, "--spec", "api.yaml"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", out(&output));
}

#[test]
fn untested_operations_fail() {
    let dir = shop();
    let output = butter(dir.path(), &["spec", "untested", "shop"]);
    assert_eq!(output.status.code(), Some(1), "{}", err(&output));
    let shown = out(&output);
    assert!(shown.contains("GET     /orders  no tests"), "{shown}");
    assert!(
        shown.contains("2 of 2 operations not fully tested"),
        "{shown}"
    );
    let output = butter(
        dir.path(),
        &["spec", "untested", "shop", "--output", "json"],
    );
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["operations"], 2);
    assert_eq!(document["untested"][0]["missing"], "tests");
}

#[test]
fn an_operation_is_shown() {
    let dir = shop();
    let list = butter(dir.path(), &["spec", "show", "shop"]);
    assert!(list.status.success(), "{}", err(&list));
    assert!(
        out(&list).contains("GET     /orders  orders/"),
        "{}",
        out(&list)
    );
    let one = butter(
        dir.path(),
        &["spec", "show", "shop", "--operation", "GET /me"],
    );
    assert!(out(&one).starts_with("paths:\n  /me:"), "{}", out(&one));
    let none = butter(
        dir.path(),
        &["spec", "show", "shop", "--operation", "PUT /me"],
    );
    assert_eq!(none.status.code(), Some(2));
    assert!(err(&none).contains("no operation `PUT /me`"));
}

#[test]
fn a_changed_specification_is_listed_and_followed() {
    let dir = shop();
    let same = butter(dir.path(), &["spec", "changes", "shop"]);
    assert_eq!(same.status.code(), Some(0), "{}{}", out(&same), err(&same));
    assert!(out(&same).contains("The requests match"), "{}", out(&same));

    let api = dir.path().join("api.yaml");
    let text = fs::read_to_string(&api).unwrap();
    let text = text
        .replace(
            "      summary: List orders\n",
            "      summary: List orders\n      parameters: [{name: limit, in: query, required: true, schema: {type: integer, default: 20}}]\n",
        )
        .replace("  /me:\n    get: {summary: Me,", "  /you:\n    get: {summary: You,");
    fs::write(&api, text).unwrap();
    let request = dir.path().join("shop/orders");
    let before = fs::read_dir(&request).map_or(0, Iterator::count);
    let changed = butter(dir.path(), &["spec", "changes", "shop"]);
    let shown = out(&changed);
    assert_eq!(changed.status.code(), Some(1), "{shown}{}", err(&changed));
    for part in [
        "limit  added",
        "GET     /you",
        "Removed",
        "1 new, 1 changed, 1 removed",
    ] {
        assert!(shown.contains(part), "{part} in {shown}");
    }
    assert_eq!(fs::read_dir(&request).map_or(0, Iterator::count), before);
    let output = butter(dir.path(), &["spec", "changes", "shop", "-o", "json"]);
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let list = document["changes"].as_array().unwrap();
    let one = list.iter().find(|c| c["change"] == "changed").unwrap();
    assert_eq!(one["operation"], "GET /orders");
    assert_eq!(one["differences"][0]["sync"], "specification");

    let synced = butter(dir.path(), &["spec", "sync", "shop"]);
    let shown = out(&synced);
    assert!(synced.status.success(), "{shown}{}", err(&synced));
    assert!(shown.contains("1 added, 1 updated, 1 kept"), "{shown}");
    let after = butter(dir.path(), &["spec", "changes", "shop"]);
    assert_eq!(after.status.code(), Some(0), "{}", out(&after));
}

#[test]
fn changes_are_for_the_folder_that_names_the_specification() {
    let dir = shop();
    let request = fs::read_dir(dir.path().join("shop"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.is_dir() && p.join("folder.butter").is_file());
    let folder = request.unwrap();
    let output = butter(dir.path(), &["spec", "sync", folder.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        err(&output).contains("give that folder"),
        "{}",
        err(&output)
    );
}

#[test]
fn without_a_specification_it_says_how_to_name_one() {
    let dir = tempfile::tempdir().unwrap();
    assert!(butter(dir.path(), &["new", "shop"]).status.success());
    let output = butter(dir.path(), &["spec", "untested", "shop"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(err(&output).contains("--spec"), "{}", err(&output));
}

/// A server that describes itself, as its version says, with orders at the
/// path given. Both can be changed.
fn described(version: &str) -> (String, std::sync::Arc<std::sync::Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let text = std::sync::Arc::new(std::sync::Mutex::new(description(version, "/orders")));
    let served = text.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut asked = [0; 4096];
            let n = stream.read(&mut asked).unwrap_or(0);
            let asked = String::from_utf8_lossy(&asked[..n]).into_owned();
            let (status, body) = if asked.starts_with("GET /openapi.json ") {
                ("200 OK", served.lock().unwrap().clone())
            } else if asked.starts_with("GET /orders ") {
                ("200 OK", r#"[{"id": 7}]"#.to_owned())
            } else {
                ("404 Not Found", "{}".to_owned())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (host, text)
}

/// `id` is a whole number in version 1 and text after it.
fn description(version: &str, path: &str) -> String {
    let id = if version == "1" { "integer" } else { "string" };
    serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "Shop", "version": version},
        "paths": {path: {"get": {
            "summary": "List Orders",
            "operationId": format!("list{path}"),
            "responses": {"200": {
                "description": "Orders",
                "content": {"application/json": {"schema": {
                    "type": "array",
                    "items": {"type": "object", "properties": {"id": {"type": id}}},
                }}},
            }},
        }}},
    })
    .to_string()
}

#[test]
fn a_specification_from_an_address_is_kept_for_each_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (local, text) = described("1");
    let url = format!("{local}/openapi.json");
    let output = butter(dir.path(), &["import", &url, "--into", "shop"]);
    assert!(output.status.success(), "{}{}", out(&output), err(&output));
    let shown = out(&output);
    assert!(
        shown.contains("Specification: {{baseUrl}}/openapi.json"),
        "{shown}"
    );
    let env = environment(dir.path());
    let settings = fs::read_to_string(dir.path().join("shop/collection.butter")).unwrap();
    assert!(
        settings.contains(&format!("specification_environment = \"{env}\"")),
        "{settings}"
    );

    // Another environment, whose server is ahead.
    let (staging, _) = described("2");
    let environments = dir.path().join("shop/environments");
    let here = fs::read_to_string(environments.join(format!("{env}.butter"))).unwrap();
    fs::write(
        environments.join("Staging.butter"),
        here.replace(&local, &staging),
    )
    .unwrap();
    let fetch = ["spec", "sync", "shop", "--fetch"];
    let output = butter(dir.path(), &[&fetch[..], &["--env", "staging"]].concat());
    let shown = out(&output);
    assert!(output.status.success(), "{shown}{}", err(&output));
    assert!(
        shown.contains(&format!(
            "Fetched Staging's specification  {staging}/openapi.json"
        )),
        "{shown}"
    );
    // The requests follow the other one.
    assert!(!shown.contains("requests match"), "{shown}");

    // The same answer fits one and not the other.
    let checked = |env: &str| butter(dir.path(), &["test", "shop", "--env", env, "--check-spec"]);
    let output = checked(&env);
    let shown = out(&output);
    assert!(output.status.success(), "{shown}{}", err(&output));
    assert!(
        shown.contains(&format!(
            "Compared with {env}'s specification, version 1, fetched just now"
        )),
        "{shown}"
    );
    let output = checked("Staging");
    let shown = out(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(
        shown.contains("Compared with Staging's specification, version 2"),
        "{shown}"
    );

    // It changed, and so does the request.
    let output = butter(dir.path(), &fetch);
    let shown = out(&output);
    assert!(shown.contains("specification: nothing changed"), "{shown}");
    assert!(shown.contains("The requests match"), "{shown}");
    *text.lock().unwrap() = description("3", "/v2/orders");
    let changes = butter(dir.path(), &["spec", "changes", "shop"]);
    assert!(changes.status.success(), "{}", out(&changes));
    let output = butter(dir.path(), &fetch);
    let shown = out(&output);
    assert!(output.status.success(), "{shown}{}", err(&output));
    assert!(shown.contains("{{baseUrl}}/openapi.json"), "{shown}");
    assert!(shown.contains("1 updated"), "{shown}");
}

#[test]
fn what_cannot_be_fetched_says_why() {
    let dir = shop();
    let output = butter(dir.path(), &["spec", "sync", "shop", "--fetch"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        err(&output).contains("nothing to fetch"),
        "{}",
        err(&output)
    );

    let (host, _) = described("1");
    let url = format!("{host}/openapi.json");
    let output = butter(dir.path(), &["import", &url, "--into", "api"]);
    assert!(output.status.success(), "{}", err(&output));
    let settings = dir.path().join("api/collection.butter");
    let before = fs::read_to_string(&settings).unwrap();
    fs::write(&settings, before.replace("/openapi.json", "/gone.json")).unwrap();
    let output = butter(dir.path(), &["spec", "sync", "api", "--fetch"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        err(&output).contains("/gone.json answered 404 Not Found"),
        "{}",
        err(&output)
    );
    let output = butter(
        dir.path(),
        &["spec", "sync", "api", "--fetch", "--env", "Nowhere"],
    );
    assert!(
        err(&output).contains("no environment `Nowhere`"),
        "{}",
        err(&output)
    );
}

#[test]
fn an_environment_that_asks_first_is_not_fetched_from_unasked() {
    let dir = tempfile::tempdir().unwrap();
    let (host, _) = described("1");
    let url = format!("{host}/openapi.json");
    let output = butter(dir.path(), &["import", &url, "--into", "shop"]);
    assert!(output.status.success(), "{}", err(&output));
    let env = environment(dir.path());
    let root = dir.path().join("shop");
    let mut local = butter_core::local::LocalSettings::load(&root).unwrap();
    local.set_confirms(&env, true);
    local.save(&root).unwrap();
    let output = butter(dir.path(), &["spec", "sync", "shop", "--fetch"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(err(&output).contains("pass --yes"), "{}", err(&output));
    let output = butter(dir.path(), &["spec", "sync", "shop", "--fetch", "--yes"]);
    assert!(output.status.success(), "{}", err(&output));
}

/// The collection `shop`, whose environments Local and Staging have copies
/// of their own, and Production none.
fn two_versions(local: &str, staging: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let shop = dir.path().join("shop");
    fs::create_dir_all(shop.join("environments")).unwrap();
    fs::write(
        shop.join("collection.butter"),
        "format = 1\nname = \"Shop\"\nspecification = \"{{baseUrl}}/openapi.json\"\nspecification_environment = \"Local\"\n",
    )
    .unwrap();
    for name in ["Local", "Staging", "Production"] {
        let file = shop.join(format!("environments/{name}.butter"));
        fs::write(file, "[vars]\nbaseUrl = \"http://localhost:1\"\n").unwrap();
    }
    fs::write(shop.join("spec-copy.Local.json"), local).unwrap();
    fs::write(shop.join("spec-copy.Staging.json"), staging).unwrap();
    dir
}

#[test]
fn two_environments_are_compared() {
    let dir = two_versions(&description("2", "/orders"), &description("1", "/orders"));
    let output = butter(dir.path(), &["spec", "compare", "shop", "staging", "Local"]);
    assert_eq!(output.status.code(), Some(1), "{}", err(&output));
    assert_eq!(
        out(&output),
        "Shop · Staging 1 → Local 2

  Different
    GET     /orders  List Orders
        [].id  200  integer → string  breaks callers

1 operation differs, 1 breaks callers of Staging
"
    );
    // The collection is the current folder, and the other way round.
    let output = butter(
        &dir.path().join("shop"),
        &["spec", "compare", "Local", "Staging", "--output", "json"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", err(&output));
    let found: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        found,
        serde_json::json!({
            "from": "Local",
            "to": "Staging",
            "same": 0,
            "breaking": 1,
            "operations": [{
                "specification": "{{baseUrl}}/openapi.json",
                "operation": "GET /orders",
                "name": "List Orders",
                "change": "changed",
                "breaks": true,
                "movedFrom": null,
                "differences": [{
                    "in": "200", "name": "[].id", "from": "string", "to": "integer", "breaks": true,
                }],
            }],
        })
    );
}

#[test]
fn what_breaks_nobody_does_not_fail() {
    let mut newer: serde_json::Value = serde_json::from_str(&description("1", "/orders")).unwrap();
    let list = newer["paths"]["/orders"]["get"].clone();
    newer["paths"]["/orders/{id}"]["get"] = list;
    newer["paths"]["/orders/{id}"]["get"]["operationId"] = "one".into();
    let dir = two_versions(&newer.to_string(), &description("1", "/orders"));
    let compare =
        |names: [&str; 2]| butter(dir.path(), &["spec", "compare", "shop", names[0], names[1]]);
    let output = compare(["Staging", "Local"]);
    let shown = out(&output);
    assert!(output.status.success(), "{shown}{}", err(&output));
    assert!(
        shown.contains("Only in Local\n    GET     /orders/{id}  List Orders\n"),
        "{shown}"
    );
    assert!(
        shown.contains("1 operation differs, none breaks callers of Staging"),
        "{shown}"
    );
    let output = compare(["Local", "Staging"]);
    let shown = out(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(
        shown.contains("Only in Local\n    GET     /orders/{id}  List Orders  breaks callers\n"),
        "{shown}"
    );
}

#[test]
fn the_same_specifications_are_said_to_be() {
    let text = description("1", "/orders");
    let dir = two_versions(&text, &text);
    let output = butter(dir.path(), &["spec", "compare", "shop", "Staging", "Local"]);
    let shown = out(&output);
    assert!(output.status.success(), "{shown}{}", err(&output));
    assert!(shown.contains("✓ Both describe the same API."), "{shown}");
}

#[test]
fn what_cannot_be_compared_says_why() {
    let text = description("1", "/orders");
    let dir = two_versions(&text, &text);
    let refused = |args: &[&str], why: &str| {
        let output = butter(dir.path(), &[&["spec", "compare"], args].concat());
        let said = err(&output);
        assert_eq!(output.status.code(), Some(2), "{said}");
        assert!(said.contains(why), "{said}");
        assert_eq!(out(&output), "");
    };
    // Never the followed copy in its place.
    refused(
        &["shop", "Production", "Local"],
        "Production has no copy of {{baseUrl}}/openapi.json yet: get it with `butter spec sync shop --fetch --env Production`",
    );
    refused(
        &["shop", "Nope", "Local"],
        "there is no environment `Nope`; there are: Local, Production, Staging",
    );
    refused(
        &["shop", "local", "Local"],
        "give two different environments",
    );
    refused(&["shop"], "2 values required");
    fs::write(dir.path().join("api.json"), &text).unwrap();
    let settings = "format = 1\nname = \"Shop\"\nspecification = \"../api.json\"\n";
    fs::write(dir.path().join("shop/collection.butter"), settings).unwrap();
    refused(
        &["shop", "Staging", "Local"],
        "is the same for every environment",
    );
    fs::write(
        dir.path().join("shop/collection.butter"),
        "format = 1\nname = \"Shop\"\n",
    )
    .unwrap();
    refused(
        &["shop", "Staging", "Local"],
        "doesn't say which specification",
    );
}

/// A collection from an address, whose environment is ahead of the one
/// called `Staging`. Gives its name.
fn ahead(dir: &Path) -> (String, String) {
    let (local, _) = described("1");
    let url = format!("{local}/openapi.json");
    let output = butter(dir, &["import", &url, "--into", "shop"]);
    assert!(output.status.success(), "{}", err(&output));
    let env = environment(dir);
    let environments = dir.join("shop/environments");
    let here = fs::read_to_string(environments.join(format!("{env}.butter"))).unwrap();
    // Nothing answers there: it is never asked.
    let there = here.replace(&local, "http://127.0.0.1:9");
    fs::write(environments.join("Staging.butter"), there).unwrap();
    (env, local)
}

#[test]
fn a_run_also_checks_with_the_specification_of_another_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _) = ahead(dir.path());
    let also = |command: &str, more: &[&str]| {
        let args = [command, "shop", "--env", &env];
        butter(dir.path(), &[&args[..], more].concat())
    };

    // It has none yet, and the other one isn't used in its place.
    let output = also("test", &["--also-check", "staging"]);
    assert_eq!(output.status.code(), Some(2), "{}", out(&output));
    let said = err(&output);
    assert!(
        said.contains("Staging has no copy of {{baseUrl}}/openapi.json"),
        "{said}"
    );
    assert!(said.contains("--fetch --env Staging"), "{said}");

    let copy = dir.path().join("shop/spec-copy.Staging.json");
    fs::write(&copy, description("2", "/orders")).unwrap();
    let junit = [
        "--also-check",
        "staging",
        "--reporter",
        "pretty",
        "--reporter",
        "junit=j.xml",
    ];
    let output = also("test", &junit);
    let shown = out(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}{}", err(&output));
    assert!(
        shown.contains("Also checked with Staging's specification, version 2"),
        "{shown}"
    );
    assert!(!shown.contains("Compared with"), "{shown}");
    assert!(
        shown.contains("✗ res.body[0].id matches Staging's specification"),
        "{shown}"
    );
    assert!(shown.contains("expected text, got 7"), "{shown}");
    let junit = fs::read_to_string(dir.path().join("j.xml")).unwrap();
    assert!(junit.contains("matches Staging"), "{junit}");

    // Beside a test and its own specification, which both pass.
    let request = dir.path().join("shop/orders/list-orders.butter");
    let text = fs::read_to_string(&request).unwrap();
    let assertions = "assertions = [\n  { check = \"res.status\", expect = \"eq 200\" },\n]\n";
    let (first, rest) = text.split_once('\n').unwrap();
    fs::write(&request, format!("{first}\n{assertions}{rest}")).unwrap();
    let output = also(
        "run",
        &["--check-spec", "--also-check", "Staging", "-o", "json"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", err(&output));
    let document: serde_json::Value = serde_json::from_str(&out(&output)).unwrap();
    assert_eq!(
        document["summary"]["assertions"]["passed"], 2,
        "{document:#}"
    );
    assert_eq!(
        document["summary"]["assertions"]["failed"], 1,
        "{document:#}"
    );

    fs::write(&copy, description("1", "/orders")).unwrap();
    let output = also("test", &["--check-spec", "--also-check", "Staging"]);
    let shown = out(&output);
    assert!(output.status.success(), "{shown}{}", err(&output));
    assert!(
        shown.contains("✓ the request and response match Staging's specification"),
        "{shown}"
    );
}

#[test]
fn also_check_says_what_it_cant_do() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _) = ahead(dir.path());
    let fails = |collection: &str, env: &str, more: &[&str], why: &str| {
        let args = [&["test", collection, "--env", env][..], more].concat();
        let output = butter(dir.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{}", out(&output));
        assert!(err(&output).contains(why), "{}", err(&output));
    };
    fails(
        "shop",
        &env,
        &["--also-check", "Nowhere"],
        "there is no environment `Nowhere`",
    );
    fails("shop", &env, &["--also-check", &env], "itself");
    let both = ["--also-check", "Staging", "--spec", "x.yaml"];
    fails("shop", &env, &both, "cannot be used with");

    let file = shop();
    let other = environment(file.path());
    fs::write(
        file.path().join("shop/environments/Staging.butter"),
        "vars = []\n",
    )
    .unwrap();
    let args = ["test", "shop", "--env", &other, "--also-check", "Staging"];
    let output = butter(file.path(), &args);
    assert_eq!(output.status.code(), Some(2), "{}", out(&output));
    assert!(
        err(&output).contains("same for every environment"),
        "{}",
        err(&output)
    );
}
