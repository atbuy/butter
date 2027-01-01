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
//! With several requests at once, each starts from the values known when
//! the run started, so how one goes never depends on which other finished
//! first.
//!
//! Scripts block while they run, and so does a run of several requests at
//! once: on a runtime with other work, run this on a thread of its own.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::task::Poll;
use std::thread::Scope;
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt as _};
use serde_json::Value as Json;
use tokio::sync::{Semaphore, oneshot};

use crate::collection::{Collection, Folder, RequestEntry};
use crate::http::{Client, ErrorKind, Exchange, HttpRequest, Options, SendError};
use crate::mock::{Answered, Detour};
use crate::model::{Environment, Request};
use crate::prepare::Reach;
use crate::script::Limits;
use crate::secrets::SecretStore;
use crate::sending::{Iteration, Memory, NotReady, PythonAccess, Ready, Report, Scripts, Send};
use crate::specification::{Others, Specifications};
use crate::vars::Layer;
use crate::weak_tests;

/// One row of a data file: column names and values.
pub type Row = Vec<(String, String)>;

/// The most requests one round sends when scripts choose the next one, so
/// a script sending the run back to an earlier request can't go forever.
pub const MAX_SENDS: usize = 10_000;

/// The most requests of one run whose scripts run at the same time.
const SCRIPTS_AT_ONCE: usize = 64;

/// How a run goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// How many rounds, when there is no data file.
    pub iterations: usize,
    /// How long to wait between two requests; from one start to the next
    /// when several are sent at once.
    pub delay: Duration,
    /// How many requests are on their way at the same time. Above 1, each
    /// starts from the values known when the run started, whatever the
    /// others set, and scripts can't choose the next request.
    pub at_once: usize,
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
            at_once: 1,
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
    /// The request as its scripts left it, once a response came.
    pub sent: Option<Request>,
    pub result: RanResult,
    /// Things worth knowing that didn't stop the request.
    pub warnings: Vec<String>,
    /// Whether choosing an environment would give a missing variable a
    /// value.
    pub needs_environment: bool,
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
    /// A request with assertions or tests passes when none fails, whatever
    /// its status, unless every one was skipped; any other passes when a response came with a status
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
    pub tests_skipped: usize,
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
        self.tests_skipped += ran.report.skipped();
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

/// Which requests of a run to take, by file pattern and tag. A request is
/// taken when it matches an `include` pattern (or there are none), has one
/// of `tags` (or there are none), and matches no `exclude` pattern and has
/// none of `exclude_tags`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Patterns for request files, relative to the collection, such as
    /// `orders/**` or `**/*-admin.bru`. A pattern also takes everything in
    /// the folders it matches.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Tags, compared without case.
    pub tags: Vec<String>,
    pub exclude_tags: Vec<String>,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        self.include.is_empty()
            && self.exclude.is_empty()
            && self.tags.is_empty()
            && self.exclude_tags.is_empty()
    }

    /// Whether the run takes this request.
    pub fn takes(&self, entry: &RequestEntry) -> bool {
        let path = slash_path(&entry.path);
        let has = |tags: &[String]| {
            tags.iter().any(|tag| {
                entry
                    .request
                    .tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(tag))
            })
        };
        (self.include.is_empty() || self.include.iter().any(|p| path_matches(p, &path)))
            && !self.exclude.iter().any(|p| path_matches(p, &path))
            && (self.tags.is_empty() || has(&self.tags))
            && !has(&self.exclude_tags)
    }

    /// The request files of a run of `start` that the filter takes, in
    /// order, for [`Settings::only`].
    pub fn select(&self, collection: &Collection, start: &Path) -> Vec<PathBuf> {
        requests(collection, start, None)
            .into_iter()
            .filter(|(_, entry)| self.takes(entry))
            .map(|(_, entry)| entry.path.clone())
            .collect()
    }
}

/// A path with `/` between its parts, on every system.
fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether `pattern` matches `path` or one of the folders it is in. `*` and
/// `?` stay within one part of the path, `**` spans any number of parts.
/// A leading `./` or `/` is ignored.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim();
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    let pattern = pattern.trim_start_matches('/').trim_end_matches('/');
    if pattern.is_empty() {
        return false;
    }
    let pattern: Vec<&str> = pattern.split('/').collect();
    let parts: Vec<&str> = path.split('/').collect();
    (1..=parts.len()).any(|n| parts_match(&pattern, &parts[..n]))
}

