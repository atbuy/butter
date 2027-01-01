//! What each tool does, and what it answers.
//!
//! The permissions are read again for every call. Nothing is answered that
//! hasn't been through [`Hide`].

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use butter_core::agent::live::{self, Before, Changed, Did, Item, Live};
use butter_core::agent::{
    self, Access, Agents, FileChanges, Grant, HIDDEN, Hide, Permissions, Refusal,
};
use butter_core::assertions;
use butter_core::collection::{Collection, Folder, Format, Node, RequestEntry, RequestFile};
use butter_core::history::{self, Record, Store};
use butter_core::http::{Client, ErrorKind, Hop, Options, Response, SendError, format_duration};
use butter_core::model::{Auth, Body, Environment, KeyValue, PartValue, Request};
use butter_core::protect::Protection;
use butter_core::runner::{self, Event, Ran, RanResult, Runner, Settings, Stopped, Verdict};
use butter_core::script::{self, Limits, Script};
use butter_core::secrets::{self, MemoryStore, SecretStore};
use butter_core::sending::{self, Iteration, Memory, PythonAccess};
use butter_core::specification::{Checked, Specifications};
use butter_core::vars;
use butter_core::weak_tests::{self, Examined, Weak};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::tools;
use crate::report::phase_name;

/// The longest one request may take. Agents give up on a tool after a
/// minute or so.
const TIMEOUT: Duration = Duration::from_secs(30);
/// A run starts no more requests after this long.
const RUN_FOR: Duration = Duration::from_secs(25);
/// The same when the user is asked about each request: another question
/// has to fit in before agents stop waiting.
const RUN_FOR_ASKING: Duration = Duration::from_secs(5);
/// How often an agent is told that the user hasn't answered yet.
const STILL_WAITING: Duration = Duration::from_secs(5);
/// The most of a body shown, in characters.
const BODY: usize = 20_000;
/// The same, for each request that failed in a run.
const FAILED_BODY: usize = 1_500;
/// The most of a body looked at, in bytes.
const BODY_READ: usize = 2 * 1024 * 1024;
/// The most differences from the specification shown with an answer.
const DIFFERENCES: usize = 20;
/// How many requests' last responses are kept.
const KEPT: usize = 50;
/// The most gaps in tests listed.
const GAPS: usize = 40;
const NO_RESPONSE: &str =
    "There is no response to check: send the request first, with send_request or run_tests.";
/// The most of one message shown, in characters.
const MESSAGE: usize = 600;
/// The most lines of a script's log shown.
const LOGS: usize = 40;
/// The most failures described, and requests listed.
const FAILURES: usize = 15;
const LISTED: usize = 400;
/// How deep below the server's folder collections are looked for, and in
/// how many folders.
const DEPTH: usize = 5;
const FOLDERS: usize = 4_000;

/// One call of a tool.
pub struct Call {
    /// Set when the agent cancels it.
    pub cancel: Arc<AtomicBool>,
    /// Told how many requests of a run are done, and of how many.
    pub progress: Box<dyn Fn(f64, f64) + Send + Sync>,
    /// Told now and then while the user is asked.
    pub waiting: Box<dyn Fn() + Send + Sync>,
    /// What to call the agent.
    pub agent: String,
}

/// What a tool answers; an error is worded for the agent.
type Answer = Result<String, String>;

/// By collection and environment.
type Memories = HashMap<(PathBuf, Option<String>), Arc<Mutex<Memory>>>;

