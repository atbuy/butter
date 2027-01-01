//! Sending requests from the app.
//!
//! The HTTP engine is async on tokio, so it runs on a small runtime of its
//! own. Preparing a request reads files and may ask the system keyring for
//! secrets, and scripts run until they finish, so both run on the
//! runtime's blocking threads. The UI awaits the task and can abort it to
//! cancel; the job's cancel flag stops scripts that are running.
//!
//! A send has two stages: everything slow that comes before the network, and
//! the sending itself. Requests sent together wait for each other between the
//! two, so that they leave at the same moment.
//!
//! A collection run goes on a thread of its own, with a small runtime of
//! its own: its scripts block while they run, and a run can be long. It
//! keeps each send in the history as it goes and tells the UI through a
//! channel.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use butter_core::collection::{Collection, Node};
use butter_core::history::{
    Entry, Outcome as Kept, Record, RunRecord, RunResult, RunSummary, Store,
};
use butter_core::http::{Client, Exchange, Options, SendError};
use butter_core::local::LocalSettings;
use butter_core::mock::Detour;
use butter_core::model::Request;
use butter_core::prepare::{Context, Reach};
use butter_core::protect::Protection;
use butter_core::runner::{self, Event, Ran, RanResult, Runner, Totals};
use butter_core::script::{Limits, Phase};
use butter_core::secrets::{self, MemoryStore, SecretStore};
use butter_core::sending::{self, Memory, NotReady, Ready, Report, Scripts};
use butter_core::snippet;
use butter_core::specification::Specifications;
use butter_core::vars::Variables;
use tokio::runtime::Runtime;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use butter_core::specification::address::{self, Address};
use butter_core::specification::sync::Changes;

use crate::api_spec;

/// What is needed to send one request.
#[derive(Clone)]
pub struct Job {
    pub collection: Arc<Collection>,
    /// The request's file, relative to the collection root.
    pub path: PathBuf,
    /// The request as edited, saved or not.
    pub request: Request,
    pub environment: Option<String>,
    /// What earlier responses and scripts set.
    pub memory: Memory,
    /// The collection's settings for this machine: certificates trusted and
    /// checks skipped.
    pub local: LocalSettings,
    /// The secret store, when not the collection's (in tests).
    pub secrets: Option<std::sync::Arc<dyn SecretStore>>,
    /// The protected environments, with those unlocked when it was sent.
    pub protection: Protection,
    /// Set to stop the request's scripts.
    pub cancel: Arc<AtomicBool>,
    /// Whether the Python scripts run.
    pub python: PythonRun,
    /// Whether it is one of several sent at once.
    pub several: bool,
    /// Takes the collection's own requests to its mock server.
    pub detour: Option<Detour>,
}

/// Whether a send's or run's Python scripts run. They aren't sandboxed, so
/// they run only once the user allowed it for the collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PythonRun {
    #[default]
    Undecided,
    Refused,
    Allowed(butter_core::python::Setup),
}

impl PythonRun {
    fn access(&self) -> sending::PythonAccess<'_> {
        match self {
            PythonRun::Undecided => sending::PythonAccess::Undecided,
            PythonRun::Refused => sending::PythonAccess::Refused,
            PythonRun::Allowed(setup) => sending::PythonAccess::Allowed(setup),
        }
    }
}

/// How a send ended.
pub enum Outcome {
    Response(Exchange),
    /// The request couldn't be made, such as a body file that is missing.
    NotPrepared(String),
    /// No response came, such as when the host can't be found.
    NotSent(SendError),
}

/// A finished send.
pub struct Sent {
    pub outcome: Outcome,
    /// Secret values in the request, to hide wherever it is shown.
    pub secrets: Vec<String>,
    /// Missing variables, variables that weren't captured, and scripts
    /// that failed.
    pub warnings: Vec<String>,
    /// Whether choosing an environment would give a missing variable a
    /// value.
    pub needs_environment: bool,
    /// What the scripts did, and the post-response variables captured.
    pub report: Report,
}

impl Sent {
    pub fn not_prepared(message: String) -> Self {
        Self {
            outcome: Outcome::NotPrepared(message),
            secrets: Vec::new(),
            warnings: Vec::new(),
            needs_environment: false,
            report: Report::default(),
        }
    }
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("butter-http")
            .enable_all()
            .build()
            .expect("the HTTP runtime starts")
    })
}

/// Runs `work` beside the requests, for what else needs the network. Abort
/// the handle to stop it.
pub fn spawn<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    runtime().spawn(work)
}

/// The client, made on first use: reading the system's certificates takes a
/// moment.
fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(Client::new)
}

