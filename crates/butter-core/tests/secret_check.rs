//! The secret check before commits, on real repositories.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use butter_core::collection::Collection;
use butter_core::git::Repo;
use butter_core::local::LocalSettings;
use butter_core::secret_check::{self, Finding, Kind, Shape};
use butter_core::secrets::{MemoryStore, SecretStore};

/// Runs `git` in `dir`, with settings of its own so the computer's
/// configuration can't change the outcome.
fn git(dir: &Path, args: &[&str]) -> String {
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
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const LIST: &str = "name = \"List\"\nmethod = \"GET\"\nurl = \"{{baseUrl}}/orders\"\n";
const STAGING: &str = "vars = [\n  { name = \"baseUrl\", value = \"https://staging.test\" },\n]\n\nsecrets = [\"password\"]\n";

/// A repository with a collection in `apis/shop`, all committed, and a
/// store holding Staging's password.
fn repo(dir: &Path) -> (PathBuf, PathBuf, MemoryStore) {
    let top = dir.join("repo");
    let root = top.join("apis/shop");
    fs::create_dir_all(root.join("orders")).unwrap();
    fs::create_dir_all(root.join("environments")).unwrap();
    git(&top, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Ada"),
        ("user.email", "ada@example.test"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&top, &["config", key, value]);
    }
    fs::write(
        root.join("collection.butter"),
        "format = 1\nname = \"Shop\"\n",
    )
    .unwrap();
    fs::write(root.join("orders/list.butter"), LIST).unwrap();
    fs::write(root.join("environments/Staging.butter"), STAGING).unwrap();
    git(&top, &["add", "."]);
    git(&top, &["commit", "-q", "-m", "Add the shop"]);
    let store = MemoryStore::new();
    store.set("Staging", "password", "s3cret-value").unwrap();
    (top, root, store)
}

fn known(root: &Path, store: &MemoryStore) -> Vec<secret_check::Known> {
    let collection = Collection::open(root).unwrap();
    secret_check::known_secrets(&collection.environments, store).0
}

fn places(findings: &[Finding]) -> Vec<(String, &str)> {
    findings.iter().map(|f| (f.place(), f.kind.id())).collect()
}

#[test]
fn only_what_a_commit_would_add_is_checked() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root, store) = repo(dir.path());
    let repo = Repo::discover(&root).unwrap();
    let known = known(&root, &store);

    // A secret value and a token, staged in a request; an AWS key staged
    // outside the collection, which a commit takes along too.
    fs::write(
        root.join("orders/list.butter"),
        format!("{LIST}headers = [\n  {{ name = \"X-Pass\", value = \"s3cret-value\" }},\n  {{ name = \"X-Token\", value = \"ghp_{}\" }},\n]\n", "x9".repeat(18)),
    )
    .unwrap();
    fs::write(top.join("deploy.sh"), "export KEY=AKIAIOSFODNN7EXAMPLE\n").unwrap();
    git(&top, &["add", "."]);
    // Changed again but not staged: not checked.
    fs::write(top.join("notes.txt"), "Bearer 0123456789abcdef0123\n").unwrap();

    let found = secret_check::check_staged(&repo, &known).unwrap();
    assert_eq!(
        places(&found),
        [
            (
                "apis/shop/orders/list.butter:5:31".to_owned(),
                "secret-variable"
            ),
            (
                "apis/shop/orders/list.butter:6:32".to_owned(),
                "github-token"
            ),
            ("deploy.sh:1:12".to_owned(), "aws-key"),
        ]
    );
    assert_eq!(
        found[0].kind,
        Kind::Variable {
            environment: "Staging".to_owned(),
            name: "password".to_owned()
        }
    );

    // Butter's per-machine files, forced in, are findings whole.
    fs::create_dir_all(root.join(".butter")).unwrap();
    fs::write(root.join(".butter/local.json"), "{}\n").unwrap();
    git(&top, &["add", "-f", "apis/shop/.butter/local.json"]);
    let found = secret_check::check_staged(&repo, &known).unwrap();
    assert!(found.iter().any(|f| f.kind == Kind::LocalFile
        && f.path == "apis/shop/.butter/local.json"
        && f.line == 0));

    // Committed lines aren't checked again: only additions are.
    git(&top, &["commit", "-q", "-m", "Leak"]);
    fs::write(
        top.join("deploy.sh"),
        "export KEY=AKIAIOSFODNN7EXAMPLE\nexport REGION=eu\n",
    )
    .unwrap();
    git(&top, &["add", "deploy.sh"]);
    assert_eq!(secret_check::check_staged(&repo, &known).unwrap(), []);

    // Whole files: what the collection holds, ignored files left out.
    let found = secret_check::check_files(&repo, &known).unwrap();
    let paths: Vec<_> = found.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "apis/shop/.butter/local.json",
            "apis/shop/orders/list.butter",
            "apis/shop/orders/list.butter"
        ]
    );
}

#[test]
fn ignored_findings_are_remembered_by_value() {
    let dir = tempfile::tempdir().unwrap();
    let (_top, root, _store) = repo(dir.path());
    let finding = &secret_check::check_line("a", 1, "AKIAIOSFODNN7EXAMPLE", &[])[0];
    let mut local = LocalSettings::load(&root).unwrap();
    assert!(!local.ignores_secret(&finding.key()));
    local.ignore_secret(&finding.key());
    local.save(&root).unwrap();

    let local = LocalSettings::load(&root).unwrap();
    assert!(local.ignores_secret(&finding.key()));
    // The same value anywhere else is passed over too; another isn't.
    let elsewhere = &secret_check::check_line("b", 9, "x AKIAIOSFODNN7EXAMPLE", &[])[0];
    assert!(local.ignores_secret(&elsewhere.key()));
    let other = &secret_check::check_line("a", 1, "AKIAI0SFODNN7EXAMPL2", &[])[0];
    assert!(!local.ignores_secret(&other.key()));
    // The value itself isn't written down.
    let text = fs::read_to_string(root.join(".butter/local.json")).unwrap();
    assert!(!text.contains("AKIA"), "{text}");
}