fn parts_match(pattern: &[&str], parts: &[&str]) -> bool {
    match pattern.split_first() {
        None => parts.is_empty(),
        Some((&"**", rest)) => (0..=parts.len()).any(|skip| parts_match(rest, &parts[skip..])),
        Some((first, rest)) => parts.split_first().is_some_and(|(part, others)| {
            part_matches(first.as_bytes(), part.as_bytes()) && parts_match(rest, others)
        }),
    }
}

/// `*` and `?` within one part of a path.
fn part_matches(pattern: &[u8], text: &[u8]) -> bool {
    // The classic two-pointer match, going back to the last `*` on a miss.
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == b'?' || c == text[t] => {
                // `?` takes a whole character, not one byte of it.
                let len = if c == b'?' { utf8_len(text[t]) } else { 1 };
                p += 1;
                t += len;
            }
            _ => match star {
                Some((sp, st)) => {
                    p = sp + 1;
                    t = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

fn utf8_len(first: u8) -> usize {
    match first {
        0xF0.. => 4,
        0xE0.. => 3,
        0xC0.. => 2,
        _ => 1,
    }
}

/// Whether to compare a request with an environment.
pub type Wanted<'a> = &'a (dyn Fn(&Path, &str) -> bool + Sync);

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
    /// Whether the Python scripts run.
    pub python: PythonAccess<'a>,
    /// What the requests and their scripts may use on this computer.
    pub reach: Reach,
    /// What every response is compared with, when asked: a difference fails
    /// the request.
    pub specifications: Option<&'a Specifications>,
    /// The other environments whose API descriptions what is sent and
    /// answered is compared with too.
    pub others: Option<&'a Others>,
    /// Which of those a request is compared with, by its file and the
    /// environment's name: all of them when there is nothing to say.
    pub compared_with: Option<Wanted<'a>>,
    /// Whether to look for tests that can't fail (see [`weak_tests`]): one
    /// fails the request.
    pub check_tests: bool,
    /// Asked before each request goes, once it is prepared; an error is why
    /// it doesn't. It may take its time.
    pub before_each: Option<&'a BeforeEach<'a>>,
}

/// See [`Runner::before_each`].
pub type BeforeEach<'a> = dyn Fn(&Ran) -> Result<(), String> + Sync + 'a;

impl Runner<'_> {
    /// The requests each round sends.
    pub fn requests(&self) -> Vec<(Vec<&Folder>, &RequestEntry)> {
        requests(self.collection, self.start, self.settings.only.as_deref())
    }

    /// Sends every request, each round, telling `on` as it goes, and
    /// returns the counts. What scripts set lands in `memory`. Requests sent
    /// at once are told of as they finish, in any order.
    pub async fn run(&self, memory: &mut Memory, mut on: impl FnMut(Event)) -> Totals {
        if self.settings.at_once > 1 {
            return self.run_at_once(memory, on);
        }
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
                let place = Place {
                    folders,
                    entry,
                    index: i,
                    iteration,
                };
                let Some(ran) = self.send_one(place, memory).await else {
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

    /// The run with several requests on their way at once. They are sent
    /// from a thread of their own, and their scripts run on others, so a slow
    /// script or `on` doesn't hold up, or add to the time of, the rest.
    fn run_at_once(&self, memory: &mut Memory, mut on: impl FnMut(Event)) -> Totals {
        let started = Instant::now();
        let items = self.requests();
        let known = memory.clone();
        let environment = self.environment.map(|e| e.name.as_str());
        let mut totals = Totals::default();
        let mut finished = 0;
        let mut warned = false;
        let (tell, events) = mpsc::channel();
        std::thread::scope(|scope| {
            let (items, known) = (&items, &known);
            let sender = scope.spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(self.send_all(scope, items, known, &tell)),
                    Err(err) => {
                        let why = format!("the run can't start: {err}");
                        tell.send(Event::Warning(why)).ok();
                        Some(Stopped::Cancelled)
                    }
                }
            });
            for event in events {
                let Event::Done(ran) = &event else {
                    on(event);
                    continue;
                };
                finished += 1;
                totals.count(ran);
                memory.record(&ran.report, environment);
                let named = ran.report.control.next_request.clone();
                on(event);
                if let Some(name) = named.filter(|_| !warned) {
                    warned = true;
                    on(Event::Warning(format!(
                        "a script asked to run `{name}` next: with several requests at once, the run goes on in order"
                    )));
                }
            }
            totals.stopped = sender
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        });
        totals.not_run = items.len() * self.settings.rounds() - finished;
        totals.elapsed = started.elapsed();
        totals
    }

    /// Keeps as many requests on their way as asked until all are sent, or
    /// the run stops: then no more are, and those on their way finish.
    async fn send_all<'scope, 'env>(
        &'env self,
        scope: &'scope Scope<'scope, 'env>,
        items: &'env [(Vec<&'env Folder>, &'env RequestEntry)],
        known: &'env Memory,
        tell: &mpsc::Sender<Event>,
    ) -> Option<Stopped> {
        let count = self.settings.rounds();
        let mut places = (0..count)
            .flat_map(|round| (0..items.len()).map(move |i| (round, i)))
            .peekable();
        let scripts = Semaphore::new(SCRIPTS_AT_ONCE);
        let mut going = FuturesUnordered::new();
        let mut next_start = tokio::time::Instant::now();
        let mut stopped = None;
        loop {
            if places.peek().is_some() && self.cancel.load(Ordering::Relaxed) {
                stopped = stopped.or(Some(Stopped::Cancelled));
            }
            let room =
                stopped.is_none() && places.peek().is_some() && going.len() < self.settings.at_once;
            let now = tokio::time::Instant::now();
            if room
                && now >= next_start
                && let Some((round, index)) = places.next()
            {
                next_start = now + self.settings.delay;
                let iteration = Iteration {
                    index: round,
                    count,
                    data: self.settings.data.get(round).map_or(&[], Vec::as_slice),
                };
                tell.send(Event::Sending {
                    iteration: round,
                    index,
                })
                .ok();
                let (folders, entry) = &items[index];
                let place = Place {
                    folders,
                    entry,
                    index,
                    iteration,
                };
                going.push(self.send_among_others(scope, &scripts, place, known.clone()));
                continue;
            }
            if going.is_empty() && !room {
                return stopped;
            }
            // Looks at the cancel flag now and then while waiting to start.
            let wake = next_start.min(now + Duration::from_millis(50));
            let ran = tokio::select! {
                Some(ran) = going.next() => ran,
                () = tokio::time::sleep_until(wake), if room => continue,
            };
            let Some(ran) = ran else {
                stopped = stopped.or(Some(Stopped::Cancelled));
                continue;
            };
            if ran.report.control.stop {
                stopped = stopped.or(Some(Stopped::Script));
            } else if self.settings.bail
                && matches!(ran.verdict(), Verdict::Failed | Verdict::Unreachable)
            {
                stopped = stopped.or(Some(Stopped::Failure));
            }
            tell.send(Event::Done(Box::new(ran))).ok();
        }
    }

    /// Sends one request with its scripts, those on threads of their own.
    /// `None` when the run was cancelled while it was on its way.
    async fn send_among_others<'scope, 'env>(
        &'env self,
        scope: &'scope Scope<'scope, 'env>,
        scripts: &Semaphore,
        place: Place<'env>,
        mut memory: Memory,
    ) -> Option<Ran> {
        let (begun, mut memory) = {
            let _permit = scripts.acquire().await.ok()?;
            on_thread(scope, move || {
                let begun = self.begin(place, &mut memory);
                (begun, memory)
            })
            .await?
        };
        let begun = match begun? {
            Begun::Over(ran) => return Some(*ran),
            Begun::Ready(begun) => begun,
        };
        match self.transmit(&begun).await? {
            Ok(exchange) => {
                let _permit = scripts.acquire().await.ok()?;
                on_thread(scope, move || {
                    self.finish(place, *begun, exchange, &mut memory)
                })
                .await
            }
            Err(err) => Some(begun.not_sent(err)),
        }
    }

    /// Sends one request with its scripts. `None` when the run was
    /// cancelled while it was on its way.
    async fn send_one(&self, place: Place<'_>, memory: &mut Memory) -> Option<Ran> {
        let begun = match self.begin(place, memory)? {
            Begun::Over(ran) => return Some(*ran),
            Begun::Ready(begun) => begun,
        };
        Some(match self.transmit(&begun).await? {
            Ok(exchange) => self.finish(place, *begun, exchange, memory),
            Err(err) => begun.not_sent(err),
        })
    }

    fn send<'s>(&'s self, place: Place<'s>) -> Send<'s> {
        Send {
            collection: self.collection,
            folders: place.folders,
            path: &place.entry.path,
            request: &place.entry.request,
            environment: self.environment,
            secrets: self.secrets,
            overrides: self.overrides,
            limits: self.limits,
            cancel: self.cancel,
            iteration: Some(place.iteration),
            python: self.python,
            reach: self.reach,
        }
    }

    /// Runs a request's pre-request scripts and prepares it. `None` when the
    /// run was cancelled meanwhile.
    fn begin(&self, place: Place<'_>, memory: &mut Memory) -> Option<Begun> {
        let request = &place.entry.request;
        let send = self.send(place);
        let mut ran = Ran {
            iteration: place.iteration.index,
            index: place.index,
            name: request.name.clone(),
            file: place.entry.path.clone(),
            method: request.method.map_or("GET", |m| m.as_str()).to_owned(),
            folders: place
                .folders
                .iter()
                .filter(|f| !self.start.starts_with(&f.path))
                .map(|f| f.name.clone())
                .collect(),
            request: None,
            sent: None,
            result: RanResult::NotPrepared(String::new()),
            warnings: Vec::new(),
            needs_environment: false,
            secrets: Vec::new(),
            report: Report::default(),
        };

        let scripts = send.scripts();
        let mut ready = match send.before(&scripts, memory, &mut ran.report) {
            Ok(ready) => ready,
            // A script stopped by the cancel flag fails; the run is over.
            Err(NotReady::Script(_)) if self.cancel.load(Ordering::Relaxed) => return None,
            Err(why) => {
                ran.result = match why {
                    NotReady::Skipped => RanResult::Skipped,
                    // The report has the error and where it is.
                    NotReady::Script(_) => {
                        RanResult::NotPrepared("the pre-request script failed".to_owned())
                    }
                    other => RanResult::NotPrepared(other.to_string()),
                };
                return Some(Begun::Over(Box::new(ran)));
            }
        };
        if let Some(detour) = self.client.detour() {
            detour.pardon(&ready.request.url, &mut ready.prepared);
        }
        let prepared = &ready.prepared;
        ran.warnings
            .extend(prepared.warnings(self.collection, self.environment));
        ran.needs_environment = prepared.needs_environment(self.collection, self.environment);
        ran.secrets.clone_from(&prepared.secrets);
        ran.secrets.extend(self.client.proxies().secrets());
        ran.method.clone_from(&prepared.request.method);
        ran.request = Some(prepared.request.clone());
        Some(Begun::Ready(Box::new(OnItsWay {
            ran,
            scripts,
            ready,
        })))
    }

    /// Sends a prepared request. `None` when the run was cancelled
    /// meanwhile.
    async fn transmit(
        &self,
        begun: &OnItsWay,
    ) -> Option<Result<(Exchange, Option<Answered>), SendError>> {
        if let Some(ask) = self.before_each
            && let Err(why) = ask(&begun.ran)
        {
            if self.cancel.load(Ordering::Relaxed) {
                return None;
            }
            return Some(Err(SendError::new(ErrorKind::NotAllowed, why)));
        }
        let options = begun.ready.options(self.options);
        let Ready {
            prepared, request, ..
        } = &begun.ready;
        let answering = self.client.detour().map(Detour::now);
        let sending = self
            .client
            .send_written(&request.url, &prepared.request, &options);
        let result = unless_cancelled(sending, self.cancel).await?;
        Some(result.map(|exchange| {
            let mocked = answering.and_then(|answering| answering.of(&exchange));
            (exchange, mocked)
        }))
    }

    /// Captures values from the response, and runs the scripts after it.
    fn finish(
        &self,
        place: Place<'_>,
        begun: OnItsWay,
        (exchange, mocked): (Exchange, Option<Answered>),
        memory: &mut Memory,
    ) -> Ran {
        let OnItsWay {
            mut ran,
            scripts,
            ready,
        } = begun;
        ran.report.mocked = mocked;
        let before = self.check_tests.then(|| memory.clone());
        let warnings = self.send(place).after(
            &scripts,
            &ready.request,
            exchange.response(),
            exchange.total_time(),
            memory,
            &mut ran.report,
        );
        ran.warnings.extend(warnings);
        if let Some(before) = before {
            let examined = weak_tests::examine(
                &self.send(place),
                &ready.request,
                exchange.response(),
                exchange.total_time(),
                &before,
                weak_tests::BUDGET,
            );
            if examined.checks > 0 {
                ran.warnings.extend(examined.gaps());
                ran.report.assertions.extend(examined.assertions());
            } else if !ran.report.checked() {
                ran.warnings.push("it has no tests to check".to_owned());
            }
            ran.warnings.extend(examined.notes);
        }
        if let Some(specifications) = self.specifications {
            let sent = ran.request.as_ref().map(|r| r.url.as_str());
            match specifications.check(place.entry, sent, exchange.response()) {
                // A request without tests still counts by its status.
                Ok(checked) if checked.matches() && !ran.report.checked() => {
                    ran.warnings.extend(checked.notes);
                }
                Ok(checked) => {
                    ran.report.assertions.extend(checked.assertions());
                    ran.warnings.extend(checked.notes);
                }
                Err(_) if specifications.is_only_known() => {}
                Err(why) => ran
                    .warnings
                    .push(format!("the response isn't checked: {why}")),
            }
        }
        if let Some(others) = self.others {
            let path = &place.entry.path;
            let found = others.check_with(
                |name| self.compared_with.is_none_or(|wanted| wanted(path, name)),
                path,
                &place.entry.request,
                &exchange,
                &ran.secrets,
            );
            if others.is_counted() {
                // As above, a request without tests counts by its status.
                let checked = ran.report.checked();
                for one in &found {
                    if checked || !one.fits() {
                        ran.report.assertions.extend(one.assertions());
                    }
                    ran.warnings.extend(one.remarks());
                }
            } else {
                ran.report.elsewhere = found;
            }
        }
        ran.sent = Some(ready.request);
        ran.result = RanResult::Response(exchange);
        ran
    }
}

