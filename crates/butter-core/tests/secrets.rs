//! Secret stores.

use std::fs;

use butter_core::model::{Environment, Variable};
use butter_core::secrets::{self, FileStore, KeyringStore, MemoryStore, SecretStore};

fn exercise(store: &dyn SecretStore) {
    assert_eq!(store.get("staging", "password").unwrap(), None);
    store.set("staging", "password", "one").unwrap();
    store.set("staging", "apiKey", "two").unwrap();
    store.set("production", "password", "three").unwrap();
    assert_eq!(
        store.get("staging", "password").unwrap().as_deref(),
        Some("one")
    );
    assert_eq!(
        store.get("production", "password").unwrap().as_deref(),
        Some("three")
    );
    store.set("staging", "password", "changed").unwrap();
    assert_eq!(
        store.get("staging", "password").unwrap().as_deref(),
        Some("changed")
    );
    store.delete("staging", "password").unwrap();
    store.delete("staging", "password").unwrap();
    assert_eq!(store.get("staging", "password").unwrap(), None);
    assert_eq!(
        store.get("staging", "apiKey").unwrap().as_deref(),
        Some("two")
    );
    store.delete("staging", "apiKey").unwrap();
    store.delete("production", "password").unwrap();
}

#[test]
fn memory_store_works() {
    exercise(&MemoryStore::new());
}

/// A store with its key in its own temporary folder, never the user's real key.
fn file_store(dir: &tempfile::TempDir) -> FileStore {
    FileStore::with_key_file(dir.path(), &dir.path().join("keys/secrets.key"))
}

fn secrets_text(dir: &tempfile::TempDir) -> String {
    fs::read_to_string(dir.path().join(".butter/secrets.json")).unwrap()
}

#[test]
fn file_store_works_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    exercise(&file_store(&dir));

    file_store(&dir).set("staging", "token", "kept").unwrap();
    assert_eq!(
        file_store(&dir).get("staging", "token").unwrap().as_deref(),
        Some("kept")
    );
}

#[test]
fn file_store_never_writes_values_in_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    store.set("staging", "password", "hunter2-plain").unwrap();
    store.set("staging", "user-name", "ada").unwrap();

    let text = secrets_text(&dir);
    for plain in ["hunter2-plain", "password", "user-name", "staging", "ada"] {
        assert!(!text.contains(plain), "`{plain}` is visible in:\n{text}");
    }
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["format"], "butter-secrets");
    assert_eq!(json["version"], 1);
    assert_eq!(json["cipher"], "xchacha20-poly1305");

    // Each write uses a fresh nonce, so the same values never look the same.
    store.set("staging", "user-name", "ada").unwrap();
    assert_ne!(secrets_text(&dir), text);
}

#[test]
fn file_store_and_key_are_private_and_ignored_by_git() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    store.set("staging", "token", "x").unwrap();

    let gitignore = fs::read_to_string(dir.path().join(".butter/.gitignore")).unwrap();
    assert!(gitignore.lines().any(|l| l == "*"), "{gitignore}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(store.path()), 0o600);
        assert_eq!(mode(store.key_path().unwrap()), 0o600);
        assert_eq!(mode(&dir.path().join("keys")), 0o700);
    }

    let leftovers: Vec<_> = fs::read_dir(dir.path().join(".butter"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn file_store_removes_the_file_when_the_last_secret_goes() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    store.set("staging", "token", "x").unwrap();
    assert!(store.path().exists());
    store.delete("staging", "token").unwrap();
    assert!(!store.path().exists());
}

#[test]
fn file_store_rejects_another_key() {
    let dir = tempfile::tempdir().unwrap();
    file_store(&dir).set("staging", "token", "x").unwrap();

    // Another user's store, with its own key, given a copy of the file.
    let other_dir = tempfile::tempdir().unwrap();
    let other = file_store(&other_dir);
    other.set("unrelated", "a", "b").unwrap();
    fs::copy(dir.path().join(".butter/secrets.json"), other.path()).unwrap();

    let err = other.get("staging", "token").unwrap_err().to_string();
    assert!(err.ends_with("encrypted with another key"), "{err}");
}

#[test]
fn file_store_detects_a_changed_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    store.set("staging", "token", "x").unwrap();

    let mut json: serde_json::Value = serde_json::from_str(&secrets_text(&dir)).unwrap();
    let data = json["data"].as_str().unwrap();
    let flipped = if data.starts_with('A') { "B" } else { "A" };
    json["data"] = format!("{flipped}{}", &data[1..]).into();
    fs::write(store.path(), json.to_string()).unwrap();

    let err = store.get("staging", "token").unwrap_err();
    assert!(err.to_string().contains("was changed"), "{err}");
}