/// Starts sending. Abort the handle to cancel, and set the job's cancel
/// flag to stop its scripts.
pub fn send(job: Job) -> JoinHandle<Sent> {
    send_together(vec![job]).remove(0).handle
}

/// Gets the API description at `url`, which is typed as it is, with the
/// collection's certificates and proxy when there is one.
pub fn fetch_description(url: &str, job: Option<Job>) -> JoinHandle<Result<String, String>> {
    let mut resolved = Variables::new().resolve("");
    url.trim().clone_into(&mut resolved.text);
    spawn(async move {
        let client = tokio::task::spawn_blocking(move || {
            if let Some(job) = job {
                return client_for(&job);
            }
            let mut client = client().clone();
            if let Ok(rules) = butter_core::local::system_proxies() {
                client.use_proxies(rules);
            }
            client
        })
        .await
        .map_err(|err| format!("can't start: {err}"))?;
        address::fetch(&client, &resolved).await
    })
}

/// The client with what the job's collection has set for this machine.
fn client_for(job: &Job) -> Client {
    let open_store = || open_store(&job.collection, job.secrets.as_ref(), &job.protection);
    let (client, _) = job
        .local
        .configure(&job.collection.root, client(), open_store);
    client
}

/// What [`sync_spec`] got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncedSpec {
    /// Whether it isn't what was kept before.
    pub changed: bool,
    /// How many operations the requests differ in; `None` when they follow
    /// another environment.
    pub differences: Option<usize>,
}

/// Fetches the API spec at `address` with the job's environment, and keeps
/// it as that one's copy.
pub fn sync_spec(job: Job, address: Address) -> JoinHandle<Result<SyncedSpec, String>> {
    spawn(async move {
        let stopped = |err: tokio::task::JoinError| format!("syncing stopped: {err}");
        let (job, mut address, client, url) = tokio::task::spawn_blocking(move || {
            let collection = &job.collection;
            let name = job.environment.as_deref();
            let environment = name.and_then(|name| collection.environment(name));
            let store: Box<dyn SecretStore> = match environment {
                Some(env) if env.variables.iter().any(|v| v.secret) => {
                    open_store(collection, job.secrets.as_ref(), &job.protection)
                }
                _ => Box::new(MemoryStore::new()),
            };
            let url = address.resolve(collection, name, store.as_ref())?;
            let client = client_for(&job);
            Ok::<_, String>((job, address, client, url))
        })
        .await
        .map_err(stopped)??;
        let text = address::fetch(&client, &url).await?;
        tokio::task::spawn_blocking(move || {
            let saved = address.save(&job.collection, job.environment.as_deref(), &text)?;
            let follows = !address.per_environment() || address.follows == job.environment;
            let differences = || {
                let specs = api_spec::of(&job.collection, None);
                let specification = specs.at(&address.dir)?.ok()?;
                let changes = Changes::of(&job.collection, &address.dir, specification).ok()?;
                Some(changes.list.len())
            };
            Ok(SyncedSpec {
                changed: saved.changed,
                differences: if follows { differences() } else { None },
            })
        })
        .await
        .map_err(stopped)?
    })
}

/// One of the requests sent together.
pub struct Sending {
    /// Works as [`send`]'s does.
    pub handle: JoinHandle<Sent>,
    pub moments: Arc<Moments>,
}

/// When a request left and when its response, or the lack of one, was
/// known, to draw requests sent together on one clock. Neither is set for a
/// request that couldn't be prepared.
#[derive(Default)]
pub struct Moments {
    left: OnceLock<Instant>,
    back: OnceLock<Instant>,
}

impl Moments {
    pub fn left(&self) -> Option<Instant> {
        self.left.get().copied()
    }

    pub fn back(&self) -> Option<Instant> {
        self.back.get().copied()
    }
}

/// Starts sending `jobs` together: all are prepared first, then those that
/// could be are released at the same moment. One that can't be prepared, or
/// is cancelled, doesn't hold up the others.
///
/// The result is in the order of `jobs`.
pub fn send_together(jobs: Vec<Job>) -> Vec<Sending> {
    let (preparing, prepared) = watch::channel(());
    jobs.into_iter()
        .map(|job| {
            let moments = Arc::<Moments>::default();
            let handle = runtime().spawn(send_when_all_are_ready(
                job,
                Arc::clone(&moments),
                preparing.clone(),
                prepared.clone(),
            ));
            Sending { handle, moments }
        })
        .collect()
}