/// A request's place in the run.
#[derive(Clone, Copy)]
struct Place<'a> {
    folders: &'a [&'a Folder],
    entry: &'a RequestEntry,
    index: usize,
    iteration: Iteration<'a>,
}

/// A request after its pre-request scripts.
enum Begun {
    /// It won't be sent: skipped, or it can't be.
    Over(Box<Ran>),
    Ready(Box<OnItsWay>),
}

struct OnItsWay {
    ran: Ran,
    scripts: Scripts,
    ready: Ready,
}

impl OnItsWay {
    fn not_sent(self, err: SendError) -> Ran {
        Ran {
            result: RanResult::NotSent(err),
            ..self.ran
        }
    }
}

/// `work`'s result, done on a thread of its own; `None` when it panicked,
/// which `scope` passes on.
async fn on_thread<'scope, T: std::marker::Send + 'scope>(
    scope: &'scope Scope<'scope, '_>,
    work: impl FnOnce() -> T + std::marker::Send + 'scope,
) -> Option<T> {
    let (done, result) = oneshot::channel();
    scope.spawn(move || done.send(work()).ok());
    result.await.ok()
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

    #[test]
    fn paths_match_patterns() {
        let yes = [
            ("orders", "orders/list.bru"),
            ("orders/", "orders/list.bru"),
            ("./orders/*", "orders/list.bru"),
            ("orders/**", "orders/fulfilment/ship.bru"),
            ("**/ship.bru", "orders/fulfilment/ship.bru"),
            ("**/*.bru", "health.bru"),
            ("orders/*/ship.*", "orders/fulfilment/ship.butter"),
            ("*-admin.bru", "users-admin.bru"),
            ("h?alth.bru", "health.bru"),
            ("caf?.bru", "café.bru"),
            ("**", "a/b.bru"),
        ];
        for (pattern, path) in yes {
            assert!(path_matches(pattern, path), "{pattern} should match {path}");
        }
        let no = [
            ("order", "orders/list.bru"),
            ("*.bru", "orders/list.bru/x"),
            ("orders/*.bru", "orders/fulfilment/ship.bru"),
            ("", "a.bru"),
            ("h?alth.bru", "hlth.bru"),
        ];
        for (pattern, path) in no {
            assert!(
                !path_matches(pattern, path),
                "{pattern} shouldn't match {path}"
            );
        }
        // A folder pattern takes what is inside.
        assert!(path_matches("*", "orders/fulfilment/ship.bru"));
        assert!(path_matches("orders/fulfil*", "orders/fulfilment/ship.bru"));
    }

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