#[test]
fn file_store_explains_a_missing_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    store.set("staging", "token", "x").unwrap();
    fs::remove_file(store.key_path().unwrap()).unwrap();

    let err = store.get("staging", "token").unwrap_err().to_string();
    assert!(err.contains("it is missing"), "{err}");
    assert!(err.contains("delete that file"), "{err}");
    // Writing must not create a new key that would orphan the existing values.
    store.set("staging", "other", "y").unwrap_err();
    assert!(!store.key_path().unwrap().exists());
}

#[cfg(unix)]
#[test]
fn file_store_refuses_a_key_others_can_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    store.set("staging", "token", "x").unwrap();
    let key = store.key_path().unwrap();
    fs::set_permissions(key, fs::Permissions::from_mode(0o644)).unwrap();

    let err = store.get("staging", "token").unwrap_err().to_string();
    assert!(err.contains("other users can read it"), "{err}");
    assert!(err.contains("chmod 600"), "{err}");
}

#[test]
fn file_store_reports_a_damaged_or_newer_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_store(&dir);
    fs::create_dir(dir.path().join(".butter")).unwrap();

    fs::write(store.path(), "{ nope").unwrap();
    let err = store.get("a", "b").unwrap_err();
    assert!(
        err.to_string().contains("secrets.json is not valid"),
        "{err}"
    );

    fs::write(
        store.path(),
        r#"{"format":"butter-secrets","version":2,"cipher":"x","nonce":"","data":""}"#,
    )
    .unwrap();
    let err = store.get("a", "b").unwrap_err();
    assert!(err.to_string().contains("newer version of Butter"), "{err}");
}

/// Uses the real OS keyring, so it only runs when asked:
/// `cargo test -- --ignored keyring`.
#[test]
#[ignore = "needs a running OS keyring"]
fn keyring_store_works() {
    let dir = tempfile::tempdir().unwrap();
    let store = KeyringStore::new(dir.path());
    assert!(store.is_available(), "no keyring is running");
    exercise(&store);
}

fn env(name: &str, vars: &[(&str, &str, bool)]) -> Environment {
    Environment {
        name: name.to_owned(),
        color: None,
        variables: vars
            .iter()
            .map(|&(n, v, secret)| Variable {
                name: n.to_owned(),
                value: v.to_owned(),
                enabled: true,
                secret,
            })
            .collect(),
    }
}

#[test]
fn editing_an_environment_stores_only_what_changed() {
    let store = MemoryStore::new();
    store.set("Staging", "password", "old").unwrap();
    store.set("Staging", "token", "t").unwrap();
    let file = env(
        "Staging",
        &[
            ("host", "a", false),
            ("password", "", true),
            ("token", "", true),
            ("pin", "1234", true),
        ],
    );
    // Values come from the store; one written in the file is kept when the
    // store has none.
    let (before, unreadable) = secrets::with_values(&file, &store);
    assert!(unreadable.is_empty());
    let values: Vec<&str> = before.variables.iter().map(|v| v.value.as_str()).collect();
    assert_eq!(values, ["a", "old", "t", "1234"]);

    // Change one, make one plain, empty one, keep the file's one.
    let after = env(
        "Staging",
        &[
            ("host", "a", false),
            ("password", "new", true),
            ("token", "t", false),
            ("pin", "1234", true),
        ],
    );
    secrets::save_values(&store, &before, &after).unwrap();
    assert_eq!(
        store.get("Staging", "password").unwrap().as_deref(),
        Some("new")
    );
    assert_eq!(store.get("Staging", "token").unwrap(), None);
    // The value that was only in the file now lives in the store.
    assert_eq!(
        store.get("Staging", "pin").unwrap().as_deref(),
        Some("1234")
    );

    let emptied = env("Staging", &[("password", "", true), ("pin", "1234", true)]);
    secrets::save_values(&store, &after, &emptied).unwrap();
    assert_eq!(store.get("Staging", "password").unwrap(), None);
}

#[test]
fn environments_take_their_secrets_along() {
    let store = MemoryStore::new();
    store.set("Staging", "password", "pw").unwrap();
    store.set("Staging", "token", "tk").unwrap();
    let names = ["password", "token", "missing"];
    secrets::copy_environment(&store, "Staging", "Staging copy", names).unwrap();
    assert_eq!(
        store.get("Staging copy", "token").unwrap().as_deref(),
        Some("tk")
    );
    assert_eq!(
        store.get("Staging", "token").unwrap().as_deref(),
        Some("tk")
    );
    assert_eq!(store.get("Staging copy", "missing").unwrap(), None);

    secrets::move_environment(&store, "Staging copy", "QA", names).unwrap();
    assert_eq!(store.get("QA", "password").unwrap().as_deref(), Some("pw"));
    assert_eq!(store.get("Staging copy", "password").unwrap(), None);

    secrets::delete_environment(&store, "QA", names).unwrap();
    assert_eq!(store.get("QA", "password").unwrap(), None);
    assert_eq!(
        store.get("Staging", "password").unwrap().as_deref(),
        Some("pw")
    );
}
