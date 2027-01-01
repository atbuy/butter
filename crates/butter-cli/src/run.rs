//! `butter run`: sending a request, or every request in a folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use butter_core::collection::{Collection, Folder, RequestEntry};
use butter_core::http::{
    Client, ClientIdentity, HttpVersion, IdentityError, Options, Proxy, ProxyRules,
};
use butter_core::local::LocalSettings;
use butter_core::model::Environment;
use butter_core::prepare::Context;
use butter_core::runner::{self, Event, Runner, Settings, Verdict};
use butter_core::script::Limits;
use butter_core::secrets::{self, MemoryStore, SecretStore};
use butter_core::sending::{Memory, PythonAccess};
use butter_core::snippet;
use butter_core::specification::{Others, Specifications};
use butter_core::vars::{Layer, Source, Variables};

use crate::confirm;
use crate::report::{self, Reporter};
use crate::{Outcome, RunArgs, SendArgs, spec};

pub use butter_core::runner::{Ran, RanResult};

/// How a request affects the exit code.
pub fn outcome(ran: &Ran) -> Outcome {
    match ran.verdict() {
        Verdict::Passed | Verdict::Skipped => Outcome::Passed,
        Verdict::Failed => Outcome::Failed,
        Verdict::Unreachable => Outcome::Network,
    }
}

/// Totals for the end of a run.
pub struct Summary {
    pub passed: usize,
    pub failed: usize,
    /// Requests not run because of `--bail` or a script.
    pub skipped: usize,
    /// Tests that passed, failed and were skipped, over every request.
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub tests_skipped: usize,
    /// Assertions that passed and failed, over every request.
    pub assertions_passed: usize,
    pub assertions_failed: usize,
    /// Broken request files, which were not run.
    pub broken: usize,
    /// Why the run ended before its last request.
    pub stopped: Option<runner::Stopped>,
    pub elapsed: std::time::Duration,
}

impl Summary {
    pub fn new(totals: &runner::Totals, broken: usize, elapsed: std::time::Duration) -> Self {
        Self {
            passed: totals.passed,
            failed: totals.failed,
            skipped: totals.skipped + totals.not_run,
            tests_passed: totals.tests_passed,
            tests_failed: totals.tests_failed,
            tests_skipped: totals.tests_skipped,
            assertions_passed: totals.assertions_passed,
            assertions_failed: totals.assertions_failed,
            broken,
            stopped: totals.stopped,
            elapsed,
        }
    }
}

/// What the scripts may use, and what is compared with what.
pub struct Checks {
    pub python: PythonGate,
    pub specifications: Option<Specifications>,
    /// Those of the environments named by `--also-check`.
    pub others: Option<Others>,
}

pub fn checks(plan: &Plan, args: &SendArgs) -> Result<Checks, String> {
    let name = plan.environment().map(|e| e.name.as_str());
    Ok(Checks {
        python: PythonGate::new(plan, args)?,
        specifications: spec::wanted(args, &plan.collection, name)?,
        others: spec::others(args, plan)?,
    })
}

