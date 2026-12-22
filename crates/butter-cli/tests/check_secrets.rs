//! `butter check-secrets`, end to end.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use butter_core::local::LocalSettings;
use butter_core::secret_check;
use butter_core::secrets::{FileStore, SecretStore};

/// Runs `butter` in `dir`. Secrets never reach this computer's keyring:
/// with no session bus to find one, they are in the collection's encrypted
/// file, with a key kept in the test's folder. Git reads no settings of the
/// computer's.
fn butter(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(args)
        .args(["--color", "never"])
        .current_dir(dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", data(dir))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

/// Where the secrets key goes: in the test's folder, which Git is told
/// to leave out.
fn data(dir: &Path) -> PathBuf {
    dir.join(".test-data")
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.test")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.test")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A repository with a collection in `apis/shop` whose Staging environment
/// keeps a secret password, all committed.
fn repo(dir: &Path) -> PathBuf {
    let root = dir.join("apis/shop");
    fs::create_dir_all(root.join("environments")).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join(".git/info/exclude"), ".test-data/\n").unwrap();
    fs::write(
        root.join("collection.butter"),
        "format = 1\nname = \"Shop\"\n",
    )
    .unwrap();
    fs::write(
        root.join("environments/Staging.butter"),
        "vars = []\n\nsecrets = [\"password\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("list.butter"),
        "name = \"List\"\nurl = \"/orders\"\n",
    )
    .unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "Add the shop"]);
    FileStore::with_key_file(&root, &data(dir).join("butter/secrets.key"))
        .set("Staging", "password", "s3cret-value")
        .unwrap();
    root
}

#[test]
fn staged_secrets_are_listed_from_the_top_of_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo(dir.path());
    fs::write(
        root.join("list.butter"),
        "name = \"List\"\nurl = \"/orders\"\nbody = \"password=s3cret-value\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("deploy.sh"), "KEY=AKIAIOSFODNN7EXAMPLE\n").unwrap();
    git(dir.path(), &["add", "."]);

    // As a pre-commit hook runs it: at the top, no folder given.
    let out = butter(dir.path(), &["check-secrets", "--staged"]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}{}", text(&out.stderr));
    assert_eq!(
        stdout,
        "apis/shop/list.butter:3:18  the value of password, secret in Staging  ••••••••\n\
         deploy.sh:1:5               an AWS access key  AKIA••••••••\n\
         \n\
         Found 2 possible secrets in 2 files.\n"
    );
    assert!(!stdout.contains("s3cret-value"));

    let out = butter(dir.path(), &["check-secrets", "--staged", "-o", "json"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["found"], 2);
    assert_eq!(json["findings"][0]["kind"], "secret-variable");
    assert_eq!(json["findings"][0]["variable"]["environment"], "Staging");
    assert_eq!(json["findings"][1]["kind"], "aws-key");
    assert_eq!(json["findings"][1]["line"], 1);

    // Passed over once ignored in the app, and nothing left to find.
    let key = secret_check::check_line("x", 1, "AKIAIOSFODNN7EXAMPLE", &[])[0].key();
    let mut local = LocalSettings::load(&root).unwrap();
    local.ignore_secret(&key);
    local.save(&root).unwrap();
    git(dir.path(), &["reset", "-q", "--", "apis"]);
    let out = butter(dir.path(), &["check-secrets", "--staged"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stdout));
    assert_eq!(
        text(&out.stdout),
        "No secrets found in the staged changes.\n"
    );
}

#[test]
fn a_collection_s_files_are_checked_whole() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo(dir.path());
    fs::write(
        root.join("login.butter"),
        "name = \"Log in\"\nurl = \"https://ada:hunter22@shop.test/login\"\n",
    )
    .unwrap();
    // Ignored by Git: not something a commit could take.
    fs::write(dir.path().join(".gitignore"), "scratch/\n").unwrap();
    fs::create_dir_all(root.join("scratch")).unwrap();
    fs::write(root.join("scratch/k"), "AKIAIOSFODNN7EXAMPLE\n").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(["check-secrets", "--color", "never"])
        .current_dir(&root)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/butter-test-bus",
        )
        .env("XDG_DATA_HOME", data(dir.path()))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stdout),
        "login.butter:2:20  a password in a URL  ••••••••\n\nFound 1 possible secret in 1 file.\n"
    );
}

#[test]
fn staged_needs_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let out = butter(dir.path(), &["check-secrets", "--staged"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: . isn't in a Git repository: --staged needs one\n"
    );
    // Without --staged, a folder outside Git is read whole.
    fs::write(dir.path().join("a.txt"), "nothing here\n").unwrap();
    let out = butter(dir.path(), &["check-secrets"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(text(&out.stdout), "No secrets found in the files.\n");
}
