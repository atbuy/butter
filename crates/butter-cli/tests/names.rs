//! `@name` in place of a collection's path, end to end.

mod support;

use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

fn butter(dir: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    butter_from(dir, dir, args, stdin)
}

/// Runs in `dir`, with what Butter keeps for itself, the list of known
/// collections included, in `home`.
fn butter_from(home: &Path, dir: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    // Neither the keyring nor the user's own list of collections is touched.
    let mut child = support::command()
        .args(args)
        .current_dir(dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", home.join(".test-data"))
        .env("XDG_STATE_HOME", home.join(".test-state"))
        .env("XDG_CONFIG_HOME", home.join(".test-config"))
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CI")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(stdin.unwrap_or_default().as_bytes())
        .unwrap();
    drop(input);
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs a command that has to succeed, and gives what it printed.
fn ok(dir: &Path, args: &[&str]) -> String {
    let out = butter(dir, args, None);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{args:?}: {stdout}{stderr}");
    stdout
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../butter-core/tests/fixtures/import")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// Puts these folders on the list of known collections.
fn know(dir: &Path, collections: &[(&str, &str)]) {
    let collections: Vec<_> = collections
        .iter()
        .map(|(folder, name)| serde_json::json!({ "path": dir.join(folder), "name": name }))
        .collect();
    let state = dir.join(".test-state/butter");
    fs::create_dir_all(&state).unwrap();
    let list = serde_json::json!({ "collections": collections });
    fs::write(state.join("collections.json"), list.to_string()).unwrap();
}

/// Every file and folder in `dir`, with what the files hold.
fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.push((path.clone(), Vec::new()));
            found.extend(contents(&path));
        } else {
            found.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

/// A folder with the known collection “Shop API” in `shop`, imported from an
/// API description, and a folder beside it to work from.
fn imported() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let api = fixture("openapi-3.1.yaml");
    let out = butter(
        dir.path(),
        &["import", &api, "--into", "shop", "--name", "Shop API"],
        None,
    );
    assert!(dir.path().join("shop").is_dir(), "{}", text(&out.stderr));
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    (dir, elsewhere)
}

/// Imports the description again from another folder, into `@shop-api`.
fn merge(source: &str, stdin: Option<&str>) {
    let (dir, elsewhere) = imported();
    let out = butter_from(
        dir.path(),
        &elsewhere,
        &["import", source, "--into", "@shop-api", "--color", "never"],
        stdin,
    );
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("Updated "),
        "{stdout}{}",
        text(&out.stderr)
    );
    assert_eq!(contents(&elsewhere), []);
    assert!(!dir.path().join("@shop-api").exists());
}

#[test]
fn import_merges_into_a_named_collection() {
    merge(&fixture("openapi-3.1.yaml"), None);
}

#[test]
fn import_reads_standard_input_into_a_named_collection() {
    let api = fs::read_to_string(fixture("openapi-3.1.yaml")).unwrap();
    merge("-", Some(&api));
}

#[test]
fn a_dry_run_into_a_collection_shows_the_update() {
    let (dir, elsewhere) = imported();
    let root = dir.path().canonicalize().unwrap().join("shop");
    let before = contents(&root);
    let newer = fs::read_to_string(fixture("openapi-3.1.yaml"))
        .unwrap()
        .replace("  /reports:\n", "  /refunds:\n")
        .replace("description: Staging", "description: Testing");
    let import = |more: &[&str]| {
        let args = ["import", "-", "--into", "@shop-api", "--color", "never"];
        let out = butter_from(
            dir.path(),
            &elsewhere,
            &[&args[..], more].concat(),
            Some(&newer),
        );
        (out.status.code(), text(&out.stdout))
    };

    let (dry_code, dry) = import(&["--dry-run"]);
    let news = "1 request and 1 environment added; 7 requests already there";
    let head = format!(
        "“Shop API” from an OpenAPI 3.1 description: {news}\nCollection: {}\n",
        root.display()
    );
    let tree =
        "  orders/\n    POST    Import a report  {{baseUrl}}/refunds\n  Testing environment\n";
    assert!(
        dry.starts_with(&format!("Would update {head}{tree}")),
        "{dry}"
    );
    assert!(dry.contains("no longer has this operation"), "{dry}");
    assert_eq!(contents(&root), before);

    let (_, json) = import(&["--dry-run", "--output", "json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["dry_run"], true);
    assert_eq!(json["written"], serde_json::json!([]));
    assert_eq!(json["environments_written"], serde_json::json!([]));
    assert_eq!(json["update"]["added"], 1);
    assert_eq!(
        json["update"]["new_requests"],
        serde_json::json!(["orders / Import a report"])
    );
    assert_eq!(
        json["update"]["new_environments"],
        serde_json::json!(["Testing"])
    );
    assert_eq!(contents(&root), before);

    // The import then says the same, less the list.
    let (code, done) = import(&[]);
    assert!(done.starts_with(&format!("Updated {head}")), "{done}");
    assert_eq!(
        done,
        dry.replace("Would update", "Updated").replace(tree, "")
    );
    assert_eq!(code, dry_code);
    assert_ne!(contents(&root), before);
}

#[test]
fn an_import_into_a_collection_says_where_that_is() {
    let (dir, elsewhere) = imported();
    let path = dir.path().canonicalize().unwrap().join("shop");
    let line = format!("\nCollection: {}\n", path.display());
    for more in [&["--dry-run"][..], &[]] {
        let args = ["import", "-", "--into", "@shop-api", "--color", "never"];
        let curl = Some("curl https://x.test/users");
        let out = butter_from(dir.path(), &elsewhere, &[&args[..], more].concat(), curl);
        let stdout = text(&out.stdout);
        assert!(stdout.contains(&line), "{stdout}");
    }
}

#[test]
fn an_unknown_name_makes_nothing() {
    let (dir, _) = imported();
    let before = contents(dir.path());
    let api = fixture("openapi-3.1.yaml");
    let out = butter(dir.path(), &["import", &api, "--into", "@typo"], None);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("no known collection is called “typo”"),
        "{stderr}"
    );
    assert_eq!(contents(dir.path()), before);
}

/// A server that answers every request with an empty object.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
        }
    });
    address
}