#[allow(clippy::too_many_lines, reason = "one step after another")]
pub async fn run(args: RunArgs) -> Outcome {
    let started = Instant::now();
    let plan = match Plan::load(&args.path, &args.send) {
        Ok(plan) => plan,
        Err(message) => {
            report::usage_error(&message);
            return Outcome::Usage;
        }
    };
    if (args.print.is_none() || args.show_secrets)
        && let Err(message) = confirm::refuse_protected(&plan)
    {
        report::usage_error(&message);
        return Outcome::Usage;
    }
    if let Some(language) = args.print {
        return print_code(&plan, &args, language);
    }
    let client = match configured_client(&args.send, &plan.collection.root) {
        Ok(client) => client,
        Err(message) => {
            report::usage_error(&message);
            return Outcome::Usage;
        }
    };
    let items = plan.items();
    let confirmed = confirm::before_sending(&plan, &args.send, &items, 1);
    let checks = match confirmed.and_then(|()| checks(&plan, &args.send)) {
        Ok(checks) => checks,
        Err(message) => {
            report::usage_error(&message);
            return Outcome::Usage;
        }
    };

    let collection = &plan.collection;
    let mut reporter = Reporter::new(
        args.output,
        args.quiet,
        report::Show {
            body: args.body,
            raw: args.raw,
            timeline: args.timeline,
        },
    );
    let names: Vec<&str> = items.iter().map(|(_, e)| e.request.name.as_str()).collect();
    reporter.compared_with(spec::compared_with(&args.send, &plan));
    reporter.start(
        &collection.name,
        plan.environment().map(|e| e.name.as_str()),
        &names,
        Vec::new(),
    );
    let mut outcome = Outcome::Passed;
    for problem in &plan.broken {
        reporter.broken(problem);
        outcome = outcome.max(Outcome::Usage);
    }

    let secrets = plan.secret_store();
    let settings = Settings {
        bail: args.bail,
        ..Settings::default()
    };
    let runner = Runner {
        collection,
        start: &plan.start,
        environment: plan.environment(),
        secrets: secrets.as_ref(),
        overrides: Some(&plan.overrides),
        client: &client,
        options: &send_options(&args.send),
        limits: Limits::default(),
        settings: &settings,
        cancel: &Arc::new(AtomicBool::new(false)),
        python: checks.python.access(),
        reach: butter_core::prepare::Reach::Everything,
        specifications: checks.specifications.as_ref(),
        others: checks.others.as_ref(),
        compared_with: None,
        check_tests: false,
        before_each: None,
    };
    let mut memory = Memory::new();
    let totals = runner
        .run(&mut memory, |event| match event {
            Event::Sending { .. } => {}
            Event::Done(ran) => {
                outcome = outcome.max(self::outcome(&ran));
                reporter.request(&ran);
            }
            Event::Warning(message) => report::warning(&message),
        })
        .await;
    let summary = Summary::new(&totals, plan.broken.len(), started.elapsed());
    if let Some(document) = reporter.finish(&summary) {
        println!(
            "{}",
            serde_json::to_string_pretty(&document).expect("JSON values always serialize")
        );
    }
    outcome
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
            reach: butter_core::prepare::Reach::Everything,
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
pub fn send_options(args: &SendArgs) -> Options {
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
pub fn configured_client(args: &SendArgs, root: &Path) -> Result<Client, String> {
    let client = client(args)?;
    let identity = client_identity(args)?;
    let client = with_local_settings(root, client, identity);
    with_proxy_options(args, client)
}

fn client(args: &SendArgs) -> Result<Client, String> {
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
pub fn with_local_settings(
    root: &Path,
    client: Client,
    identity: Option<ClientIdentity>,
) -> Client {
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
fn with_proxy_options(args: &SendArgs, mut client: Client) -> Result<Client, String> {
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
fn client_identity(args: &SendArgs) -> Result<Option<ClientIdentity>, String> {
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
pub struct Plan {
    pub collection: Collection,
    /// The folder or file to run, relative to the collection.
    pub start: PathBuf,
    /// The chosen environment's position in the collection's list.
    environment: Option<usize>,
    pub overrides: Layer,
    /// Broken request files within the run, as `path:line: message`.
    pub broken: Vec<String>,
}

impl Plan {
    pub fn load(path: &Path, args: &SendArgs) -> Result<Self, String> {
        let target =
            fs::canonicalize(path).map_err(|_| format!("`{}` does not exist", path.display()))?;
        let root = Collection::find_root(&target).ok_or_else(|| {
            format!(
                "`{}` is not inside a collection: neither it nor any folder above it has a collection.butter, bruno.json or opencollection.yml file",
                path.display()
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
                    path.display(),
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
        let mut values = Vec::new();
        for file in &args.env_files {
            values.extend(read_env_file(file)?);
        }
        values.extend(args.env_vars.iter().cloned());
        for (name, value) in &values {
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
            return Err(format!("`{}` holds no requests", path.display()));
        }
        Ok(plan)
    }

    pub fn environment(&self) -> Option<&Environment> {
        self.environment.map(|i| &self.collection.environments[i])
    }

    /// The requests to send, in collection order.
    pub fn items(&self) -> Vec<(Vec<&Folder>, &RequestEntry)> {
        runner::requests(&self.collection, &self.start, None)
    }

    /// Where secret values come from: only opened when the environment has secrets.
    pub fn secret_store(&self) -> Box<dyn SecretStore> {
        match self.environment() {
            Some(env) if env.variables.iter().any(|v| v.secret) => {
                secrets::open(&self.collection.root)
            }
            _ => Box::new(MemoryStore::new()),
        }
    }
}

/// The `NAME=VALUE` lines of an `--env-file`, as a `.env` file holds them:
/// `#` comments, quotes and `export` allowed.
fn read_env_file(path: &Path) -> Result<Vec<(String, String)>, String> {
    let lines = dotenvy::from_path_iter(path).map_err(|err| match err {
        dotenvy::Error::Io(err) => {
            format!("can't read the variables file {}: {err}", path.display())
        }
        other => format!("can't read the variables file {}: {other}", path.display()),
    })?;
    lines
        .map(|line| {
            line.map_err(|err| match err {
                dotenvy::Error::LineParse(text, at) => format!(
                    "the variables file {} has a line that isn't NAME=VALUE: `{}` (at character {})",
                    path.display(),
                    text.lines().next().unwrap_or_default(),
                    at + 1
                ),
                other => format!("can't read the variables file {}: {other}", path.display()),
            })
        })
        .collect()
}

/// Whether the run's Python scripts run, and with which Python.
pub enum PythonGate {
    /// There are none, or the user hasn't decided (they don't run).
    Closed,
    Refused,
    Open(butter_core::python::Setup),
}

impl PythonGate {
    /// Works it out from the flags and the answer kept for the collection,
    /// asking when there is no answer and someone is at the terminal.
    ///
    /// # Errors
    ///
    /// The collection has Python scripts and no one can be asked.
    pub fn new(plan: &Plan, args: &SendArgs) -> Result<Self, String> {
        let collection = &plan.collection;
        let has_python = plan.items().iter().any(|(folders, entry)| {
            !entry.request.python.is_empty()
                || folders.iter().any(|f| !f.defaults.python.is_empty())
                || !collection.defaults.python.is_empty()
        });
        if !has_python {
            return Ok(Self::Closed);
        }
        let root = &collection.root;
        let open = || Self::Open(butter_core::python::setup_for(root, args.python.clone()));
        if args.allow_python {
            return Ok(open());
        }
        let file = butter_core::python::trust_file();
        let mut trust = file.as_deref().map_or_else(
            butter_core::python::Trust::default,
            butter_core::python::Trust::load,
        );
        match trust.decision(root) {
            Some(true) => return Ok(open()),
            Some(false) => return Ok(Self::Refused),
            None => {}
        }
        if !confirm::at_terminal() {
            return Err(format!(
                "the collection `{}` has Python scripts, and running them hasn't been allowed on this machine: \
                 pass --allow-python to run them (they aren't sandboxed)",
                collection.name
            ));
        }
        let allow = ask_python(&collection.name);
        trust.decide(root, Some(allow));
        if let Some(file) = &file
            && let Err(err) = trust.save(file)
        {
            report::warning(&format!(
                "the answer wasn't kept, so Butter will ask again: {}: {err}",
                file.display()
            ));
        }
        Ok(if allow { open() } else { Self::Refused })
    }

    pub fn access(&self) -> PythonAccess<'_> {
        match self {
            Self::Closed => PythonAccess::Undecided,
            Self::Refused => PythonAccess::Refused,
            Self::Open(setup) => PythonAccess::Allowed(setup),
        }
    }
}

/// Asks at the terminal whether to run a collection's Python scripts.
fn ask_python(collection: &str) -> bool {
    confirm::ask(&format!(
        "The collection `{collection}` has Python scripts. They aren't sandboxed: they can do \
         anything you can on this machine.\nRun them? Butter keeps the answer for this collection."
    ))
}
