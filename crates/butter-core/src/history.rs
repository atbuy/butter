//! The requests sent from a collection, kept on this machine.
//!
//! Each collection's history lives in a folder of its own under a base
//! folder the caller picks (the app uses its state folder): `index.jsonl`
//! holds one summary per line, for listing and searching without reading the
//! exchanges, and `entries/<id>.json` the request as edited and everything
//! that was sent and received.
//!
//! Secrets are never written: every value the request was told to hide is
//! masked in the URL, headers and bodies before anything reaches the disk,
//! and the request is kept as edited, with `{{variables}}` rather than their
//! values. A raw body that can't be masked, because it was compressed or
//! chunked around a secret, is left out.
//!
//! The oldest entries go once a collection has more than [`Limits::entries`]
//! of them or they take more than [`Limits::bytes`]. Bodies over
//! [`Limits::body`] are cut short.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::collection::request_file::write_atomically;
use crate::http::{ErrorKind, Exchange, Hop, SendError};
use crate::model::Request;
use crate::specification::{Elsewhere, Fit};

/// What every masked secret becomes.
pub const MASK: &str = "••••••";

/// How much history a collection keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most entries kept.
    pub entries: usize,
    /// The most bytes the entries may take on disk.
    pub bytes: u64,
    /// The most bytes kept of one body, raw or decoded.
    pub body: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: 1000,
            bytes: 200 * 1024 * 1024,
            body: 2 * 1024 * 1024,
        }
    }
}

/// One line of the index: what a list of sent requests shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// Unique, and sorts in the order the requests were sent.
    pub id: String,
    /// When the request was sent, in milliseconds since 1970.
    pub time: u64,
    /// The request's file, relative to the collection, with `/` between
    /// folders.
    pub path: String,
    pub name: String,
    pub method: String,
    /// The URL the request was first sent to, secrets masked.
    pub url: String,
    /// The final status, when a response came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Why no response came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorKind>,
    /// From the first byte sent to the last received, over every hop.
    pub duration_ms: u64,
    /// The final response body's size, as decoded.
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// The entry file's size.
    pub bytes: u64,
    /// The collection run that sent it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// The AI agent that sent it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl Summary {
    pub fn sent_at(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.time)
    }
}

/// Everything kept about one send.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub summary: Summary,
    /// The request as edited when it was sent, as `.butter` text.
    pub request: String,
    pub outcome: Outcome,
    /// Missing variables and the like, as shown after the send.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// What the scripts did: logs, tests, variables set and errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<crate::sending::Report>,
    /// Whether a body was cut short or a raw body left out.
    #[serde(default)]
    pub shortened: bool,
}

impl Entry {
    /// The request as edited when it was sent.
    ///
    /// # Errors
    ///
    /// Returns why the kept text can't be read as a request.
    pub fn request(&self) -> Result<Request, String> {
        crate::collection::parse_butter_request(&self.request, &self.summary.name)
    }

    /// Whether only the start of the final response's body was kept, by a
    /// store with these limits.
    pub fn body_was_cut(&self, limits: &Limits) -> bool {
        // A body is cut to the limit exactly.
        self.shortened
            && matches!(&self.outcome, Outcome::Response(exchange)
                if exchange.response().body.len() == limits.body)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Response(Exchange),
    NotSent(SendError),
}

/// A send to keep.
pub struct Record<'a> {
    /// The request's file, relative to the collection.
    pub path: &'a Path,
    /// The request as edited when it was sent.
    pub request: &'a Request,
    pub environment: Option<&'a str>,
    pub outcome: Result<&'a Exchange, &'a SendError>,
    /// The values to mask.
    pub secrets: &'a [String],
    pub warnings: &'a [String],
    /// What the scripts did, when any ran.
    pub scripts: Option<&'a crate::sending::Report>,
    /// The collection run sending it, from [`Store::new_run_id`].
    pub run: Option<&'a str>,
    /// The AI agent sending it.
    pub agent: Option<&'a str>,
}

