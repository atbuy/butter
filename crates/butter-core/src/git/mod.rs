//! A collection's repository, through the system `git` command, so its
//! configuration, credentials and hooks work as in the terminal.
//!
//! The collection can be a whole repository or a folder inside a larger
//! one: [`Repo::discover`] finds the repository, and every question asks
//! about the collection's files only. Without `git`, or outside a
//! repository, there is simply no [`Repo`].
//!
//! Questions are asked with optional locks off, so asking never gets in
//! the way of a `git` command run at the same time. Every command run is
//! kept in the repository's [`CommandLog`].

pub mod askpass;
pub mod diff;
pub mod log;
pub mod merge;
mod remote;

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

pub use diff::FileDiff;
pub use log::CommandLog;
pub use remote::Remote;

use log::{Logged, Outcome};

/// A repository holding a collection.
#[derive(Debug, Clone)]
pub struct Repo {
    /// The repository's top folder.
    pub top: PathBuf,
    /// Where this working tree's Git files are: `.git`, or a worktree's
    /// own folder.
    pub git_dir: PathBuf,
    /// Where the files shared by all worktrees are, such as `refs`.
    pub common_dir: PathBuf,
    /// The collection's folder.
    root: PathBuf,
    /// The collection's folder, relative to `top`, with `/` between parts;
    /// empty when they are the same.
    prefix: String,
    /// The commands run, shared by every copy.
    log: Arc<CommandLog>,
}

impl PartialEq for Repo {
    fn eq(&self, other: &Self) -> bool {
        (&self.top, &self.git_dir, &self.common_dir, &self.root)
            == (&other.top, &other.git_dir, &other.common_dir, &other.root)
    }
}

impl Eq for Repo {}

/// What a file is, compared with the last commit, as the tree marks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileState {
    /// Not in the last commit: untracked, or added.
    New,
    Modified,
    /// Moved here from another path.
    Renamed,
    Deleted,
    /// Changed on both sides of a merge, and not resolved yet.
    Conflicted,
}

impl FileState {
    /// A word for it, as screen readers say it.
    pub fn as_str(self) -> &'static str {
        match self {
            FileState::New => "new",
            FileState::Modified => "changed",
            FileState::Renamed => "moved",
            FileState::Deleted => "deleted",
            FileState::Conflicted => "conflicted",
        }
    }
}

/// How a file changed on one side: in the index, or in the working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    /// New, and not known to Git yet.
    Untracked,
}

impl ChangeKind {
    pub fn letter(self) -> &'static str {
        match self {
            ChangeKind::Added | ChangeKind::Untracked => "N",
            ChangeKind::Modified => "M",
            ChangeKind::Deleted => "D",
            ChangeKind::Renamed => "R",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ChangeKind::Added | ChangeKind::Untracked => "new",
            ChangeKind::Modified => "changed",
            ChangeKind::Deleted => "deleted",
            ChangeKind::Renamed => "moved",
        }
    }
}

/// How the two sides of a merge disagree about a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Conflict {
    BothModified,
    BothAdded,
    BothDeleted,
    AddedByUs,
    AddedByThem,
    DeletedByUs,
    DeletedByThem,
}

impl Conflict {
    /// Whether our side has the file.
    pub fn ours(self) -> bool {
        matches!(
            self,
            Conflict::BothModified
                | Conflict::BothAdded
                | Conflict::AddedByUs
                | Conflict::DeletedByThem
        )
    }

    /// Whether their side has the file.
    pub fn theirs(self) -> bool {
        matches!(
            self,
            Conflict::BothModified
                | Conflict::BothAdded
                | Conflict::AddedByThem
                | Conflict::DeletedByUs
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Conflict::BothModified => "changed on both sides",
            Conflict::BothAdded => "added on both sides",
            Conflict::BothDeleted => "deleted on both sides",
            Conflict::AddedByUs => "added here",
            Conflict::AddedByThem => "added on the other side",
            Conflict::DeletedByUs => "deleted here, changed on the other side",
            Conflict::DeletedByThem => "changed here, deleted on the other side",
        }
    }
}

/// One changed file of the collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Relative to the collection.
    pub path: PathBuf,
    /// Where it was moved from, when that is in the collection too.
    pub from: Option<PathBuf>,
    /// What is staged for the next commit.
    pub staged: Option<ChangeKind>,
    /// What changed in the working tree since.
    pub unstaged: Option<ChangeKind>,
    pub conflict: Option<Conflict>,
}