pub struct Butter {
    /// Where the permissions are kept.
    file: PathBuf,
    /// Where collections are looked for.
    dir: PathBuf,
    /// The app's settings, which say whether sent requests are kept.
    settings: Option<PathBuf>,
    run_for: Duration,
    /// How long the user has to answer.
    patience: Duration,
    /// What scripts set, for each collection and environment apart: a token
    /// from one environment never goes to another.
    memories: Mutex<Memories>,
    /// The last response to each request, to compare again.
    last: Mutex<HashMap<PathBuf, Last>>,
    /// Held while a file is compared and written.
    writing: Mutex<()>,
    /// Values hidden in earlier answers, which later ones may repeat.
    seen: Mutex<BTreeSet<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRequests {
    collection: Option<String>,
    folder: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetRequest {
    collection: Option<String>,
    request: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListEnvironments {
    collection: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendRequest {
    collection: Option<String>,
    request: String,
    environment: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunTests {
    collection: Option<String>,
    path: Option<String>,
    environment: Option<String>,
    from: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetSpecification {
    collection: Option<String>,
    request: Option<String>,
    operation: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckResponse {
    collection: Option<String>,
    request: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListUntested {
    collection: Option<String>,
    folder: Option<String>,
}

/// The last response to a request.
struct Last {
    environment: String,
    url: String,
    /// The request as its scripts left it.
    sent: Request,
    response: Response,
    time: Duration,
    hide: Hide,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetTests {
    collection: Option<String>,
    request: String,
    version: String,
    assertions: Option<Vec<Assertion>>,
    tests: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assertion {
    check: String,
    expect: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T: DeserializeOwned>(arguments: Map<String, Value>) -> Result<T, String> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|err| format!("The arguments can't be read: {err}"))
}

impl Butter {
    pub fn new(file: PathBuf, dir: PathBuf) -> Self {
        Self {
            file,
            dir,
            settings: butter_core::python::defaults_file()
                .map(|file| file.with_file_name("settings.json")),
            run_for: RUN_FOR,
            patience: live::PATIENCE,
            memories: Mutex::default(),
            last: Mutex::default(),
            writing: Mutex::default(),
            seen: Mutex::default(),
        }
    }

    /// Does what the tool `name` is for.
    pub fn call(&self, name: &str, arguments: Map<String, Value>, call: &Call) -> Answer {
        let agents = Agents::for_agent(&self.file).map_err(|why| refused(&why))?;
        match name {
            "list_requests" => self.list_requests(&agents, &read(arguments)?),
            "get_request" => self.get_request(&agents, &read(arguments)?),
            "list_environments" => self.list_environments(&agents, &read(arguments)?),
            "send_request" => self.send_request(&agents, &read(arguments)?, call),
            "run_tests" => self.run_tests(&agents, &read(arguments)?, call),
            "get_specification" => self.get_specification(&agents, &read(arguments)?),
            "check_response" => self.check_response(&read(arguments)?),
            "check_tests" => self.check_tests(&agents, &read(arguments)?, call),
            "list_untested" => self.list_untested(&agents, &read(arguments)?),
            "write_request" => self.write_request(&agents, &read(arguments)?, call),
            "test_guide" => Ok(tools::TEST_GUIDE.to_owned()),
            "set_tests" => self.set_tests(&agents, &read(arguments)?, call),
            _ => Err(format!("There is no tool named `{name}`.")),
        }
    }

    // ----- Finding things -----

    /// The collection asked for, or the only one there is.
    fn collection(&self, asked: Option<&str>) -> Result<Collection, String> {
        let root = if let Some(asked) = asked {
            let dir = fs::canonicalize(self.dir.join(asked))
                .map_err(|_| format!("There is no folder `{asked}`."))?;
            Collection::find_root(&dir)
                .ok_or_else(|| format!("`{asked}` isn't a Butter collection."))?
        } else if let Some(root) = Collection::find_root(&self.dir) {
            root
        } else {
            let mut found = self.collections();
            match found.len() {
                0 => {
                    return Err(format!(
                        "There is no Butter collection in {}. Give the folder of one as `collection`.",
                        self.dir.display()
                    ));
                }
                1 => found.swap_remove(0),
                _ => {
                    let names: Vec<String> = found
                        .iter()
                        .take(20)
                        .map(|root| slashes(root.strip_prefix(&self.dir).unwrap_or(root)))
                        .collect();
                    return Err(format!(
                        "There are several collections. Give one as `collection`:\n{}",
                        names.join("\n")
                    ));
                }
            }
        };
        Collection::open(&root).map_err(|err| err.to_string())
    }

    /// The collections below the server's folder, nearest first.
    fn collections(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut level = vec![self.dir.clone()];
        let mut looked = 0;
        for _ in 0..=DEPTH {
            let mut next = Vec::new();
            for dir in level {
                looked += 1;
                if looked > FOLDERS {
                    return found;
                }
                if Format::of(&dir).is_some() {
                    found.push(dir);
                    continue;
                }
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                next.extend(
                    entries
                        .flatten()
                        // Not links, which could go in circles.
                        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                        .filter(|entry| {
                            let name = entry.file_name();
                            let name = name.to_string_lossy();
                            !name.starts_with('.')
                                && !["node_modules", "target", "vendor"].contains(&&*name)
                        })
                        .map(|entry| entry.path()),
                );
            }
            next.sort();
            level = next;
        }
        found
    }

    // ----- Reading -----

    fn list_requests(&self, agents: &Agents, asked: &ListRequests) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let start = match &asked.folder {
            Some(folder) => folder_path(&collection, folder)?,
            None => PathBuf::new(),
        };
        let hide = self.hide(&agents.permissions(&collection.root).hidden);
        let requests = runner::requests(&collection, &start, None);
        let mut out = format!(
            "{}, {}\n\n",
            collection.name,
            count(requests.len(), "request", "requests")
        );
        for (_, entry) in requests.iter().take(LISTED) {
            let request = &entry.request;
            let _ = writeln!(
                out,
                "{}  {} {}  \"{}\"  {}",
                slashes(&entry.path),
                request.method.map_or("GET", |m| m.as_str()),
                request.url,
                request.name,
                checks_of(entry)
            );
        }
        if requests.len() > LISTED {
            let _ = writeln!(
                out,
                "… and {} more. Give a `folder` to see fewer at a time.",
                requests.len() - LISTED
            );
        }
        for problem in &collection.problems {
            let _ = writeln!(out, "Can't be read: {problem}");
        }
        out.push_str(&specified(&collection));
        Ok(hide.text(out.trim_end()))
    }

    fn get_request(&self, agents: &Agents, asked: &GetRequest) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let (folders, entry) = find(&collection, &asked.request)?;
        let hide = self.hide(&agents.permissions(&collection.root).hidden);
        let mut out = describe(entry, &hide);
        let inherited = inherited(&collection, &folders);
        if !inherited.is_empty() {
            let _ = writeln!(out, "\nAlso applies: {}", inherited.join(", "));
        }
        let version = version(&collection.root.join(&entry.path))?;
        let request = &entry.request;
        out.push_str("\nAssertions:\n");
        for assertion in &request.assertions {
            let (operator, value) = assertions::split(&assertion.value);
            let _ = writeln!(
                out,
                "  {}: {}{}",
                assertion.name,
                hide.known(&assertions::join(operator, value)),
                if assertion.enabled {
                    ""
                } else {
                    "  (switched off, and kept so)"
                }
            );
        }
        if request.assertions.is_empty() {
            out.push_str("  none\n");
        }
        // As they are, apart from secrets: an agent writes them back.
        match &request.tests {
            Some(tests) => {
                let _ = writeln!(out, "\nJavaScript tests:\n{}", hide.known(tests.trim_end()));
            }
            None => out.push_str("\nJavaScript tests:\n  none\n"),
        }
        if request.python.tests.is_some() {
            out.push_str(
                "\nIt has Python tests too, which don't run for agents and stay as they are.\n",
            );
        }
        if let Some(why) = &entry.read_only {
            let _ = writeln!(out, "\nIt can't be changed here: {why}");
        }
        let _ = write!(out, "\nversion: {version}");
        Ok(out)
    }

    fn list_environments(&self, agents: &Agents, asked: &ListEnvironments) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let permissions = agents.permissions(&collection.root);
        let hide = self.hide(&permissions.hidden);
        let allowed = allowed(&collection, &permissions);
        let mut out = String::new();
        for environment in &allowed {
            let rule = permissions.rule(environment.map(|e| e.name.as_str()));
            let access = match rule.access {
                Access::Read => "GET, HEAD and OPTIONS only",
                Access::Ask => "every method, and the user is asked about each request",
                _ => "every method",
            };
            let hosts = if rule.hosts.is_empty() {
                "no hosts yet, so nothing can be sent".to_owned()
            } else {
                rule.hosts.join(", ")
            };
            let name = environment.map_or("(without an environment)", |e| e.name.as_str());
            let _ = writeln!(out, "{name}\n  allowed  {access}\n  hosts    {hosts}");
            for variable in environment
                .iter()
                .flat_map(|e| &e.variables)
                .filter(|v| v.enabled)
            {
                let value = if variable.secret {
                    "(secret)".to_owned()
                } else {
                    hide.value_of(&variable.name, &variable.value)
                };
                let _ = writeln!(out, "  {{{{{}}}}} = {value}", variable.name);
            }
            out.push('\n');
        }
        if allowed.is_empty() {
            out.push_str("You may not send anything in this collection yet. ");
        }
        let others = collection.environments.len() - allowed.iter().flatten().count();
        if others > 0 {
            let _ = write!(
                out,
                "{} not open to agents. ",
                count(others, "environment is", "environments are")
            );
        }
        if allowed.is_empty() || others > 0 {
            out.push_str(
                "The user can change this in Butter, in the collection's Agents settings.",
            );
        }
        let files = match permissions.files {
            FileChanges::None => "You may not change files.",
            FileChanges::Tests => "You may change assertions and JavaScript tests.",
            FileChanges::Everything => {
                "You may create and edit requests, and change assertions and JavaScript tests."
            }
        };
        Ok(format!("{}\n\n{files}", out.trim_end()))
    }

    // ----- The specification -----

    fn get_specification(&self, agents: &Agents, asked: &GetSpecification) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let hide = self.hide(&agents.permissions(&collection.root).hidden);
        let specifications = known(&collection)?;
        let excerpt = match (&asked.request, &asked.operation) {
            (Some(_), Some(_)) => {
                return Err("Give `request` or `operation`, not both.".to_owned());
            }
            (Some(request), None) => {
                let entry = find(&collection, request)?.1;
                let (specification, operation) =
                    specifications.operation_of(entry, None).ok_or_else(|| {
                        format!(
                            "The specification has no operation for {} {}. Call get_specification \
                             without arguments to see those it has.",
                            entry.request.method.map_or("GET", |m| m.as_str()),
                            entry.request.url
                        )
                    })?;
                specification.excerpt(&operation)
            }
            (None, Some(name)) => specifications
                .all()
                .find_map(|(_, s)| Some(s.excerpt(&s.operation(name)?)))
                .ok_or_else(|| format!("The specification has no operation `{name}`."))?,
            (None, None) => operations(&collection, &specifications),
        };
        Ok(cut(hide.outline(&excerpt).trim_end(), BODY))
    }

    fn check_response(&self, asked: &CheckResponse) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let (_, entry) = find(&collection, &asked.request)?;
        let last = lock(&self.last);
        let last = last
            .get(&collection.root.join(&entry.path))
            .ok_or(NO_RESPONSE)?;
        let specifications = known_with(&collection, Some(&last.environment))?;
        let checked = specifications
            .check(entry, Some(&last.url), &last.response)
            .map_err(|why| format!("It can't be checked: {why}."))?;
        let out = format!(
            "environment    {}\nsent to        {}\nstatus         {} {}\n{}",
            last.environment,
            last.url,
            last.response.status,
            last.response.reason,
            compared(&checked, &last.hide, usize::MAX)
        );
        Ok(last.hide.text(out.trim_end()))
    }

    /// Looks for tests that can't fail, on the last response.
    fn check_tests(&self, agents: &Agents, asked: &CheckResponse, call: &Call) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let root = &collection.root;
        let (folders, entry) = find(&collection, &asked.request)?;
        let (used, url, request, response, time, hide) = {
            let last = lock(&self.last);
            let last = last.get(&root.join(&entry.path)).ok_or(NO_RESPONSE)?;
            (
                last.environment.clone(),
                last.url.clone(),
                last.sent.clone(),
                last.response.clone(),
                last.time,
                last.hide.clone(),
            )
        };
        // Its secrets are used, so it has to be allowed still.
        let environment = collection.environments.iter().find(|e| e.name == used);
        let name = environment.map(|e| e.name.as_str());
        let protection = Protection::new(root);
        let refuse = |why: Refusal| {
            let choices = choices(&collection, &agents.permissions(root));
            format!("Not checked: {}{choices}", refused(&why))
        };
        let reach = Grant::new(&self.file, root, &protection, name)
            .and_then(|grant| grant.reach())
            .map_err(refuse)?;
        let store = secrets_of(environment, root, &protection);
        let memory = lock(&self.memory(root, name)).clone();
        let examined = weak_tests::examine(
            &sending::Send {
                collection: &collection,
                folders: &folders,
                path: &entry.path,
                request: &entry.request,
                environment,
                secrets: store.as_ref(),
                overrides: None,
                limits: Limits::default(),
                cancel: &call.cancel,
                iteration: Some(Iteration {
                    index: 0,
                    count: 1,
                    data: &[],
                }),
                python: PythonAccess::Refused,
                reach,
            },
            &request,
            &response,
            time,
            &memory,
            weak_tests::BUDGET,
        );
        let mut out = format!(
            "{}, on the last response: {} from {url} with the environment {used}. Nothing was sent.\n",
            slashes(&entry.path),
            response.status,
        );
        out.push_str(&examined_text(&examined));
        Ok(hide.text(out.trim_end()))
    }

    fn list_untested(&self, agents: &Agents, asked: &ListUntested) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let hide = self.hide(&agents.permissions(&collection.root).hidden);
        let start = match &asked.folder {
            Some(folder) => folder_path(&collection, folder)?,
            None => PathBuf::new(),
        };
        let coverage = known(&collection)?.untested(&collection, &start);
        let left = coverage.untested.len();
        if left == 0 {
            return Ok(format!(
                "Tests cover {} and the statuses documented for each.",
                count(coverage.operations, "operation", "operations")
            ));
        }
        let mut out = format!(
            "{left} of {} not fully tested\n\n",
            count(coverage.operations, "operation", "operations")
        );
        for untested in coverage.untested.iter().take(LISTED) {
            let requests: Vec<String> = untested.requests.iter().map(|p| slashes(p)).collect();
            let _ = writeln!(
                out,
                "{}  {}{}{}",
                untested.operation,
                untested.missing,
                if requests.is_empty() { "" } else { "  in " },
                requests.join(", ")
            );
        }
        if left > LISTED {
            let _ = writeln!(out, "… and {} more.", left - LISTED);
        }
        Ok(hide.text(out.trim_end()))
    }

    // ----- Sending -----

    fn send_request(&self, agents: &Agents, asked: &SendRequest, call: &Call) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let (_, entry) = find(&collection, &asked.request)?;
        let start = entry.path.clone();
        let sent = self.run(
            agents,
            &collection,
            asked.environment.as_deref(),
            &Settings::default(),
            &start,
            call,
        )?;
        let Some((ran, _)) = sent.ran.first() else {
            return Err("Not sent: it was cancelled.".to_owned());
        };
        let hide = &sent.hide;
        let mut out = String::new();
        let _ = writeln!(out, "environment  {}", sent.environment);
        out.push_str(&sent_to(ran, ""));
        match checks_line(ran) {
            Some(line) => {
                let _ = writeln!(out, "checks       {line}");
            }
            None if matches!(ran.result, RanResult::Response(_)) => {
                out.push_str("checks       none: this request has no assertions or tests\n");
            }
            None => {}
        }
        out.push_str(&results(ran, hide, true));
        for (_, checked) in &sent.compared {
            out.push_str(&compared(checked, hide, DIFFERENCES));
        }
        for warning in &sent.warnings {
            let _ = writeln!(out, "warning: {warning}");
        }
        if let RanResult::Response(exchange) = &ran.result {
            let response = exchange.response();
            out.push_str("\nheaders\n");
            for (name, value) in &response.headers {
                let _ = writeln!(out, "  {name}: {}", hide.value_of(name, value));
            }
            out.push_str(&body(
                &response.body,
                response.header("content-type"),
                BODY,
                hide,
            ));
        }
        let out = hide.text(out.trim_end());
        match &ran.result {
            RanResult::Response(_) | RanResult::Skipped => Ok(out),
            RanResult::NotSent(_) | RanResult::NotPrepared(_) => Err(out),
        }
    }

    fn run_tests(&self, agents: &Agents, asked: &RunTests, call: &Call) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let start = match asked.path.as_deref().map(str::trim) {
            None | Some("" | "." | "./") => PathBuf::new(),
            Some(path) => match folder_path(&collection, path) {
                Ok(folder) => folder,
                Err(_) => find(&collection, path)?.1.path.clone(),
            },
        };
        let mut only: Vec<PathBuf> = runner::requests(&collection, &start, None)
            .into_iter()
            .map(|(_, entry)| entry.path.clone())
            .collect();
        if let Some(from) = &asked.from {
            let from = &find(&collection, from)?.1.path;
            let at = only
                .iter()
                .position(|path| path == from)
                .ok_or_else(|| format!("`{}` isn't in this run.", slashes(from)))?;
            only.drain(..at);
        }
        if only.is_empty() {
            return Err("There are no requests there.".to_owned());
        }
        let settings = Settings {
            only: Some(only.clone()),
            ..Settings::default()
        };
        let sent = self.run(
            agents,
            &collection,
            asked.environment.as_deref(),
            &settings,
            &start,
            call,
        )?;
        let mut out = summary(&sent, only.len());
        let broken: Vec<_> = collection
            .problems
            .iter()
            .filter(|problem| problem.path.starts_with(&start))
            .collect();
        for problem in broken {
            let _ = writeln!(out, "Can't be read, so not run: {problem}");
        }
        for warning in &sent.warnings {
            let _ = writeln!(out, "warning: {warning}");
        }
        if let Some(next) = sent.next.and_then(|at| only.get(at)) {
            let _ = writeln!(
                out,
                "\nStopped part way, before agents stop waiting. To go on, call run_tests \
                 again with the same arguments and `from`: \"{}\"",
                slashes(next)
            );
        }
        Ok(sent.hide.text(out.trim_end()))
    }

