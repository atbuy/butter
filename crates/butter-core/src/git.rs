//! What Git says about a collection, through the system `git` command, so
//! its configuration, credentials and hooks work as in the terminal.
//!
//! The collection can be a whole repository or a folder inside a larger
//! one: [`Repo::discover`] finds the repository, and every question asks
//! about the collection's files only. Without `git`, or outside a
//! repository, there is simply no [`Repo`].
//!
//! Questions are asked with optional locks off, so asking never gets in
//! the way of a `git` command run at the same time.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A repository holding a collection.
#[derive(Debug, Clone, PartialEq, Eq)]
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
}

/// What a file is, compared with the last commit.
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

/// The branch checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Branch {
    Named(String),
    /// No branch: a commit checked out by itself, by its short id.
    Detached(String),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub branch: Branch,
    /// The branch it follows, such as `origin/main`.
    pub upstream: Option<String>,
    /// Commits here that the upstream doesn't have, and the other way.
    pub ahead: u32,
    pub behind: u32,
    /// The collection's changed files, relative to its folder.
    pub files: BTreeMap<PathBuf, FileState>,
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
}

/// A commit that changed a file.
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

/// Why `git` couldn't answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// `git` couldn't be run.
    NotRun(String),
    /// It ran and failed, saying this.
    Failed(String),
    /// Its answer couldn't be read.
    Unreadable(String),
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::NotRun(err) => write!(f, "git couldn't be run: {err}"),
            GitError::Failed(message) => write!(f, "git: {message}"),
            GitError::Unreadable(what) => write!(f, "git's answer couldn't be read: {what}"),
        }
    }
}

impl std::error::Error for GitError {}

/// `git` run in `dir`, for reading: no locks taken, no prompts.
fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    command
}

fn run(mut command: Command) -> Result<Vec<u8>, GitError> {
    let Output {
        status,
        stdout,
        stderr,
    } = command
        .output()
        .map_err(|err| GitError::NotRun(err.to_string()))?;
    if status.success() {
        Ok(stdout)
    } else {
        let message = String::from_utf8_lossy(&stderr);
        let message = message
            .lines()
            .map(|l| l.trim_start_matches("fatal: ").trim())
            .find(|l| !l.is_empty())
            .unwrap_or("it failed")
            .to_owned();
        Err(GitError::Failed(message))
    }
}

