//! Running a folder, or a whole collection, as one run: every request in
//! the order the tree shows them, with their scripts, tests and
//! assertions, as many rounds as asked or one for each row of a data file.
//! The app's runner and `butter run` both use it, so a run goes the same
//! way in each.
//!
//! What scripts set carries from one request to the next and from one
//! round to the next, in the [`Memory`] the caller passes. Scripts can skip
//! a request, stop the run, or choose the request that runs next.
//!
//! Scripts block while they run: on a runtime with other work, run this
//! on a thread of its own.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use serde_json::Value as Json;

use crate::collection::{Collection, Folder, RequestEntry};
use crate::http::{Client, Exchange, HttpRequest, Options, SendError};
use crate::model::Environment;
use crate::script::Limits;
use crate::secrets::SecretStore;
use crate::sending::{Iteration, Memory, NotReady, Report, Send};
use crate::vars::Layer;

/// One row of a data file: column names and values.
pub type Row = Vec<(String, String)>;

/// The most requests one round sends when scripts choose the next one, so
/// a script sending the run back to an earlier request can't go forever.
pub const MAX_SENDS: usize = 10_000;

/// How a run goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// How many rounds, when there is no data file.
    pub iterations: usize,
    /// How long to wait between two requests.
    pub delay: Duration,
    /// Stop at the first request that doesn't pass.
    pub bail: bool,
    /// A data file's rows: one round for each.
    pub data: Vec<Row>,
    /// Only these request files, such as the ones that failed last time.
    pub only: Option<Vec<PathBuf>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            iterations: 1,
            delay: Duration::ZERO,
            bail: false,
            data: Vec::new(),
            only: None,
        }
    }
}

impl Settings {
    /// How many rounds the run has: one for each data row, when there are
    /// rows.
    pub fn rounds(&self) -> usize {
        if self.data.is_empty() {
            self.iterations.max(1)
        } else {
            self.data.len()
        }
    }
}

/// What happened to one request.
#[derive(Debug)]
pub struct Ran {
    /// The round, counted from 0.
    pub iteration: usize,
    /// The request's place among the run's requests.
    pub index: usize,
    pub name: String,
    /// The request file, relative to the collection.
    pub file: PathBuf,
    pub method: String,
    /// Folder names from the run's starting folder down to the request.
    pub folders: Vec<String>,
    /// The request as prepared, when it could be.
    pub request: Option<HttpRequest>,
    pub result: RanResult,
    /// Things worth knowing that didn't stop the request.
    pub warnings: Vec<String>,
    /// Values to hide in anything shown.
    pub secrets: Vec<String>,
    /// What the request's scripts did.
    pub report: Report,
}

#[derive(Debug)]
pub enum RanResult {
    Response(Exchange),
    /// A pre-request script asked for it not to be sent.
    Skipped,
    /// The request couldn't be built, such as a missing body file.
    NotPrepared(String),
    /// No response arrived.
    NotSent(SendError),
}

/// Whether a request passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Passed,
    Failed,
    /// A script skipped it.
    Skipped,
    /// The server couldn't be reached, such as a host that isn't found.
    Unreachable,
}

impl Ran {
    /// A request with assertions or tests passes when they all do, whatever
    /// its status; any other passes when a response came with a status
    /// under 400 and no script failed.
    pub fn verdict(&self) -> Verdict {
        match &self.result {
            RanResult::Response(_) if self.report.checked() || !self.report.ok() => {
                if self.report.ok() {
                    Verdict::Passed
                } else {
                    Verdict::Failed
                }
            }
            RanResult::Response(exchange) if exchange.response().status >= 400 => Verdict::Failed,
            RanResult::Response(_) => Verdict::Passed,
            RanResult::Skipped => Verdict::Skipped,
            RanResult::NotSent(err) if err.is_network() => Verdict::Unreachable,
            RanResult::NotPrepared(_) | RanResult::NotSent(_) => Verdict::Failed,
        }
    }

    /// Assertions passed and failed.
    pub fn assertion_counts(&self) -> (usize, usize) {
        let passed = self.report.assertions.iter().filter(|a| a.passed).count();
        (passed, self.report.assertions.len() - passed)
    }
}