    /// Sends what `settings` and `start` say, as far as the user allows.
    fn run(
        &self,
        agents: &Agents,
        collection: &Collection,
        environment: Option<&str>,
        settings: &Settings,
        start: &Path,
        call: &Call,
    ) -> Result<Sent, String> {
        let root = &collection.root;
        let permissions = agents.permissions(root);
        let choices = || choices(collection, &permissions);
        let environment = environment.map(str::trim).filter(|name| !name.is_empty());
        let known = |name: &str| {
            let mut all = collection.environments.iter();
            all.find(|e| e.name.to_lowercase() == name.to_lowercase())
                .ok_or_else(|| format!("There is no environment `{name}`.{}", choices()))
        };
        let environment = environment.map(known).transpose()?;
        let name = environment.map(|e| e.name.as_str());
        let protection = Protection::new(root);
        let live = Live::new(&self.file, root);
        let refuse = |why: Refusal| {
            let did = Did::Refused {
                environment: name.map(str::to_owned),
                why: agent::reason(&why.to_string()).to_owned(),
                answer: None,
            };
            note(&live, call, item_at(collection, start), did);
            format!("Not sent: {}{}", refused(&why), choices())
        };
        let grant = Grant::new(&self.file, root, &protection, name).map_err(refuse)?;
        let reach = grant.reach().map_err(refuse)?;
        let open = || open_secrets(root, &protection);
        let (client, warnings) = grant.client(&Client::new(), open).map_err(refuse)?;
        let store = secrets_of(environment, root, &protection);

        let hide = self.hide_with(&permissions, root, environment, store.as_ref());
        let memory = self.memory(root, name);
        // One run at a time in each environment, so that its values are
        // whole ones.
        let mut memory = lock(&memory);
        let options = Options {
            timeout: Some(TIMEOUT),
            ..Options::default()
        };
        let runner = Runner {
            collection,
            start,
            environment,
            secrets: store.as_ref(),
            overrides: None,
            client: &client,
            options: &options,
            limits: Limits::default(),
            settings,
            cancel: &call.cancel,
            python: PythonAccess::Refused,
            reach,
            specifications: None,
            others: None,
            compared_with: None,
            check_tests: false,
            before_each: None,
        };
        let sent = Sent {
            environment: name.unwrap_or("none").to_owned(),
            hide,
            ran: Vec::new(),
            compared: Vec::new(),
            warnings,
            totals: runner::Totals::default(),
            next: None,
            said_no: false,
        };
        let job = Job {
            collection,
            environment: name,
            live: &live,
            grant: &grant,
            call,
            run_for: if permissions.rule(name).access == Access::Ask {
                self.run_for.min(RUN_FOR_ASKING)
            } else {
                self.run_for
            },
        };
        self.go(&job, &runner, sent, &mut memory)
    }

