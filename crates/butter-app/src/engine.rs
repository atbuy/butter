//! Sending requests from the app.
//!
//! The HTTP engine is async on tokio, so it runs on a small runtime of its
//! own. Preparing a request reads files and may ask the system keyring for
//! secrets, and scripts run until they finish, so both run on the
//! runtime's blocking threads. The UI awaits the task and can abort it to
//! cancel; the job's cancel flag stops scripts that are running.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use butter_core::collection::Collection;
use butter_core::http::{Client, Exchange, HttpRequest, Options, SendError};
use butter_core::local::LocalSettings;
use butter_core::model::Request;
use butter_core::prepare::Context;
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

/// What a prepared send carries to the network and back.
type Prepared = (Job, Scripts, Ready, Sent);

/// Runs the pre-request scripts and builds the request, as the command
/// line does.
fn prepare_job(mut job: Job) -> Result<Box<Prepared>, Box<Sent>> {
    let mut report = Report::default();
    let result = with_send(&mut job, |send, memory| {
        let scripts = send.scripts().map_err(NotReady::Scripts)?;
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
    };
    f(&send, &mut job.memory)
}

/// A line for each script after sending that failed, and the tests that
/// failed, until the response has a view of its own for them.
fn script_warnings(report: &Report) -> Vec<String> {
    let mut lines = Vec::new();
    for (phase, error) in report.errors() {
        let what = match phase {
            Phase::PreRequest => "pre-request script",
            Phase::PostResponse => "post-response script",
            Phase::Tests => "tests script",
        };
        lines.push(format!("The {what} failed: {error}"));
    }
    for test in report.tests() {
        if let Some(failure) = &test.failure {
            lines.push(format!("Test “{}” failed: {}", test.name, failure.message));
        }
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