/// Prepares `job`, waits for the jobs sent with it, and sends it.
///
/// Each job holds a `preparing` until it is prepared, has failed or is
/// aborted, whichever way its task ends; `prepared` closes with the last.
async fn send_when_all_are_ready(
    job: Job,
    moments: Arc<Moments>,
    preparing: watch::Sender<()>,
    mut prepared: watch::Receiver<()>,
) -> Sent {
    let ready = match tokio::task::spawn_blocking(move || prepare_job(job)).await {
        Ok(Ok(ready)) => *ready,
        Ok(Err(sent)) => return *sent,
        Err(err) => return Sent::not_prepared(format!("preparing the request failed: {err}")),
    };
    drop(preparing);
    while prepared.changed().await.is_ok() {}
    send_prepared(ready, &moments).await
}

/// Sends a prepared request, then runs what follows its response.
async fn send_prepared(prepared: Prepared, moments: &Moments) -> Sent {
    let Prepared {
        mut job,
        scripts,
        ready,
        client,
        mut sent,
    } = prepared;
    // Read while the response is on its way.
    let specs = job.local.checks_responses().then(|| {
        let collection = Arc::clone(&job.collection);
        let environment = job.environment.clone();
        let also = !job.local.also_checks(&job.path).is_empty()
            || (job.several && !job.local.several_also_check().is_empty());
        tokio::task::spawn_blocking(move || {
            let environment = environment.as_deref();
            let others = also.then(|| api_spec::others(&collection, environment));
            (api_spec::of(&collection, environment), others.flatten())
        })
    });
    moments.left.get_or_init(Instant::now);
    let answering = client.detour().map(Detour::now);
    let result = client
        .send_written(
            &ready.request.url,
            &ready.prepared.request,
            &ready.options(&Options::default()),
        )
        .await;
    moments.back.get_or_init(Instant::now);
    let exchange = match result {
        Ok(exchange) => exchange,
        Err(err) => {
            sent.outcome = Outcome::NotSent(err);
            return sent;
        }
    };
    sent.report.mocked = answering.and_then(|answering| answering.of(&exchange));
    let specs = match specs {
        Some(reading) => reading.await.ok(),
        None => None,
    };
    // Post-response variables and scripts, off the network threads.
    let finished = tokio::task::spawn_blocking(move || {
        with_send(&mut job, |send, memory| {
            let warnings = send.after(
                &scripts,
                &ready.request,
                exchange.response(),
                exchange.total_time(),
                memory,
                &mut sent.report,
            );
            sent.warnings.extend(warnings);
        });
        if let Some((specs, others)) = specs {
            if let Some(others) = others {
                sent.report.elsewhere = others.check_with(
                    |name| job.local.is_also_checked(&job.path, name, job.several),
                    &job.path,
                    &job.request,
                    &exchange,
                    &sent.secrets,
                );
            }
            sent.report.assertions.extend(api_spec::check(
                &specs,
                &job.path,
                &job.request,
                &ready.prepared.request.url,
                exchange.response(),
            ));
        }
        sent.warnings.extend(script_warnings(&sent.report));
        sent.outcome = Outcome::Response(exchange);
        sent
    })
    .await;
    finished.unwrap_or_else(|err| {
        Sent::not_prepared(format!(
            "the post-response scripts stopped unexpectedly: {err}"
        ))
    })
}

impl Sent {
    /// A send kept in the history, its secrets masked when it was.
    pub fn from_history(entry: Entry) -> Self {
        Self {
            outcome: match entry.outcome {
                Kept::Response(exchange) => Outcome::Response(exchange),
                Kept::NotSent(err) => Outcome::NotSent(err),
            },
            secrets: Vec::new(),
            warnings: entry.warnings,
            needs_environment: false,
            report: entry.scripts.unwrap_or_default(),
        }
    }

    /// What the response panel shows of one request of a run.
    pub fn from_ran(ran: Ran) -> Self {
        let mut warnings = ran.warnings;
        warnings.extend(ran.report.notes.iter().cloned());
        warnings.extend(script_warnings(&ran.report));
        let outcome = match ran.result {
            RanResult::Response(exchange) => Outcome::Response(exchange),
            RanResult::Skipped => {
                Outcome::NotPrepared("A pre-request script skipped this request".to_owned())
            }
            RanResult::NotPrepared(message) => {
                let message = match ran.report.errors().next() {
                    Some((_, error)) => format!("The pre-request script failed: {error}"),
                    None => capitalized(&message),
                };
                Outcome::NotPrepared(message)
            }
            RanResult::NotSent(err) => Outcome::NotSent(err),
        };
        Self {
            outcome,
            secrets: ran.secrets,
            warnings,
            needs_environment: ran.needs_environment,
            report: ran.report,
        }
    }
}