impl Change {
    /// How the tree marks it.
    pub fn state(&self) -> FileState {
        if self.conflict.is_some() {
            return FileState::Conflicted;
        }
        let kinds = [self.staged, self.unstaged];
        if kinds.contains(&Some(ChangeKind::Deleted)) {
            FileState::Deleted
        } else if kinds.contains(&Some(ChangeKind::Untracked))
            || self.staged == Some(ChangeKind::Added)
        {
            FileState::New
        } else if self.staged == Some(ChangeKind::Renamed) {
            FileState::Renamed
        } else {
            FileState::Modified
        }
    }
}

/// A merge, rebase, cherry-pick or revert that stopped part way, usually
/// at a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl Operation {
    pub fn label(self) -> &'static str {
        match self {
            Operation::Merge => "Merging",
            Operation::Rebase => "Rebasing",
            Operation::CherryPick => "Cherry-picking",
            Operation::Revert => "Reverting",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Operation::Merge => "merge",
            Operation::Rebase => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
        }
    }
}

/// The branch checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Branch {
    Named(String),
    /// No branch: a commit checked out by itself, by its short id.
    Detached(String),
}

impl Default for Branch {
    fn default() -> Self {
        Branch::Named(String::new())
    }
}

impl fmt::Display for Branch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Branch::Named(name) => f.write_str(name),
            Branch::Detached(id) => write!(f, "{id} (detached)"),
        }
    }
}

/// The repository's state, as far as the collection goes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub branch: Branch,
    /// The branch it follows, such as `origin/main`.
    pub upstream: Option<String>,
    /// Commits here that the upstream doesn't have, and the other way.
    pub ahead: u32,
    pub behind: u32,
    /// How the tree marks the collection's changed files, relative to its
    /// folder. A moved file's old path is marked deleted.
    pub files: BTreeMap<PathBuf, FileState>,
    /// The collection's changed files, in Git's order.
    pub changes: Vec<Change>,
    /// Files outside the collection staged for the next commit, which a
    /// commit takes along.
    pub staged_elsewhere: usize,
    /// A merge or rebase waiting to be finished.
    pub operation: Option<Operation>,
    /// No commit yet on this branch.
    pub unborn: bool,
}

impl Status {
    /// The state of the file or folder at `path` (relative to the
    /// collection): its own, or for a folder the most pressing of the
    /// files inside it.
    pub fn state_of(&self, path: &Path, folder: bool) -> Option<FileState> {
        if !folder {
            return self.files.get(path).copied();
        }
        self.files
            .range(path.to_path_buf()..)
            .take_while(|(p, _)| p.starts_with(path))
            .map(|(_, s)| *s)
            .max_by_key(|s| match s {
                FileState::Conflicted => 3,
                FileState::Modified | FileState::Renamed | FileState::Deleted => 2,
                FileState::New => 1,
            })
    }

    /// Whether anything is staged for the next commit.
    pub fn has_staged(&self) -> bool {
        self.staged_elsewhere > 0 || self.changes.iter().any(|c| c.staged.is_some())
    }
}

/// A commit that changed a file.
/// A staged file and the lines it adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// Relative to the top folder, with `/` between parts.
    pub path: String,
    /// Each added line's number in the staged file, and its text.
    pub added: Vec<(u32, String)>,
    pub binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub short_id: String,
    pub author: String,
    /// When it was made, in seconds since 1970.
    pub time: i64,
    pub subject: String,
    /// Where the file was in that commit, relative to the repository's top
    /// folder: it may have moved since.
    pub path: String,
    /// Whether the commit removed the file.
    pub deleted: bool,
}

/// One side of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The branch checked out.
    Ours,
    /// The branch being merged in, or the commit being applied.
    Theirs,
}

/// Why `git` couldn't do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// `git` couldn't be run.
    NotRun(String),
    /// It ran and failed, saying this.
    Failed(String),
    /// Its answer couldn't be read.
    Unreadable(String),
    /// It was stopped before it finished.
    Stopped,
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::NotRun(err) => write!(f, "git couldn't be run: {err}"),
            GitError::Failed(message) => f.write_str(message),
            GitError::Unreadable(what) => write!(f, "git's answer couldn't be read: {what}"),
            GitError::Stopped => f.write_str("Stopped."),
        }
    }
}

impl std::error::Error for GitError {}

