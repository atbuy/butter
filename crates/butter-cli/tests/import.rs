//! `butter import`, end to end.

mod support;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

fn butter(dir: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    // Secrets never reach this computer's keyring: with no session bus to
    // find one, they go to the collection's encrypted file, with a key
    // kept in the test's folder.
    let mut child = support::command()
        .args(args)
        .current_dir(dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", dir.join(".test-data"))
        .env("XDG_STATE_HOME", dir.join(".test-state"))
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

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../butter-core/tests/fixtures/import")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn har() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../butter-core/tests/fixtures/import/browser.har")
}

#[test]
fn a_har_file_into_a_new_collection() {
    let dir = tempfile::tempdir().unwrap();
    let har = har();
    let out = butter(
        dir.path(),
        &[
            "import",
            har.to_str().unwrap(),
            "--report",
            "report.txt",
            "--color",
            "never",
        ],
        None,
    );
    // The uploaded file's contents aren't in the archive.
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("Imported 7 requests in 3 folders from a HAR file into the new collection browser/ (.butter files)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("not imported  HAR files don't hold"),
        "{stdout}"
    );
    let root = dir.path().join("browser");
    assert!(root.join("collection.butter").is_file());
    assert!(root.join("api-shop-test/post-v1-orders.butter").is_file());
    assert!(root.join("api-shop-test/folder.butter").is_file());
    let report = fs::read_to_string(dir.path().join("report.txt")).unwrap();
    assert!(
        report.starts_with("not imported: HAR files don't hold"),
        "{report}"
    );
    assert!(report.contains("  - PUT /v1/avatar\n"), "{report}");
}

#[test]
fn filters_and_bru_files() {
    let dir = tempfile::tempdir().unwrap();
    let har = har();
    let out = butter(
        dir.path(),
        &[
            "import",
            har.to_str().unwrap(),
            "--into",
            "recorded",
            "--format",
            "bru",
            "--name",
            "Recorded",
            "--type",
            "fetch",
            "--type",
            "document",
            "--host",
            "shop.test",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let root = dir.path().join("recorded");
    let marker = butter_core::collection::Format::Bru.marker();
    let config = fs::read_to_string(root.join(marker)).unwrap();
    assert!(config.contains("\"name\": \"Recorded\""), "{config}");
    let page = fs::read_to_string(root.join("get.bru")).unwrap();
    assert!(page.contains("url: https://shop.test/"), "{page}");
}

#[test]
fn dry_run_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let har = har();
    let out = butter(
        dir.path(),
        &[
            "import",
            har.to_str().unwrap(),
            "--dry-run",
            "--color",
            "never",
        ],
        None,
    );
    let stdout = text(&out.stdout);
    assert!(stdout.starts_with("Would import 7 requests"), "{stdout}");
    assert!(stdout.contains("\n  api.shop.test/\n"), "{stdout}");
    assert!(
        stdout.contains("\n    POST    /v1/orders  https://api.shop.test/v1/orders\n"),
        "{stdout}"
    );
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[test]
fn curl_from_standard_input_into_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let new = butter(dir.path(), &["new", "api"], None);
    assert!(new.status.success());
    fs::create_dir(dir.path().join("api/users")).unwrap();

    let out = butter(
        dir.path(),
        &["import", "-", "--into", "api/users", "--output", "json"],
        Some("curl -sS https://x.test/users -H 'Accept: application/json'"),
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["source"], "cURL command (bash)");
    assert_eq!(json["collection"], "api");
    assert_eq!(json["new_collection"], false);
    assert_eq!(json["requests"], 1);
    assert_eq!(json["complete"], true);
    assert_eq!(
        json["written"],
        serde_json::json!(["users/get-users.butter"])
    );
    assert_eq!(json["notes"][0]["level"], "skipped");
    assert_eq!(
        json["notes"][0]["requests"],
        serde_json::json!(["GET /users"])
    );
    let file = fs::read_to_string(dir.path().join("api/users/get-users.butter")).unwrap();
    assert!(file.contains("url = \"https://x.test/users\""), "{file}");
}

#[test]
fn usage_errors() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&[&str], Option<&str>, &str); 4] = [
        (&["import", "-"], Some("curl https://x.test"), "with --into"),
        (
            &["import", "-", "--into", "x"],
            Some("hello"),
            "isn't something Butter can import",
        ),
        (&["import", "missing.har"], None, "can't read missing.har"),
        (
            &["import", "-", "--into", "."],
            Some("curl https://x.test"),
            "has files in it but isn't a collection",
        ),
    ];
    fs::write(dir.path().join("notes.txt"), "x").unwrap();
    for (args, stdin, expected) in cases {
        let out = butter(dir.path(), args, stdin);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = text(&out.stderr);
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
    }
}

