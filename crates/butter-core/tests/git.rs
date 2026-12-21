//! What Git says about a collection, asked of real repositories.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use butter_core::collection::read_request;
use butter_core::git::merge::{self, Field};
use butter_core::git::{
    Branch, ChangeKind, Conflict, FileState, GitError, Operation, Remote, Repo, Side,
};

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
    // Butter's own commands read the computer's settings: these keep them
    // from changing the outcome.
    for (key, value) in [
        ("user.name", "Ada"),
        ("user.email", "ada@example.test"),
        ("commit.gpgsign", "false"),
        ("pull.rebase", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(&top, &["config", key, value]);
    }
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

/// Twenty numbered lines, for changes far enough apart to be two hunks.
fn numbered() -> String {
    use std::fmt::Write as _;
    (1..=20).fold(String::new(), |mut text, i| {
        let _ = writeln!(text, "line{i} = {i}");
        text
    })
}

fn change<'a>(status: &'a butter_core::git::Status, path: &str) -> &'a butter_core::git::Change {
    status
        .changes
        .iter()
        .find(|c| c.path == Path::new(path))
        .unwrap_or_else(|| panic!("{path} not in {:?}", status.changes))
}

#[test]
fn hunks_are_staged_unstaged_and_discarded_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    fs::write(root.join("orders/long.butter"), numbered()).unwrap();
    git(&top, &["add", "."]);
    git(&top, &["commit", "-q", "-m", "Long"]);
    let edited = numbered()
        .replace("line2 = 2", "line2 = two")
        .replace("line18 = 18", "line18 = eighteen");
    fs::write(root.join("orders/long.butter"), &edited).unwrap();

    let repo = Repo::discover(&root).unwrap();
    let status = repo.status().unwrap();
    let long = change(&status, "orders/long.butter");
    assert_eq!(
        (long.staged, long.unstaged),
        (None, Some(ChangeKind::Modified))
    );
    let diff = repo.diff(long, false).unwrap();
    assert_eq!(diff.hunks.len(), 2);

    // Stage the first hunk only.
    repo.apply(&diff.patch(0).unwrap(), true, false).unwrap();
    let status = repo.status().unwrap();
    let long = change(&status, "orders/long.butter");
    assert_eq!(
        (long.staged, long.unstaged),
        (Some(ChangeKind::Modified), Some(ChangeKind::Modified))
    );
    let staged = repo.diff(long, true).unwrap();
    assert_eq!(staged.hunks.len(), 1);
    assert!(
        staged.hunks[0]
            .lines
            .iter()
            .any(|l| l.text == "line2 = two")
    );

    // And take it back out.
    repo.apply(&staged.patch(0).unwrap(), true, true).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(change(&status, "orders/long.butter").staged, None);

    // Throw the second change away; the first stays.
    let diff = repo
        .diff(change(&status, "orders/long.butter"), false)
        .unwrap();
    repo.apply(&diff.patch(1).unwrap(), false, true).unwrap();
    let text = fs::read_to_string(root.join("orders/long.butter")).unwrap();
    assert!(
        text.contains("line2 = two") && text.contains("line18 = 18"),
        "{text}"
    );
}

#[test]
fn files_are_staged_committed_and_amended() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    let repo = Repo::discover(&root).unwrap();
    fs::write(
        root.join("orders/new.butter"),
        "name = \"New\"\nurl = \"/new\"\n",
    )
    .unwrap();
    fs::write(root.join("orders/list.butter"), "name = \"List all\"\n").unwrap();

    let status = repo.status().unwrap();
    let new = change(&status, "orders/new.butter");
    assert_eq!(new.unstaged, Some(ChangeKind::Untracked));
    let diff = repo.diff(new, false).unwrap();
    let added: Vec<&str> = diff.hunks[0]
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(added, ["name = \"New\"", "url = \"/new\""]);

    repo.stage(&[Path::new("orders/new.butter")]).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(
        change(&status, "orders/new.butter").staged,
        Some(ChangeKind::Added)
    );
    repo.unstage(&[Path::new("orders/new.butter")]).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(
        change(&status, "orders/new.butter").unstaged,
        Some(ChangeKind::Untracked)
    );
    repo.discard(change(&status, "orders/new.butter")).unwrap();
    assert!(!root.join("orders/new.butter").exists());

    // Nothing staged: nothing to commit.
    assert!(matches!(
        repo.commit("Empty", false),
        Err(GitError::Failed(_))
    ));

    // A file outside the collection goes along with a commit, so it's counted.
    fs::write(top.join("README.md"), "Changed outside.\n").unwrap();
    git(&top, &["add", "README.md"]);
    assert_eq!(repo.status().unwrap().staged_elsewhere, 1);
    git(&top, &["reset", "-q", "README.md"]);

    repo.stage_all().unwrap();
    let said = repo
        .commit("List them all\n\n# not part of it", false)
        .unwrap();
    assert!(said.contains("List them all"), "{said}");
    let status = repo.status().unwrap();
    assert!(status.changes.is_empty(), "{:?}", status.changes);
    assert_eq!(repo.last_message().unwrap(), "List them all");

    repo.commit("List every order", true).unwrap();
    let history = repo.history(Path::new("orders/list.butter")).unwrap();
    let subjects: Vec<&str> = history.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["List every order", "Add the shop"]);

    // Every command was kept, as it was run.
    let log = repo.log().entries();
    assert!(
        log.iter()
            .any(|e| e.command == "git commit --cleanup=strip -F - --amend"),
        "{log:#?}"
    );
    assert!(log.iter().any(|e| e.command.starts_with("git status")));
}