/// A collection run, as a list of sent requests shows it: one line of
/// `runs.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Unique, and sorts in the order the runs started.
    pub id: String,
    /// When the run started, in milliseconds since 1970.
    pub time: u64,
    /// The folder run, relative to the collection with `/` between
    /// folders; empty for the whole collection.
    pub path: String,
    /// The folder's or the collection's name.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    pub rounds: usize,
    pub passed: usize,
    pub failed: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub not_run: usize,
    #[serde(default)]
    pub tests_passed: usize,
    #[serde(default)]
    pub tests_failed: usize,
    #[serde(default)]
    pub tests_skipped: usize,
    #[serde(default)]
    pub assertions_passed: usize,
    #[serde(default)]
    pub assertions_failed: usize,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<crate::runner::Stopped>,
}

impl RunSummary {
    /// The summary of run `id`, started at `time`, of the folder at `path`
    /// (empty for the collection) called `name`, from its totals.
    pub fn new(
        id: &str,
        time: SystemTime,
        path: &Path,
        name: &str,
        environment: Option<&str>,
        rounds: usize,
        totals: &crate::runner::Totals,
    ) -> Self {
        Self {
            id: id.to_owned(),
            time: millis_since_1970(time),
            path: slash_path(path),
            name: name.to_owned(),
            environment: environment.map(str::to_owned),
            rounds,
            passed: totals.passed,
            failed: totals.failed,
            skipped: totals.skipped,
            not_run: totals.not_run,
            tests_passed: totals.tests_passed,
            tests_failed: totals.tests_failed,
            tests_skipped: totals.tests_skipped,
            assertions_passed: totals.assertions_passed,
            assertions_failed: totals.assertions_failed,
            duration_ms: u64::try_from(totals.elapsed.as_millis()).unwrap_or(u64::MAX),
            stopped: totals.stopped,
        }
    }

    pub fn started_at(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.time)
    }
}

fn one() -> usize {
    1
}

/// Everything kept about a collection run: how it was set up and how each
/// request went. The sends themselves are history entries of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub summary: RunSummary,
    /// Rounds asked for, when there was no data file.
    pub iterations: usize,
    #[serde(default)]
    pub delay_ms: u64,
    /// How many requests were on their way at the same time.
    #[serde(default = "one")]
    pub at_once: usize,
    /// Whether the run stopped on the first failure.
    #[serde(default)]
    pub bail: bool,
    /// The data file's name, when one was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_file: Option<String>,
    /// Whether only some requests ran, such as the ones that failed before.
    #[serde(default)]
    pub partial: bool,
    pub results: Vec<RunResult>,
}

impl RunResult {
    /// How `ran` went, its history entry `entry`, with secrets masked.
    pub fn new(ran: &crate::runner::Ran, entry: Option<String>) -> Self {
        use crate::runner::RanResult;
        let secrets = sorted_secrets(&ran.secrets);
        let mask = |text: &str| crate::vars::mask_secrets(text, &secrets, MASK);
        let (status, error, duration) = match &ran.result {
            RanResult::Response(exchange) => (
                Some(exchange.response().status),
                None,
                exchange.total_time(),
            ),
            RanResult::Skipped => (None, None, Duration::ZERO),
            RanResult::NotPrepared(message) => (None, Some(mask(message)), Duration::ZERO),
            RanResult::NotSent(err) => (
                None,
                Some(mask(&err.message)),
                err.hops.iter().map(|h| h.timing.total).sum(),
            ),
        };
        let (assertions_passed, assertions_failed) = ran.assertion_counts();
        Self {
            iteration: ran.iteration,
            path: slash_path(&ran.file),
            name: ran.name.clone(),
            method: ran.method.clone(),
            verdict: ran.verdict(),
            status,
            error,
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            tests_passed: ran.report.passed(),
            tests_failed: ran.report.failed(),
            tests_skipped: ran.report.skipped(),
            assertions_passed,
            assertions_failed,
            elsewhere: ran
                .report
                .elsewhere
                .iter()
                .map(Elsewhere::in_short)
                .collect(),
            entry,
        }
    }
}