/// A server that answers every request with what it received.
fn echo_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let echo = format!("{head}\n{}", String::from_utf8_lossy(&body));
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{echo}",
                echo.len()
            )
            .unwrap();
        }
    });
    format!("http://{address}")
}

#[test]
fn an_imported_command_sends_what_curl_would() {
    let dir = tempfile::tempdir().unwrap();
    let base = echo_server();
    let command = format!(
        "curl -X PUT '{base}/items/7?draft=1' -u ada:pw -H 'X-Trace: on' --data-urlencode 'note=a b&c'"
    );
    let out = butter(dir.path(), &["import", "-", "--into", "c"], Some(&command));
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));

    let out = butter(
        dir.path(),
        &["run", "c/put-items-7.butter", "--body", "-q"],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let echo = text(&out.stdout);
    assert!(echo.starts_with("PUT /items/7?draft=1 HTTP/1.1"), "{echo}");
    assert!(
        echo.contains("x-trace: on") || echo.contains("X-Trace: on"),
        "{echo}"
    );
    assert!(
        echo.to_ascii_lowercase()
            .contains("authorization: basic ywrhonb3"),
        "{echo}"
    );
    assert!(echo.trim_end().ends_with("\nnote=a+b%26c"), "{echo}");
}

#[test]
fn a_collection_file_with_its_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (collection, environment) = (fixture("collection-v21.json"), fixture("environment.json"));
    let out = butter(
        dir.path(),
        &["import", &collection, &environment, "--color", "never"],
        None,
    );
    // Some of it couldn't be carried over: see the report.
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("Imported 12 requests in 1 folder and 1 environment from a set of files into the new collection shop-api/ (.butter files)\n"),
        "{stdout}"
    );
    // Scripts run, so they aren't reported.
    assert!(!stdout.contains("Scripts are kept"), "{stdout}");
    assert!(
        stdout.contains("\nnot imported        The method PURGE"),
        "{stdout}"
    );
    let root = dir.path().join("shop-api");
    let settings = fs::read_to_string(root.join("collection.butter")).unwrap();
    assert!(settings.contains("name = \"Shop API\""), "{settings}");
    assert!(settings.contains("{{token}}"), "{settings}");
    assert!(root.join("collection.pre.js").is_file());
    let env = fs::read_to_string(root.join("environments/Development.butter")).unwrap();
    assert!(env.contains("token"), "{env}");
    assert!(!env.contains("dev-token-123"), "{env}");
    assert!(root.join(".butter/secrets.json").is_file());
}

