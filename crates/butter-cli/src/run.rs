//! `butter run`: sending a request, or every request in a folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use butter_core::collection::{Collection, Folder, RequestEntry};
use butter_core::http::{
    Client, ClientIdentity, Exchange, HttpRequest, HttpVersion, IdentityError, Options, Proxy,
    ProxyRules, SendError,
};
use butter_core::local::LocalSettings;
use butter_core::model::Environment;
use butter_core::prepare::Context;
use butter_core::script::Limits;
use butter_core::secrets::{self, MemoryStore, SecretStore};
use butter_core::sending::{Memory, NotReady, Report, Send};
use butter_core::snippet;
use butter_core::vars::{Layer, Source, Variables};

use crate::report::{self, Reporter};
use crate::{Outcome, RunArgs};

/// What happened to one request.
pub struct Ran {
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
    /// Values to hide in anything printed.
    pub secrets: Vec<String>,
    /// What the request's scripts did.
    pub report: Report,
}

pub enum RanResult {
    Response(Exchange),
    /// A pre-request script asked for it not to be sent.
    Skipped,
    /// The request couldn't be built, such as a missing body file.
    NotPrepared(String),
    /// No response arrived.
    NotSent(SendError),
}

impl Ran {
    /// How this request affects the exit code.
    pub fn outcome(&self) -> Outcome {
        match &self.result {
            // A request with assertions or tests is judged by them alone.
            RanResult::Response(_) if self.report.checked() || !self.report.ok() => {
                if self.report.ok() {
                    Outcome::Passed
                } else {
                    Outcome::Failed
                }
            }
            RanResult::Response(exchange) if exchange.response().status >= 400 => Outcome::Failed,
            RanResult::Response(_) | RanResult::Skipped => Outcome::Passed,
            RanResult::NotSent(err) if err.is_network() => Outcome::Network,
            RanResult::NotPrepared(_) | RanResult::NotSent(_) => Outcome::Failed,
        }
    }
}

/// Totals for the end of a run.
pub struct Summary {
    pub passed: usize,
    pub failed: usize,
    /// Requests not run because of `--bail` or a script.
    pub skipped: usize,
    /// Tests that passed and failed, over every request.
    pub tests_passed: usize,
    pub tests_failed: usize,
    /// Assertions that passed and failed, over every request.
    pub assertions_passed: usize,
    pub assertions_failed: usize,
    /// Broken request files, which were not run.
    pub broken: usize,
    pub elapsed: std::time::Duration,
}

pub async fn run(args: RunArgs) -> Outcome {
    let started = Instant::now();
    let plan = match Plan::load(&args) {
        Ok(plan) => plan,
        Err(message) => {
            report::usage_error(&message);
            return Outcome::Usage;
        }
    };
    if let Some(language) = args.print {
        return print_code(&plan, &args, language);
    }
    let client = match configured_client(&args, &plan.collection.root) {
        Ok(client) => client,
        Err(message) => {
            report::usage_error(&message);
            return Outcome::Usage;
        }
    };
    let options = send_options(&args);

    let collection = &plan.collection;
    let items = plan.items();
    let mut reporter = Reporter::new(&args);
    let names: Vec<&str> = items.iter().map(|(_, e)| e.request.name.as_str()).collect();
    reporter.start(
        &collection.name,
        plan.environment().map(|e| e.name.as_str()),
        &names,
    );
    let mut outcome = Outcome::Passed;
    for problem in &plan.broken {
        reporter.broken(problem);
        outcome = outcome.max(Outcome::Usage);
    }

    let secrets = plan.secret_store();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut memory = Memory::new();
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    let (mut tests_passed, mut tests_failed) = (0, 0);
    let (mut assertions_passed, mut assertions_failed) = (0, 0);
    let mut sent = 0;
    let mut i = 0;
    while let Some((folders, entry)) = items.get(i) {
        let ran = send_one(
            &plan,
            folders,
            entry,
            &client,
            &options,
            secrets.as_ref(),
            &mut memory,
            &cancel,
        )
        .await;
        sent += 1;
        let this = ran.outcome();
        if matches!(ran.result, RanResult::Skipped) {
            skipped += 1;
        } else if this == Outcome::Passed {
            passed += 1;
        } else {
            failed += 1;
        }
        tests_passed += ran.report.passed();
        tests_failed += ran.report.failed();
        let assertions = &ran.report.assertions;
        let passing = assertions.iter().filter(|a| a.passed).count();
        assertions_passed += passing;
        assertions_failed += assertions.len() - passing;
        outcome = outcome.max(this);
        reporter.request(&ran);
        let control = &ran.report.control;
        let rest = items.len() - i - 1;
        if (args.bail && this != Outcome::Passed) || control.stop {
            skipped += rest;
            break;
        }
        i = next_index(&items, i, control.next_request.as_deref());
        // A script can send the run back to an earlier request; stop once
        // it can't be going anywhere new.
        if sent >= MAX_SENDS {
            report::warning(&format!(
                "stopped after {MAX_SENDS} requests: scripts kept choosing the next request"
            ));
            break;
        }
    }
    reporter.finish(&Summary {
        passed,
        failed,
        skipped,
        tests_passed,
        tests_failed,
        assertions_passed,
        assertions_failed,
        broken: plan.broken.len(),
        elapsed: started.elapsed(),
    });
    outcome
}