#[test]
fn every_command_takes_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let api = format!(
        "openapi: 3.0.3\ninfo: {{title: Shop API, version: \"1\"}}\n\
         servers: [{{url: \"http://{}\"}}]\n\
         paths:\n  /ping:\n    get: {{operationId: ping, responses: {{\"200\": {{description: Pong}}}}}}\n",
        server()
    );
    fs::write(dir.path().join("api.yaml"), api).unwrap();
    ok(dir.path(), &["import", "api.yaml", "--into", "shop"]);
    let environment = fs::read_dir(dir.path().join("shop/environments"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let environment = environment.file_stem().unwrap().to_str().unwrap();

    let exported = ok(
        dir.path(),
        &["export", "@shop-api", "--to", "openapi", "--out", "-"],
    );
    assert!(exported.contains("/ping"), "{exported}");
    ok(
        dir.path(),
        &["convert", "@shop-api", "--to", "bru", "--dry-run"],
    );
    ok(dir.path(), &["check-secrets", "@shop-api"]);
    let shown = ok(dir.path(), &["spec", "show", "@shop-api"]);
    assert!(shown.contains("/ping"), "{shown}");
    let out = butter(dir.path(), &["spec", "untested", "@shop-api"], None);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    ok(dir.path(), &["test", "@shop-api", "--env", environment]);
    ok(
        dir.path(),
        &["run", "@shop-api/ping/ping.butter", "--env", environment],
    );
}

#[test]
fn a_folder_that_starts_with_the_marker_is_a_path() {
    let dir = tempfile::tempdir().unwrap();
    ok(dir.path(), &["new", "@shop", "--name", "Marked"]);
    ok(dir.path(), &["new", "other", "--name", "Shop"]);
    know(dir.path(), &[("other", "Shop")]);
    let export = |path: &str| {
        ok(
            dir.path(),
            &["export", path, "--to", "openapi", "--out", "-"],
        )
    };
    assert!(export("./@shop").contains("Marked"));
    assert!(!export("@shop").contains("Marked"));
}

const NONE_KNOWN: &str =
    "No known collections yet: open one in the app, or make one with butter new.\n";

/// The known collections, as `butter list -o json` gives them.
fn listed(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&ok(dir, &["list", "--output", "json"])).unwrap()
}

#[test]
fn a_new_collection_is_known() {
    let dir = tempfile::tempdir().unwrap();
    ok(dir.path(), &["new", "shop", "--name", "Shop API"]);
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let out = butter_from(
        dir.path(),
        &elsewhere,
        &["export", "@shop-api", "--to", "openapi", "--out", "-"],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("Shop API"));
}

