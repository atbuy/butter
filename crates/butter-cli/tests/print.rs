//! `butter run --print`: requests as code instead of sent.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn shop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../butter-core/tests/fixtures/collections/shop")
}

fn butter(args: &[&str]) -> Output {
    // No session bus, so no keyring is reached.
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(args)
        .current_dir(shop())
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", "/nonexistent/butter-test-data")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn one_request_as_curl() {
    let out = butter(&[
        "run",
        "orders/create-order.bru",
        "--env",
        "Staging",
        "--env-var",
        "token=abc",
        "--print",
        "curl",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "curl https://api.staging.example.com/orders \\
  --header 'Accept: application/json' \\
  --header 'X-Team: orders' \\
  --header 'Content-Type: application/json' \\
  --header 'Authorization: Bearer abc' \\
  --data-raw '{
  \"sku\": \"TPS-001\",
  \"qty\": 3
}'
"
    );
}

#[test]
fn a_folder_with_variables_kept() {
    let out = butter(&["run", "auth", "--print", "httpie", "--keep-vars"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "http POST '{{baseUrl}}/auth/login' \\
  --form \\
  Accept:application/json \\
  'username={{username}}' \\
  'password={{password}}'
"
    );
    let out = butter(&["run", ".", "--print", "fetch"]);
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("// Log in (auth/login.bru)\nconst response = await fetch("),
        "{stdout}"
    );
}

#[test]
fn print_options_are_checked() {
    let out = butter(&["run", ".", "--print", "ruby"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("isn't a language Butter writes"),
        "{}",
        text(&out.stderr)
    );
    let out = butter(&["run", ".", "--keep-vars"]);
    assert_eq!(out.status.code(), Some(2));
}