/// What `git` said on stderr, made readable: its `fatal:` and `error:`
/// prefixes dropped, or what it said on stdout when stderr is empty, as
/// `git commit` does when there is nothing to commit.
fn message(stdout: &[u8], stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(if stderr.trim_ascii().is_empty() {
        stdout
    } else {
        stderr
    });
    let lines: Vec<&str> = text
        .lines()
        .map(|l| {
            l.trim_end()
                .trim_start_matches("fatal: ")
                .trim_start_matches("error: ")
        })
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        "git failed without saying why.".to_owned()
    } else {
        lines.join("\n")
    }
}

impl Repo {
    /// The repository the collection at `root` is in, if `git` can be run
    /// and it is in one.
    pub fn discover(root: &Path) -> Option<Repo> {
        let root = root.canonicalize().ok()?;
        let log = Arc::new(CommandLog::new());
        let mut command = base(&root);
        command.args([
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ]);
        let out = exec(&log, command, None, &[0]).ok()?;
        let text = String::from_utf8(out).ok()?;
        let mut lines = text.lines();
        let top = PathBuf::from(lines.next()?);
        let git_dir = PathBuf::from(lines.next()?);
        let common = PathBuf::from(lines.next()?);
        let common_dir = if common.is_absolute() {
            common
        } else {
            root.join(common)
        };
        let common_dir = common_dir.canonicalize().unwrap_or(common_dir);
        let top = top.canonicalize().unwrap_or(top);
        let prefix = root
            .strip_prefix(&top)
            .ok()?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        Some(Repo {
            top,
            git_dir,
            common_dir,
            root,
            prefix,
            log,
        })
    }

    /// The collection's folder, as Git knows it.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every command run for this repository.
    pub fn log(&self) -> &Arc<CommandLog> {
        &self.log
    }

    /// A path relative to the collection as a path relative to the top
    /// folder, with `/` between parts.
    pub fn repo_path(&self, path: &Path) -> String {
        let rel = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if self.prefix.is_empty() {
            rel
        } else if rel.is_empty() {
            self.prefix.clone()
        } else {
            format!("{}/{rel}", self.prefix)
        }
    }

    /// A path relative to the top folder as a path relative to the
    /// collection, if it is in the collection.
    fn collection_path(&self, repo_path: &str) -> Option<PathBuf> {
        if self.prefix.is_empty() {
            return Some(PathBuf::from(repo_path));
        }
        repo_path
            .strip_prefix(&self.prefix)?
            .strip_prefix('/')
            .map(PathBuf::from)
    }