/// Where a run goes after request `i`: the request a script named, or the
/// next one.
fn next_index(items: &[(Vec<&Folder>, &RequestEntry)], i: usize, named: Option<&str>) -> usize {
    let Some(name) = named else {
        return i + 1;
    };
    if let Some(next) = items.iter().position(|(_, e)| e.request.name == name) {
        return next;
    }
    report::warning(&format!(
        "a script asked to run `{name}` next, but no request in this run has that name: the run goes on in order"
    ));
    i + 1
}

/// The most requests one run sends, when scripts choose the next one.
const MAX_SENDS: usize = 10_000;

#[allow(clippy::too_many_arguments)]
async fn send_one(
    plan: &Plan,
    folders: &[&Folder],
    entry: &RequestEntry,
    client: &Client,
    options: &Options,
    secrets: &dyn SecretStore,
    memory: &mut Memory,
    cancel: &Arc<AtomicBool>,
) -> Ran {
    let collection = &plan.collection;
    let request = &entry.request;
    let send = Send {
        collection,
        folders,
        path: &entry.path,
        request,
        environment: plan.environment(),
        secrets,
        overrides: Some(&plan.overrides),
        limits: Limits::default(),
        cancel,
    };

    let mut ran = Ran {
        name: request.name.clone(),
        file: entry.path.clone(),
        method: request.method.map_or("GET", |m| m.as_str()).to_owned(),
        folders: folders
            .iter()
            .filter(|f| !plan.start.starts_with(&f.path))
            .map(|f| f.name.clone())
            .collect(),
        request: None,
        result: RanResult::NotPrepared(String::new()),
        warnings: Vec::new(),
        secrets: Vec::new(),
        report: Report::default(),
    };

    let scripts = send.scripts();
    // Scripts run here, on the run's only thread: nothing else is waiting.
    let ready = send.before(&scripts, memory, &mut ran.report);
    let ready = match ready {
        Ok(ready) => ready,
        Err(NotReady::Skipped) => {
            ran.result = RanResult::Skipped;
            return ran;
        }
        Err(NotReady::Script(_)) => {
            // The report has the error and where it is.
            ran.result = RanResult::NotPrepared("the pre-request script failed".to_owned());
            return ran;
        }
        Err(other) => {
            ran.result = RanResult::NotPrepared(other.to_string());
            return ran;
        }
    };
    let prepared = &ready.prepared;
    ran.warnings
        .extend(prepared.issues.iter().map(ToString::to_string));
    ran.secrets.clone_from(&prepared.secrets);
    ran.secrets.extend(client.proxies().secrets());
    ran.method.clone_from(&prepared.request.method);

    let result = client
        .send(&prepared.request, &ready.options(options))
        .await;
    ran.request = Some(prepared.request.clone());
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
    ran
}