#[test]
fn a_workspace_into_an_existing_collection() {
    let dir = tempfile::tempdir().unwrap();
    let out = butter(dir.path(), &["new", "mine", "--format", "bru"], None);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let workspace = fixture("workspace-v5.yaml");
    let out = butter(
        dir.path(),
        &["import", &workspace, "--into", "mine", "--output", "json"],
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["source"], "workspace export (version 5)");
    assert_eq!(json["new_collection"], false);
    assert_eq!(json["requests"], 2);
    assert_eq!(json["written"], serde_json::json!(["shop"]));
    assert_eq!(
        json["environments_written"],
        serde_json::json!(["Local", "Production"])
    );
    assert_eq!(json["secrets_not_stored"], serde_json::json!([]));
    let levels: Vec<&str> = json["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["level"].as_str().unwrap())
        .collect();
    assert_eq!(levels, ["lost", "skipped"]);
    // The workspace's own settings are in its folder.
    let folder = fs::read_to_string(dir.path().join("mine/shop/folder.bru")).unwrap();
    assert!(
        folder.contains("baseUrl: https://shop.example.test"),
        "{folder}"
    );
    assert!(dir.path().join("mine/shop/documents/folder.bru").is_file());
}

#[test]
fn standard_input_only_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let environment = fixture("environment.json");
    let out = butter(
        dir.path(),
        &["import", "-", &environment],
        Some("curl x.test"),
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("- (standard input) can only be imported on its own"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn an_imported_workspace_runs_with_its_secret() {
    let dir = tempfile::tempdir().unwrap();
    let base = echo_server();
    let workspace = dir.path().join("workspace.yaml");
    fs::write(
        &workspace,
        format!(
            "_type: export\n__export_format: 4\nresources:\n  - {{_id: wrk_1, name: Ping, _type: workspace}}\n  - {{_id: env_1, parentId: wrk_1, name: Base, data: {{host: '{base}'}}, _type: environment}}\n  - {{_id: env_2, parentId: env_1, name: Live, data: {{password: hunter2}}, isPrivate: true, _type: environment}}\n  - _id: req_1\n    parentId: wrk_1\n    name: Ping\n    method: GET\n    url: '{{{{ _.host }}}}/ping'\n    authentication: {{type: basic, username: me, password: '{{{{ _.password }}}}'}}\n    _type: request\n"
        ),
    )
    .unwrap();
    let out = butter(
        dir.path(),
        &["import", workspace.to_str().unwrap(), "--into", "ping"],
        None,
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let env = fs::read_to_string(dir.path().join("ping/environments/Live.butter")).unwrap();
    assert!(!env.contains("hunter2"), "{env}");

    let out = butter(
        dir.path(),
        &["run", "ping/ping.butter", "--env", "Live", "--body", "-q"],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let echo = text(&out.stdout);
    assert!(echo.starts_with("GET /ping HTTP/1.1"), "{echo}");
    // The password came from the secret store: what is printed masks it.
    assert!(
        echo.to_ascii_lowercase()
            .contains("authorization: basic ••••••"),
        "{echo}"
    );
}

#[test]
fn an_api_description_and_then_a_newer_one() {
    let dir = tempfile::tempdir().unwrap();
    let spec = fixture("openapi-3.1.yaml");
    let out = butter(dir.path(), &["import", &spec, "--color", "never"], None);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("Imported 8 requests in 4 folders and 2 environments from an OpenAPI 3.1 description into the new collection shop-api/ (.butter files)\n"),
        "{stdout}"
    );
    let env =
        fs::read_to_string(dir.path().join("shop-api/environments/Production.butter")).unwrap();
    assert!(env.contains("https://api.shop.example.test/v2"), "{env}");

    let newer = fs::read_to_string(&spec).unwrap().replace(
        "  /login:\n",
        "  /ping:\n    get:\n      summary: Ping\n  /login:\n",
    );
    fs::write(dir.path().join("newer.yaml"), newer).unwrap();
    let out = butter(
        dir.path(),
        &[
            "import",
            "newer.yaml",
            "--into",
            "shop-api",
            "--output",
            "json",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        json["update"],
        serde_json::json!({
            "added": 1,
            "new_requests": ["ping / Ping"],
            "new_environments": [],
            "unchanged": 8,
            "review": 0,
            "examples": 0,
            "described": 0,
        })
    );
    assert_eq!(json["written"], serde_json::json!(["ping"]));
    assert!(dir.path().join("shop-api/ping/ping.butter").is_file());
}

#[test]
fn a_description_that_cant_be_read_says_why() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("api.yaml"),
        "openapi: 3.0.1\npaths:\n  a: [\n",
    )
    .unwrap();
    let out = butter(dir.path(), &["import", "api.yaml"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("api.yaml: can't read the OpenAPI 3.0 description:"),
        "{stderr}"
    );
}