/// What a run tells its caller as it goes.
#[derive(Debug)]
pub enum Event {
    /// The request at `index` of round `iteration` is about to be sent.
    Sending { iteration: usize, index: usize },
    /// A request finished.
    Done(Box<Ran>),
    /// Something about the run as a whole, such as a request a script
    /// named that isn't in it.
    Warning(String),
}

/// Why a run ended before its last request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    /// A request didn't pass and the run stops on the first failure.
    Failure,
    /// A script stopped the run.
    Script,
    /// The caller stopped it.
    Cancelled,
    /// Scripts kept choosing the next request past [`MAX_SENDS`].
    TooManySends,
}

/// Counts for the end of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    pub passed: usize,
    pub failed: usize,
    /// Skipped by a script.
    pub skipped: usize,
    /// Not reached because the run stopped early.
    pub not_run: usize,
    /// Of `failed`: no response because the server couldn't be reached.
    pub unreachable: usize,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub assertions_passed: usize,
    pub assertions_failed: usize,
    pub stopped: Option<Stopped>,
    pub elapsed: Duration,
}

impl Totals {
    fn count(&mut self, ran: &Ran) {
        match ran.verdict() {
            Verdict::Passed => self.passed += 1,
            Verdict::Skipped => self.skipped += 1,
            Verdict::Failed => self.failed += 1,
            Verdict::Unreachable => {
                self.failed += 1;
                self.unreachable += 1;
            }
        }
        self.tests_passed += ran.report.passed();
        self.tests_failed += ran.report.failed();
        let (passed, failed) = ran.assertion_counts();
        self.assertions_passed += passed;
        self.assertions_failed += failed;
    }
}

/// The requests a run of `start` sends, in the order the tree shows them:
/// every request under the folder `start`, or the request file `start`
/// itself. With `only`, just those request files.
pub fn requests<'a>(
    collection: &'a Collection,
    start: &Path,
    only: Option<&[PathBuf]>,
) -> Vec<(Vec<&'a Folder>, &'a RequestEntry)> {
    collection
        .requests()
        .into_iter()
        .filter(|(_, entry)| entry.path.starts_with(start))
        .filter(|(_, entry)| only.is_none_or(|only| only.contains(&entry.path)))
        .collect()
}

/// One run, and everything it sends with.
pub struct Runner<'a> {
    pub collection: &'a Collection,
    /// The folder or request file to run, relative to the collection; empty
    /// for the whole collection.
    pub start: &'a Path,
    pub environment: Option<&'a Environment>,
    pub secrets: &'a dyn SecretStore,
    /// Values that win over every other, such as the command line's.
    pub overrides: Option<&'a Layer>,
    pub client: &'a Client,
    pub options: &'a Options,
    pub limits: Limits,
    pub settings: &'a Settings,
    /// Set from another thread to stop the run, and any script running.
    pub cancel: &'a Arc<AtomicBool>,
}

