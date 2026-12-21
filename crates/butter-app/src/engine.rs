//! Sending requests from the app.
//!
//! The HTTP engine is async on tokio, so it runs on a small runtime of its
//! own. Preparing a request reads files and may ask the system keyring for
//! secrets, so that runs on the runtime's blocking threads. The UI awaits
//! the task and can abort it to cancel.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use butter_core::capture;
use butter_core::collection::Collection;
use butter_core::http::{Client, Exchange, HttpRequest, Options, SendError};
use butter_core::local::LocalSettings;
use butter_core::model::Request;
use butter_core::prepare::{Context, prepare};
use butter_core::secrets::{self, MemoryStore, SecretStore};
use butter_core::snippet;
use butter_core::vars::{Source, Variables};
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
    /// Values captured from earlier responses.
    pub runtime: BTreeMap<String, String>,
    /// The collection's settings for this machine: certificates trusted and
    /// checks skipped.
    pub local: LocalSettings,
    /// The secret store, when not the collection's (in tests).
    pub secrets: Option<std::sync::Arc<dyn SecretStore>>,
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
    /// Missing variables and variables that weren't captured.
    pub warnings: Vec<String>,
    /// Post-response variables that got a value.
    pub captured: Vec<(String, String)>,
}

impl Sent {
    pub fn not_prepared(message: String) -> Self {
        Self {
            outcome: Outcome::NotPrepared(message),
            request: None,
            secrets: Vec::new(),
            warnings: Vec::new(),
            captured: Vec::new(),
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

/// Starts sending. Abort the handle to cancel.
pub fn send(job: Job) -> JoinHandle<Sent> {
    runtime().spawn(async move {
        let prepared = tokio::task::spawn_blocking(move || prepare_job(job)).await;
        let (job, mut sent) = match prepared {
            Ok(Ok(ready)) => ready,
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
        match client.send(request, &Options::default()).await {
            Ok(exchange) => {
                let folders = job.collection.folders_of(&job.path);
                let captured = capture::post_response(
                    &job.collection,
                    &folders,
                    &job.request,
                    exchange.response(),
                );
                sent.captured = captured.values;
                sent.warnings.extend(captured.warnings);
                sent.outcome = Outcome::Response(exchange);
            }
            Err(err) => sent.outcome = Outcome::NotSent(err),
        }
        sent
    })
}

/// Fills in variables and builds the request, as the command line does.
fn prepare_job(job: Job) -> Result<(Job, Sent), Box<Sent>> {
    let collection = &job.collection;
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
    let mut vars = Variables::for_request(
        collection,
        &folders,
        &job.request,
        environment,
        store.as_ref(),
    );
    if let Some(layer) = vars.layer_mut(&Source::Runtime) {
        for (name, value) in &job.runtime {
            layer.set(name, value, false);
        }
    }
    let context = Context {
        collection,
        folders: &folders,
    };
    let prepared = prepare(&job.request, context, &vars)
        .map_err(|err| Box::new(Sent::not_prepared(capitalized(&err.to_string()))))?;
    // Read the certificates here, off the network threads.
    client();
    let sent = Sent {
        outcome: Outcome::NotPrepared(String::new()),
        request: Some(prepared.request),
        secrets: prepared.secrets,
        warnings: prepared.issues.iter().map(ToString::to_string).collect(),
        captured: Vec::new(),
    };
    Ok((job, sent))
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
    if let Some(layer) = vars.layer_mut(&Source::Runtime) {
        for (name, value) in &job.runtime {
            layer.set(name, value, false);
        }
    }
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
