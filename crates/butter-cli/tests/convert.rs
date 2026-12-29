//! `butter convert`, end to end.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use butter_core::secrets::{FileStore, SecretStore};

fn butter(dir: &Path, args: &[&str]) -> Output {
    // Secrets never reach this computer's keyring: with no session bus to
    // find one, they go to the collection's encrypted file, with a key
    // kept in the test's folder.
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(args)
        .args(["--color", "never"])
        .current_dir(dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", dir.join(".test-data"))
        .env("XDG_STATE_HOME", dir.join(".test-state"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A copy of a fixture collection in `dir`, named `shop`.
fn shop(dir: &Path, fixture: &str) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../butter-core/tests/fixtures/collections")
        .join(fixture);
    let root = dir.join("shop");
    copy(&from, &root);
    root
}

fn store(dir: &Path, root: &Path) -> FileStore {
    FileStore::with_key_file(root, &dir.join(".test-data/butter/secrets.key"))
}

#[test]
fn in_place_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = shop(dir.path(), "shop-butter");
    let out = butter(dir.path(), &["convert", "shop", "--to", "bru"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("Converted “Shop API” to .bru files: 11 files written, 10 replaced\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("changed  Comments aren't carried over"),
        "{stdout}"
    );
    assert!(root.join("bruno.json").is_file());
    assert!(!root.join("health.butter").exists());

    let out = butter(
        dir.path(),
        &["convert", "shop", "--to", "butter", "-o", "json"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["from"], "bru");
    assert_eq!(json["to"], "butter");
    assert_eq!(json["in_place"], true);
    assert_eq!(json["converted"], true);
    assert_eq!(json["notes"], serde_json::json!([]));
    assert!(root.join("health.butter").is_file());
    assert!(!root.join("bruno.json").exists());
}

#[test]
fn nothing_is_written_when_something_would_be_lost() {
    let dir = tempfile::tempdir().unwrap();
    let root = shop(dir.path(), "shop");
    let health = root.join("health.bru");
    let mut bru = fs::read_to_string(&health).unwrap();
    bru.push_str("\nlater {\n  name: Fine\n}\n");
    fs::write(&health, bru).unwrap();

    let out = butter(dir.path(), &["convert", "shop", "--to", "butter"]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = text(&out.stdout);
    assert!(stdout.starts_with("Didn't convert “Shop API”"), "{stdout}");
    assert!(
        stdout.contains("not carried over  Blocks Butter doesn't read aren't carried over: later."),
        "{stdout}"
    );
    assert!(health.is_file());
    assert!(!root.join("collection.butter").exists());

    let out = butter(
        dir.path(),
        &["convert", "shop", "--to", "butter", "--dry-run"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).starts_with("Would convert"));
    assert!(health.is_file());

    let out = butter(
        dir.path(),
        &["convert", "shop", "--to", "butter", "--force"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).starts_with("Converted"));
    assert!(root.join("health.butter").is_file());
    assert!(!health.exists());
}

#[test]
fn into_a_new_folder_with_its_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = shop(dir.path(), "shop");
    store(dir.path(), &root)
        .set("Staging", "password", "hunter2")
        .unwrap();
    let out = butter(
        dir.path(),
        &[
            "convert", "shop", "--to", "butter", "--into", "copy", "-o", "json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["in_place"], false);
    assert_eq!(json["secrets_copied"], 1);
    assert_eq!(
        json["copied"],
        serde_json::json!([".butter/.gitignore", ".butter/local.json", "README.txt"])
    );
    assert!(root.join("bruno.json").is_file(), "the original stays");
    let copy = dir.path().join("copy");
    assert!(copy.join("collection.butter").is_file());
    assert_eq!(
        store(dir.path(), &copy)
            .get("Staging", "password")
            .unwrap()
            .as_deref(),
        Some("hunter2")
    );
}

#[test]
fn refusals() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path(), "shop");
    let out = butter(dir.path(), &["convert", "shop", "--to", "bru"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: can't convert shop: the collection is already in .bru files\n"
    );
    let out = butter(dir.path(), &["convert", "nowhere", "--to", "bru"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).starts_with("error: can't open the collection:"));
}

#[test]
fn to_opencollection_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = shop(dir.path(), "shop");
    let out = butter(dir.path(), &["convert", "shop", "--to", "opencollection"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout
            .starts_with("Converted “Shop API” to OpenCollection: 10 files written, 11 replaced\n"),
        "{stdout}"
    );
    assert!(root.join("opencollection.yml").is_file());
    assert!(root.join("orders/list-orders.yml").is_file());
    assert!(!root.join("bruno.json").exists());

    let out = butter(
        dir.path(),
        &["convert", "shop", "--to", "bru", "-o", "json"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["from"], "opencollection");
    assert_eq!(json["to"], "bru");
    assert_eq!(json["notes"], serde_json::json!([]));
    assert!(root.join("bruno.json").is_file());
    assert!(!root.join("opencollection.yml").exists());
}