impl Runner<'_> {
    /// The requests each round sends.
    pub fn requests(&self) -> Vec<(Vec<&Folder>, &RequestEntry)> {
        requests(self.collection, self.start, self.settings.only.as_deref())
    }

    /// Sends every request, each round, telling `on` as it goes, and
    /// returns the counts. What scripts set lands in `memory`.
    pub async fn run(&self, memory: &mut Memory, mut on: impl FnMut(Event)) -> Totals {
        let started = Instant::now();
        let items = self.requests();
        let rounds = self.settings.rounds();
        let mut totals = Totals::default();
        let mut first = true;
        'rounds: for round in 0..rounds {
            let data: &[(String, String)] =
                self.settings.data.get(round).map_or(&[], Vec::as_slice);
            let iteration = Iteration {
                index: round,
                count: rounds,
                data,
            };
            let mut sent = 0;
            let mut i = 0;
            while let Some((folders, entry)) = items.get(i) {
                // Requests left after this one in this round, and in the
                // rounds after it.
                let left = items.len() - i + items.len() * (rounds - round - 1);
                if !first && !self.settings.delay.is_zero() {
                    let waited =
                        unless_cancelled(tokio::time::sleep(self.settings.delay), self.cancel)
                            .await;
                    if waited.is_none() {
                        totals.not_run += left;
                        totals.stopped = Some(Stopped::Cancelled);
                        break 'rounds;
                    }
                }
                if self.cancel.load(Ordering::Relaxed) {
                    totals.not_run += left;
                    totals.stopped = Some(Stopped::Cancelled);
                    break 'rounds;
                }
                first = false;
                on(Event::Sending {
                    iteration: round,
                    index: i,
                });
                let Some(ran) = self.send_one(folders, entry, i, iteration, memory).await else {
                    totals.not_run += left;
                    totals.stopped = Some(Stopped::Cancelled);
                    break 'rounds;
                };
                sent += 1;
                totals.count(&ran);
                let verdict = ran.verdict();
                let control = ran.report.control.clone();
                on(Event::Done(Box::new(ran)));
                let failed = matches!(verdict, Verdict::Failed | Verdict::Unreachable);
                if (self.settings.bail && failed) || control.stop {
                    totals.not_run += left - 1;
                    totals.stopped = Some(if control.stop {
                        Stopped::Script
                    } else {
                        Stopped::Failure
                    });
                    break 'rounds;
                }
                i = next_index(&items, i, control.next_request.as_deref(), &mut on);
                if sent >= MAX_SENDS {
                    on(Event::Warning(format!(
                        "stopped after {MAX_SENDS} requests: scripts kept choosing the next request"
                    )));
                    totals.stopped = Some(Stopped::TooManySends);
                    break 'rounds;
                }
            }
        }
        totals.elapsed = started.elapsed();
        totals
    }

    /// Sends one request with its scripts. `None` when the run was
    /// cancelled while it was on its way.
    async fn send_one(
        &self,
        folders: &[&Folder],
        entry: &RequestEntry,
        index: usize,
        iteration: Iteration<'_>,
        memory: &mut Memory,
    ) -> Option<Ran> {
        let request = &entry.request;
        let send = Send {
            collection: self.collection,
            folders,
            path: &entry.path,
            request,
            environment: self.environment,
            secrets: self.secrets,
            overrides: self.overrides,
            limits: self.limits,
            cancel: self.cancel,
            iteration: Some(iteration),
        };
        let mut ran = Ran {
            iteration: iteration.index,
            index,
            name: request.name.clone(),
            file: entry.path.clone(),
            method: request.method.map_or("GET", |m| m.as_str()).to_owned(),
            folders: folders
                .iter()
                .filter(|f| !self.start.starts_with(&f.path))
                .map(|f| f.name.clone())
                .collect(),
            request: None,
            result: RanResult::NotPrepared(String::new()),
            warnings: Vec::new(),
            secrets: Vec::new(),
            report: Report::default(),
        };

        let scripts = send.scripts();
        let ready = match send.before(&scripts, memory, &mut ran.report) {
            Ok(ready) => ready,
            Err(NotReady::Skipped) => {
                ran.result = RanResult::Skipped;
                return Some(ran);
            }
            // A script stopped by the cancel flag fails; the run is over.
            Err(NotReady::Script(_)) if self.cancel.load(Ordering::Relaxed) => return None,
            Err(NotReady::Script(_)) => {
                // The report has the error and where it is.
                ran.result = RanResult::NotPrepared("the pre-request script failed".to_owned());
                return Some(ran);
            }
            Err(other) => {
                ran.result = RanResult::NotPrepared(other.to_string());
                return Some(ran);
            }
        };
        let prepared = &ready.prepared;
        ran.warnings
            .extend(prepared.issues.iter().map(ToString::to_string));
        ran.secrets.clone_from(&prepared.secrets);
        ran.secrets.extend(self.client.proxies().secrets());
        ran.method.clone_from(&prepared.request.method);
        ran.request = Some(prepared.request.clone());

        let options = ready.options(self.options);
        let sending = self.client.send(&prepared.request, &options);
        let result = unless_cancelled(sending, self.cancel).await?;
        ran.result = match result {
            Ok(exchange) => {
                let warnings = send.after(
                    &scripts,
                    &ready.request,
                    exchange.response(),
                    exchange.total_time(),
                    memory,
                    &mut ran.report,
                );
                ran.warnings.extend(warnings);
                RanResult::Response(exchange)
            }
            Err(err) => RanResult::NotSent(err),
        };
        Some(ran)
    }
}