impl Repo {
    /// The repository the collection at `root` is in, if `git` can be run
    /// and it is in one.
    pub fn discover(root: &Path) -> Option<Repo> {
        let root = root.canonicalize().ok()?;
        let mut command = git(&root);
        command.args([
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ]);
        let out = run(command).ok()?;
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
        })
    }

    /// The collection's folder, as Git knows it.
    pub fn root(&self) -> &Path {
        &self.root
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

    /// The branch, how it stands against its upstream, and the collection's
    /// changed files.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn status(&self) -> Result<Status, GitError> {
        let mut command = git(&self.root);
        command.args([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ]);
        let out = run(command)?;
        self.parse_status(&String::from_utf8_lossy(&out))
    }

    fn parse_status(&self, text: &str) -> Result<Status, GitError> {
        let mut oid = String::new();
        let mut head = String::new();
        let mut status = Status {
            branch: Branch::Named(String::new()),
            upstream: None,
            ahead: 0,
            behind: 0,
            files: BTreeMap::new(),
        };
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
            let (path, state) = match kind {
                "1" => {
                    let fields: Vec<&str> = rest.splitn(8, ' ').collect();
                    let [xy, .., path] = fields.as_slice() else {
                        return Err(bad());
                    };
                    (*path, changed(xy))
                }
                "2" => {
                    let fields: Vec<&str> = rest.splitn(9, ' ').collect();
                    let [xy, .., path] = fields.as_slice() else {
                        return Err(bad());
                    };
                    // The path it came from follows; it is gone from here.
                    if let Some(from) = entries.next() {
                        if let Some(from) = self.collection_path(from) {
                            status.files.entry(from).or_insert(FileState::Deleted);
                        }
                    }
                    let state = if xy.contains('D') {
                        FileState::Deleted
                    } else {
                        FileState::Renamed
                    };
                    (*path, state)
                }
                "u" => {
                    let path = rest.splitn(10, ' ').nth(9).ok_or_else(bad)?;
                    (path, FileState::Conflicted)
                }
                "?" => (rest, FileState::New),
                _ => continue,
            };
            if let Some(path) = self.collection_path(path) {
                status.files.insert(path, state);
            }
        }
        status.branch = if head == "(detached)" {
            Branch::Detached(oid.chars().take(7).collect())
        } else {
            Branch::Named(head)
        };
        Ok(status)
    }

    /// The commits that changed the file at `path` (relative to the
    /// collection), newest first, following it across moves.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails.
    pub fn history(&self, path: &Path) -> Result<Vec<Commit>, GitError> {
        let mut command = git(&self.top);
        command
            .args([
                "log",
                "--follow",
                "-z",
                "--format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%s",
                "--name-status",
                "--",
            ])
            .arg(self.repo_path(path));
        let out = run(command)?;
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

    /// The text of the file at `path` (relative to the top folder) as the
    /// commit `id` has it.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run, or the commit hasn't the
    /// file.
    pub fn file_at(&self, id: &str, path: &str) -> Result<String, GitError> {
        let mut command = git(&self.top);
        command.arg("show").arg(format!("{id}:{path}"));
        let out = run(command)?;
        String::from_utf8(out).map_err(|_| GitError::Unreadable(format!("{id}:{path}")))
    }
}

/// The state of an ordinary changed entry, from its `XY` letters.
fn changed(xy: &str) -> FileState {
    let mut letters = xy.chars();
    let (staged, unstaged) = (letters.next().unwrap_or('.'), letters.next().unwrap_or('.'));
    if staged == 'D' || unstaged == 'D' {
        FileState::Deleted
    } else if staged == 'A' {
        FileState::New
    } else {
        FileState::Modified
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
            "2 R. N... 100644 100644 100644 a b R100 api/new.butter",
            "api/old.butter",
            "u UU N... 100644 100644 100644 100644 a b c api/both.butter",
            "? api/untracked.butter",
            "? other/outside.butter",
            "",
        ]
        .join("\0");
        let status = repo("api").parse_status(&text).unwrap();
        assert_eq!(status.branch, Branch::Named("main".into()));
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.ahead, status.behind), (2, 1));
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
                ("both.butter", FileState::Conflicted),
                ("gone.butter", FileState::Deleted),
                ("new.butter", FileState::Renamed),
                ("old.butter", FileState::Deleted),
                ("untracked.butter", FileState::New),
            ]
        );
    }

    #[test]
    fn a_detached_head_shows_its_commit() {
        let text =
            "# branch.oid 14db83a34ddcce3449c76fba70f4b0dc1cf6d45c\0# branch.head (detached)\0";
        let status = repo("").parse_status(text).unwrap();
        assert_eq!(status.branch, Branch::Detached("14db83a".into()));
        assert_eq!(status.branch.to_string(), "14db83a (detached)");
    }

    #[test]
    fn folders_take_the_most_pressing_state_inside() {
        let mut files = BTreeMap::new();
        files.insert(PathBuf::from("orders/new.butter"), FileState::New);
        files.insert(PathBuf::from("orders/deep/x.butter"), FileState::Modified);
        files.insert(PathBuf::from("ordersx.butter"), FileState::Conflicted);
        let status = Status {
            branch: Branch::Named("main".into()),
            upstream: None,
            ahead: 0,
            behind: 0,
            files,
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
        assert_eq!(
            repo.collection_path("apis/shop/orders/a.butter"),
            Some(PathBuf::from("orders/a.butter"))
        );
        assert_eq!(repo.collection_path("apis/shopping/a.butter"), None);
    }
}