/// A path relative to the collection, with `/` between folders.
pub(crate) fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn millis_since_1970(time: SystemTime) -> u64 {
    u64::try_from(
        time.duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

/// How one request of a run went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunResult {
    /// The round, counted from 0.
    pub iteration: usize,
    /// The request's file, relative to the collection, with `/`.
    pub path: String,
    pub name: String,
    pub method: String,
    pub verdict: crate::runner::Verdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Why no response came, or why the request wasn't sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub duration_ms: u64,
    #[serde(default)]
    pub tests_passed: usize,
    #[serde(default)]
    pub tests_failed: usize,
    #[serde(default)]
    pub tests_skipped: usize,
    #[serde(default)]
    pub assertions_passed: usize,
    #[serde(default)]
    pub assertions_failed: usize,
    /// How it compares with other environments, when it was compared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<Fit>,
    /// The history entry of the send, when it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

/// The name of a collection's own folder among Butter's files.
pub(crate) fn folder_name(root: &Path) -> String {
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    let digest = Sha256::digest(root.to_string_lossy().as_bytes());
    crate::auth::hex(&digest[..8])
}

/// The history of one collection.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    limits: Limits,
}

impl Store {
    /// The history of the collection at `root`, kept under `base`. Nothing
    /// is written until the first entry is added.
    pub fn for_collection(base: &Path, root: &Path, limits: Limits) -> Self {
        Store {
            dir: base.join(folder_name(root)),
            limits,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Held while the indexes are changed: the app and an agent's server
    /// both keep what they send. Beside the folder, which can be removed.
    fn lock(&self) -> io::Result<fs::File> {
        if let Some(base) = self.dir.parent() {
            fs::create_dir_all(base)?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.with_extension("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn index(&self) -> PathBuf {
        self.dir.join("index.jsonl")
    }

    fn entry_path(&self, id: &str) -> PathBuf {
        self.dir.join("entries").join(format!("{id}.json"))
    }

    fn runs_index(&self) -> PathBuf {
        self.dir.join("runs.jsonl")
    }

    fn run_path(&self, id: &str) -> PathBuf {
        self.dir.join("runs").join(format!("{id}.json"))
    }

    /// An id for a run starting now, to give its sends before the run is
    /// kept with [`Store::add_run`].
    pub fn new_run_id() -> String {
        new_id(now_ms())
    }

    /// Keeps a finished run. Its sends are kept on their own, with
    /// [`Record::run`] naming it.
    ///
    /// # Errors
    ///
    /// Returns an error when the files can't be written.
    pub fn add_run(&self, run: &RunRecord, root: &Path) -> io::Result<()> {
        let _lock = self.lock()?;
        fs::create_dir_all(self.dir.join("runs"))?;
        let marker = self.dir.join("collection");
        if !marker.exists() {
            fs::write(&marker, format!("{}\n", root.display()))?;
        }
        let text = serde_json::to_string(run).map_err(io::Error::other)?;
        write_atomically(&self.run_path(&run.summary.id), &text)?;
        let mut line = serde_json::to_string(&run.summary).map_err(io::Error::other)?;
        line.push('\n');
        let mut index = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(self.runs_index())?;
        if ends_mid_line(&mut index)? {
            line.insert(0, '\n');
        }
        index.write_all(line.as_bytes())
    }

    /// The runs kept, newest first. Lines that can't be read are skipped.
    pub fn runs(&self) -> Vec<RunSummary> {
        let mut list = self.read_runs();
        list.reverse();
        list
    }

    fn read_runs(&self) -> Vec<RunSummary> {
        let Ok(file) = fs::File::open(self.runs_index()) else {
            return Vec::new();
        };
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<RunSummary>(&line).ok())
            .collect()
    }

    /// # Errors
    ///
    /// Returns an error when the run is gone or can't be read.
    pub fn load_run(&self, id: &str) -> io::Result<RunRecord> {
        let text = fs::read_to_string(self.run_path(id))?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Forgets a run and every send it made.
    ///
    /// # Errors
    ///
    /// Returns an error when the indexes can't be rewritten.
    pub fn remove_run(&self, id: &str) -> io::Result<()> {
        let _lock = self.lock()?;
        let (gone, kept): (Vec<Summary>, Vec<Summary>) = self
            .read_index()
            .into_iter()
            .partition(|s| s.run.as_deref() == Some(id));
        if !gone.is_empty() {
            self.write_index(&kept)?;
            for summary in &gone {
                remove_if_there(&self.entry_path(&summary.id))?;
            }
        }
        let runs: Vec<RunSummary> = self
            .read_runs()
            .into_iter()
            .filter(|r| r.id != id)
            .collect();
        self.write_runs(&runs)?;
        remove_if_there(&self.run_path(id))
    }

    fn write_runs(&self, runs: &[RunSummary]) -> io::Result<()> {
        let mut text = String::new();
        for run in runs {
            text.push_str(&serde_json::to_string(run).map_err(io::Error::other)?);
            text.push('\n');
        }
        write_atomically(&self.runs_index(), &text)
    }

    /// Keeps a send, then drops the oldest entries over the limits.
    ///
    /// # Errors
    ///
    /// Returns an error when the files can't be written.
    pub fn add(&self, record: &Record<'_>, root: &Path) -> io::Result<Summary> {
        let summary = self.write_entry(record, root)?;
        let _lock = self.lock()?;
        self.extend_index(std::slice::from_ref(&summary))?;
        self.prune()?;
        Ok(summary)
    }

    /// Keeps many sends as [`Self::add`] does each, going through the index
    /// once for all of them. One that can't be written doesn't stop the
    /// others.
    ///
    /// # Errors
    ///
    /// Returns the last error when any of the files can't be written.
    pub fn add_all<'a>(
        &self,
        records: impl IntoIterator<Item = Record<'a>>,
        root: &Path,
    ) -> io::Result<()> {
        let mut result = Ok(());
        let mut summaries = Vec::new();
        for record in records {
            match self.write_entry(&record, root) {
                Ok(summary) => summaries.push(summary),
                Err(err) => result = Err(err),
            }
        }
        if !summaries.is_empty() {
            let _lock = self.lock()?;
            self.extend_index(&summaries)?;
            self.prune()?;
        }
        result
    }

    /// Writes the file of one send, not in the index yet.
    fn write_entry(&self, record: &Record<'_>, root: &Path) -> io::Result<Summary> {
        let now = SystemTime::now();
        let mut entry = build_entry(record, now, &self.limits);
        let entries = self.dir.join("entries");
        fs::create_dir_all(&entries)?;
        let marker = self.dir.join("collection");
        if !marker.exists() {
            fs::write(&marker, format!("{}\n", root.display()))?;
        }
        // The size is part of the entry: write it with the size it makes.
        let mut text = serde_json::to_string(&entry).map_err(io::Error::other)?;
        for _ in 0..3 {
            let bytes = text.len() as u64;
            if entry.summary.bytes == bytes {
                break;
            }
            entry.summary.bytes = bytes;
            text = serde_json::to_string(&entry).map_err(io::Error::other)?;
        }
        write_atomically(&self.entry_path(&entry.summary.id), &text)?;
        Ok(entry.summary)
    }

    /// Adds lines to the end of the index.
    fn extend_index(&self, summaries: &[Summary]) -> io::Result<()> {
        let mut lines = String::new();
        for summary in summaries {
            lines.push_str(&serde_json::to_string(summary).map_err(io::Error::other)?);
            lines.push('\n');
        }
        let mut index = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(self.index())?;
        // A line cut short, as by a crash, ends here so this one is whole.
        if ends_mid_line(&mut index)? {
            lines.insert(0, '\n');
        }
        index.write_all(lines.as_bytes())
    }

    /// The summaries, newest first. Lines that can't be read are skipped.
    pub fn list(&self) -> Vec<Summary> {
        let mut list = self.read_index();
        list.reverse();
        list
    }

    /// The summaries in the order they were added.
    fn read_index(&self) -> Vec<Summary> {
        let Ok(file) = fs::File::open(self.index()) else {
            return Vec::new();
        };
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<Summary>(&line).ok())
            .collect()
    }

    /// # Errors
    ///
    /// Returns an error when the entry is gone or can't be read.
    pub fn load(&self, id: &str) -> io::Result<Entry> {
        let text = fs::read_to_string(self.entry_path(id))?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Forgets one entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the index can't be rewritten.
    pub fn remove(&self, id: &str) -> io::Result<()> {
        let _lock = self.lock()?;
        let kept: Vec<Summary> = self
            .read_index()
            .into_iter()
            .filter(|s| s.id != id)
            .collect();
        self.write_index(&kept)?;
        remove_if_there(&self.entry_path(id))
    }

    /// Forgets every entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder can't be removed.
    pub fn clear(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn write_index(&self, summaries: &[Summary]) -> io::Result<()> {
        let mut text = String::new();
        for summary in summaries {
            text.push_str(&serde_json::to_string(summary).map_err(io::Error::other)?);
            text.push('\n');
        }
        write_atomically(&self.index(), &text)
    }

    /// Drops the oldest entries until the rest fit the limits.
    fn prune(&self) -> io::Result<()> {
        let summaries = self.read_index();
        let mut total: u64 = summaries.iter().map(|s| s.bytes).sum();
        let mut drop = 0;
        while drop < summaries.len()
            && (summaries.len() - drop > self.limits.entries || total > self.limits.bytes)
            // The newest is always kept, however big.
            && drop + 1 < summaries.len()
        {
            total -= summaries[drop].bytes;
            drop += 1;
        }
        if drop == 0 {
            return Ok(());
        }
        self.write_index(&summaries[drop..])?;
        for old in &summaries[..drop] {
            remove_if_there(&self.entry_path(&old.id))?;
        }
        // Runs go with the sends they made: those that started before the
        // oldest send kept.
        let oldest = summaries[drop].time;
        let runs = self.read_runs();
        if runs.iter().any(|r| r.time < oldest) {
            let (old, kept): (Vec<RunSummary>, Vec<RunSummary>) =
                runs.into_iter().partition(|r| r.time < oldest);
            self.write_runs(&kept)?;
            for run in &old {
                remove_if_there(&self.run_path(&run.id))?;
            }
        }
        Ok(())
    }
}

fn ends_mid_line(file: &mut fs::File) -> io::Result<bool> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The entry for a send: secrets masked, bodies capped.
fn build_entry(record: &Record<'_>, now: SystemTime, limits: &Limits) -> Entry {
    let time = u64::try_from(
        now.duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX);
    let id = new_id(time);
    let mask = Masker {
        secrets: sorted_secrets(record.secrets),
        limit: limits.body,
    };
    let mut shortened = false;
    let (outcome, status, error, hops) = match record.outcome {
        Ok(exchange) => {
            let hops = mask.hops(&exchange.hops, &mut shortened);
            let status = hops.last().map(|h| h.response.status);
            (
                Outcome::Response(Exchange { hops: hops.clone() }),
                status,
                None,
                hops,
            )
        }
        Err(err) => {
            let hops = mask.hops(&err.hops, &mut shortened);
            let masked = SendError {
                kind: err.kind,
                message: mask.text(&err.message),
                hops: hops.clone(),
                // Public: what the server shows anyone who connects.
                certificate: err.certificate.clone(),
                missing_variable: err.missing_variable,
                client_certificate_wanted: err.client_certificate_wanted.clone(),
                proxy: err.proxy.as_deref().map(|p| mask.text(p)),
            };
            (Outcome::NotSent(masked), None, Some(err.kind), hops)
        }
    };
    let first_url = hops.first().map_or_else(
        || mask.text(record.request.url.trim()),
        |h| h.request.url.clone(),
    );
    let duration: Duration = hops.iter().map(|h| h.timing.total).sum();
    // The size as received, not as kept.
    let size = match record.outcome {
        Ok(exchange) => exchange.response().body.len() as u64,
        Err(_) => 0,
    };
    let method = hops.first().map_or_else(
        || {
            record
                .request
                .method
                .map_or("GET", |m| m.as_str())
                .to_owned()
        },
        |h| h.request.method.clone(),
    );
    Entry {
        summary: Summary {
            id,
            time,
            path: slash_path(record.path),
            name: record.request.name.clone(),
            method,
            url: first_url,
            status,
            error,
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            size,
            environment: record.environment.map(str::to_owned),
            bytes: 0,
            run: record.run.map(str::to_owned),
            agent: record.agent.map(str::to_owned),
        },
        request: mask.text(&crate::butter::write::request(record.request)),
        outcome,
        warnings: record.warnings.iter().map(|w| mask.text(w)).collect(),
        scripts: record
            .scripts
            .filter(|r| {
                let said = !(r.notes.is_empty() && r.elsewhere.is_empty());
                r.ran() || said || !r.captured.is_empty()
            })
            .map(|r| r.masked(&mask.secrets, MASK)),
        shortened,
    }
}

/// An id that is unique and sorts by `time`, in milliseconds since 1970.
pub(crate) fn new_id(time: u64) -> String {
    format!("{time:013}-{}", crate::auth::random_hex(6))
}

/// The time, in milliseconds since 1970.
pub fn now_ms() -> u64 {
    millis_since_1970(SystemTime::now())
}

fn sorted_secrets(secrets: &[String]) -> Vec<String> {
    let mut secrets: Vec<String> = secrets.iter().filter(|s| !s.is_empty()).cloned().collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup();
    secrets
}

struct Masker {
    /// Longest first, so a secret that contains another is hidden whole.
    secrets: Vec<String>,
    limit: usize,
}

impl Masker {
    fn text(&self, text: &str) -> String {
        crate::vars::mask_secrets(text, &self.secrets, MASK)
    }

    /// `bytes` with every secret masked, and whether there was one.
    fn bytes(&self, bytes: &[u8]) -> (Vec<u8>, bool) {
        let mut out = bytes.to_vec();
        let mut found = false;
        for secret in &self.secrets {
            let secret = secret.as_bytes();
            if out.len() < secret.len() {
                continue;
            }
            let mut masked = Vec::with_capacity(out.len());
            let mut i = 0;
            while i < out.len() {
                if out[i..].starts_with(secret) {
                    masked.extend_from_slice(MASK.as_bytes());
                    i += secret.len();
                    found = true;
                } else {
                    masked.push(out[i]);
                    i += 1;
                }
            }
            out = masked;
        }
        (out, found)
    }

    fn capped(&self, mut bytes: Vec<u8>, shortened: &mut bool) -> Vec<u8> {
        if bytes.len() > self.limit {
            bytes.truncate(self.limit);
            *shortened = true;
        }
        bytes
    }

    fn headers(&self, headers: &[(String, String)]) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(n, v)| (n.clone(), self.text(v)))
            .collect()
    }

    fn hops(&self, hops: &[Hop], shortened: &mut bool) -> Vec<Hop> {
        hops.iter().map(|hop| self.hop(hop, shortened)).collect()
    }

    fn hop(&self, hop: &Hop, shortened: &mut bool) -> Hop {
        let mut hop = hop.clone();
        hop.request.url = self.text(&hop.request.url);
        hop.request.headers = self.headers(&hop.request.headers);
        let (body, _) = self.bytes(&hop.request.body);
        hop.request.body = self.capped(body, shortened);

        hop.response.headers = self.headers(&hop.response.headers);
        hop.response.reason = self.text(&hop.response.reason);
        let decoded = std::mem::take(&mut hop.response.body);
        let (body, secret_in_body) = self.bytes(&decoded);
        hop.response.body = self.capped(body, shortened);

        let (request, _) = self.bytes(&hop.raw.request);
        hop.raw.request = self.capped(request, shortened);
        let raw = std::mem::take(&mut hop.raw.response);
        let (head, raw_body) = split_message(&raw);
        let (mut response, _) = self.bytes(head);
        if raw.len() > head.len() {
            response.extend_from_slice(b"\r\n\r\n");
        }
        // A body sent compressed or in chunks may hold a secret that masking
        // can't find: left out when the decoded body had one.
        if secret_in_body && raw_body != decoded.as_slice() {
            *shortened = true;
        } else {
            response.extend(self.bytes(raw_body).0);
        }
        hop.raw.response = self.capped(response, shortened);
        hop
    }
}

/// A message's start line and headers, and its body.
fn split_message(message: &[u8]) -> (&[u8], &[u8]) {
    match message.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(at) => (&message[..at], &message[at + 4..]),
        None => (message, &[]),
    }
}