/// A merge where both sides changed `orders/list.butter`: ours the method,
/// theirs the URL on the line next to it.
fn conflicted(dir: &Path) -> (PathBuf, PathBuf) {
    let (top, root) = repo(dir);
    let list = root.join("orders/list.butter");
    git(&top, &["checkout", "-q", "-b", "other"]);
    fs::write(
        &list,
        "name = \"List\"\nmethod = \"GET\"\nurl = \"/orders?all=1\"\n",
    )
    .unwrap();
    git(&top, &["commit", "-q", "-am", "All orders"]);
    git(&top, &["checkout", "-q", "main"]);
    fs::write(
        &list,
        "name = \"List\"\nmethod = \"POST\"\nurl = \"/orders\"\n",
    )
    .unwrap();
    git(&top, &["commit", "-q", "-am", "Post"]);
    assert!(!git_output(&top, &["merge", "-q", "other"]).status.success());
    (top, root)
}

#[test]
fn a_conflicted_request_is_merged_field_by_field() {
    let dir = tempfile::tempdir().unwrap();
    let (_, root) = conflicted(dir.path());
    let repo = Repo::discover(&root).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(status.operation, Some(Operation::Merge));
    let path = Path::new("orders/list.butter");
    assert_eq!(
        change(&status, "orders/list.butter").conflict,
        Some(Conflict::BothModified)
    );

    let side = |side| {
        let text = repo.conflict_side(path, side).unwrap();
        (read_request(path, &text).unwrap(), text)
    };
    let (ours, ours_text) = side(Some(Side::Ours));
    let (theirs, _) = side(Some(Side::Theirs));
    let (base, _) = side(None);
    let found = merge::disagreements(&ours, &theirs, Some(&base));
    let fields: Vec<_> = found.iter().map(|d| (d.field, d.changed_by)).collect();
    assert_eq!(
        fields,
        [
            (Field::Method, Some(Side::Ours)),
            (Field::Url, Some(Side::Theirs))
        ]
    );

    let request = merge::merged(&ours, &theirs, &[Field::Url]);
    let text = merge::merged_text(path, &ours_text, &request).unwrap();
    fs::write(root.join(path), &text).unwrap();
    repo.resolve(path).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(change(&status, "orders/list.butter").conflict, None);
    let message = repo.merge_message().unwrap();
    assert!(message.starts_with("Merge branch 'other'"), "{message}");
    repo.commit(&message, false).unwrap();
    assert_eq!(repo.status().unwrap().operation, None);
    let merged = fs::read_to_string(root.join(path)).unwrap();
    assert!(
        merged.contains("POST") && merged.contains("all=1"),
        "{merged}"
    );
}

#[test]
fn a_conflict_takes_one_side_or_the_merge_is_given_up() {
    let dir = tempfile::tempdir().unwrap();
    let (_, root) = conflicted(dir.path());
    let repo = Repo::discover(&root).unwrap();
    let path = Path::new("orders/list.butter");
    repo.take(path, Side::Theirs).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(change(&status, "orders/list.butter").conflict, None);
    assert!(fs::read_to_string(root.join(path)).unwrap().contains("GET"));

    repo.abort(Operation::Merge).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(status.operation, None);
    assert_eq!(status.changes, [] as [butter_core::git::Change; 0]);
    assert!(
        fs::read_to_string(root.join(path))
            .unwrap()
            .contains("POST")
    );
}

#[test]
fn pushing_fetching_and_pulling() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    let remote = dir.path().join("remote.git");
    git(
        dir.path(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    let repo = Repo::discover(&root).unwrap();
    let stop = AtomicBool::new(false);
    let quiet = |_: &str| {};

    let err = repo.remote(Remote::Push, &[], &stop, &quiet).unwrap_err();
    assert!(err.to_string().contains("no remote"), "{err}");

    git(&top, &["remote", "add", "origin", remote.to_str().unwrap()]);
    repo.remote(Remote::Push, &[], &stop, &quiet).unwrap();
    let status = repo.status().unwrap();
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (0, 0));

    // Someone else pushes a change.
    let other = dir.path().join("other");
    git(
        dir.path(),
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    fs::write(
        other.join("apis/shop/orders/list.butter"),
        "name = \"Theirs\"\n",
    )
    .unwrap();
    git(&other, &["commit", "-q", "-am", "Theirs"]);
    git(&other, &["push", "-q"]);

    repo.remote(Remote::Fetch, &[], &stop, &quiet).unwrap();
    assert_eq!(repo.status().unwrap().behind, 1);
    let lines = std::sync::Mutex::new(Vec::new());
    let collect = |line: &str| lines.lock().unwrap().push(line.to_owned());
    repo.remote(Remote::Pull, &[], &stop, &collect).unwrap();
    assert_eq!(repo.status().unwrap().behind, 0);
    assert!(
        fs::read_to_string(root.join("orders/list.butter"))
            .unwrap()
            .contains("Theirs")
    );
}

#[test]
fn a_slow_remote_can_be_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (top, root) = repo(dir.path());
    git(
        &top,
        &["remote", "add", "origin", "ssh://example.test/shop.git"],
    );
    let repo = Repo::discover(&root).unwrap();
    let stop = AtomicBool::new(false);
    // A remote that never answers.
    let env = [("GIT_SSH_COMMAND".into(), "sleep 30 #".into())];
    let started = Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        repo.remote(Remote::Fetch, &env, &stop, &|_| {})
    });
    assert_eq!(result, Err(GitError::Stopped));
    assert!(started.elapsed() < Duration::from_secs(10));
    let log = repo.log().entries();
    assert_eq!(
        log.last().unwrap().outcome,
        butter_core::git::log::Outcome::Stopped
    );
}