    /// Runs what was prepared, telling the agent and the app as it goes.
    fn go(
        &self,
        job: &Job<'_>,
        runner: &Runner<'_>,
        mut sent: Sent,
        memory: &mut Memory,
    ) -> Result<Sent, String> {
        let Job {
            collection, call, ..
        } = *job;
        let names: Vec<String> = runner
            .requests()
            .iter()
            .map(|(_, entry)| entry.request.name.clone())
            .collect();
        // What is hidden so far, for the user to be shown too.
        let shown = Mutex::new(sent.hide.clone());
        let answer = Mutex::new(None);
        let before_each = |ran: &Ran| {
            let mut hide = lock(&shown).clone();
            learn(&mut hide, ran);
            let said = self.ask(job, ran, &hide)?;
            *lock(&answer) = said;
            match said {
                None | Some(live::Answer::Yes) => Ok(()),
                Some(no) => {
                    Err(Refusal::NotAllowed(job.environment.map(str::to_owned), no).to_string())
                }
            }
        };
        let runner = Runner {
            before_each: Some(&before_each),
            ..*runner
        };
        let specifications = Specifications::of_environment(collection, job.environment);
        sent.warnings
            .extend(specifications.problems().map(str::to_owned));
        let started = Instant::now();
        let mut next = None;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("Not sent: {err}"))?;
        sent.totals = runtime.block_on(runner.run(memory, |event| match event {
            Event::Sending { .. } => {}
            Event::Warning(warning) => sent.warnings.push(warning),
            Event::Done(mut ran) => {
                learn(&mut sent.hide, &ran);
                lock(&shown).clone_from(&sent.hide);
                let answer = lock(&answer).take();
                self.record(job, &ran, &sent.hide, answer);
                self.compare(collection, &specifications, &ran, &mut sent);
                #[allow(clippy::cast_precision_loss, reason = "counts of requests")]
                (call.progress)((sent.ran.len() + 1) as f64, names.len() as f64);
                if answer.is_some_and(|said| said != live::Answer::Yes) {
                    sent.said_no = names.len() > 1;
                    call.cancel.store(true, Ordering::Relaxed);
                } else if started.elapsed() >= job.run_for {
                    let chosen = ran.report.control.next_request.as_ref();
                    next = chosen
                        .and_then(|chosen| names.iter().position(|n| n == chosen))
                        .or(Some(ran.index + 1))
                        .filter(|next| *next < names.len() && !ran.report.control.stop);
                    if next.is_some() {
                        call.cancel.store(true, Ordering::Relaxed);
                    }
                }
                let excerpt = keep(&mut ran, &sent.hide, names.len() == 1);
                sent.ran.push((*ran, excerpt));
            }
        }));
        sent.next = next;
        lock(&self.seen).extend(
            sent.hide
                .values()
                .filter(|value| value.len() >= butter_core::agent::DISTINCT)
                .map(str::to_owned),
        );
        if let Err(why) = Agents::for_agent(&self.file) {
            return Err(format!(
                "Stopped after {}; one on its way may have arrived. {}",
                count(sent.ran.len(), "request", "requests"),
                refused(&why)
            ));
        }
        Ok(sent)
    }

    /// Asks the user about a request, when they want to be asked.
    fn ask(&self, job: &Job<'_>, ran: &Ran, hide: &Hide) -> Result<Option<live::Answer>, String> {
        let Job {
            live, grant, call, ..
        } = *job;
        let Some(request) = &ran.request else {
            return Ok(None);
        };
        if !grant.asks(&request.url).map_err(|why| why.to_string())? {
            return Ok(None);
        }
        let mut hide = hide.clone();
        hide.learn_headers(&request.headers);
        hide.learn_body(&request.body);
        let text = match std::str::from_utf8(&request.body) {
            Ok(text) => cut(&hide.body(text), BODY),
            Err(_) => format!("{} bytes of binary data", request.body.len()),
        };
        let ask = live::Ask {
            id: String::new(),
            until: 0,
            agent: call.agent.clone(),
            item: item_of(ran, &hide),
            environment: job.environment.map(str::to_owned),
            url: hide.text(&request.url),
            headers: request
                .headers
                .iter()
                .map(|(name, value)| (name.clone(), hide.value_of(name, value)))
                .collect(),
            body: text,
        };
        let told = Cell::new(Instant::now());
        (call.waiting)();
        let answer = live
            .ask(ask, self.patience, || {
                if told.get().elapsed() >= STILL_WAITING {
                    told.set(Instant::now());
                    (call.waiting)();
                }
                call.cancel.load(Ordering::Relaxed) || Agents::for_agent(&self.file).is_err()
            })
            .map_err(|err| format!("the user can't be asked: {err}."))?;
        match answer {
            live::Answer::Yes => grant.allow(),
            live::Answer::Stopped => call.cancel.store(true, Ordering::Relaxed),
            _ => {}
        }
        Ok(Some(answer))
    }

    /// Tells the app what came of a request, and keeps it in the history.
    fn record(&self, job: &Job<'_>, ran: &Ran, hide: &Hide, answer: Option<live::Answer>) {
        let environment = job.environment.map(str::to_owned);
        let refused = |why: &str, answer| Did::Refused {
            environment: environment.clone(),
            why: hide.text(agent::reason(why)),
            answer,
        };
        let did = match (&ran.result, answer) {
            (
                RanResult::NotSent(err),
                Some(no @ (live::Answer::No | live::Answer::Late | live::Answer::NotOpen)),
            ) => refused(&err.message, Some(no)),
            (RanResult::NotSent(err), _) if err.kind == ErrorKind::NotAllowed => {
                self.keep_history(job, ran);
                refused(&err.message, None)
            }
            (RanResult::Skipped | RanResult::NotPrepared(_), _) => return,
            (RanResult::Response(_) | RanResult::NotSent(_), _) => {
                let (passed, failed) = ran.assertion_counts();
                let passed = passed + ran.report.passed();
                Did::Sent {
                    environment: environment.clone(),
                    status: match &ran.result {
                        RanResult::Response(exchange) => Some(exchange.response().status),
                        _ => None,
                    },
                    passed,
                    checks: passed + failed + ran.report.failed(),
                    entry: self.keep_history(job, ran),
                }
            }
        };
        note(job.live, job.call, item_of(ran, hide), did);
    }

    /// Keeps a request in the app's history, unless the user doesn't want
    /// that, and returns the entry.
    fn keep_history(&self, job: &Job<'_>, ran: &Ran) -> Option<String> {
        let collection = job.collection;
        let kept = self
            .settings
            .as_ref()
            .and_then(|file| fs::read_to_string(file).ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .is_none_or(|settings| settings["keepHistory"] != Value::Bool(false));
        let outcome = match &ran.result {
            RanResult::Response(exchange) => Ok(exchange),
            RanResult::NotSent(err)
                if err.kind != ErrorKind::NotAllowed || !err.hops.is_empty() =>
            {
                Err(err)
            }
            _ => return None,
        };
        let requests = collection.requests();
        let (_, entry) = requests.iter().find(|(_, entry)| entry.path == ran.file)?;
        if !kept {
            return None;
        }
        let record = Record {
            path: &ran.file,
            request: &entry.request,
            environment: job.environment,
            outcome,
            secrets: &ran.secrets,
            warnings: &ran.warnings,
            scripts: Some(&ran.report),
            run: None,
            agent: Some(&job.call.agent),
        };
        let base = self.file.with_file_name("history");
        Store::for_collection(&base, &collection.root, history::Limits::default())
            .add(&record, &collection.root)
            .ok()
            .map(|summary| summary.id)
    }

    /// Tells the app that a request's files changed.
    fn changed(
        &self,
        root: &Path,
        entry: &RequestEntry,
        what: Changed,
        before: Before,
        call: &Call,
    ) {
        let did = Did::Changed {
            what,
            files: before.changes(),
            undone: false,
        };
        note(&Live::new(&self.file, root), call, item_for(entry), did);
    }

    /// Whether agents may go on.
    pub fn goes_on(&self) -> bool {
        Agents::for_agent(&self.file).is_ok()
    }

    /// What scripts set in an environment.
    fn memory(&self, root: &Path, environment: Option<&str>) -> Arc<Mutex<Memory>> {
        lock(&self.memories)
            .entry((root.to_path_buf(), environment.map(str::to_owned)))
            .or_default()
            .clone()
    }

    /// Hides `names`, and what was hidden before.
    fn hide(&self, names: &[String]) -> Hide {
        let mut hide = Hide::new(names.iter().map(String::as_str));
        hide.values_again(lock(&self.seen).iter().cloned());
        hide
    }

    /// Compares a response with the specification, and keeps it to compare
    /// again.
    fn compare(
        &self,
        collection: &Collection,
        specifications: &Specifications,
        ran: &Ran,
        sent: &mut Sent,
    ) {
        let RanResult::Response(exchange) = &ran.result else {
            return;
        };
        let response = exchange.response();
        let url = ran.request.as_ref().map_or_default(|r| r.url.clone());
        if let Some(checked) = compare(collection, specifications, &ran.file, &url, response) {
            sent.compared.push((ran.file.clone(), checked));
        }
        if let Some(request) = &ran.sent {
            let last = Last {
                environment: sent.environment.clone(),
                url,
                sent: request.clone(),
                response: response.clone(),
                time: exchange.total_time(),
                hide: sent.hide.clone(),
            };
            self.keep_last(collection.root.join(&ran.file), last);
        }
    }

    fn keep_last(&self, request: PathBuf, answer: Last) {
        let mut last = lock(&self.last);
        if answer.response.body.len() > BODY_READ {
            last.remove(&request);
            return;
        }
        if last.len() >= KEPT && !last.contains_key(&request) {
            last.clear();
        }
        last.insert(request, answer);
    }

    /// Hides also the secrets a run with `environment` could use.
    fn hide_with(
        &self,
        permissions: &Permissions,
        root: &Path,
        environment: Option<&Environment>,
        store: &dyn SecretStore,
    ) -> Hide {
        let mut hide = self.hide(&permissions.hidden);
        if let Some(environment) = environment {
            let layer = vars::environment_layer(environment, store);
            for (_, value) in layer.iter().filter(|(_, value)| value.secret) {
                hide.secret(&value.value);
            }
        }
        if permissions.dotenv {
            // Hiding every `1` would spoil what is shown.
            for (_, value) in vars::dotenv(root).iter().filter(|(_, v)| v.len() >= 4) {
                hide.secret(value);
            }
        }
        hide
    }

    // ----- Writing tests -----

    fn set_tests(&self, agents: &Agents, asked: &SetTests, call: &Call) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        if agents.permissions(&collection.root).files == FileChanges::None {
            return Err(format!("Not saved: {}", refused(&Refusal::Files)));
        }
        let (_, entry) = find(&collection, &asked.request)?;
        if asked.assertions.is_none() && asked.tests.is_none() {
            return Err("Nothing to save: give `assertions`, `tests` or both.".to_owned());
        }
        if let Some(why) = &entry.read_only {
            return Err(format!(
                "Not saved: this file can't be edited, because {why}"
            ));
        }
        let path = collection.root.join(&entry.path);
        let _one = lock(&self.writing);
        let mut file = open_as_read(&path, &asked.version)?;
        let current = file.request();
        let assertions = match &asked.assertions {
            Some(wanted) => merged(&current.assertions, wanted)?,
            None => current.assertions.clone(),
        };
        let tests = match &asked.tests {
            Some(tests) => {
                check_script(&entry.path, tests)?;
                Some(tests.as_str())
            }
            None => current.tests.as_deref(),
        };
        let before = Before::of(&collection.root, &entry.path);
        file.save_checks(&assertions, tests)
            .map_err(|err| format!("Not saved: {err}"))?;
        self.changed(&collection.root, entry, Changed::Tests, before, call);
        let mut out = format!(
            "Saved {}: {}",
            slashes(&entry.path),
            count(assertions.len(), "assertion", "assertions")
        );
        out.push_str(if tests.is_some_and(|t| !t.trim().is_empty()) {
            " and JavaScript tests."
        } else {
            ", no JavaScript tests."
        });
        let _ = write!(
            out,
            " Run them with run_tests before telling the user they work, then see with check_tests \
             that each can fail.\nversion: {}",
            version(&path)?
        );
        Ok(out)
    }
}

