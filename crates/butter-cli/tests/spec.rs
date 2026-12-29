//! `butter spec`, and `--check-spec`, end to end.

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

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
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(args)
        .current_dir(dir)
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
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
        .replace("  /me:\n", "  /you:\n");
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