/// Where a round goes after request `i`: the request a script named, or
/// the next one.
fn next_index(
    items: &[(Vec<&Folder>, &RequestEntry)],
    i: usize,
    named: Option<&str>,
    on: &mut impl FnMut(Event),
) -> usize {
    let Some(name) = named else {
        return i + 1;
    };
    if let Some(next) = items.iter().position(|(_, e)| e.request.name == name) {
        return next;
    }
    on(Event::Warning(format!(
        "a script asked to run `{name}` next, but no request in this run has that name: the run goes on in order"
    )));
    i + 1
}

/// `future`'s output, or `None` when `cancel` is set first. The flag is
/// looked at every 50 ms.
async fn unless_cancelled<T>(future: impl Future<Output = T>, cancel: &AtomicBool) -> Option<T> {
    let mut future = std::pin::pin!(future);
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    std::future::poll_fn(|cx| {
        if cancel.load(Ordering::Relaxed) {
            return Poll::Ready(None);
        }
        if let Poll::Ready(value) = future.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }
        while tick.poll_tick(cx).is_ready() {}
        Poll::Pending
    })
    .await
}

/// Reads a data file: CSV with a header row, or JSON holding a list of
/// objects. Each row or object is one round of a run.
///
/// # Errors
///
/// Returns why the file can't be used, worded to follow its name.
pub fn read_data(path: &Path) -> Result<Vec<Row>, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("can't be read: {err}"))?;
    let is_json = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || text.trim_start().starts_with('[');
    if is_json {
        parse_json(&text)
    } else {
        parse_csv(&text)
    }
}

/// Rows from a JSON list of objects. Values that aren't text are written
/// as JSON: `42`, `true`, `{"a":1}`; `null` is empty.
///
/// # Errors
///
/// Returns why the text isn't a list of objects.
pub fn parse_json(text: &str) -> Result<Vec<Row>, String> {
    let value: Json =
        serde_json::from_str(text).map_err(|err| format!("isn't valid JSON: {err}"))?;
    let Json::Array(items) = value else {
        return Err("must hold a list of objects, one for each round".to_owned());
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| match item {
            Json::Object(fields) => Ok(fields
                .into_iter()
                .map(|(name, value)| {
                    let text = match value {
                        Json::String(text) => text,
                        Json::Null => String::new(),
                        other => other.to_string(),
                    };
                    (name, text)
                })
                .collect()),
            _ => Err(format!(
                "must hold only objects, but item {} isn't one",
                i + 1
            )),
        })
        .collect()
}

/// Rows from CSV: the first line names the columns, each line after it is
/// a row. Values may be quoted, with `""` for a quote inside; quoted
/// values may span lines. Blank lines are left out.
///
/// # Errors
///
/// Returns why the text can't be read as CSV, with the line.
pub fn parse_csv(text: &str) -> Result<Vec<Row>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let records = csv_records(text)?;
    let mut records = records
        .into_iter()
        .filter(|(_, fields)| !(fields.len() == 1 && fields[0].trim().is_empty()));
    let Some((_, header)) = records.next() else {
        return Err("is empty: its first line must name the columns".to_owned());
    };
    let header: Vec<String> = header.into_iter().map(|h| h.trim().to_owned()).collect();
    if let Some(blank) = header.iter().position(String::is_empty) {
        return Err(format!(
            "has no name for column {} on its first line",
            blank + 1
        ));
    }
    for (i, name) in header.iter().enumerate() {
        if header[..i].contains(name) {
            return Err(format!("names the column `{name}` twice"));
        }
    }
    records
        .map(|(line, fields)| {
            if fields.len() > header.len() {
                return Err(format!(
                    "has {} values on line {line}, but its first line names {} columns",
                    fields.len(),
                    header.len()
                ));
            }
            let mut row: Row = header.iter().cloned().zip(fields).collect();
            // Values missing at the end of a line are empty.
            for name in &header[row.len()..] {
                row.push((name.clone(), String::new()));
            }
            Ok(row)
        })
        .collect()
}