#[test]
fn a_secret_value_is_replaced_by_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root, store) = repo(dir.path());
    let repo = Repo::discover(&root).unwrap();
    let leaky = format!("{LIST}body = \"pass=s3cret-value\"\n");
    fs::write(root.join("orders/list.butter"), &leaky).unwrap();
    git(&top, &["add", "."]);
    // A later edit, not staged, stays as it is apart from the value.
    fs::write(root.join("orders/list.butter"), format!("{leaky}# later\n")).unwrap();

    let found = secret_check::check_staged(&repo, &known(&root, &store)).unwrap();
    secret_check::use_variable(&repo, &found[0], "password").unwrap();

    let staged = git(&top, &["show", ":apis/shop/orders/list.butter"]);
    assert_eq!(staged, format!("{LIST}body = \"pass={{{{password}}}}\"\n"));
    let working = fs::read_to_string(root.join("orders/list.butter")).unwrap();
    assert_eq!(
        working,
        format!("{LIST}body = \"pass={{{{password}}}}\"\n# later\n")
    );
    assert_eq!(
        secret_check::check_staged(&repo, &known(&root, &store)).unwrap(),
        []
    );
}

#[test]
fn a_token_moves_to_a_new_secret_variable() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root, store) = repo(dir.path());
    let repo = Repo::discover(&root).unwrap();
    let token = format!("glpat-{}", "Ab3".repeat(8));
    fs::write(
        root.join("orders/list.butter"),
        format!("{LIST}auth = {{ type = \"bearer\", token = \"{token}\" }}\n"),
    )
    .unwrap();
    git(&top, &["add", "."]);

    let found = secret_check::check_staged(&repo, &[]).unwrap();
    assert_eq!(found[0].kind, Kind::Credential(Shape::GitLabToken));
    let collection = Collection::open(&root).unwrap();
    // A name the environment has already is refused, with nothing changed.
    let refused =
        secret_check::move_to_secret(&repo, &collection, &found[0], "Staging", "baseUrl", &store);
    assert!(refused.unwrap_err().to_string().contains("already"));
    assert_eq!(store.get("Staging", "baseUrl").unwrap(), None);

    secret_check::move_to_secret(
        &repo,
        &collection,
        &found[0],
        "Staging",
        "gitlabToken",
        &store,
    )
    .unwrap();
    assert_eq!(
        store.get("Staging", "gitlabToken").unwrap(),
        Some(token.clone())
    );
    let staged = git(&top, &["show", ":apis/shop/orders/list.butter"]);
    assert!(staged.contains("token = \"{{gitlabToken}}\""), "{staged}");
    assert!(!staged.contains(&token));
    // The environment had no other changes, so it is staged along.
    let env = git(&top, &["show", ":apis/shop/environments/Staging.butter"]);
    assert_eq!(
        env,
        fs::read_to_string(root.join("environments/Staging.butter")).unwrap()
    );
    assert!(env.contains("\"gitlabToken\""), "{env}");
    let collection = Collection::open(&root).unwrap();
    let staging = &collection.environments[0];
    assert!(
        staging
            .variables
            .iter()
            .any(|v| v.name == "gitlabToken" && v.secret)
    );
}

#[test]
fn a_token_in_an_environment_makes_its_variable_secret() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root, store) = repo(dir.path());
    let repo = Repo::discover(&root).unwrap();
    let key = format!("sk_live_{}", "a1B2".repeat(6));
    fs::write(
        root.join("environments/Staging.butter"),
        STAGING.replace(
            "]\n\nsecrets",
            &format!("  {{ name = \"stripeKey\", value = \"{key}\" }},\n]\n\nsecrets"),
        ),
    )
    .unwrap();
    git(&top, &["add", "."]);

    let found = secret_check::check_staged(&repo, &[]).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let collection = Collection::open(&root).unwrap();
    secret_check::move_to_secret(&repo, &collection, &found[0], "", "", &store).unwrap();

    assert_eq!(
        store.get("Staging", "stripeKey").unwrap().as_deref(),
        Some(key.as_str())
    );
    let staged = git(&top, &["show", ":apis/shop/environments/Staging.butter"]);
    assert!(!staged.contains(&key), "{staged}");
    assert!(staged.contains("\"stripeKey\""), "{staged}");
    let working = fs::read_to_string(root.join("environments/Staging.butter")).unwrap();
    assert_eq!(working, staged);
}

#[test]
fn a_folder_outside_git_is_read_whole() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("a/.butter")).unwrap();
    fs::create_dir_all(dir.path().join("node_modules/x")).unwrap();
    fs::write(
        dir.path().join("a/r.butter"),
        "url = \"https://u:pw12345@h.test\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("a/.butter/local.json"),
        "AKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("node_modules/x/k"),
        "AKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    fs::write(dir.path().join("bin"), b"AKIAIOSFODNN7EXAMPLE\0").unwrap();
    let found = secret_check::check_folder(dir.path(), &[]).unwrap();
    assert_eq!(
        places(&found),
        [("a/r.butter:1:18".to_owned(), "url-password")]
    );
}
