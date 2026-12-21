//! Every `git` command Butter runs, kept so it can be shown: nothing Butter
//! does to a repository is hidden.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Commands kept; older ones are let go.
const KEPT: usize = 500;

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    /// It ran and failed, with this exit code, saying this.
    Failed {
        code: Option<i32>,
        message: String,
    },
    /// It couldn't be started.
    NotRun(String),
    /// It was stopped before it finished.
    Stopped,
}

/// A command Butter ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    /// The command line, quoted as a shell would need it.
    pub command: String,
    /// The folder it ran in.
    pub dir: PathBuf,
    pub started: SystemTime,
    pub took: Duration,
    pub outcome: Outcome,
}

/// The commands run for one repository, newest last.
#[derive(Debug, Default)]
pub struct CommandLog {
    entries: Mutex<VecDeque<Logged>>,
    /// Counts commands logged, so a view can tell when to look again.
    count: AtomicU64,
}

impl CommandLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// The commands kept, oldest first.
    pub fn entries(&self) -> Vec<Logged> {
        self.entries
            .lock()
            .map(|e| e.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// How many commands were ever logged.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    pub(super) fn add(&self, entry: Logged) {
        if let Ok(mut entries) = self.entries.lock() {
            if entries.len() == KEPT {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
    }
}

/// The command line of `command`, without the `-C <dir>` that every
/// command starts with, and the folder it runs in.
pub(super) fn describe(command: &Command) -> (String, PathBuf) {
    let mut args = command.get_args().peekable();
    let mut dir = PathBuf::new();
    if args.peek().is_some_and(|a| *a == "-C") {
        args.next();
        if let Some(d) = args.next() {
            dir = PathBuf::from(d);
        }
    }
    let mut line = String::from("git");
    for arg in args {
        line.push(' ');
        line.push_str(&quote(arg));
    }
    (line, dir)
}

/// `arg` as a shell would need it written.
fn quote(arg: &OsStr) -> String {
    let arg = arg.to_string_lossy();
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,^".contains(c));
    if plain {
        arg.into_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_written_as_a_shell_would_need_them() {
        let mut command = Command::new("git");
        command
            .args(["-C", "/r", "commit", "-m", "it's done", "--", "a b.butter"])
            .arg("x.butter");
        let (line, dir) = describe(&command);
        assert_eq!(
            line,
            r"git commit -m 'it'\''s done' -- 'a b.butter' x.butter"
        );
        assert_eq!(dir, PathBuf::from("/r"));
    }

    #[test]
    fn only_the_newest_are_kept() {
        let log = CommandLog::new();
        for i in 0..=KEPT {
            log.add(Logged {
                command: format!("git {i}"),
                dir: PathBuf::new(),
                started: SystemTime::UNIX_EPOCH,
                took: Duration::ZERO,
                outcome: Outcome::Succeeded,
            });
        }
        let entries = log.entries();
        assert_eq!(entries.len(), KEPT);
        assert_eq!(entries[0].command, "git 1");
        assert_eq!(log.count(), KEPT as u64 + 1);
    }
}