    /// Runs `git args` in the top folder, with `input` on its stdin, and
    /// returns its stdout.
    fn git<I, S>(&self, args: I, input: Option<&[u8]>) -> Result<Vec<u8>, GitError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = base(&self.top);
        command.args(args);
        exec(&self.log, command, input, &[0])
    }

    /// The branch, how it stands against its upstream, and the collection's
    /// changed files.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn status(&self) -> Result<Status, GitError> {
        let mut command = base(&self.root);
        command.args([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ]);
        let out = exec(&self.log, command, None, &[0])?;
        let mut status = self.parse_status(&String::from_utf8_lossy(&out))?;
        status.operation = self.operation();
        if !self.prefix.is_empty() {
            let staged = self.git(["diff", "--cached", "--name-only", "-z"], None);
            status.staged_elsewhere = staged.map_or(0, |out| {
                String::from_utf8_lossy(&out)
                    .split('\0')
                    .filter(|p| !p.is_empty() && self.collection_path(p).is_none())
                    .count()
            });
        }
        Ok(status)
    }

    /// The operation waiting to be finished, from the files Git keeps
    /// while one is.
    fn operation(&self) -> Option<Operation> {
        let has = |name: &str| self.git_dir.join(name).exists();
        if has("rebase-merge") || has("rebase-apply") {
            Some(Operation::Rebase)
        } else if has("MERGE_HEAD") {
            Some(Operation::Merge)
        } else if has("CHERRY_PICK_HEAD") {
            Some(Operation::CherryPick)
        } else if has("REVERT_HEAD") {
            Some(Operation::Revert)
        } else {
            None
        }
    }

    fn parse_status(&self, text: &str) -> Result<Status, GitError> {
        let mut oid = String::new();
        let mut head = String::new();
        let mut status = Status::default();
        let mut entries = text.split('\0');
        while let Some(entry) = entries.next() {
            if entry.is_empty() {
                continue;
            }
            let bad = || GitError::Unreadable(entry.to_owned());
            if let Some(header) = entry.strip_prefix("# ") {
                let (key, value) = header.split_once(' ').unwrap_or((header, ""));
                match key {
                    "branch.oid" => value.clone_into(&mut oid),
                    "branch.head" => value.clone_into(&mut head),
                    "branch.upstream" => status.upstream = Some(value.to_owned()),
                    "branch.ab" => {
                        for part in value.split(' ') {
                            if let Some(n) = part.strip_prefix('+') {
                                status.ahead = n.parse().map_err(|_| bad())?;
                            } else if let Some(n) = part.strip_prefix('-') {
                                status.behind = n.parse().map_err(|_| bad())?;
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            let (kind, rest) = entry.split_once(' ').ok_or_else(bad)?;
            let (path, change) = match kind {
                "1" => {
                    let fields: Vec<&str> = rest.splitn(8, ' ').collect();
                    let [xy, .., path] = fields.as_slice() else {
                        return Err(bad());
                    };
                    (*path, changed(xy, None))
                }
                "2" => {
                    let fields: Vec<&str> = rest.splitn(9, ' ').collect();
                    let [xy, .., path] = fields.as_slice() else {
                        return Err(bad());
                    };
                    // The path it came from follows; it is gone from there.
                    let from = entries.next().and_then(|from| self.collection_path(from));
                    if let Some(from) = &from {
                        status
                            .files
                            .entry(from.clone())
                            .or_insert(FileState::Deleted);
                    }
                    (*path, changed(xy, from))
                }
                "u" => {
                    let xy = rest.split(' ').next().ok_or_else(bad)?;
                    let path = rest.splitn(10, ' ').nth(9).ok_or_else(bad)?;
                    let conflict = match xy {
                        "DD" => Conflict::BothDeleted,
                        "AU" => Conflict::AddedByUs,
                        "UA" => Conflict::AddedByThem,
                        "UD" => Conflict::DeletedByThem,
                        "DU" => Conflict::DeletedByUs,
                        "AA" => Conflict::BothAdded,
                        _ => Conflict::BothModified,
                    };
                    let change = Change {
                        path: PathBuf::new(),
                        from: None,
                        staged: None,
                        unstaged: None,
                        conflict: Some(conflict),
                    };
                    (path, change)
                }
                "?" => {
                    let change = Change {
                        path: PathBuf::new(),
                        from: None,
                        staged: None,
                        unstaged: Some(ChangeKind::Untracked),
                        conflict: None,
                    };
                    (rest, change)
                }
                _ => continue,
            };
            if let Some(path) = self.collection_path(path) {
                let change = Change { path, ..change };
                status.files.insert(change.path.clone(), change.state());
                status.changes.push(change);
            }
        }
        status.unborn = oid == "(initial)";
        status.branch = if head == "(detached)" {
            Branch::Detached(oid.chars().take(7).collect())
        } else {
            Branch::Named(head)
        };
        Ok(status)
    }

    /// The changes of `change`: staged ones, or those in the working tree.
    /// A new file not known to Git yet shows whole, as added.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn diff(&self, change: &Change, staged: bool) -> Result<FileDiff, GitError> {
        let path = self.repo_path(&change.path);
        let out = if !staged && change.unstaged == Some(ChangeKind::Untracked) {
            let mut command = base(&self.top);
            command.args([
                "diff",
                "--no-index",
                "--no-color",
                "--no-ext-diff",
                "--",
                "/dev/null",
                &path,
            ]);
            // Exits 1 when the files differ, which they do.
            exec(&self.log, command, None, &[0, 1])?
        } else {
            let mut args = vec!["diff", "--no-color", "--no-ext-diff", "-U3"];
            if staged {
                args.push("--cached");
            }
            args.extend(["--", &path]);
            self.git(args, None)?
        };
        Ok(FileDiff::parse(&String::from_utf8_lossy(&out)))
    }

    /// Stages the files at `paths` (relative to the collection) as they
    /// are: changed, new or deleted.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn stage(&self, paths: &[&Path]) -> Result<(), GitError> {
        let mut args = vec!["add".to_owned(), "-A".to_owned(), "--".to_owned()];
        args.extend(paths.iter().map(|p| self.repo_path(p)));
        self.git(args, None).map(drop)
    }

    /// Takes the files at `paths` out of the next commit, keeping their
    /// changes in the working tree.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn unstage(&self, paths: &[&Path]) -> Result<(), GitError> {
        let mut args = vec!["reset".to_owned(), "-q".to_owned(), "--".to_owned()];
        args.extend(paths.iter().map(|p| self.repo_path(p)));
        self.git(args, None).map(drop)
    }

    /// Stages every change in the collection.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn stage_all(&self) -> Result<(), GitError> {
        self.stage(&[Path::new("")])
    }

    /// Takes every change in the collection out of the next commit.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn unstage_all(&self) -> Result<(), GitError> {
        self.unstage(&[Path::new("")])
    }

    /// Throws away the working tree's changes to `change`: back to what is
    /// staged, or for a file Git doesn't know, deleted.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn discard(&self, change: &Change) -> Result<(), GitError> {
        let path = self.repo_path(&change.path);
        if change.unstaged == Some(ChangeKind::Untracked) {
            self.git(["clean", "-f", "-q", "--", &path], None).map(drop)
        } else {
            self.git(["checkout", "--", &path], None).map(drop)
        }
    }

    /// Applies `patch`: to the index when `cached`, else to the working
    /// tree; `reverse` takes it back out.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or the patch doesn't apply.
    pub fn apply(&self, patch: &str, cached: bool, reverse: bool) -> Result<(), GitError> {
        let mut args = vec!["apply", "--whitespace=nowarn"];
        if cached {
            args.push("--cached");
        }
        if reverse {
            args.push("-R");
        }
        args.push("-");
        self.git(args, Some(patch.as_bytes())).map(drop)
    }

    /// Commits what is staged with `message`, or with `amend` replaces the
    /// last commit. Hooks run as they would in a terminal. Returns what Git
    /// said, such as `[main 1a2b3c4] Add orders`.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run, a hook refuses, or there
    /// is nothing to commit.
    pub fn commit(&self, message: &str, amend: bool) -> Result<String, GitError> {
        let mut args = vec!["commit", "--cleanup=strip", "-F", "-"];
        if amend {
            args.push("--amend");
        }
        let out = self.git(args, Some(message.as_bytes()))?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned())
    }

    /// The message of the last commit, to start from when amending.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or there is no commit.
    pub fn last_message(&self) -> Result<String, GitError> {
        let out = self.git(["log", "-1", "--format=%B"], None)?;
        Ok(String::from_utf8_lossy(&out).trim_end().to_owned())
    }

    /// The message Git prepared for the commit that finishes a merge,
    /// without its comment lines.
    pub fn merge_message(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.git_dir.join("MERGE_MSG")).ok()?;
        let message: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        let message = message.join("\n").trim().to_owned();
        (!message.is_empty()).then_some(message)
    }

    /// The text of the file at `path` (relative to the top folder) as the
    /// commit `id` has it.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run, or the commit hasn't the
    /// file.
    pub fn file_at(&self, id: &str, path: &str) -> Result<String, GitError> {
        let out = self.git(["show", &format!("{id}:{path}")], None)?;
        String::from_utf8(out).map_err(|_| GitError::Unreadable(format!("{id}:{path}")))
    }

    /// One side of a conflicted file (relative to the collection), or the
    /// version both sides started from when `side` is `None`.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run, or that side hasn't the
    /// file.
    pub fn conflict_side(&self, path: &Path, side: Option<Side>) -> Result<String, GitError> {
        let stage = match side {
            None => 1,
            Some(Side::Ours) => 2,
            Some(Side::Theirs) => 3,
        };
        let path = self.repo_path(path);
        let out = self.git(["show", &format!(":{stage}:{path}")], None)?;
        String::from_utf8(out).map_err(|_| GitError::Unreadable(path))
    }

    /// Resolves a conflict by taking one side's file whole.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn take(&self, path: &Path, side: Side) -> Result<(), GitError> {
        let flag = match side {
            Side::Ours => "--ours",
            Side::Theirs => "--theirs",
        };
        let repo_path = self.repo_path(path);
        self.git(["checkout", flag, "--", &repo_path], None)?;
        self.stage(&[path])
    }

    /// Marks a conflict resolved with the file as it is now: there, or
    /// deleted.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn resolve(&self, path: &Path) -> Result<(), GitError> {
        self.stage(&[path])
    }

    /// Gives up the merge or rebase, putting everything back as before it.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn abort(&self, operation: Operation) -> Result<(), GitError> {
        self.git([operation.command(), "--abort"], None).map(drop)
    }

    /// Goes on with a rebase, cherry-pick or revert once its conflicts are
    /// resolved. A merge is finished by committing.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails, such as when
    /// conflicts are left.
    pub fn go_on(&self, operation: Operation) -> Result<String, GitError> {
        let out = self.git([operation.command(), "--continue"], None)?;
        Ok(message(&out, &[]))
    }

    /// The lines each staged file adds, against the last commit: the files
    /// a commit would take, from the whole repository. A file only moved
    /// adds none.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn staged_additions(&self) -> Result<Vec<Staged>, GitError> {
        let names = self.git(
            [
                "diff",
                "--cached",
                "--name-only",
                "-z",
                "--diff-filter=ACMR",
            ],
            None,
        )?;
        let names: Vec<String> = String::from_utf8_lossy(&names)
            .split('\0')
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let out = self.git(
            [
                "diff",
                "--cached",
                "-U0",
                "--no-color",
                "--no-ext-diff",
                "--diff-filter=ACMR",
            ],
            None,
        )?;
        let text = String::from_utf8_lossy(&out);
        // One part per file, in the order the names came.
        let mut parts: Vec<String> = Vec::new();
        for line in text.lines() {
            if line.starts_with("diff --git ") || parts.is_empty() {
                parts.push(String::new());
            }
            if let Some(part) = parts.last_mut() {
                part.push_str(line);
                part.push('\n');
            }
        }
        if parts.len() != names.len() {
            return Err(GitError::Unreadable(
                "the staged changes don't match the staged files".to_owned(),
            ));
        }
        Ok(names
            .into_iter()
            .zip(parts)
            .map(|(path, part)| {
                let diff = FileDiff::parse(&part);
                let added = diff
                    .hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .filter(|l| l.kind == diff::LineKind::Added)
                    .map(|l| (l.new.unwrap_or(0), l.text.clone()))
                    .collect();
                Staged {
                    path,
                    added,
                    binary: diff.binary,
                }
            })
            .collect())
    }

    /// The collection's files a commit could take: those Git knows and
    /// those it doesn't ignore, relative to the top folder.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn files(&self) -> Result<Vec<String>, GitError> {
        let mut args = vec![
            "ls-files".to_owned(),
            "-z".to_owned(),
            "--cached".to_owned(),
            "--others".to_owned(),
            "--exclude-standard".to_owned(),
        ];
        if !self.prefix.is_empty() {
            args.extend(["--".to_owned(), self.prefix.clone()]);
        }
        let out = self.git(args, None)?;
        let mut files: Vec<String> = String::from_utf8_lossy(&out)
            .split('\0')
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
        files.dedup();
        Ok(files)
    }

    /// The staged text of the file at `path` (relative to the top folder).
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run, the file isn't staged, or
    /// it isn't text.
    pub fn index_text(&self, path: &str) -> Result<String, GitError> {
        let out = self.git(["show", &format!(":{path}")], None)?;
        String::from_utf8(out).map_err(|_| GitError::Unreadable(path.to_owned()))
    }

    /// Stages `text` as the file at `path` (relative to the top folder),
    /// whatever the working tree holds.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn set_index_text(&self, path: &str, text: &str) -> Result<(), GitError> {
        let listed = self.git(["ls-files", "-s", "--", path], None)?;
        let listed = String::from_utf8_lossy(&listed);
        let mode = listed
            .split_whitespace()
            .next()
            .filter(|m| m.starts_with("100"))
            .unwrap_or("100644")
            .to_owned();
        let id = self.git(["hash-object", "-w", "--stdin"], Some(text.as_bytes()))?;
        let id = String::from_utf8_lossy(&id).trim().to_owned();
        self.git(
            [
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{mode},{id},{path}"),
            ],
            None,
        )
        .map(drop)
    }

    /// Takes the files at `paths` (relative to the top folder) out of the
    /// next commit, keeping their changes in the working tree.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn unstage_files(&self, paths: &[&str]) -> Result<(), GitError> {
        let mut args = vec!["reset", "-q", "--"];
        args.extend(paths);
        self.git(args, None).map(drop)
    }

    /// A path relative to the top folder as a path relative to the
    /// collection, if it is in the collection.
    pub fn in_collection(&self, path: &str) -> Option<PathBuf> {
        self.collection_path(path)
    }

    /// The commits that changed the file at `path` (relative to the
    /// collection), newest first, following it across moves.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn history(&self, path: &Path) -> Result<Vec<Commit>, GitError> {
        let out = self.git(
            [
                "log",
                "--follow",
                "-z",
                "--format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%s",
                "--name-status",
                "--",
                &self.repo_path(path),
            ],
            None,
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut commits = Vec::new();
        for record in text.split('\u{1e}').filter(|r| !r.is_empty()) {
            let bad = || GitError::Unreadable(record.to_owned());
            let (header, changes) = record.split_once('\0').ok_or_else(bad)?;
            let fields: Vec<&str> = header.split('\u{1f}').collect();
            let [id, short_id, author, time, subject] = fields.as_slice() else {
                return Err(bad());
            };
            let names: Vec<&str> = changes
                .trim_start_matches('\n')
                .split('\0')
                .filter(|n| !n.is_empty())
                .collect();
            let (Some(change), Some(path)) = (names.first(), names.last()) else {
                continue;
            };
            commits.push(Commit {
                id: (*id).to_owned(),
                short_id: (*short_id).to_owned(),
                author: (*author).to_owned(),
                time: time.parse().map_err(|_| bad())?,
                subject: (*subject).to_owned(),
                path: (*path).to_owned(),
                deleted: change.starts_with('D'),
            });
        }
        Ok(commits)
    }
}