#[test]
fn an_import_makes_its_collection_known() {
    let dir = tempfile::tempdir().unwrap();
    let api = fixture("openapi-3.1.yaml");
    let new = ["import", &api, "--into", "shop", "--name", "Shop API"];
    ok(dir.path(), &[&new[..], &["--dry-run"]].concat());
    assert_eq!(listed(dir.path()), serde_json::json!([]));
    ok(dir.path(), &new);
    let root = dir.path().canonicalize().unwrap().join("shop");
    let shop = serde_json::json!([{ "name": "Shop API", "path": root, "missing": false }]);
    assert_eq!(listed(dir.path()), shop);

    // Into a folder of a collection that isn't known yet.
    fs::remove_dir_all(dir.path().join(".test-state")).unwrap();
    fs::create_dir(root.join("more")).unwrap();
    let existing = ["import", &api, "--into", "shop/more"];
    let out = butter(dir.path(), &[&existing[..], &["--dry-run"]].concat(), None);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(listed(dir.path()), serde_json::json!([]));
    let out = butter(dir.path(), &existing, None);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(listed(dir.path()), shop);
}

#[test]
fn converting_into_a_new_folder_makes_it_known() {
    let dir = tempfile::tempdir().unwrap();
    ok(dir.path(), &["new", "shop", "--name", "Shop API"]);
    fs::remove_dir_all(dir.path().join(".test-state")).unwrap();
    ok(dir.path(), &["convert", "shop", "--to", "bru"]);
    assert_eq!(listed(dir.path()), serde_json::json!([]));

    let into = ["convert", "shop", "--to", "butter", "--into", "copy"];
    ok(dir.path(), &[&into[..], &["--dry-run"]].concat());
    assert_eq!(listed(dir.path()), serde_json::json!([]));
    ok(dir.path(), &into);
    let copy = dir.path().canonicalize().unwrap().join("copy");
    assert_eq!(
        listed(dir.path()),
        serde_json::json!([{ "name": "Shop API", "path": copy, "missing": false }])
    );
}

#[test]
fn list_prints_names_and_paths() {
    let dir = tempfile::tempdir().unwrap();
    ok(dir.path(), &["new", "shop", "--name", "Shop API"]);
    ok(dir.path(), &["new", "bank", "--name", "Bank"]);
    fs::remove_dir_all(dir.path().join("shop")).unwrap();
    let root = dir.path().canonicalize().unwrap();
    assert_eq!(
        ok(dir.path(), &["list"]),
        format!(
            "Bank      {}\nShop API  {} (missing)\n",
            root.join("bank").display(),
            root.join("shop").display()
        )
    );
}

#[test]
fn list_as_json() {
    let dir = tempfile::tempdir().unwrap();
    ok(dir.path(), &["new", "shop", "--name", "Shop API"]);
    let root = dir.path().canonicalize().unwrap().join("shop");
    assert_eq!(
        listed(dir.path()),
        serde_json::json!([{ "name": "Shop API", "path": root, "missing": false }])
    );
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(
        listed(dir.path()),
        serde_json::json!([{ "name": "Shop API", "path": root, "missing": true }])
    );
}

#[test]
fn list_with_none() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(ok(dir.path(), &["list"]), NONE_KNOWN);
    assert_eq!(ok(dir.path(), &["list", "-o", "json"]), "[]\n");
    // A list that can't be read is an empty one.
    let state = dir.path().join(".test-state/butter");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("collections.json"), "not json").unwrap();
    assert_eq!(ok(dir.path(), &["list"]), NONE_KNOWN);
}

#[test]
fn a_list_that_cant_be_saved_is_only_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, "").unwrap();
    // The state folder would be below a file.
    let out = butter_from(&file, dir.path(), &["new", "shop"], None);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.starts_with("warning: can't add the collection to the known ones: "),
        "{stderr}"
    );
    assert!(dir.path().join("shop/collection.butter").is_file());
}

#[test]
fn with_no_state_folder_it_is_only_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let out = support::command()
        .args(["new", "shop"])
        .current_dir(dir.path())
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", dir.path().join(".test-data"))
        .env("XDG_CONFIG_HOME", dir.path().join(".test-config"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .env_remove("CLICOLOR_FORCE")
        .output()
        .unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stderr,
        "warning: can't add the collection to the known ones: there is no folder to keep the list in\n"
    );
}