fn open_secrets(root: &Path, protection: &Protection) -> Box<dyn SecretStore> {
    if cfg!(test) {
        // Never this computer's keyring.
        return Box::new(MemoryStore::new());
    }
    secrets::open_with(root, protection)
}

/// The secrets to send with; the keyring is only opened when there are any.
fn secrets_of(
    environment: Option<&Environment>,
    root: &Path,
    protection: &Protection,
) -> Box<dyn SecretStore> {
    match environment {
        Some(e) if e.variables.iter().any(|v| v.enabled && v.secret) => {
            open_secrets(root, protection)
        }
        _ => Box::new(MemoryStore::new()),
    }
}

/// The environments to use instead of one that was refused.
fn choices(collection: &Collection, permissions: &Permissions) -> String {
    let names: Vec<&str> = allowed(collection, permissions)
        .iter()
        .flatten()
        .map(|e| e.name.as_str())
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!(" Environments you may use: {}.", names.join(", "))
    }
}

/// The specifications of a collection that has any, all of them readable.
fn known(collection: &Collection) -> Result<Specifications, String> {
    known_with(collection, None)
}

/// As [`known`], those that say what `environment` answers.
fn known_with(
    collection: &Collection,
    environment: Option<&str>,
) -> Result<Specifications, String> {
    let specifications = Specifications::of_environment(collection, environment);
    if let Some(why) = specifications.problems().next() {
        return Err(format!("It can't be used: {why}."));
    }
    if specifications.is_empty() {
        return Err(
            "This collection doesn't say which specification it comes from. Look for an OpenAPI \
             file, and suggest that the user imports it into the collection, or adds its path as a \
             `specification` line to collection.butter."
                .to_owned(),
        );
    }
    Ok(specifications)
}

/// A line about the collection's specifications.
fn specified(collection: &Collection) -> String {
    let specifications = Specifications::of(collection);
    let mut out = String::new();
    for (dir, specification) in specifications.all() {
        let _ = write!(
            out,
            "\nSpecification{}: {} ({})",
            if dir.as_os_str().is_empty() {
                String::new()
            } else {
                format!(" of {}/", slashes(dir))
            },
            specification.file().display(),
            specification.source()
        );
    }
    for why in specifications.problems() {
        let _ = write!(out, "\nNote: {why}.");
    }
    if specifications.is_empty() {
        out.push_str("\nSpecification: none is named, so responses aren't compared with one");
    }
    out
}

/// Every operation, with the request for it.
fn operations(collection: &Collection, specifications: &Specifications) -> String {
    let requests = collection.requests();
    let mut out = String::new();
    for (_, specification) in specifications.all() {
        for operation in specification.operations() {
            let request = requests.iter().find(|(_, entry)| {
                specifications
                    .operation_of(entry, None)
                    .is_some_and(|(s, o)| {
                        std::ptr::eq(s, specification) && o.name() == operation.name()
                    })
            });
            let _ = writeln!(
                out,
                "{}  {}  {}",
                operation.name(),
                request.map_or("no request".to_owned(), |(_, e)| slashes(&e.path)),
                operation.summary.unwrap_or_default()
            );
        }
    }
    out
}

/// `None` when the request has no specification that can be read.
fn compare(
    collection: &Collection,
    specifications: &Specifications,
    request: &Path,
    url: &str,
    response: &Response,
) -> Option<Checked> {
    specifications.at(request)?.ok()?;
    let requests = collection.requests();
    let (_, entry) = requests.iter().find(|(_, entry)| entry.path == request)?;
    Some(
        specifications
            .check(entry, Some(url), response)
            .unwrap_or_else(|why| Checked {
                notes: vec![why],
                ..Checked::default()
            }),
    )
}

/// How a response compares with the specification, hiding the values of
/// hidden fields.
fn compared(checked: &Checked, hide: &Hide, most: usize) -> String {
    let mut out = String::new();
    let what = match &checked.response {
        Some(response) => format!("{}, response {response}", checked.operation),
        None => checked.operation.clone(),
    };
    let left = checked.problems.len();
    if checked.operation.is_empty() {
        out.push_str("specification  not compared\n");
    } else if left == 0 {
        let _ = writeln!(out, "specification  matches {what}");
    } else {
        let _ = writeln!(
            out,
            "specification  {} from {what}. Tell the user; don't change a test to accept this.",
            count(left, "difference", "differences")
        );
    }
    for problem in checked.problems.iter().take(most) {
        let mut problem = problem.clone();
        if problem.found.is_some() && hide.names(&problem.place) {
            problem.found = Some(HIDDEN.to_owned());
        }
        // No colon: `password: …` reads as a value to hide.
        let text = format!("{}  {}", problem.place, problem.text());
        let _ = writeln!(out, "  ✗ {}", cut(&text, MESSAGE));
    }
    if left > most {
        let _ = writeln!(
            out,
            "  … and {} more. check_response lists them all.",
            left - most
        );
    }
    for note in &checked.notes {
        let _ = writeln!(out, "  note: {}", cut(note, MESSAGE));
    }
    out
}

