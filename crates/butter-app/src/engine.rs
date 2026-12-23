//! Sending requests from the app.
//!
//! The HTTP engine is async on tokio, so it runs on a small runtime of its
//! own. Preparing a request reads files and may ask the system keyring for
//! secrets, and scripts run until they finish, so both run on the
//! runtime's blocking threads. The UI awaits the task and can abort it to
//! cancel; the job's cancel flag stops scripts that are running.
//!
//! A collection run goes on a thread of its own, with a small runtime of
//! its own: its scripts block while they run, and a run can be long. It
//! keeps each send in the history as it goes and tells the UI through a
//! channel.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use butter_core::collection::{Collection, Node};
use butter_core::history::{Record, RunRecord, RunResult, RunSummary, Store};
use butter_core::http::{Client, Exchange, HttpRequest, Options, SendError};
use butter_core::local::LocalSettings;
use butter_core::model::Request;
use butter_core::prepare::Context;
use butter_core::runner::{self, Event, Ran, RanResult, Runner, Totals};
use butter_core::script::{Limits, Phase};
use butter_core::secrets::{self, MemoryStore, SecretStore};
use butter_core::sending::{self, Memory, NotReady, Ready, Report, Scripts};
use butter_core::snippet;
use butter_core::vars::Variables;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

/// What is needed to send one request.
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
    /// Set to stop the request's scripts.
    pub cancel: Arc<AtomicBool>,
    /// Whether the Python scripts run.
    pub python: PythonRun,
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
    /// The request as prepared, before the engine added its own headers.
    pub request: Option<HttpRequest>,
    /// Secret values in the request, to hide wherever it is shown.
    pub secrets: Vec<String>,
    /// Missing variables, variables that weren't captured, and scripts
    /// that failed.
    pub warnings: Vec<String>,
    /// What the scripts did, and the post-response variables captured.
    pub report: Report,
}

impl Sent {
    pub fn not_prepared(message: String) -> Self {
        Self {
            outcome: Outcome::NotPrepared(message),
            request: None,
            secrets: Vec::new(),
            warnings: Vec::new(),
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

/// The client, made on first use: reading the system's certificates takes a
/// moment.
fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(Client::new)
}

/// Starts sending. Abort the handle to cancel, and set the job's cancel
/// flag to stop its scripts.
pub fn send(job: Job) -> JoinHandle<Sent> {
    runtime().spawn(async move {
        let prepared = tokio::task::spawn_blocking(move || prepare_job(job)).await;
        let (mut job, scripts, ready, mut sent) = match prepared {
            Ok(Ok(ready)) => *ready,
            Ok(Err(sent)) => return *sent,
            Err(err) => return Sent::not_prepared(format!("preparing the request failed: {err}")),
        };
        let request = sent
            .request
            .as_ref()
            .expect("a prepared send has its request");
        let (client, problems) = job
            .local
            .configure(&job.collection.root, client(), || match &job.secrets {
                Some(store) => Box::new(std::sync::Arc::clone(store)),
                None => secrets::open(&job.collection.root),
            });
        sent.warnings.extend(problems);
        sent.secrets.extend(client.proxies().secrets());
        let exchange = match client
            .send(request, &ready.options(&Options::default()))
            .await
        {
            Ok(exchange) => exchange,
            Err(err) => {
                sent.outcome = Outcome::NotSent(err);
                return sent;
            }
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
    })
}

impl Sent {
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
            request: ran.request,
            secrets: ran.secrets,
            warnings,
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
    pub settings: runner::Settings,
    /// The data file's name, when one is used.
    pub data_file: Option<String>,
    /// Where each send is kept, when sends are kept.
    pub history: Option<Store>,
    /// The id the run's sends are kept under.
    pub run_id: String,
    pub python: PythonRun,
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
    let open_store = || -> Box<dyn SecretStore> {
        match &job.secrets {
            Some(store) => Box::new(Arc::clone(store)),
            None => secrets::open(&collection.root),
        }
    };
    let store: Box<dyn SecretStore> = match environment {
        Some(env) if job.secrets.is_some() || env.variables.iter().any(|v| v.secret) => {
            open_store()
        }
        _ => Box::new(MemoryStore::new()),
    };
    let (client, problems) = job.local.configure(&collection.root, client(), open_store);
    for problem in problems {
        tx.send_blocking(RunUpdate::Warning(capitalized(&problem)))
            .ok();
    }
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
                let result = Box::new(RunResult::new(&ran, entry));
                results.push((*result).clone());
                RunUpdate::Done {
                    sent: Arc::new(Sent::from_ran(*ran)),
                    result,
                }
            }
        };
        tx.send_blocking(update).ok();
    }));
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
                &totals,
            ),
            iterations: job.settings.iterations,
            delay_ms: u64::try_from(job.settings.delay.as_millis()).unwrap_or(u64::MAX),
            bail: job.settings.bail,
            data_file: job.data_file.clone(),
            partial: job.settings.only.is_some(),
            results,
        };
        if let Err(err) = store.add_run(&record, &collection.root) {
            log::warn!("can't keep the run in the history: {err}");
        }
    }
    tx.send_blocking(RunUpdate::Finished(totals)).ok();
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
type Prepared = (Job, Scripts, Ready, Sent);

/// Runs the pre-request scripts and builds the request, as the command
/// line does.
fn prepare_job(mut job: Job) -> Result<Box<Prepared>, Box<Sent>> {
    let mut report = Report::default();
    let result = with_send(&mut job, |send, memory| {
        let scripts = send.scripts();
        let ready = send.before(&scripts, memory, &mut report)?;
        Ok::<_, NotReady>((scripts, ready))
    });
    let (scripts, ready) = match result {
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
    // Read the certificates here, off the network threads.
    client();
    let mut warnings: Vec<String> = ready
        .prepared
        .issues
        .iter()
        .map(ToString::to_string)
        .collect();
    warnings.extend(report.notes.iter().cloned());
    let sent = Sent {
        outcome: Outcome::NotPrepared(String::new()),
        request: Some(ready.prepared.request.clone()),
        secrets: ready.prepared.secrets.clone(),
        warnings,
        report,
    };
    Ok(Box::new((job, scripts, ready, sent)))
}

/// Calls `f` with the job as a send, and the memory it changes.
fn with_send<T>(job: &mut Job, f: impl FnOnce(&sending::Send<'_>, &mut Memory) -> T) -> T {
    let collection = Arc::clone(&job.collection);
    let environment = job
        .environment
        .as_deref()
        .and_then(|name| collection.environment(name));
    let store: Box<dyn SecretStore> = match environment {
        Some(_) if job.secrets.is_some() => Box::new(std::sync::Arc::clone(
            job.secrets.as_ref().expect("checked"),
        )),
        Some(env) if env.variables.iter().any(|v| v.secret) => secrets::open(&collection.root),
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
        Some(_) if options.show_secrets && job.secrets.is_some() => Box::new(
            std::sync::Arc::clone(job.secrets.as_ref().expect("checked")),
        ),
        Some(env) if options.show_secrets && env.variables.iter().any(|v| v.secret) => {
            secrets::open(&collection.root)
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
