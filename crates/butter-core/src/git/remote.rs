//! Fetching, pulling and pushing: commands that talk to another machine,
//! take a while, report their progress and can be stopped.

use std::ffi::OsString;
use std::io::Read as _;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use super::log::{self, Logged, Outcome};
use super::{GitError, Repo, base, message};

/// What to do with the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remote {
    Fetch,
    /// Fetch and bring the branch up to date, merging or rebasing as the
    /// repository is set to.
    Pull,
    Push,
}

impl Remote {
    pub fn label(self) -> &'static str {
        match self {
            Remote::Fetch => "Fetch",
            Remote::Pull => "Pull",
            Remote::Push => "Push",
        }
    }

    /// What is happening while it runs.
    pub fn doing(self) -> &'static str {
        match self {
            Remote::Fetch => "Fetching",
            Remote::Pull => "Pulling",
            Remote::Push => "Pushing",
        }
    }
}

/// How often a running command is checked on, to see whether it ended or
/// should be stopped.
const CHECK: Duration = Duration::from_millis(50);

impl Repo {
    /// Runs `what`, with `env` added (such as [`super::askpass`]'s), calling
    /// `progress` with each progress line Git writes, until it ends or
    /// `stop` is set. Returns what Git said when it finished.
    ///
    /// A branch that follows nothing yet is pushed to the remote, `origin`
    /// when there is one, and set to follow it.
    ///
    /// # Errors
    ///
    /// Returns an error when `git` can't be run or fails, or
    /// [`GitError::Stopped`] when stopped.
    pub fn remote(
        &self,
        what: Remote,
        env: &[(OsString, OsString)],
        stop: &AtomicBool,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<String, GitError> {
        let mut args: Vec<String> = match what {
            Remote::Fetch => vec!["fetch".into(), "--progress".into()],
            Remote::Pull => vec!["pull".into(), "--progress".into(), "--no-edit".into()],
            Remote::Push => vec!["push".into(), "--progress".into()],
        };
        if what == Remote::Push && !self.has_upstream() {
            let remote = self.push_remote()?;
            args.extend(["--set-upstream".into(), remote, "HEAD".into()]);
        }
        let mut command = base(&self.top);
        command
            .args(&args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            // Its own process group, so stopping it stops the helpers it
            // starts too, such as the one that talks HTTPS.
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let (line, dir) = log::describe(&command);
        let started = SystemTime::now();
        let clock = Instant::now();
        let logged = |outcome| {
            self.log.add(Logged {
                command: line.clone(),
                dir: dir.clone(),
                started,
                took: clock.elapsed(),
                outcome,
            });
        };
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                logged(Outcome::NotRun(err.to_string()));
                return Err(GitError::NotRun(err.to_string()));
            }
        };
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let (status, out, err) = std::thread::scope(|scope| {
            let out = scope.spawn(move || {
                let mut text = Vec::new();
                if let Some(stdout) = &mut stdout {
                    let _ = stdout.read_to_end(&mut text);
                }
                text
            });
            let err = scope.spawn(move || read_progress(stderr.as_mut(), progress));
            let status = wait(&mut child, stop);
            (
                status,
                out.join().unwrap_or_default(),
                err.join().unwrap_or_default(),
            )
        });
        match status {
            None => {
                logged(Outcome::Stopped);
                Err(GitError::Stopped)
            }
            Some(Ok(status)) if status.success() => {
                logged(Outcome::Succeeded);
                let said = format!("{}\n{err}", String::from_utf8_lossy(&out));
                Ok(message(said.as_bytes(), &[]))
            }
            Some(Ok(status)) => {
                let text = message(&out, err.as_bytes());
                logged(Outcome::Failed {
                    code: status.code(),
                    message: text.clone(),
                });
                Err(GitError::Failed(text))
            }
            Some(Err(e)) => {
                logged(Outcome::NotRun(e.to_string()));
                Err(GitError::NotRun(e.to_string()))
            }
        }
    }

    /// Whether the branch follows one on a remote.
    fn has_upstream(&self) -> bool {
        self.git(
            ["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
            None,
        )
        .is_ok()
    }

    /// The remote a new branch is pushed to: `origin`, or the only one.
    fn push_remote(&self) -> Result<String, GitError> {
        let out = self.git(["remote"], None)?;
        let text = String::from_utf8_lossy(&out);
        let remotes: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        match remotes.as_slice() {
            [] => Err(GitError::Failed(
                "This repository has no remote to push to.".to_owned(),
            )),
            [only] => Ok((*only).to_owned()),
            many if many.contains(&"origin") => Ok("origin".to_owned()),
            _ => Err(GitError::Failed(
                "The branch follows no remote branch, and there is more than one remote to choose from. Push it once from a terminal with --set-upstream."
                    .to_owned(),
            )),
        }
    }
}

/// Waits for `child` to end, or stops it once `stop` is set. `None` when
/// it was stopped.
fn wait(child: &mut Child, stop: &AtomicBool) -> Option<std::io::Result<std::process::ExitStatus>> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(Ok(status)),
            Ok(None) => {}
            Err(err) => return Some(Err(err)),
        }
        if stop.load(Ordering::Relaxed) {
            #[cfg(unix)]
            {
                // The whole group: Git and the helpers it started.
                let _ = std::process::Command::new("kill")
                    .arg("-TERM")
                    .arg(format!("-{}", child.id()))
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(super::remote::CHECK);
    }
}

/// Reads Git's stderr, passing each progress update on as it comes, and
/// returns the lines that stayed: those not overwritten by the next update.
fn read_progress(
    stderr: Option<&mut std::process::ChildStderr>,
    progress: &(dyn Fn(&str) + Sync),
) -> String {
    let Some(stderr) = stderr else {
        return String::new();
    };
    let mut kept = String::new();
    let mut current = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let n = match stderr.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &byte in &buffer[..n] {
            match byte {
                b'\r' | b'\n' => {
                    let line = String::from_utf8_lossy(&current).trim().to_owned();
                    current.clear();
                    if line.is_empty() {
                        continue;
                    }
                    progress(&line);
                    // An update ending in \r is replaced by the next one.
                    if byte == b'\n' {
                        kept.push_str(&line);
                        kept.push('\n');
                    }
                }
                _ => current.push(byte),
            }
        }
    }
    let rest = String::from_utf8_lossy(&current).trim().to_owned();
    if !rest.is_empty() {
        kept.push_str(&rest);
    }
    kept
}