/// What is needed to run a folder or the collection.
pub struct RunJob {
    pub collection: Arc<Collection>,
    /// The folder to run, relative to the collection; empty for all of it.
    pub start: PathBuf,
    /// The folder's or the collection's name, for the history.
    pub name: String,
    pub environment: Option<String>,
    /// What earlier responses and scripts set.
    pub memory: Memory,
    pub local: LocalSettings,
    /// The secret store, when not the collection's (in tests).
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// The protected environments, with those unlocked when it started.
    pub protection: Protection,
    pub settings: runner::Settings,
    /// The data file's name, when one is used.
    pub data_file: Option<String>,
    /// Where each send is kept, when sends are kept.
    pub history: Option<Store>,
    /// The id the run's sends are kept under.
    pub run_id: String,
    pub python: PythonRun,
    /// As [`Job::detour`].
    pub detour: Option<Detour>,
}

/// What a run tells the UI as it goes.
pub enum RunUpdate {
    /// The request at `index` of round `iteration` is on its way.
    Sending {
        iteration: usize,
        index: usize,
    },
    /// A request finished: what to show, and how it went. The result names
    /// the send's history entry when it was kept.
    Done {
        /// Its place in its round.
        index: usize,
        sent: Arc<Sent>,
        result: Box<RunResult>,
    },
    /// Something about the whole run, such as a certificate that can't be
    /// used.
    Warning(String),
    Finished(Totals),
}

/// A run under way.
pub struct RunHandle {
    cancel: Arc<AtomicBool>,
}

impl RunHandle {
    /// Stops the run: the request on its way and any script running.
    pub fn stop(&self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Starts a run on a thread of its own.
pub fn run(job: RunJob) -> (RunHandle, async_channel::Receiver<RunUpdate>) {
    let (tx, rx) = async_channel::unbounded();
    let cancel = Arc::new(AtomicBool::new(false));
    let handle = RunHandle {
        cancel: Arc::clone(&cancel),
    };
    let spawned = std::thread::Builder::new()
        .name("butter-run".into())
        .spawn({
            let tx = tx.clone();
            move || run_on_this_thread(&job, &cancel, &tx)
        });
    if let Err(err) = spawned {
        tx.try_send(RunUpdate::Warning(format!("The run can't start: {err}")))
            .ok();
        tx.try_send(RunUpdate::Finished(Totals::default())).ok();
    }
    (handle, rx)
}

fn run_on_this_thread(
    job: &RunJob,
    cancel: &Arc<AtomicBool>,
    tx: &async_channel::Sender<RunUpdate>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tx.send_blocking(RunUpdate::Warning(format!("The run can't start: {err}")))
                .ok();
            tx.send_blocking(RunUpdate::Finished(Totals::default()))
                .ok();
            return;
        }
    };
    let collection = &job.collection;
    let environment = job
        .environment
        .as_deref()
        .and_then(|name| collection.environment(name));
    let open_store = || open_store(collection, job.secrets.as_ref(), &job.protection);
    let store: Box<dyn SecretStore> = match environment {
        Some(env) if job.secrets.is_some() || env.variables.iter().any(|v| v.secret) => {
            open_store()
        }
        _ => Box::new(MemoryStore::new()),
    };
    let (mut client, problems) = job.local.configure(&collection.root, client(), open_store);
    if let Some(detour) = &job.detour {
        client.use_detour(detour.clone());
    }
    for problem in problems {
        tx.send_blocking(RunUpdate::Warning(capitalized(&problem)))
            .ok();
    }
    let specs = specs_for_run(job, tx);
    let others = (job.local.checks_responses() && job.local.also_checks_any())
        .then(|| api_spec::others(collection, job.environment.as_deref()))
        .flatten();
    let compared_with = |path: &Path, name: &str| job.local.is_also_checked(path, name, true);
    let options = Options::default();
    let runner = Runner {
        collection,
        start: &job.start,
        environment,
        secrets: store.as_ref(),
        overrides: None,
        client: &client,
        options: &options,
        limits: Limits::default(),
        settings: &job.settings,
        cancel,
        python: job.python.access(),
        reach: Reach::Everything,
        specifications: specs.as_deref(),
        others: others.as_deref(),
        compared_with: Some(&compared_with),
        check_tests: false,
        before_each: None,
    };
    let mut memory = job.memory.clone();
    let started = std::time::SystemTime::now();
    let mut results = Vec::new();
    let totals = runtime.block_on(runner.run(&mut memory, |event| {
        let update = match event {
            Event::Sending { iteration, index } => RunUpdate::Sending { iteration, index },
            Event::Warning(message) => RunUpdate::Warning(capitalized(&message)),
            Event::Done(ran) => {
                let entry = keep(job, &ran);
                let index = ran.index;
                let result = Box::new(RunResult::new(&ran, entry));
                results.push((index, (*result).clone()));
                RunUpdate::Done {
                    index,
                    sent: Arc::new(Sent::from_ran(*ran)),
                    result,
                }
            }
        };
        tx.send_blocking(update).ok();
    }));
    keep_run(job, started, results, &totals);
    tx.send_blocking(RunUpdate::Finished(totals)).ok();
}

