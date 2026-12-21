//! `butter import`, end to end.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn butter(dir: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(args)
        .current_dir(dir)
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