/// `--print`: each request as code, in place of sending it.
fn print_code(plan: &Plan, args: &RunArgs, language: snippet::Language) -> Outcome {
    let collection = &plan.collection;
    let items = plan.items();
    // The store is only opened when secret values are asked for.
    let secrets: Box<dyn SecretStore> = if args.show_secrets {
        plan.secret_store()
    } else {
        Box::new(MemoryStore::new())
    };
    let options = snippet::Options {
        language,
        fill_variables: !args.keep_vars,
        show_secrets: args.show_secrets,
    };
    let comment = if language == snippet::Language::Fetch {
        "//"
    } else {
        "#"
    };
    let mut outcome = Outcome::Passed;
    for problem in &plan.broken {
        report::usage_error(problem);
        outcome = Outcome::Usage;
    }
    for (i, (folders, entry)) in items.iter().enumerate() {
        let request = &entry.request;
        let mut vars = Variables::for_request(
            collection,
            folders,
            request,
            plan.environment(),
            secrets.as_ref(),
        );
        vars.push(plan.overrides.clone());
        let context = Context {
            collection,
            folders,
        };
        match snippet::write(request, context, &vars, options) {
            Ok(code) => {
                if i > 0 {
                    println!();
                }
                if items.len() > 1 {
                    println!("{comment} {} ({})", request.name, entry.path.display());
                }
                print!("{code}");
            }
            Err(err) => {
                report::usage_error(&format!("{}: {err}", entry.path.display()));
                outcome = outcome.max(Outcome::Failed);
            }
        }
    }
    outcome
}

/// How each request is sent, from the options.
fn send_options(args: &RunArgs) -> Options {
    Options {
        follow_redirects: !args.no_follow,
        max_redirects: args.max_redirects,
        timeout: args.timeout,
        insecure: args.insecure,
        version: if args.http1 {
            HttpVersion::Http1
        } else {
            HttpVersion::Auto
        },
        ..Options::default()
    }
}

/// The client the options ask for: certificates, the collection's
/// settings for this machine, and the proxy.
fn configured_client(args: &RunArgs, root: &Path) -> Result<Client, String> {
    let client = client(args)?;
    let identity = client_identity(args)?;
    let client = with_local_settings(root, client, identity);
    with_proxy_options(args, client)
}

fn client(args: &RunArgs) -> Result<Client, String> {
    let mut client = Client::new();
    if let Some(path) = &args.cacert {
        let pem = fs::read(path)
            .map_err(|e| format!("can't read the certificate file {}: {e}", path.display()))?;
        client
            .add_root_certificates_pem(&pem)
            .map_err(|e| format!("can't use the certificate file {}: {e}", path.display()))?;
    }
    Ok(client)
}

/// `client` with the collection's settings for this machine: the
/// certificates trusted, the client certificates and the checks skipped.
/// `identity`, from `--cert`, is shown to every server in place of the
/// collection's client certificates.
fn with_local_settings(root: &Path, client: Client, identity: Option<ClientIdentity>) -> Client {
    let mut client = match LocalSettings::load(root) {
        Ok(mut local) => {
            if identity.is_some() {
                let hosts: Vec<String> = local
                    .client_certificates()
                    .iter()
                    .map(|c| c.host.clone())
                    .collect();
                for host in hosts {
                    local.remove_client_certificate(&host);
                }
            }
            let (client, problems) = local.configure(root, &client, || secrets::open(root));
            for problem in problems {
                report::warning(&problem);
            }
            client
        }
        Err(message) => {
            report::warning(&format!(
                "the collection's settings for this machine are left out: {message}"
            ));
            let mut client = client;
            match butter_core::local::system_proxies() {
                Ok(rules) => client.use_proxies(rules),
                Err(why) => report::warning(&format!("the system's proxy setting {why}")),
            }
            client
        }
    };
    if let Some(identity) = identity {
        client.use_client_certificate("*", identity);
    }
    client
}

/// `client` with the proxy of `--proxy`, its password from
/// `BUTTER_PROXY_PASSWORD` when the URL has none, and the hosts of
/// `--no-proxy` reached directly.
fn with_proxy_options(args: &RunArgs, mut client: Client) -> Result<Client, String> {
    let mut rules = match &args.proxy {
        Some(url) => {
            let mut proxy =
                Proxy::parse(url).map_err(|why| format!("--proxy can't be used: {why}"))?;
            if let Some(username) = proxy.username().map(str::to_owned)
                && !proxy.has_password()
            {
                let password = std::env::var("BUTTER_PROXY_PASSWORD").ok();
                proxy = proxy.with_credentials(&username, password.as_deref());
            }
            ProxyRules::all(proxy)
        }
        None => client.proxies().clone(),
    };
    if let Some(list) = &args.no_proxy {
        rules.set_bypass(list);
    }
    client.use_proxies(rules);
    Ok(client)
}

