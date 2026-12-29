//! What AI agents do with a collection, as it happens, and the questions
//! they have for the user.
//!
//! `butter mcp` and the app are programs of their own. They meet in a
//! folder next to the permissions, `agents/<collection>`: the server adds a
//! line to `activity.jsonl` for everything an agent did, and the app shows
//! them, also those from while it was closed. A request the user wants to be
//! asked about becomes a file in `asks`, which the app answers with another.
//! The app holds a lock while it has the collection open, so that nobody
//! waits for an answer that can't come.
//!
//! Nothing here holds a secret: what is hidden from agents is hidden first.
//! The files are the user's alone.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::collection::request_file::write_atomically;
use crate::history::{folder_name, new_id, now_ms};
use crate::secrets::create_private_dir;

/// How long an agent waits for the user's answer. Some agents give up on a
/// tool after a minute, and the request still has to be sent.
pub const PATIENCE: Duration = Duration::from_secs(50);
/// How often an answer is looked for.
const LOOK_EVERY: Duration = Duration::from_millis(60);
/// How many apps can have one collection open.
const APPS: usize = 8;
/// How much is kept: past the first number, only the second.
const MOST: usize = 300;
const KEPT: usize = 200;
/// The largest file whose change is kept.
const FILE: usize = 256 * 1024;

const ACTIVITY: &str = "activity.jsonl";

/// Something an agent did, or wasn't allowed to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Happened {
    /// Unique, and sorts by time.
    pub id: String,
    /// In milliseconds since 1970.
    pub time: u64,
    /// What the agent calls itself.
    pub agent: String,
    pub item: Item,
    pub did: Did,
}

