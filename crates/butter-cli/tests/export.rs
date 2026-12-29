//! `butter export`, end to end.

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

/// A copy of the shop collection in `dir`, with Staging's password kept
/// in its secret store.
fn shop(dir: &Path) -> PathBuf {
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
    let root = dir.join("shop");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    store(dir, &root)
        .set("Staging", "password", "s3cret-value")
        .unwrap();
    root
}

fn store(dir: &Path, root: &Path) -> FileStore {
    FileStore::with_key_file(root, &dir.join(".test-data/butter/secrets.key"))
}

#[test]
fn openapi_goes_to_a_file_with_a_report() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let out = butter(
        dir.path(),
        &[
            "export",
            "shop",
            "--to",
            "openapi",
            "--out",
            "out/shop.yaml",
        ],
    );
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.starts_with(
            "Exported “Shop API” to an OpenAPI 3.1 description in out/shop.yaml: 5 requests in 3 folders\n\nnot exported  Values captured from the response are left out: the format has no place for them.\n              Authentication / Log in\n"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("left out      Accept headers are left out"),
        "{stdout}"
    );
    let written = fs::read_to_string(dir.path().join("out/shop.yaml")).unwrap();
    assert!(written.starts_with("openapi: 3.1.0\n"), "{written}");
    assert!(!written.contains("s3cret-value"));

    // A file that is there is kept unless --force says otherwise.
    let again = butter(
        dir.path(),
        &[
            "export",
            "shop",
            "--to",
            "openapi",
            "--out",
            "out/shop.yaml",
        ],
    );
    assert_eq!(again.status.code(), Some(2));
    assert_eq!(
        text(&again.stderr),
        "error: out/shop.yaml is there already: give --force to replace it\n"
    );
    let forced = butter(
        dir.path(),
        &[
            "export",
            "shop",
            "--to",
            "openapi",
            "--out",
            "out/shop.json",
            "--force",
        ],
    );
    assert_eq!(forced.status.code(), Some(1));
    let json = fs::read_to_string(dir.path().join("out/shop.json")).unwrap();
    assert!(json.starts_with("{\n  \"openapi\": \"3.1.0\""), "{json}");
}

#[test]
fn a_folder_goes_to_a_collection_file_with_environment_files() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let out = butter(
        dir.path(),
        &[
            "export",
            "shop/orders",
            "--to",
            "collection",
            "--out",
            "orders.json",
            "--include-secrets",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["collection"], "Shop API");
    assert_eq!(summary["folder"], "orders");
    assert_eq!(summary["format"], "collection");
    assert_eq!(summary["requests"], 3);
    assert_eq!(summary["secrets_written"], 1);
    assert_eq!(
        summary["environment_files"],
        serde_json::json!([
            "orders.local.environment.json",
            "orders.Staging.environment.json"
        ])
    );
    let staging = fs::read_to_string(dir.path().join("orders.Staging.environment.json")).unwrap();
    assert!(staging.contains("\"value\": \"s3cret-value\""), "{staging}");
    let collection = fs::read_to_string(dir.path().join("orders.json")).unwrap();
    assert!(collection.contains("\"name\": \"Orders\""), "{collection}");

    // It imports back as the same requests.
    let imported = butter(
        dir.path(),
        &["import", "orders.json", "--into", "back", "--dry-run"],
    );
    let listed = text(&imported.stdout);
    assert!(listed.contains("List orders"), "{listed}");
}

#[test]
fn a_workspace_export_goes_to_standard_output() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let out = butter(
        dir.path(),
        &["export", "shop", "--to", "workspace", "--out", "-"],
    );
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("type: collection.") && stdout.contains("/5.0\nname: Shop API\n"),
        "{stdout}"
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr.starts_with(
            "Exported “Shop API” to a workspace export (version 5): 5 requests in 3 folders\n"
        ),
        "{stderr}"
    );
}

#[test]
fn bru_files_go_to_a_new_folder_with_their_secrets() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let out = butter(
        dir.path(),
        &[
            "export",
            "shop",
            "--to",
            "bru",
            "--out",
            "shop-bru",
            "--include-secrets",
        ],
    );
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}{}", text(&out.stderr));
    assert_eq!(
        stdout,
        "Exported “Shop API” to .bru files in shop-bru: 5 requests in 3 folders\n1 secret value copied to the new collection's secret store.\n"
    );
    let root = dir.path().join("shop-bru");
    assert!(root.join("collection.bru").is_file());
    assert_eq!(
        store(dir.path(), &root)
            .get("Staging", "password")
            .unwrap()
            .as_deref(),
        Some("s3cret-value")
    );

    // Not into a folder with files in it, and not to standard output.
    let again = butter(
        dir.path(),
        &["export", "shop", "--to", "bru", "--out", "shop-bru"],
    );
    assert_eq!(again.status.code(), Some(2));
    assert!(root.join("collection.bru").is_file(), "the folder is kept");
    let piped = butter(dir.path(), &["export", "shop", "--to", "bru", "--out", "-"]);
    assert_eq!(
        text(&piped.stderr),
        "error: .bru files are written into a folder: give --out DIR\n"
    );
}

#[test]
fn what_isnt_a_collection_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let out = butter(
        dir.path(),
        &[
            "export",
            "shop/health.butter",
            "--to",
            "openapi",
            "--out",
            "x.yaml",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: can't export shop/health.butter: health.butter is a request: export the folder it is in, or the whole collection\n"
    );
    let out = butter(
        dir.path(),
        &["export", ".", "--to", "openapi", "--out", "x.yaml"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("isn't in a collection"));
    let out = butter(
        dir.path(),
        &["export", "shop", "--to", "yaml", "--out", "x.yaml"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(!dir.path().join("x.yaml").exists());
}

#[test]
fn opencollection_files_go_to_a_new_folder() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let out = butter(
        dir.path(),
        &[
            "export",
            "shop/orders",
            "--to",
            "opencollection",
            "--out",
            "orders",
        ],
    );
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.starts_with(
            "Exported orders/ of “Shop API” to OpenCollection files in orders: 3 requests in 1 folder\n"
        ),
        "{stdout}"
    );
    let root = dir.path().join("orders");
    assert!(root.join("opencollection.yml").is_file());
    let piped = butter(
        dir.path(),
        &["export", "shop", "--to", "opencollection", "--out", "-"],
    );
    assert_eq!(
        text(&piped.stderr),
        "error: OpenCollection files are written into a folder: give --out DIR\n"
    );
}