/// The client certificate of `--cert`, with its password from
/// `BUTTER_CERT_PASSWORD`.
fn client_identity(args: &RunArgs) -> Result<Option<ClientIdentity>, String> {
    let Some(cert) = &args.cert else {
        return Ok(None);
    };
    let password = std::env::var("BUTTER_CERT_PASSWORD").ok();
    ClientIdentity::read(cert, args.key.as_deref(), password.as_deref())
        .map(Some)
        .map_err(|err| match err {
            IdentityError::NeedsPassword => format!(
                "the client certificate {} needs its password: set BUTTER_CERT_PASSWORD",
                cert.display()
            ),
            other => format!(
                "can't use the client certificate {}: {other}",
                cert.display()
            ),
        })
}

/// What a run will do, worked out before anything is sent.
struct Plan {
    collection: Collection,
    /// The folder or file to run, relative to the collection.
    start: PathBuf,
    /// The chosen environment's position in the collection's list.
    environment: Option<usize>,
    overrides: Layer,
    /// Broken request files within the run, as `path:line: message`.
    broken: Vec<String>,
}

impl Plan {
    fn load(args: &RunArgs) -> Result<Self, String> {
        let target = fs::canonicalize(&args.path)
            .map_err(|_| format!("`{}` does not exist", args.path.display()))?;
        let root = Collection::find_root(&target).ok_or_else(|| {
            format!(
                "`{}` is not inside a collection: neither it nor any folder above it has a collection.butter or bruno.json file",
                args.path.display()
            )
        })?;
        let collection = Collection::open(&root).map_err(|e| e.to_string())?;
        let start = target
            .strip_prefix(&root)
            .unwrap_or(Path::new(""))
            .to_path_buf();

        let broken: Vec<String> = collection
            .problems
            .iter()
            .filter(|p| p.path.starts_with(&start))
            .map(ToString::to_string)
            .collect();
        if target.is_file() && broken.is_empty() {
            let is_request = collection.requests().iter().any(|(_, e)| e.path == start);
            if !is_request {
                return Err(format!(
                    "`{}` is not a request file{}",
                    args.path.display(),
                    if target.extension().is_some_and(|e| e == "bru") {
                        ": it holds collection, folder or environment settings"
                    } else {
                        ""
                    }
                ));
            }
        }

        let environment = match &args.env {
            None => None,
            Some(name) => Some(collection.environments.iter().position(|e| e.name.eq_ignore_ascii_case(name)).ok_or_else(|| {
                let names: Vec<&str> = collection.environments.iter().map(|e| e.name.as_str()).collect();
                if names.is_empty() {
                    format!("there is no environment `{name}`: the collection has no environments")
                } else {
                    format!(
                        "there is no environment `{name}`: choose one of {}",
                        names.join(", ")
                    )
                }
            })?),
        };

        let mut overrides = Layer::new(Source::Override);
        let env = environment.map(|i| &collection.environments[i]);
        for (name, value) in &args.env_vars {
            let secret =
                env.is_some_and(|env| env.variables.iter().any(|v| v.secret && &v.name == name));
            overrides.set(name, value, secret);
        }

        let plan = Plan {
            collection,
            start,
            environment,
            overrides,
            broken,
        };
        if plan.items().is_empty() && plan.broken.is_empty() {
            return Err(format!("`{}` holds no requests", args.path.display()));
        }
        Ok(plan)
    }

    fn environment(&self) -> Option<&Environment> {
        self.environment.map(|i| &self.collection.environments[i])
    }

    /// The requests to send, in collection order.
    fn items(&self) -> Vec<(Vec<&Folder>, &RequestEntry)> {
        self.collection
            .requests()
            .into_iter()
            .filter(|(_, entry)| entry.path.starts_with(&self.start))
            .collect()
    }

    /// Where secret values come from: only opened when the environment has secrets.
    fn secret_store(&self) -> Box<dyn SecretStore> {
        match self.environment() {
            Some(env) if env.variables.iter().any(|v| v.secret) => {
                secrets::open(&self.collection.root)
            }
            _ => Box::new(MemoryStore::new()),
        }
    }
}