/// Keeps a finished run in the history, when sends are kept.
fn keep_run(
    job: &RunJob,
    started: std::time::SystemTime,
    mut results: Vec<(usize, RunResult)>,
    totals: &Totals,
) {
    if job.settings.at_once > 1 {
        // They finished in any order.
        results.sort_by_key(|(index, result)| (result.iteration, *index));
    }
    if let Some(store) = &job.history
        && !results.is_empty()
    {
        let record = RunRecord {
            summary: RunSummary::new(
                &job.run_id,
                started,
                &job.start,
                &job.name,
                job.environment.as_deref(),
                job.settings.rounds(),
                totals,
            ),
            iterations: job.settings.iterations,
            delay_ms: u64::try_from(job.settings.delay.as_millis()).unwrap_or(u64::MAX),
            at_once: job.settings.at_once,
            bail: job.settings.bail,
            data_file: job.data_file.clone(),
            partial: job.settings.only.is_some(),
            results: results.into_iter().map(|(_, result)| result).collect(),
        };
        if let Err(err) = store.add_run(&record, &job.collection.root) {
            log::warn!("can't keep the run in the history: {err}");
        }
    }
}

/// The API specs a run's responses are compared with, if they are. Says why
/// one can't be read.
fn specs_for_run(
    job: &RunJob,
    tx: &async_channel::Sender<RunUpdate>,
) -> Option<Arc<Specifications>> {
    if !job.local.checks_responses() {
        return None;
    }
    let specs = api_spec::of(&job.collection, job.environment.as_deref());
    for problem in specs.problems() {
        tx.send_blocking(RunUpdate::Warning(capitalized(problem)))
            .ok();
    }
    Some(specs)
}

/// Keeps a send of a run in the history; returns its entry's id. Requests
/// that weren't sent aren't kept.
fn keep(job: &RunJob, ran: &Ran) -> Option<String> {
    let store = job.history.as_ref()?;
    let outcome = match &ran.result {
        RanResult::Response(exchange) => Ok(exchange),
        RanResult::NotSent(err) => Err(err),
        RanResult::Skipped | RanResult::NotPrepared(_) => return None,
    };
    let Some(Node::Request(entry)) = job.collection.find(&ran.file) else {
        return None;
    };
    let record = Record {
        path: &ran.file,
        request: &entry.request,
        environment: job.environment.as_deref(),
        outcome,
        secrets: &ran.secrets,
        warnings: &ran.warnings,
        scripts: Some(&ran.report),
        run: Some(&job.run_id),
        agent: None,
    };
    match store.add(&record, &job.collection.root) {
        Ok(summary) => Some(summary.id),
        Err(err) => {
            log::warn!("can't keep the request in the history: {err}");
            None
        }
    }
}

/// What a prepared send carries to the network and back.
struct Prepared {
    job: Job,
    scripts: Scripts,
    ready: Ready,
    /// With the collection's certificates and proxies for this machine.
    client: Client,
    /// What is known before the response: the outcome is still to come.
    sent: Sent,
}

/// Runs the pre-request scripts and builds the request, as the command
/// line does, and reads the certificates: everything slow that comes before
/// the network.
fn prepare_job(mut job: Job) -> Result<Box<Prepared>, Box<Sent>> {
    let mut report = Report::default();
    let result = with_send(&mut job, |send, memory| {
        let scripts = send.scripts();
        let ready = send.before(&scripts, memory, &mut report)?;
        Ok::<_, NotReady>((scripts, ready))
    });
    let (scripts, mut ready) = match result {
        Ok(found) => found,
        Err(why) => {
            let message = match &why {
                NotReady::Script(error) => format!("The pre-request script failed: {error}"),
                other => capitalized(&other.to_string()),
            };
            let mut sent = Sent::not_prepared(message);
            sent.report = report;
            return Err(Box::new(sent));
        }
    };
    let environment = job
        .environment
        .as_deref()
        .and_then(|name| job.collection.environment(name));
    if let Some(detour) = &job.detour {
        detour.pardon(&ready.request.url, &mut ready.prepared);
    }
    let mut warnings = ready.prepared.warnings(&job.collection, environment);
    let needs_environment = ready
        .prepared
        .needs_environment(&job.collection, environment);
    warnings.extend(report.notes.iter().cloned());
    let (mut client, problems) = job.local.configure(&job.collection.root, client(), || {
        open_store(&job.collection, job.secrets.as_ref(), &job.protection)
    });
    if let Some(detour) = &job.detour {
        client.use_detour(detour.clone());
    }
    warnings.extend(problems);
    let mut secrets = ready.prepared.secrets.clone();
    secrets.extend(client.proxies().secrets());
    let sent = Sent {
        outcome: Outcome::NotPrepared(String::new()),
        secrets,
        warnings,
        needs_environment,
        report,
    };
    Ok(Box::new(Prepared {
        job,
        scripts,
        ready,
        client,
        sent,
    }))
}