/// The records of a CSV text, each with the line it starts on.
fn csv_records(text: &str) -> Result<Vec<(usize, Vec<String>)>, String> {
    let mut records = Vec::new();
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut line = 1;
    let mut start = 1;
    let mut quote_line = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                '\n' => {
                    line += 1;
                    field.push('\n');
                }
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => {
                quoted = true;
                quote_line = line;
            }
            ',' => fields.push(std::mem::take(&mut field)),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                fields.push(std::mem::take(&mut field));
                records.push((start, std::mem::take(&mut fields)));
                line += 1;
                start = line;
            }
            _ => field.push(c),
        }
    }
    if quoted {
        return Err(format!(
            "opens a quote on line {quote_line} that never closes"
        ));
    }
    if !field.is_empty() || !fields.is_empty() {
        fields.push(field);
        records.push((start, fields));
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, &str)]) -> Row {
        pairs
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn csv_rows_follow_the_header() {
        let rows = parse_csv(
            "\u{feff}name,qty\r\napple,3\r\n\r\n\"pear, green\",\"say \"\"hi\"\"\"\nplum\n",
        )
        .unwrap();
        assert_eq!(
            rows,
            vec![
                row(&[("name", "apple"), ("qty", "3")]),
                row(&[("name", "pear, green"), ("qty", "say \"hi\"")]),
                row(&[("name", "plum"), ("qty", "")]),
            ]
        );
    }

    #[test]
    fn quoted_csv_values_span_lines_and_errors_name_the_line() {
        let rows = parse_csv("note,n\n\"two\nlines\",1\nlast,2").unwrap();
        assert_eq!(rows[0], row(&[("note", "two\nlines"), ("n", "1")]));
        assert_eq!(rows[1], row(&[("note", "last"), ("n", "2")]));

        assert_eq!(
            parse_csv("a,b\n1,2\n\"x\n").unwrap_err(),
            "opens a quote on line 3 that never closes"
        );
        assert_eq!(
            parse_csv("a,b\n1,2\n1,2,3\n").unwrap_err(),
            "has 3 values on line 3, but its first line names 2 columns"
        );
        assert_eq!(
            parse_csv("a,,b\n").unwrap_err(),
            "has no name for column 2 on its first line"
        );
        assert_eq!(
            parse_csv("a,a\n").unwrap_err(),
            "names the column `a` twice"
        );
        assert!(parse_csv("\n\n").unwrap_err().starts_with("is empty"));
    }

    #[test]
    fn json_rows_write_values_that_arent_text_as_json() {
        let mut rows =
            parse_json(r#"[{"name": "apple", "qty": 3, "ok": true, "tags": ["a"], "none": null}]"#)
                .unwrap();
        rows[0].sort();
        assert_eq!(
            rows,
            vec![row(&[
                ("name", "apple"),
                ("none", ""),
                ("ok", "true"),
                ("qty", "3"),
                ("tags", "[\"a\"]"),
            ])]
        );
        assert_eq!(
            parse_json(r#"{"a": 1}"#).unwrap_err(),
            "must hold a list of objects, one for each round"
        );
        assert_eq!(
            parse_json(r"[1]").unwrap_err(),
            "must hold only objects, but item 1 isn't one"
        );
    }

    #[test]
    fn rounds_follow_the_data_rows() {
        let mut settings = Settings {
            iterations: 3,
            ..Settings::default()
        };
        assert_eq!(settings.rounds(), 3);
        settings.data = vec![row(&[("a", "1")]), row(&[("a", "2")])];
        assert_eq!(settings.rounds(), 2);
        settings.data.clear();
        settings.iterations = 0;
        assert_eq!(settings.rounds(), 1);
    }
}