/// What was found about a request's tests.
fn examined_text(examined: &Examined) -> String {
    let mut out = String::new();
    if examined.failing > 0 {
        let _ = writeln!(
            out,
            "{} on it as it is: see to that first. What no test notices is only listed once all pass.",
            count(examined.failing, "check fails", "checks fail")
        );
    }
    if examined.checks == 0 {
        out.push_str("There are no passing assertions or JavaScript tests to check.\n");
    } else if !examined.weak.is_empty() {
        let _ = writeln!(
            out,
            "{} of {} can't fail. Correct or remove them:",
            examined.weak.len(),
            count(examined.checks, "passing check", "passing checks")
        );
        for weak in &examined.weak {
            let _ = writeln!(
                out,
                "  ✗ {}\n    {}",
                cut(&weak.name, MESSAGE),
                Weak::why(examined.tried)
            );
        }
    } else if examined.notes.is_empty() {
        let _ = writeln!(
            out,
            "{} can fail: tried on {} changed responses.",
            count(examined.checks, "passing check", "passing checks"),
            examined.tried
        );
    }
    if !examined.unnoticed.is_empty() {
        out.push_str(
            "\nNo test notices when these change. Add tests for those the specification or the \
             user promises, and leave the rest:\n",
        );
        for gap in examined.unnoticed.iter().take(GAPS) {
            let _ = writeln!(out, "  {gap}");
        }
        if examined.unnoticed.len() > GAPS {
            let _ = writeln!(out, "  … and {} more", examined.unnoticed.len() - GAPS);
        }
    }
    for note in &examined.notes {
        let _ = writeln!(out, "note: {note}");
    }
    out
}

/// Something to send, as far as the user allows it.
struct Job<'a> {
    collection: &'a Collection,
    environment: Option<&'a str>,
    live: &'a Live,
    grant: &'a Grant,
    call: &'a Call,
    /// How long until the agent has to ask for the rest.
    run_for: Duration,
}

/// What a run did.
struct Sent {
    environment: String,
    hide: Hide,
    /// Each request, with the start of its response's body when it failed.
    ran: Vec<(Ran, String)>,
    /// How responses compare with the specification, by request.
    compared: Vec<(PathBuf, Checked)>,
    warnings: Vec<String>,
    totals: runner::Totals,
    /// The place of the request to go on from, when time ran out.
    next: Option<usize>,
    /// The user didn't allow a request of a run.
    said_no: bool,
}

/// Tells the app what an agent did. The answer to the agent doesn't depend
/// on whether that works.
fn note(live: &Live, call: &Call, item: Item, did: Did) {
    let _ = live.add(&call.agent, item, did);
}

fn item_for(entry: &RequestEntry) -> Item {
    Item {
        path: slashes(&entry.path),
        name: entry.request.name.clone(),
        method: entry
            .request
            .method
            .map_or("GET", |m| m.as_str())
            .to_owned(),
    }
}

fn item_of(ran: &Ran, hide: &Hide) -> Item {
    Item {
        path: slashes(&ran.file),
        name: hide.text(&ran.name),
        method: ran.method.clone(),
    }
}

/// The request at `start`, or the run of a folder.
fn item_at(collection: &Collection, start: &Path) -> Item {
    match collection.find(start) {
        Some(Node::Request(entry)) => item_for(entry),
        Some(Node::Folder(folder)) => Item {
            path: slashes(start),
            name: folder.name.clone(),
            method: "RUN".to_owned(),
        },
        None => Item {
            path: String::new(),
            name: collection.name.clone(),
            method: "RUN".to_owned(),
        },
    }
}

/// A refusal, as a sentence for the agent.
fn refused(why: &Refusal) -> String {
    let mut text = why.to_string();
    if !text.ends_with('.') {
        text.push('.');
    }
    text.push_str(" Tell the user, and don't look for another way.");
    text
}

/// The environments agents may send with; `None` is without one.
fn allowed<'a>(
    collection: &'a Collection,
    permissions: &Permissions,
) -> Vec<Option<&'a Environment>> {
    let protection = Protection::new(&collection.root);
    let sends = |name: Option<&str>| {
        permissions.rule(name).access != Access::Off
            && name.is_none_or(|name| protection.is_protected(name).is_ok_and(|yes| !yes))
    };
    collection
        .environments
        .iter()
        .map(Some)
        .chain([None])
        .filter(|environment| sends(environment.map(|e| e.name.as_str())))
        .collect()
}

