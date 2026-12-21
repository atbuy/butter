//! What Git says about a collection, asked of real repositories.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use butter_core::git::{Branch, FileState, Repo};

/// Runs `git` in `dir` the way a person would, with settings of its own so
/// the computer's configuration can't change the outcome.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_output(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.test")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.test")
        .output()
        .unwrap()
}

/// A repository with a collection in `apis/shop`, all committed.
fn repo(dir: &Path) -> (PathBuf, PathBuf) {
    let top = dir.join("repo");
    let root = top.join("apis/shop");
    fs::create_dir_all(root.join("orders")).unwrap();
    git(&top, &["init", "-q", "-b", "main"]);
    fs::write(
        root.join("collection.butter"),
        "format = 1\nname = \"Shop\"\n",
    )
    .unwrap();
    fs::write(
        root.join("orders/list.butter"),
        "name = \"List\"\nmethod = \"GET\"\nurl = \"/orders\"\n",
    )
    .unwrap();
    fs::write(top.join("README.md"), "Other things.\n").unwrap();
    git(&top, &["add", "."]);
    git(&top, &["commit", "-q", "-m", "Add the shop"]);
    (top, root)
}

#[test]
fn nothing_outside_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(Repo::discover(dir.path()), None);
    assert_eq!(Repo::discover(&dir.path().join("missing")), None);
}

#[test]
fn a_collection_inside_a_larger_repository_sees_its_own_files() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    let repo = Repo::discover(&root).unwrap();
    assert_eq!(repo.top, top.canonicalize().unwrap());
    assert_eq!(
        repo.repo_path(Path::new("orders/list.butter")),
        "apis/shop/orders/list.butter"
    );

    let clean = repo.status().unwrap();
    assert_eq!(clean.branch, Branch::Named("main".into()));
    assert!(clean.files.is_empty(), "{:?}", clean.files);
    assert_eq!(clean.upstream, None);

    fs::write(root.join("orders/list.butter"), "name = \"List all\"\n").unwrap();
    fs::write(root.join("orders/new.butter"), "name = \"New\"\n").unwrap();
    fs::write(top.join("README.md"), "Changed outside.\n").unwrap();
    git(
        &top,
        &[
            "mv",
            "apis/shop/collection.butter",
            "apis/shop/settings.butter",
        ],
    );
    let status = repo.status().unwrap();
    let files: Vec<(String, FileState)> = status
        .files
        .iter()
        .map(|(p, s)| (p.to_string_lossy().into_owned(), *s))
        .collect();
    assert_eq!(
        files,
        [
            ("collection.butter".to_owned(), FileState::Deleted),
            ("orders/list.butter".to_owned(), FileState::Modified),
            ("orders/new.butter".to_owned(), FileState::New),
            ("settings.butter".to_owned(), FileState::Renamed),
        ]
    );
    assert_eq!(
        status.state_of(Path::new("orders"), true),
        Some(FileState::Modified)
    );
}

#[test]
fn ahead_and_behind_its_upstream() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    fs::write(root.join("orders/list.butter"), "name = \"Second\"\n").unwrap();
    git(&top, &["commit", "-q", "-am", "Second"]);
    // The upstream is one commit behind: as after pushing, then committing.
    git(
        &top,
        &["remote", "add", "origin", "https://example.test/shop.git"],
    );
    git(&top, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    git(&top, &["config", "branch.main.remote", "origin"]);
    git(&top, &["config", "branch.main.merge", "refs/heads/main"]);
    let status = Repo::discover(&root).unwrap().status().unwrap();
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (1, 0));

    git(&top, &["checkout", "-q", "--detach", "HEAD~1"]);
    let status = Repo::discover(&root).unwrap().status().unwrap();
    assert!(matches!(status.branch, Branch::Detached(ref id) if id.len() == 7));
}

#[test]
fn a_merge_conflict_is_marked() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    git(&top, &["checkout", "-q", "-b", "other"]);
    fs::write(root.join("orders/list.butter"), "name = \"Theirs\"\n").unwrap();
    git(&top, &["commit", "-q", "-am", "Theirs"]);
    git(&top, &["checkout", "-q", "main"]);
    fs::write(root.join("orders/list.butter"), "name = \"Ours\"\n").unwrap();
    git(&top, &["commit", "-q", "-am", "Ours"]);
    let merge = git_output(&top, &["merge", "-q", "other"]);
    assert!(!merge.status.success());
    let status = Repo::discover(&root).unwrap().status().unwrap();
    assert_eq!(
        status.files.get(Path::new("orders/list.butter")),
        Some(&FileState::Conflicted)
    );
}

#[test]
fn a_file_s_history_follows_it_across_moves() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    git(
        &top,
        &[
            "mv",
            "apis/shop/orders/list.butter",
            "apis/shop/orders/all.butter",
        ],
    );
    git(&top, &["commit", "-q", "-m", "Rename the list"]);
    fs::write(
        root.join("orders/all.butter"),
        "name = \"All\"\nmethod = \"GET\"\nurl = \"/orders\"\n",
    )
    .unwrap();
    git(&top, &["commit", "-q", "-am", "Call it All"]);

    let repo = Repo::discover(&root).unwrap();
    let history = repo.history(Path::new("orders/all.butter")).unwrap();
    let subjects: Vec<&str> = history.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["Call it All", "Rename the list", "Add the shop"]);
    assert_eq!(history[0].path, "apis/shop/orders/all.butter");
    assert_eq!(history[2].path, "apis/shop/orders/list.butter");
    assert_eq!(history[0].author, "Ada");
    assert_eq!(history[0].short_id.len(), 7);
    assert!(history[0].time > 1_700_000_000);

    let first = repo.file_at(&history[2].id, &history[2].path).unwrap();
    assert!(first.starts_with("name = \"List\""), "{first}");
    assert!(
        repo.file_at(&history[2].id, "apis/shop/nothing.butter")
            .is_err()
    );

    // A file never committed has no history.
    fs::write(root.join("fresh.butter"), "name = \"Fresh\"\n").unwrap();
    assert_eq!(repo.history(Path::new("fresh.butter")).unwrap(), []);
}