/// The request it is about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Its file, relative to the collection, with `/` between folders.
    pub path: String,
    pub name: String,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Did {
    /// A request went out.
    Sent {
        environment: Option<String>,
        /// The final status; none when no response came.
        status: Option<u16>,
        /// How many assertions and tests passed, and of how many.
        passed: usize,
        checks: usize,
        /// The history's entry, when it is kept.
        entry: Option<String>,
    },
    /// A request didn't go out, or not where it led.
    Refused {
        environment: Option<String>,
        why: String,
        /// What came of asking the user, when it was up to them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<Answer>,
    },
    /// The collection's files changed.
    Changed {
        what: Changed,
        files: Vec<FileChange>,
        /// Whether the user put them back.
        #[serde(default)]
        undone: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Changed {
    Tests,
    Request,
    /// A request that wasn't there before.
    Created,
}

/// A file before and after; `None` when it wasn't there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// Relative to the collection, with `/` between folders.
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// A request an agent wants to send, as the user is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    /// When it is too late to answer, in milliseconds since 1970.
    pub until: u64,
    pub agent: String,
    pub item: Item,
    pub environment: Option<String>,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Ask {
    /// How long there is to answer.
    pub fn left(&self) -> Duration {
        Duration::from_millis(self.until.saturating_sub(now_ms()))
    }
}

/// What came of asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    Yes,
    No,
    /// Nobody answered in time.
    Late,
    /// The app doesn't have the collection open.
    NotOpen,
    /// The agent doesn't want to know any more.
    Stopped,
}

/// Held by an app while it has the collection open.
#[derive(Debug)]
pub struct Open {
    _lock: File,
}

/// The meeting place of one collection.
#[derive(Debug, Clone)]
pub struct Live {
    dir: PathBuf,
}

impl Live {
    /// For the collection at `root`, next to the permissions in `file`.
    pub fn new(file: &Path, root: &Path) -> Self {
        let state = file.parent().unwrap_or(Path::new("."));
        Self {
            dir: state.join("agents").join(folder_name(root)),
        }
    }

    /// The folder to watch for changes.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn asks_dir(&self) -> PathBuf {
        self.dir.join("asks")
    }

    /// Makes the folders, so that they can be watched.
    ///
    /// # Errors
    ///
    /// Returns an error when they can't be made.
    pub fn prepare(&self) -> io::Result<()> {
        create_private_dir(&self.asks_dir())
    }

    // ----- What happened -----

    /// Held while the activity is read and written back.
    fn lock(&self) -> io::Result<File> {
        self.prepare()?;
        let lock = private(OpenOptions::new().create(true).append(true))
            .open(self.dir.join("activity.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Adds what `agent` did to the activity.
    ///
    /// # Errors
    ///
    /// Returns an error when it can't be written.
    pub fn add(&self, agent: &str, item: Item, did: Did) -> io::Result<()> {
        let time = now_ms();
        let happened = Happened {
            id: new_id(time),
            time,
            agent: agent.to_owned(),
            item,
            did,
        };
        let mut line = serde_json::to_string(&happened).map_err(io::Error::other)?;
        line.push('\n');
        let _lock = self.lock()?;
        private(OpenOptions::new().create(true).append(true))
            .open(self.dir.join(ACTIVITY))?
            .write_all(line.as_bytes())?;
        let mut all = self.read();
        if all.len() > MOST {
            all.drain(..all.len() - KEPT);
            self.write(&all)?;
        }
        Ok(())
    }

    /// Lines that can't be read are left out.
    fn read(&self) -> Vec<Happened> {
        fs::read_to_string(self.dir.join(ACTIVITY))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn write(&self, all: &[Happened]) -> io::Result<()> {
        let mut text = String::new();
        for happened in all {
            text.push_str(&serde_json::to_string(happened).map_err(io::Error::other)?);
            text.push('\n');
        }
        // Keeps the file's permissions.
        write_atomically(&self.dir.join(ACTIVITY), &text)
    }

    /// What agents did, newest first.
    pub fn activity(&self) -> Vec<Happened> {
        let mut all = self.read();
        all.reverse();
        all
    }

    /// Forgets what agents did.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn clear(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        self.write(&[])
    }

    /// Puts the files of a change back as they were before it, in the
    /// collection at `root`.
    ///
    /// # Errors
    ///
    /// Returns why not, as when a file changed again since. Nothing is
    /// written then.
    pub fn undo(&self, id: &str, root: &Path) -> Result<(), String> {
        let _lock = self.lock().map_err(|err| err.to_string())?;
        let mut all = self.read();
        let Some(Did::Changed { files, undone, .. }) = all
            .iter_mut()
            .find(|happened| happened.id == id)
            .map(|happened| &mut happened.did)
        else {
            return Err("this change isn't known any more".to_owned());
        };
        if *undone {
            return Err("it was undone already".to_owned());
        }
        for file in files.iter() {
            let path = Path::new(&file.path);
            if !path.components().all(|c| matches!(c, Component::Normal(_))) {
                return Err(format!("`{}` isn't in the collection", file.path));
            }
            if text_of(&root.join(path)) != file.after {
                return Err(format!("{} has changed since", file.path));
            }
        }
        for file in files.iter() {
            let path = root.join(&file.path);
            match &file.before {
                Some(text) => write_atomically(&path, text),
                None => fs::remove_file(&path),
            }
            .map_err(|err| format!("{} can't be written: {err}", file.path))?;
        }
        *undone = true;
        self.write(&all).map_err(|err| err.to_string())
    }

    // ----- Asking -----

    /// Tells agents that an app has the collection open, for as long as the
    /// answer is kept.
    pub fn open(&self) -> Option<Open> {
        self.prepare().ok()?;
        (0..APPS).find_map(|n| {
            let file = private(OpenOptions::new().create(true).append(true))
                .open(self.dir.join(format!("open-{n}.lock")))
                .ok()?;
            file.try_lock().ok()?;
            Some(Open { _lock: file })
        })
    }

    /// Whether an app has the collection open. The system lets go of the
    /// lock of one that crashed.
    pub fn is_open(&self) -> bool {
        (0..APPS).any(|n| {
            File::open(self.dir.join(format!("open-{n}.lock"))).is_ok_and(|file| {
                // Shared, so that agents don't take each other for an app.
                matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
            })
        })
    }

    /// Asks the user, and waits. Gives up when `stop` says so.
    ///
    /// # Errors
    ///
    /// Returns an error when the question can't be written.
    pub fn ask(&self, mut ask: Ask, wait: Duration, stop: impl Fn() -> bool) -> io::Result<Answer> {
        if !self.is_open() {
            return Ok(Answer::NotOpen);
        }
        self.prepare()?;
        let now = now_ms();
        ask.id = new_id(now);
        ask.until = now + u64::try_from(wait.as_millis()).unwrap_or(u64::MAX / 2);
        let file = |ending: &str| self.asks_dir().join(format!("{}.{ending}", ask.id));
        let text = serde_json::to_string(&ask).map_err(io::Error::other)?;
        let _tidy = Tidy([file("json"), file("yes"), file("no"), file("tmp")]);
        // Whole when it is seen.
        private(OpenOptions::new().create_new(true).write(true))
            .open(file("tmp"))?
            .write_all(text.as_bytes())?;
        fs::rename(file("tmp"), file("json"))?;
        let end = Instant::now() + wait;
        loop {
            // With two apps open, a no counts.
            if file("no").exists() {
                return Ok(Answer::No);
            }
            if file("yes").exists() {
                return Ok(Answer::Yes);
            }
            if stop() {
                return Ok(Answer::Stopped);
            }
            if Instant::now() >= end {
                return Ok(Answer::Late);
            }
            if !self.is_open() {
                return Ok(Answer::NotOpen);
            }
            thread::sleep(LOOK_EVERY);
        }
    }

    /// The questions still waiting for an answer, the oldest first.
    pub fn asks(&self) -> Vec<Ask> {
        let mut asks: Vec<Ask> = Vec::new();
        let there = fs::read_dir(self.asks_dir()).into_iter().flatten();
        for path in there.flatten().map(|entry| entry.path()) {
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some(ask) = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Ask>(&text).ok())
            else {
                continue;
            };
            if ask.left().is_zero() {
                // Left by an agent that was killed.
                let _tidy = Tidy(["json", "yes", "no", "tmp"].map(|e| path.with_extension(e)));
            } else if !path.with_extension("yes").exists() && !path.with_extension("no").exists() {
                asks.push(ask);
            }
        }
        asks.sort_by(|a, b| a.id.cmp(&b.id));
        asks
    }

    /// Answers a question. One nobody waits for any more is let go.
    ///
    /// # Errors
    ///
    /// Returns an error when the answer can't be written.
    pub fn answer(&self, id: &str, yes: bool) -> io::Result<()> {
        if !self.asks().iter().any(|ask| ask.id == id) {
            return Ok(());
        }
        let ending = if yes { "yes" } else { "no" };
        let path = self.asks_dir().join(format!("{id}.{ending}"));
        private(OpenOptions::new().create(true).append(true))
            .open(path)
            .map(drop)
    }
}

/// Removes files when dropped, those that are there.
struct Tidy([PathBuf; 4]);

impl Drop for Tidy {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Files made with these options are the user's alone.
fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

fn text_of(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// A request's files as they are now, to tell what a change did to them.
#[derive(Debug, Clone)]
pub struct Before {
    root: PathBuf,
    files: Vec<(PathBuf, Option<String>)>,
}

impl Before {
    /// The files with the request at `path`, relative to `root`, and its
    /// tests.
    pub fn of(root: &Path, path: &Path) -> Self {
        let mut files = vec![path.to_path_buf()];
        if path.extension().is_some_and(|e| e == "butter") {
            files.push(path.with_extension("test.js"));
        }
        Self {
            root: root.to_path_buf(),
            files: files
                .into_iter()
                .map(|file| {
                    let text = text_of(&root.join(&file));
                    (file, text)
                })
                .collect(),
        }
    }

    /// The same files, as if none had been there.
    #[must_use]
    pub fn none(mut self) -> Self {
        for (_, text) in &mut self.files {
            *text = None;
        }
        self
    }

    /// What is different now. Empty when a file is too large to keep.
    pub fn changes(self) -> Vec<FileChange> {
        let mut changes = Vec::new();
        for (file, before) in self.files {
            let after = text_of(&self.root.join(&file));
            if [&before, &after]
                .iter()
                .any(|text| text.as_ref().is_some_and(|t| t.len() > FILE))
            {
                return Vec::new();
            }
            if before != after {
                changes.push(FileChange {
                    path: crate::history::slash_path(&file),
                    before,
                    after,
                });
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    fn live() -> (tempfile::TempDir, Live) {
        let dir = tempfile::tempdir().unwrap();
        let live = Live::new(&dir.path().join("state/agents.json"), dir.path());
        (dir, live)
    }

    fn ask() -> Ask {
        Ask {
            id: String::new(),
            until: 0,
            agent: "Claude Code".into(),
            item: Item::default(),
            environment: Some("staging".into()),
            url: "https://staging.test/orders".into(),
            headers: Vec::new(),
            body: String::new(),
        }
    }

    /// Asks, and answers once the question is there.
    fn asked(live: &Live, answer: impl FnOnce(&Live, &str)) -> Answer {
        thread::scope(|scope| {
            let asking = scope.spawn(|| live.ask(ask(), WAIT, || false).unwrap());
            loop {
                if let Some(ask) = live.asks().first() {
                    assert!(ask.left() > Duration::from_secs(5));
                    answer(live, &ask.id);
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            asking.join().unwrap()
        })
    }

    fn left(live: &Live) -> usize {
        fs::read_dir(live.asks_dir()).unwrap().count()
    }

    #[test]
    fn a_question_is_answered_once_and_leaves_nothing() {
        let (_dir, live) = live();
        let _open = live.open().unwrap();
        for (yes, answer) in [(true, Answer::Yes), (false, Answer::No)] {
            assert_eq!(
                asked(&live, |live, id| live.answer(id, yes).unwrap()),
                answer
            );
            assert_eq!(left(&live), 0);
        }
        // An answer nobody waits for doesn't stay to be found.
        live.answer("0000000000000-000000", true).unwrap();
        assert_eq!(left(&live), 0);
    }

    #[test]
    fn nobody_waits_when_no_app_is_open() {
        let (_dir, live) = live();
        let started = Instant::now();
        assert_eq!(live.ask(ask(), WAIT, || false).unwrap(), Answer::NotOpen);
        let (one, two) = (live.open().unwrap(), live.open().unwrap());
        drop(one);
        assert!(live.is_open());
        // Closed while it waits.
        assert_eq!(asked(&live, |_, _| drop(two)), Answer::NotOpen);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn no_answer_is_a_no() {
        let (_dir, live) = live();
        let _open = live.open().unwrap();
        let wait = Duration::from_millis(100);
        assert_eq!(live.ask(ask(), wait, || false).unwrap(), Answer::Late);
        assert_eq!(live.ask(ask(), WAIT, || true).unwrap(), Answer::Stopped);
        assert_eq!(left(&live), 0);
        // One left behind goes when its time is over.
        let old = serde_json::to_string(&ask()).unwrap();
        fs::write(live.asks_dir().join("1.json"), old).unwrap();
        assert_eq!(live.asks(), []);
        assert_eq!(left(&live), 0);
    }

    #[test]
    fn the_activity_is_kept_private_and_short() {
        let (_dir, live) = live();
        for n in 0..=MOST {
            let item = Item {
                name: n.to_string(),
                ..Item::default()
            };
            let did = Did::Refused {
                environment: None,
                why: "no".into(),
                answer: None,
            };
            live.add("Codex", item, did).unwrap();
        }
        let all = live.activity();
        assert_eq!(all.len(), KEPT);
        assert_eq!(all[0].item.name, MOST.to_string());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&live.dir.join(ACTIVITY)), 0o600);
            assert_eq!(mode(&live.dir), 0o700);
        }
        live.clear().unwrap();
        assert_eq!(live.activity(), []);
    }

    #[test]
    fn a_change_is_undone_unless_the_file_changed_again() {
        let (dir, live) = live();
        let (request, tests) = (dir.path().join("a.butter"), dir.path().join("a.test.js"));
        fs::write(&request, "one\n").unwrap();
        let change = |what: &str| {
            let before = Before::of(dir.path(), Path::new("a.butter"));
            fs::write(&request, what).unwrap();
            fs::write(&tests, "test\n").unwrap();
            let did = Did::Changed {
                what: Changed::Tests,
                files: before.changes(),
                undone: false,
            };
            live.add("Codex", Item::default(), did).unwrap();
            live.activity()[0].id.clone()
        };
        let id = change("two\n");
        live.undo(&id, dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&request).unwrap(), "one\n");
        assert!(!tests.exists());
        assert!(live.undo(&id, dir.path()).is_err());

        let id = change("three\n");
        fs::write(&tests, "mine\n").unwrap();
        let why = live.undo(&id, dir.path()).unwrap_err();
        assert_eq!(why, "a.test.js has changed since");
        assert_eq!(fs::read_to_string(&request).unwrap(), "three\n");
    }
}