/// `git` run in `dir`: no optional locks taken, no terminal prompts, no
/// editor, and paths taken as they are written, not as patterns.
fn base(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_LITERAL_PATHSPECS", "1");
    command
}

/// Runs `command`, logging it, with `input` on its stdin. Exit codes in
/// `ok` count as success.
fn exec(
    log: &CommandLog,
    mut command: Command,
    input: Option<&[u8]>,
    ok: &[i32],
) -> Result<Vec<u8>, GitError> {
    let (line, dir) = log::describe(&command);
    let started = SystemTime::now();
    let clock = Instant::now();
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let result = command.spawn().and_then(|mut child| {
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            // Written while the output is read, so neither side waits on
            // the other.
            let input = input.to_vec();
            std::thread::spawn(move || stdin.write_all(&input));
        }
        child.wait_with_output()
    });
    let (outcome, result) = match result {
        Err(err) => (
            Outcome::NotRun(err.to_string()),
            Err(GitError::NotRun(err.to_string())),
        ),
        Ok(out) if out.status.code().is_some_and(|c| ok.contains(&c)) => {
            (Outcome::Succeeded, Ok(out.stdout))
        }
        Ok(out) => {
            let text = message(&out.stdout, &out.stderr);
            (
                Outcome::Failed {
                    code: out.status.code(),
                    message: text.clone(),
                },
                Err(GitError::Failed(text)),
            )
        }
    };
    log.add(Logged {
        command: line,
        dir,
        started,
        took: clock.elapsed(),
        outcome,
    });
    result
}