/// The collection's secrets, or those in `fixed`, with the ones of protected
/// environments available only as far as `protection` has them unlocked.
fn open_store(
    collection: &Collection,
    fixed: Option<&Arc<dyn SecretStore>>,
    protection: &Protection,
) -> Box<dyn SecretStore> {
    match fixed {
        Some(store) => protection.guard(Box::new(Arc::clone(store))),
        None => secrets::open_with(&collection.root, protection),
    }
}

/// Calls `f` with the job as a send, and the memory it changes.
fn with_send<T>(job: &mut Job, f: impl FnOnce(&sending::Send<'_>, &mut Memory) -> T) -> T {
    let collection = Arc::clone(&job.collection);
    let environment = job
        .environment
        .as_deref()
        .and_then(|name| collection.environment(name));
    let store: Box<dyn SecretStore> = match environment {
        Some(env) if job.secrets.is_some() || env.variables.iter().any(|v| v.secret) => {
            open_store(&collection, job.secrets.as_ref(), &job.protection)
        }
        _ => Box::new(MemoryStore::new()),
    };
    let folders = collection.folders_of(&job.path);
    let send = sending::Send {
        collection: &collection,
        folders: &folders,
        path: &job.path,
        request: &job.request,
        environment,
        secrets: store.as_ref(),
        overrides: None,
        limits: Limits::default(),
        cancel: &job.cancel,
        iteration: None,
        python: job.python.access(),
        reach: Reach::Everything,
    };
    f(&send, &mut job.memory)
}

/// A line for each script that failed, shown above the response. The Tests
/// view has these too, with every assertion and test.
fn script_warnings(report: &Report) -> Vec<String> {
    let mut lines = Vec::new();
    for (phase, error) in report.errors() {
        let what = match phase {
            Phase::PreRequest => "pre-request script",
            Phase::PostResponse => "post-response script",
            Phase::Tests => "test script",
        };
        lines.push(format!("The {what} failed: {error}"));
    }
    lines
}

/// The request of `job` written as code, with its variables as `options`
/// says. The secret store is only opened when secret values are asked for.
pub fn write_code(job: &Job, options: snippet::Options) -> Result<String, String> {
    let collection = &job.collection;
    let environment = job
        .environment
        .as_deref()
        .and_then(|name| collection.environment(name));
    let store: Box<dyn SecretStore> = match environment {
        Some(env)
            if options.show_secrets
                && (job.secrets.is_some() || env.variables.iter().any(|v| v.secret)) =>
        {
            open_store(collection, job.secrets.as_ref(), &job.protection)
        }
        _ => Box::new(MemoryStore::new()),
    };
    let folders = collection.folders_of(&job.path);
    let mut vars = Variables::for_request(
        collection,
        &folders,
        &job.request,
        environment,
        store.as_ref(),
    );
    job.memory.apply(&mut vars);
    let context = Context {
        collection,
        folders: &folders,
        reach: butter_core::prepare::Reach::Everything,
    };
    snippet::write(&job.request, context, &vars, options)
        .map_err(|err| capitalized(&err.to_string()))
}

/// The engine's messages start in lower case, to fit after a prefix.
pub fn capitalized(message: &str) -> String {
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Condvar, Mutex, mpsc};
    use std::time::Duration;

    use butter_core::model::{Body, BodyFile, Method};
    use butter_core::secrets::SecretError;

    use super::*;

    /// Long enough for a slow machine; only a failing test waits for it.
    const PATIENCE: Duration = Duration::from_secs(15);

    /// Holds up the preparation of requests that use a secret, until opened.
    #[derive(Default)]
    struct SlowStore {
        open: Mutex<bool>,
        opened: Condvar,
    }

    impl SlowStore {
        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.opened.notify_all();
        }
    }

    impl SecretStore for SlowStore {
        fn get(&self, _: &str, _: &str) -> Result<Option<String>, SecretError> {
            let open = self.open.lock().unwrap();
            let (open, _) = self
                .opened
                .wait_timeout_while(open, PATIENCE, |open| !*open)
                .unwrap();
            assert!(*open, "never opened");
            Ok(Some("pw".into()))
        }

        fn set(&self, _: &str, _: &str, _: &str) -> Result<(), SecretError> {
            Ok(())
        }

        fn delete(&self, _: &str, _: &str) -> Result<(), SecretError> {
            Ok(())
        }

        fn describe(&self) -> String {
            "a test".into()
        }
    }

    /// A server that answers only once `together` requests are waiting for
    /// an answer, so requests sent one after the other would never get one.
    /// Tells of each request's path as it arrives.
    fn serve(together: usize) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut waiting: Vec<TcpStream> = Vec::new();
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let start = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let path = start.split(' ').nth(1).unwrap().to_owned();
                waiting.push(stream);
                tx.send(path).ok();
                if waiting.len() == together {
                    for mut stream in waiting.drain(..) {
                        stream
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .unwrap();
                    }
                }
            }
        });
        (url, rx)
    }

    struct Jobs {
        _dir: tempfile::TempDir,
        collection: Arc<Collection>,
    }

    impl Jobs {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("shop");
            crate::sidebar::ui_tests::copy_dir(
                &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../butter-core/tests/fixtures/collections/shop-butter"),
                &root,
            );
            Self {
                collection: Arc::new(Collection::open(&root).unwrap()),
                _dir: dir,
            }
        }

        fn job(&self, url: String) -> Job {
            Job {
                collection: Arc::clone(&self.collection),
                path: "health.butter".into(),
                request: Request {
                    method: Some(Method::Get),
                    url,
                    ..Request::default()
                },
                environment: None,
                memory: Memory::new(),
                local: LocalSettings::default(),
                secrets: None,
                protection: Protection::in_folder(
                    &self.collection.root,
                    &self.collection.root.join(".butter/protected"),
                ),
                cancel: Arc::default(),
                python: PythonRun::Undecided,
                several: false,
                detour: None,
            }
        }

        /// A job that isn't prepared until `store` opens.
        fn slow(&self, url: String, store: &Arc<SlowStore>) -> Job {
            Job {
                environment: Some("Staging".into()),
                secrets: Some(Arc::clone(store) as Arc<dyn SecretStore>),
                ..self.job(url)
            }
        }

        /// A job whose body is a file that isn't there.
        fn broken(&self, url: String) -> Job {
            let mut job = self.job(url);
            job.request.body = Body::File(vec![BodyFile {
                path: "missing.bin".into(),
                content_type: None,
                enabled: true,
            }]);
            job
        }
    }

    fn finish(sending: Sending) -> Sent {
        runtime()
            .block_on(async { tokio::time::timeout(PATIENCE, sending.handle).await })
            .expect("still sending")
            .unwrap()
    }

    fn assert_answered(sent: &Sent) {
        match &sent.outcome {
            Outcome::Response(exchange) => assert_eq!(exchange.response().status, 204),
            Outcome::NotPrepared(why) => panic!("not prepared: {why}"),
            Outcome::NotSent(err) => panic!("not sent: {err}"),
        }
    }

    #[test]
    fn requests_sent_together_wait_until_all_are_prepared() {
        let (jobs, store) = (Jobs::new(), Arc::new(SlowStore::default()));
        let (url, arrivals) = serve(2);
        let handles = send_together(vec![
            jobs.job(format!("{url}/quick")),
            jobs.slow(format!("{url}/slow"), &store),
        ]);
        // The quick one is long prepared by now.
        assert!(arrivals.recv_timeout(Duration::from_millis(300)).is_err());
        let opened = Instant::now();
        store.open();
        let mut paths = [(); 2].map(|()| arrivals.recv_timeout(PATIENCE).unwrap());
        paths.sort();
        assert_eq!(paths, ["/quick", "/slow"]);
        for sending in handles {
            let moments = Arc::clone(&sending.moments);
            assert_answered(&finish(sending));
            assert!(moments.left().unwrap() >= opened, "it left too early");
            assert!(moments.back() > moments.left());
        }
    }

    #[test]
    fn one_that_cannot_be_prepared_does_not_hold_up_the_others() {
        let (jobs, store) = (Jobs::new(), Arc::new(SlowStore::default()));
        let (url, _arrivals) = serve(2);
        let mut handles = send_together(vec![
            jobs.job(format!("{url}/a")),
            jobs.broken(format!("{url}/broken")),
            jobs.slow(format!("{url}/b"), &store),
        ]);
        // Its error shows at once, while the others are being prepared.
        let sent = finish(handles.remove(1));
        let Outcome::NotPrepared(why) = &sent.outcome else {
            panic!("it was sent");
        };
        assert!(why.contains("missing.bin"), "{why}");
        store.open();
        for sent in handles.into_iter().map(finish) {
            assert_answered(&sent);
        }
    }

    #[test]
    fn cancelling_one_while_it_is_prepared_releases_the_others() {
        let (jobs, store) = (Jobs::new(), Arc::new(SlowStore::default()));
        let (url, arrivals) = serve(1);
        let mut handles = send_together(vec![
            jobs.job(format!("{url}/kept")),
            jobs.slow(format!("{url}/cancelled"), &store),
        ]);
        assert!(arrivals.recv_timeout(Duration::from_millis(100)).is_err());
        handles.remove(1).handle.abort();
        assert_answered(&finish(handles.remove(0)));
        store.open();
        assert_eq!(arrivals.recv_timeout(PATIENCE).as_deref(), Ok("/kept"));
        assert!(
            arrivals.recv_timeout(Duration::from_millis(100)).is_err(),
            "the cancelled one was sent"
        );
    }

    #[test]
    fn fifty_are_all_on_their_way_at_once() {
        let jobs = Jobs::new();
        let (url, _arrivals) = serve(50);
        let handles = send_together((0..50).map(|i| jobs.job(format!("{url}/{i}"))).collect());
        assert_eq!(handles.len(), 50);
        for (i, sent) in handles.into_iter().map(finish).enumerate() {
            assert_answered(&sent);
            let Outcome::Response(exchange) = &sent.outcome else {
                unreachable!()
            };
            assert_eq!(
                exchange.last().request.url,
                format!("{url}/{i}"),
                "in the jobs' order"
            );
        }
    }

    /// A run job for the health request, with a spec that knows only 200.
    fn run_health(
        jobs: &Jobs,
        url: &str,
        change: impl FnOnce(&mut RunJob),
    ) -> (Totals, Vec<String>) {
        let root = jobs.collection.root.clone();
        let spec = "openapi: 3.0.3\ninfo: { title: Shop, version: '1' }\npaths:\n  /health:\n    get:\n      responses:\n        '200': { description: OK }\n";
        std::fs::write(root.join("openapi.yaml"), spec).unwrap();
        let settings = root.join("collection.butter");
        let text = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(
            &settings,
            format!("specification = \"openapi.yaml\"\n{text}"),
        )
        .unwrap();
        let request = root.join("health.butter");
        let text = std::fs::read_to_string(&request).unwrap();
        std::fs::write(&request, text.replace("{{baseUrl}}", url)).unwrap();
        let sends = jobs.job(String::new());
        let mut job = RunJob {
            collection: Arc::new(Collection::open(&root).unwrap()),
            start: "health.butter".into(),
            name: "Health check".into(),
            environment: None,
            memory: sends.memory,
            local: sends.local,
            secrets: None,
            protection: sends.protection,
            settings: runner::Settings::default(),
            data_file: None,
            history: None,
            run_id: Store::new_run_id(),
            python: PythonRun::Undecided,
            detour: None,
        };
        change(&mut job);
        let (_handle, updates) = run(job);
        let mut warnings = Vec::new();
        while let Ok(update) = updates.recv_blocking() {
            match update {
                RunUpdate::Warning(warning) => warnings.push(warning),
                RunUpdate::Finished(totals) => return (totals, warnings),
                _ => {}
            }
        }
        panic!("the run never finished");
    }

    #[test]
    fn a_run_fails_a_request_whose_response_differs_from_the_spec() {
        // Every answer is a 204, which the spec doesn't have.
        let (url, _) = serve(1);
        let (totals, warnings) = run_health(&Jobs::new(), &url, |_| {});
        assert_eq!((totals.failed, totals.assertions_failed), (1, 1));
        assert_eq!(warnings, [""; 0]);

        let (totals, _) = run_health(&Jobs::new(), &url, |job| {
            job.local.set_checks_responses(false);
        });
        assert_eq!((totals.passed, totals.assertions_failed), (1, 0));

        // One that can't be read is told once, and nothing fails for it.
        let (totals, warnings) = run_health(&Jobs::new(), &url, |job| {
            std::fs::write(job.collection.root.join("openapi.yaml"), "a: 1").unwrap();
        });
        assert_eq!((totals.passed, warnings.len()), (1, 1), "{warnings:?}");
        assert!(warnings[0].contains("isn't an API description"));
    }
}