/// `path` with `/` between its parts.
fn slashes(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A path an agent gave, without `./` and the like.
fn tidy(path: &str) -> PathBuf {
    Path::new(path.trim())
        .components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .collect()
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The request at a path, or the only one with that name.
fn find<'a>(
    collection: &'a Collection,
    asked: &str,
) -> Result<(Vec<&'a Folder>, &'a RequestEntry), String> {
    let path = tidy(asked);
    let requests = collection.requests();
    let named = |(_, entry): &&(Vec<&Folder>, &RequestEntry)| entry.request.name == asked.trim();
    let at = requests
        .iter()
        .find(|(_, entry)| entry.path == path)
        .or_else(|| {
            let mut same = requests.iter().filter(named);
            same.next().filter(|_| same.next().is_none())
        });
    match at {
        Some(found) => Ok(found.clone()),
        None => Err(
            match collection
                .problems
                .iter()
                .find(|problem| problem.path == path)
            {
                Some(problem) => format!("The request can't be read: {problem}"),
                None => {
                    format!("There is no request `{asked}`. list_requests gives their files.")
                }
            },
        ),
    }
}

fn folder_path(collection: &Collection, asked: &str) -> Result<PathBuf, String> {
    let path = tidy(asked);
    let known = collection
        .requests()
        .iter()
        .any(|(folders, _)| folders.iter().any(|folder| folder.path == path));
    if known || path.as_os_str().is_empty() {
        Ok(path)
    } else {
        Err(format!("There is no folder `{asked}` with requests in it."))
    }
}

/// Opens a request to write it, when it is still as the agent read it.
fn open_as_read(path: &Path, read: &str) -> Result<RequestFile, String> {
    let file = RequestFile::open(path).map_err(|err| format!("Not saved: {err}"))?;
    // After opening: what is compared is at least as new as what is
    // written over.
    if version(path)? != read.trim() {
        return Err(
            "Not saved: the request has changed since you read it. Read it again with \
             get_request, and make your changes to what is there now."
                .to_owned(),
        );
    }
    Ok(file)
}

/// Tells whether a request's file, or its tests, changed.
fn version(path: &Path) -> Result<String, String> {
    let mut hasher = DefaultHasher::new();
    fs::read(path)
        .map_err(|err| format!("{} can't be read: {err}", path.display()))?
        .hash(&mut hasher);
    if path.extension().is_some_and(|e| e == "butter") {
        fs::read(path.with_extension("test.js"))
            .ok()
            .hash(&mut hasher);
    }
    Ok(format!("{:016x}", hasher.finish()))
}

/// The tests a request has, in a few words.
fn checks_of(entry: &RequestEntry) -> String {
    let request = &entry.request;
    let mut parts = Vec::new();
    let on = request.assertions.iter().filter(|a| a.enabled).count();
    if on > 0 {
        parts.push(count(on, "assertion", "assertions"));
    }
    if request.tests.is_some() {
        parts.push("JavaScript tests".to_owned());
    }
    if request.python.tests.is_some() {
        parts.push("Python tests".to_owned());
    }
    if parts.is_empty() {
        "no tests".to_owned()
    } else {
        parts.join(", ")
    }
}

/// What a request gets from its folders and collection.
fn inherited(collection: &Collection, folders: &[&Folder]) -> Vec<String> {
    let mut found = Vec::new();
    let levels = std::iter::once(("the collection".to_owned(), &collection.defaults)).chain(
        folders
            .iter()
            .map(|f| (format!("the folder {}", slashes(&f.path)), &f.defaults)),
    );
    for (place, defaults) in levels {
        let mut what = Vec::new();
        if defaults.headers.iter().any(|h| h.enabled) {
            what.push("headers");
        }
        if !matches!(defaults.auth, Auth::None | Auth::Inherit) {
            what.push("auth");
        }
        if defaults.script_pre_request.is_some() || defaults.script_post_response.is_some() {
            what.push("scripts");
        }
        if defaults.tests.is_some() {
            what.push("tests");
        }
        if !what.is_empty() {
            found.push(format!("{} from {place}", what.join(" and ")));
        }
    }
    found
}

/// Everything about a request but its tests, with what it hides hidden.
fn describe(entry: &RequestEntry, hide: &Hide) -> String {
    let request = &entry.request;
    let mut out = format!(
        "{}  \"{}\"\n{} {}\n",
        slashes(&entry.path),
        request.name,
        request.method.map_or("GET", |m| m.as_str()),
        request.url
    );
    let mut list = |title: &str, pairs: &[KeyValue]| {
        if pairs.is_empty() {
            return;
        }
        let _ = writeln!(out, "\n{title}:");
        for pair in pairs {
            let _ = write!(
                out,
                "  {}: {}",
                pair.name,
                hide.value_of(&pair.name, &pair.value)
            );
            if !pair.enabled {
                out.push_str("  (switched off)");
            }
            let about = pair.about.as_text();
            if !about.is_empty() {
                let _ = write!(out, "  — {about}");
            }
            out.push('\n');
        }
    };
    list("Query parameters", &request.query);
    list("Path parameters", &request.path_params);
    list("Headers", &request.headers);
    list("Variables set before sending", &request.vars_pre_request);
    list(
        "Variables taken from the response",
        &request.vars_post_response,
    );
    if let Some(auth) = describe_auth(&request.auth) {
        let _ = writeln!(out, "\nAuth: {auth}");
    }
    if let Some((kind, text)) = describe_body(&request.body, hide) {
        let _ = writeln!(out, "\nBody ({kind}):\n{}", cut(&text, BODY));
    }
    for (title, script) in [
        ("Pre-request script", &request.script_pre_request),
        ("Post-response script", &request.script_post_response),
    ] {
        if let Some(script) = script {
            let _ = writeln!(out, "\n{title}:\n{}", script.trim_end());
        }
    }
    if let Some(docs) = &request.docs {
        let _ = writeln!(out, "\nDocs:\n{}", cut(docs.trim_end(), BODY));
    }
    hide.text(&out)
}

/// How a request signs in: which variables it uses, never a value written
/// in the file.
fn describe_auth(auth: &Auth) -> Option<String> {
    let value = |text: &str| {
        if text.is_empty() || text.contains("{{") {
            text.to_owned()
        } else {
            HIDDEN.to_owned()
        }
    };
    Some(match auth {
        Auth::None => return None,
        Auth::Inherit => "from the folder or collection".to_owned(),
        Auth::Basic { username, password } => format!("basic, {username} with {}", value(password)),
        Auth::Bearer { token } => format!("bearer {}", value(token)),
        Auth::Digest { username, password } => {
            format!("digest, {username} with {}", value(password))
        }
        Auth::Ntlm {
            username, password, ..
        } => format!("NTLM, {username} with {}", value(password)),
        Auth::Wsse { username, password } => format!("WSSE, {username} with {}", value(password)),
        Auth::ApiKey { key, value: v, .. } => format!("API key, {key}: {}", value(v)),
        Auth::AwsV4 { .. } => "AWS signature".to_owned(),
        Auth::OAuth2 { .. } => "OAuth 2.0, which Butter can't send yet".to_owned(),
        Auth::Unknown { mode, .. } => format!("{mode}, which Butter can't send"),
    })
}

fn describe_body(body: &Body, hide: &Hide) -> Option<(&'static str, String)> {
    let line = |name: &str, value: &str, enabled: bool| {
        format!(
            "  {name}: {}{}",
            hide.value_of(name, value),
            if enabled { "" } else { "  (switched off)" }
        )
    };
    Some(match body {
        Body::None => return None,
        Body::Json(text) => ("JSON", hide.body(text)),
        Body::Text(text) => ("text", text.clone()),
        Body::Xml(text) => ("XML", text.clone()),
        Body::Sparql(text) => ("SPARQL", text.clone()),
        Body::GraphQl { query, variables } => (
            "GraphQL",
            format!("{query}\n\nVariables:\n{}", hide.body(variables)),
        ),
        Body::Form(fields) => (
            "form",
            fields
                .iter()
                .map(|f| line(&f.name, &f.value, f.enabled))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Body::Multipart(parts) => (
            "multipart form",
            parts
                .iter()
                .map(|part| match &part.value {
                    PartValue::Text(text) => line(&part.name, text, part.enabled),
                    PartValue::Files(files) => {
                        let files: Vec<String> = files.iter().map(|f| slashes(f)).collect();
                        line(
                            &part.name,
                            &format!("file {}", files.join(", ")),
                            part.enabled,
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Body::File(files) => (
            "file",
            files
                .iter()
                .find(|f| f.enabled)
                .map_or_default(|f| format!("  {}", slashes(&f.path))),
        ),
        Body::Unknown(kind) => ("unknown", kind.clone()),
    })
}

// ----- What was sent -----

fn hops(ran: &Ran) -> &[Hop] {
    match &ran.result {
        RanResult::Response(exchange) => &exchange.hops,
        RanResult::NotSent(err) => &err.hops,
        RanResult::Skipped | RanResult::NotPrepared(_) => &[],
    }
}

/// Takes what must stay hidden from what was sent and came back.
fn learn(hide: &mut Hide, ran: &Ran) {
    for secret in &ran.secrets {
        hide.secret(secret);
    }
    for hop in hops(ran) {
        hide.learn_headers(&hop.request.headers);
        hide.learn_headers(&hop.response.headers);
        hide.learn_body(&hop.request.body);
        hide.learn_body(&hop.response.body);
    }
}

/// Lets go of what a long run needn't keep, and returns the start of a
/// failed request's body.
fn keep(ran: &mut Ran, hide: &Hide, single: bool) -> String {
    let failed = ran.verdict() == Verdict::Failed;
    let RanResult::Response(exchange) = &mut ran.result else {
        return String::new();
    };
    let response = exchange.response();
    let excerpt = if failed {
        body(
            &response.body,
            response.header("content-type"),
            FAILED_BODY,
            hide,
        )
    } else {
        String::new()
    };
    for hop in &mut exchange.hops {
        hop.raw.request = Vec::new();
        hop.raw.response = Vec::new();
        if !single {
            hop.request.body = Vec::new();
            hop.response.body = Vec::new();
        }
    }
    excerpt
}

/// Where a request really went, and what came of it.
fn sent_to(ran: &Ran, pad: &str) -> String {
    let mut out = String::new();
    let hops = hops(ran);
    for (i, hop) in hops.iter().enumerate() {
        let label = if i == 0 { "sent to    " } else { "then to    " };
        let _ = writeln!(
            out,
            "{pad}{label}  {} {}",
            hop.request.method, hop.request.url
        );
        if i + 1 < hops.len() || matches!(ran.result, RanResult::NotSent(_)) {
            let _ = writeln!(
                out,
                "{pad}answered     {} {}",
                hop.response.status, hop.response.reason
            );
        }
    }
    match &ran.result {
        RanResult::Response(exchange) => {
            let response = exchange.response();
            let _ = writeln!(
                out,
                "{pad}status       {}, {}",
                format!("{} {}", response.status, response.reason).trim_end(),
                format_duration(exchange.total_time())
            );
        }
        RanResult::Skipped => {
            let _ = writeln!(out, "{pad}Not sent: its pre-request script skipped it.");
        }
        RanResult::NotPrepared(why) => {
            let _ = writeln!(out, "{pad}Not sent: {why}");
        }
        RanResult::NotSent(err) => out.push_str(&not_sent(ran, err, pad)),
    }
    out
}

fn not_sent(ran: &Ran, err: &SendError, pad: &str) -> String {
    let target = ran
        .request
        .as_ref()
        .map_or_default(|r| format!("{} {}", r.method, r.url));
    let why = &err.message;
    match (err.kind, err.hops.is_empty()) {
        (ErrorKind::NotAllowed, true) => format!(
            "{pad}Not sent ({target}): {why} Tell the user, and don't look for another way.\n"
        ),
        (ErrorKind::NotAllowed, false) => format!(
            "{pad}That answer led somewhere else, which wasn't followed: {why} Tell the user, \
             and don't look for another way.\n"
        ),
        // It may have arrived: a timeout doesn't say.
        (_, _) => format!("{pad}No response from {target}: {why}\n"),
    }
}

/// How many checks passed, when there are any.
fn checks_line(ran: &Ran) -> Option<String> {
    let report = &ran.report;
    let skipped = report.skipped();
    if !report.checked() && skipped == 0 {
        return None;
    }
    let (passed, failed) = ran.assertion_counts();
    Some(format!(
        "{} passed, {} failed{}",
        passed + report.passed(),
        failed + report.failed(),
        and_skipped(skipped)
    ))
}

/// The end of a line of counts, when tests were skipped.
fn and_skipped(tests: usize) -> String {
    if tests == 0 {
        String::new()
    } else {
        format!(", {tests} skipped")
    }
}

/// How each check went, with what scripts logged. Without `all`, only what
/// went wrong.
fn results(ran: &Ran, hide: &Hide, all: bool) -> String {
    let report = &ran.report;
    let mut out = String::new();
    for assertion in &report.assertions {
        if !assertion.passed {
            let _ = writeln!(out, "  ✗ {}", cut(&assertion.label(), MESSAGE));
            if hide.names(&assertion.target) {
                let _ = writeln!(out, "    its value is {HIDDEN}");
            } else if let Some(message) = &assertion.message {
                let _ = writeln!(out, "    {}", cut(message, MESSAGE));
            }
        } else if all {
            let _ = writeln!(out, "  ✓ {}", cut(&assertion.label(), MESSAGE));
        }
    }
    for test in report.tests() {
        match &test.failure {
            Some(failure) => {
                let _ = writeln!(
                    out,
                    "  ✗ {}\n    {}",
                    cut(&test.name, MESSAGE),
                    cut(&failure.message, MESSAGE)
                );
            }
            None if all => {
                let _ = match test.skipped_text() {
                    Some(skipped) => writeln!(
                        out,
                        "  – {} ({})",
                        cut(&test.name, MESSAGE),
                        cut(&skipped, MESSAGE)
                    ),
                    None => writeln!(out, "  ✓ {}", cut(&test.name, MESSAGE)),
                };
            }
            None => {}
        }
    }
    for (phase, error) in report.errors() {
        let _ = write!(
            out,
            "  ✗ the {} script failed: {}",
            phase_name(phase),
            cut(&error.message, MESSAGE)
        );
        if let Some(at) = &error.location {
            let _ = write!(out, " ({at})");
        }
        out.push('\n');
    }
    let logs = report.logs().count();
    if all || !report.ok() {
        for (_, log) in report.logs().take(LOGS) {
            let _ = writeln!(out, "  log: {}", cut(&log.text, MESSAGE));
        }
        if logs > LOGS {
            let _ = writeln!(out, "  … and {} more log lines", logs - LOGS);
        }
    }
    for note in report.notes.iter().chain(&ran.warnings) {
        let _ = writeln!(out, "  note: {}", cut(note, MESSAGE));
    }
    out
}

/// A run in numbers, then what failed.
fn summary(sent: &Sent, asked: usize) -> String {
    let totals = &sent.totals;
    let mut out = format!(
        "environment  {}\nrequests     {} of {asked} passed, {} failed",
        sent.environment, totals.passed, totals.failed
    );
    for (n, what) in [
        (totals.skipped, "skipped by a script"),
        (totals.not_run, "not run"),
    ] {
        if n > 0 {
            let _ = write!(out, ", {n} {what}");
        }
    }
    let _ = writeln!(
        out,
        "\nchecks       {} passed, {} failed{}",
        totals.assertions_passed + totals.tests_passed,
        totals.assertions_failed + totals.tests_failed,
        and_skipped(totals.tests_skipped)
    );
    match totals.stopped {
        Some(Stopped::Cancelled) if sent.said_no => {
            out.push_str("The run stopped at the request the user didn't allow.\n");
        }
        Some(Stopped::Cancelled) if sent.next.is_none() => out.push_str("It was cancelled.\n"),
        Some(Stopped::Script) => out.push_str("A script stopped the run.\n"),
        Some(Stopped::TooManySends) => {
            out.push_str("Stopped: scripts kept choosing the next request.\n");
        }
        _ => {}
    }
    let failed: Vec<_> = sent
        .ran
        .iter()
        .filter(|(ran, _)| matches!(ran.verdict(), Verdict::Failed | Verdict::Unreachable))
        .collect();
    for (ran, excerpt) in failed.iter().take(FAILURES) {
        let _ = writeln!(out, "\nFailed: {}  \"{}\"", slashes(&ran.file), ran.name);
        out.push_str(&sent_to(ran, "  "));
        out.push_str(&results(ran, &sent.hide, false));
        out.push_str(excerpt);
    }
    if failed.len() > FAILURES {
        out.push_str("\nAlso failed:\n");
        for (ran, _) in &failed[FAILURES..] {
            let _ = writeln!(out, "  {}", slashes(&ran.file));
        }
    }
    let differ: Vec<_> = sent
        .compared
        .iter()
        .filter(|(_, checked)| !checked.matches())
        .collect();
    if !sent.compared.is_empty() {
        let same = sent
            .compared
            .iter()
            .filter(|(_, c)| c.matches() && !c.operation.is_empty())
            .count();
        let _ = writeln!(
            out,
            "\nCompared with the specification: {same} match, {} differ",
            differ.len()
        );
    }
    for (file, checked) in differ.iter().take(FAILURES) {
        let _ = writeln!(out, "\n{}", slashes(file));
        out.push_str(&compared(checked, &sent.hide, 5));
    }
    if differ.len() > FAILURES {
        let _ = writeln!(out, "… and {} more", differ.len() - FAILURES);
    }
    let unchecked: BTreeSet<String> = sent
        .ran
        .iter()
        .filter(|(ran, _)| matches!(ran.result, RanResult::Response(_)) && !ran.report.checked())
        .map(|(ran, _)| slashes(&ran.file))
        .collect();
    if !unchecked.is_empty() {
        let shown: Vec<&str> = unchecked.iter().take(50).map(String::as_str).collect();
        let _ = write!(
            out,
            "\n{} without any tests{}, so only the status counted: {}",
            count(unchecked.len(), "request ran", "requests ran"),
            if totals.tests_skipped > 0 {
                " that weren't skipped"
            } else {
                ""
            },
            shown.join(", ")
        );
        if unchecked.len() > shown.len() {
            out.push_str(", …");
        }
        out.push('\n');
    }
    out
}

/// A response's body under its heading, hidden values hidden before it is
/// cut, so that none is left in part.
fn body(bytes: &[u8], kind: Option<&str>, limit: usize, hide: &Hide) -> String {
    if bytes.is_empty() {
        return "\nbody: empty\n".to_owned();
    }
    let read = &bytes[..bytes.len().min(BODY_READ)];
    let text = match std::str::from_utf8(read) {
        Ok(text) => text,
        // Cut inside a character.
        Err(err) if err.error_len().is_none() && read.len() < bytes.len() => {
            std::str::from_utf8(&read[..err.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => {
            return format!(
                "\nbody: {} bytes that aren't text ({})\n",
                bytes.len(),
                kind.unwrap_or("no content type")
            );
        }
    };
    let text = hide.body(text);
    let length = text.chars().count();
    if length <= limit && read.len() == bytes.len() {
        return format!("\nbody\n{text}\n");
    }
    let shown: String = text.chars().take(limit).collect();
    format!(
        "\nbody (the first {limit} characters of {} bytes)\n{shown}\n",
        bytes.len()
    )
}

/// `text` cut to `limit` characters, saying so.
fn cut(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}… (cut)", &text[..at]),
        None => text.to_owned(),
    }
}

// ----- Checking what is written -----

/// The assertions to save: those wanted, with what the file says about each
/// kept, and the ones the user switched off.
fn merged(current: &[KeyValue], wanted: &[Assertion]) -> Result<Vec<KeyValue>, String> {
    let mut left: Vec<&KeyValue> = current.iter().collect();
    let mut out = Vec::with_capacity(wanted.len());
    for assertion in wanted {
        let (check, expect) = (assertion.check.trim(), assertion.expect.trim());
        if check.contains(HIDDEN) || expect.contains(HIDDEN) {
            return Err(hidden_written());
        }
        if [check, expect].iter().any(|t| t.contains(['\n', '\r'])) {
            return Err(format!("Not saved: `{check}` has to fit on one line."));
        }
        assertions::check_written(check, expect)
            .map_err(|why| format!("Not saved: `{check}: {expect}` won't work: {why}"))?;
        let same = |pair: &&KeyValue| {
            pair.name == check && assertions::split(&pair.value) == assertions::split(expect)
        };
        out.push(match left.iter().position(same) {
            Some(at) => left.remove(at).clone(),
            None => KeyValue::new(check, expect),
        });
    }
    out.extend(left.into_iter().filter(|pair| !pair.enabled).cloned());
    Ok(out)
}

fn hidden_written() -> String {
    format!(
        "Not saved: the tests hold \"{HIDDEN}\", which stands for a value you can't see. \
         Use a variable in its place, or leave that part of the file as it is."
    )
}

/// Refuses tests that couldn't run.
fn check_script(request: &Path, tests: &str) -> Result<(), String> {
    if tests.contains(HIDDEN) {
        return Err(hidden_written());
    }
    if tests.trim().is_empty() {
        return Ok(());
    }
    let script = Script {
        source: tests.to_owned(),
        file: request.with_extension("test.js"),
        line: 1,
    };
    script::check_syntax(&script).map_err(|err| {
        let at = err
            .location
            .map_or_default(|at| format!(" on line {}", at.line));
        format!("Not saved: the tests can't be read{at}: {}", err.message)
    })?;
    let unsupported = script::unsupported(tests);
    if unsupported.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Not saved: tests in Butter don't have {}. test_guide says what they have.",
        unsupported.join(", ")
    ))
}

mod write;

#[cfg(test)]
mod tests;