/// An ordinary changed entry, from its `XY` letters.
fn changed(xy: &str, from: Option<PathBuf>) -> Change {
    let kind = |c: Option<char>| match c {
        Some('M' | 'T') => Some(ChangeKind::Modified),
        Some('A' | 'C') => Some(ChangeKind::Added),
        Some('D') => Some(ChangeKind::Deleted),
        Some('R') => Some(ChangeKind::Renamed),
        _ => None,
    };
    let mut letters = xy.chars();
    Change {
        path: PathBuf::new(),
        from,
        staged: kind(letters.next()),
        unstaged: kind(letters.next()),
        conflict: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(prefix: &str) -> Repo {
        Repo {
            top: PathBuf::from("/r"),
            git_dir: PathBuf::from("/r/.git"),
            common_dir: PathBuf::from("/r/.git"),
            root: PathBuf::from("/r").join(prefix),
            prefix: prefix.to_owned(),
            log: Arc::default(),
        }
    }

    #[test]
    fn status_is_read_from_porcelain_output() {
        let text = [
            "# branch.oid 14db83a34ddcce3449c76fba70f4b0dc1cf6d45c",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -1",
            "1 .M N... 100644 100644 100644 a b api/b b.butter",
            "1 A. N... 000000 100644 100644 a b api/added.butter",
            "1 D. N... 100644 000000 000000 a b api/gone.butter",
            "1 MM N... 100644 100644 100644 a b api/both.butter",
            "2 R. N... 100644 100644 100644 a b R100 api/new.butter",
            "api/old.butter",
            "u UU N... 100644 100644 100644 100644 a b c api/conflict.butter",
            "u DU N... 100644 100644 100644 100644 a b c api/theirs.butter",
            "? api/untracked.butter",
            "? other/outside.butter",
            "",
        ]
        .join("\0");
        let status = repo("api").parse_status(&text).unwrap();
        assert_eq!(status.branch, Branch::Named("main".into()));
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.ahead, status.behind), (2, 1));
        assert!(!status.unborn);
        let files: Vec<(&str, FileState)> = status
            .files
            .iter()
            .map(|(p, s)| (p.to_str().unwrap(), *s))
            .collect();
        assert_eq!(
            files,
            [
                ("added.butter", FileState::New),
                ("b b.butter", FileState::Modified),
                ("both.butter", FileState::Modified),
                ("conflict.butter", FileState::Conflicted),
                ("gone.butter", FileState::Deleted),
                ("new.butter", FileState::Renamed),
                ("old.butter", FileState::Deleted),
                ("theirs.butter", FileState::Conflicted),
                ("untracked.butter", FileState::New),
            ]
        );
        let change = |name: &str| {
            status
                .changes
                .iter()
                .find(|c| c.path == Path::new(name))
                .unwrap()
        };
        let both = change("both.butter");
        assert_eq!(
            (both.staged, both.unstaged),
            (Some(ChangeKind::Modified), Some(ChangeKind::Modified))
        );
        let moved = change("new.butter");
        assert_eq!(moved.from.as_deref(), Some(Path::new("old.butter")));
        assert_eq!(moved.staged, Some(ChangeKind::Renamed));
        assert_eq!(
            change("theirs.butter").conflict,
            Some(Conflict::DeletedByUs)
        );
        assert!(!Conflict::DeletedByUs.ours() && Conflict::DeletedByUs.theirs());
        assert_eq!(
            change("untracked.butter").unstaged,
            Some(ChangeKind::Untracked)
        );
        assert_eq!(status.changes.len(), 8, "the file outside isn't listed");
        assert!(status.has_staged());
    }

    #[test]
    fn a_detached_head_shows_its_commit() {
        let text =
            "# branch.oid 14db83a34ddcce3449c76fba70f4b0dc1cf6d45c\0# branch.head (detached)\0";
        let status = repo("").parse_status(text).unwrap();
        assert_eq!(status.branch, Branch::Detached("14db83a".into()));
        assert_eq!(status.branch.to_string(), "14db83a (detached)");
        let unborn = repo("")
            .parse_status("# branch.oid (initial)\0# branch.head main\0")
            .unwrap();
        assert!(unborn.unborn);
    }

    #[test]
    fn folders_take_the_most_pressing_state_inside() {
        let mut files = BTreeMap::new();
        files.insert(PathBuf::from("orders/new.butter"), FileState::New);
        files.insert(PathBuf::from("orders/deep/x.butter"), FileState::Modified);
        files.insert(PathBuf::from("ordersx.butter"), FileState::Conflicted);
        let status = Status {
            branch: Branch::Named("main".into()),
            files,
            ..Status::default()
        };
        assert_eq!(
            status.state_of(Path::new("orders"), true),
            Some(FileState::Modified)
        );
        assert_eq!(status.state_of(Path::new("users"), true), None);
        assert_eq!(
            status.state_of(Path::new("orders/new.butter"), false),
            Some(FileState::New)
        );
    }

    #[test]
    fn paths_move_between_the_collection_and_the_repository() {
        let repo = repo("apis/shop");
        assert_eq!(
            repo.repo_path(Path::new("orders/a.butter")),
            "apis/shop/orders/a.butter"
        );
        assert_eq!(repo.repo_path(Path::new("")), "apis/shop");
        assert_eq!(
            repo.collection_path("apis/shop/orders/a.butter"),
            Some(PathBuf::from("orders/a.butter"))
        );
        assert_eq!(repo.collection_path("apis/shopping/a.butter"), None);
    }

    #[test]
    fn git_s_messages_are_made_readable() {
        assert_eq!(
            message(b"", b"error: pathspec 'x' did not match\nfatal: no\n"),
            "pathspec 'x' did not match\nno"
        );
        assert_eq!(
            message(b"nothing to commit, working tree clean\n", b""),
            "nothing to commit, working tree clean"
        );
    }
}
