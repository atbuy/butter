//! Running request scripts: JavaScript in an embedded QuickJS engine.
//!
//! A script sees the request as `req`, after sending the response as `res`,
//! the variables as `vars` and `env`, `console`, and `test` and `expect` for
//! checks. Scripts written for `.bru` collections, and the scripts kept from
//! imported collections, run unchanged: the names their APIs use are there
//! too (see `compat.js`), and using something Butter can't do throws an error
//! that says so.
//!
//! Scripts run in a sandbox: no files, network, processes or modules. Each
//! run has its own engine with a memory limit and a time limit, and can be
//! stopped from another thread. [`run`] blocks, so call it off the UI thread.

pub mod help;
mod python;
mod request;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::promise::PromiseState;
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Promise, Runtime, Value,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

pub use python::stop_idle_workers;
pub use request::{NewBody, ScriptRequest};

use crate::http::Response;
use crate::vars::{Layer, Source, Variables};

/// The script API, `expect`, and the names other script APIs use.
const PRELUDE: &str = concat!(
    "(function (host, input, unsupported) {\n'use strict';\n",
    include_str!("api.js"),
    include_str!("expect.js"),
    include_str!("compat.js"),
    "\nreturn { runTimer, finish };\n})"
);

/// What the prelude is called in stack traces; never a script's name.
const PRELUDE_NAME: &str = "<butter>";

/// Lines the wrapper puts before a script's first line.
const WRAPPER_LINES: u32 = 1;

/// The most log lines kept from one run, and the most text.
const MAX_LOGS: usize = 1000;
const MAX_LOG_BYTES: usize = 1 << 20;

/// Parts of the script APIs Butter doesn't provide. Using one throws an
/// error naming it. Roots are `bru`, `req`, `res` and `pm`; `pm` names
/// also cover `insomnia`.
const UNSUPPORTED: &[&str] = &[
    "bru.sendRequest",
    "bru.runRequest",
    "bru.getGlobalEnvVar",
    "bru.setGlobalEnvVar",
    "bru.getOauth2CredentialVar",
    "bru.getSecretVar",
    "bru.cookies",
    "bru.visualize",
    "bru.getTestResults",
    "bru.getAssertionResults",
    "req.getAuthMode",
    "req.onFail",
    "res.setBody",
    "pm.sendRequest",
    "pm.visualizer",
    "pm.cookies",
    "pm.vault",
    "pm.require",
    "pm.request.auth",
    "pm.request.url.query",
    "pm.response.cookies",
];

/// One script and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub source: String,
    /// The file the script is in: a sidecar `.js` file, or the `.bru` file.
    pub file: PathBuf,
    /// The line of `file` the script starts on, from 1.
    pub line: u32,
}

/// When scripts run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    PreRequest,
    PostResponse,
    Tests,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::PreRequest => "pre-request",
            Phase::PostResponse => "post-response",
            Phase::Tests => "tests",
        }
    }
}

/// How long and how much memory a run may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    /// In bytes.
    pub memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(10),
            memory: 256 << 20,
        }
    }
}

/// Names scripts can read about where they run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub collection_name: String,
    pub collection_dir: PathBuf,
    /// The selected environment.
    pub environment: Option<String>,
    /// Where a collection run is, when the request is sent by one.
    pub iteration: Option<IterationInfo>,
}

/// Which round of a collection run a request is sent in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IterationInfo {
    /// Counted from 0.
    pub index: usize,
    pub count: usize,
    /// The data file's row for this round, in the file's column order.
    pub data: Vec<(String, String)>,
}

/// What the scripts of one run start from.
#[derive(Debug, Clone)]
pub struct Input<'a> {
    pub phase: Phase,
    pub request: ScriptRequest,
    /// The response and how long it took, after sending.
    pub response: Option<(&'a Response, Duration)>,
    /// The variables in scope. Its runtime layer is replaced by `runtime`.
    pub variables: Variables,
    /// Runtime variables. Scripts can store any JSON value in one; it is
    /// filled in as text, JSON for anything but a string.
    pub runtime: BTreeMap<String, Json>,
    pub info: Info,
}

/// A line written with `console`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log {
    pub level: LogLevel,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Log,
    Info,
    Warn,
    Error,
    Debug,
}

/// A line in a script's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub file: PathBuf,
    /// From 1.
    pub line: u32,
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file.display(), self.line)
    }
}

/// A `test(name, fn)` and how it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub name: String,
    /// Why it failed; `None` when it didn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    /// The reason it gave to `skip()`, empty when it
    /// gave none; `None` when it ran to its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

impl TestResult {
    pub fn passed(&self) -> bool {
        self.failure.is_none() && !self.skipped()
    }

    pub fn failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Whether it left with `skip()`: it neither passed nor failed.
    pub fn skipped(&self) -> bool {
        self.skipped.is_some()
    }

    /// That it was skipped, and why when it said so.
    pub fn skipped_text(&self) -> Option<String> {
        self.skipped.as_ref().map(|reason| {
            if reason.trim().is_empty() {
                "skipped".to_owned()
            } else {
                format!("skipped: {}", reason.trim())
            }
        })
    }
}

/// Why a test failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub message: String,
    /// The expected and actual values of a failed `expect`, as text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

/// Where a variable a script changed lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Environment,
    Collection,
}

/// A change a script made on purpose to an environment or collection
/// variable. Runtime variables are in [`Outcome::runtime`] instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarChange {
    pub scope: Scope,
    pub name: String,
    /// `None` when the variable was removed.
    pub value: Option<String>,
    /// The script asked for the change to be saved to the file.
    pub persist: bool,
}

/// What scripts asked of a collection run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Control {
    /// Don't send this request.
    pub skip_request: bool,
    /// Stop the run after this request.
    pub stop: bool,
    /// The request to run next, by name.
    pub next_request: Option<String>,
}

/// Why a run stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The script threw, or didn't compile.
    Thrown,
    TimedOut,
    OutOfMemory,
    Cancelled,
}

/// A script that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptError {
    pub kind: ErrorKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.location {
            Some(at) => write!(f, "{at}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ScriptError {}

/// What a run came to.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The request with the scripts' changes; apply it with
    /// [`ScriptRequest::apply`].
    pub request: ScriptRequest,
    pub runtime: BTreeMap<String, Json>,
    pub changes: Vec<VarChange>,
    pub logs: Vec<Log>,
    pub tests: Vec<TestResult>,
    pub control: Control,
    /// Set when a script failed; the scripts after it didn't run.
    pub error: Option<ScriptError>,
}

/// Runs JavaScript scripts one after another in one engine, so variables
/// one sets are there for the next. Stops at the first that fails. `cancel`
/// stops the run from another thread.
pub fn run(
    scripts: &[Script],
    input: &Input<'_>,
    limits: Limits,
    cancel: &Arc<AtomicBool>,
) -> Outcome {
    run_with(scripts, input, limits, cancel, None)
}

/// Where a run's Python scripts run: the interpreter's setup, and the
/// collection they belong to.
#[derive(Debug, Clone, Copy)]
pub struct PythonHost<'a> {
    pub setup: &'a crate::python::Setup,
    pub root: &'a Path,
}

/// Whether a script is a Python one, by its file.
pub fn is_python(script: &Script) -> bool {
    script.file.extension().is_some_and(|e| e == "py")
}

/// Runs scripts one after another, JavaScript ones in one engine and Python
/// ones in the collection's Python worker, so variables one sets are there
/// for the next and a change to the request carries on. Stops at the first
/// that fails. `cancel` stops the run from another thread. Without `python`,
/// a Python script fails.
pub fn run_with(
    scripts: &[Script],
    input: &Input<'_>,
    limits: Limits,
    cancel: &Arc<AtomicBool>,
    python: Option<PythonHost<'_>>,
) -> Outcome {
    let deadline = Instant::now() + limits.time;
    let state = Rc::new(RefCell::new(State::new(input, scripts, deadline, cancel)));
    let mut request = input.request.clone();
    let mut error = None;
    let mut start = 0;
    while start < scripts.len() && error.is_none() {
        let language = is_python(&scripts[start]);
        let end = scripts[start..]
            .iter()
            .position(|s| is_python(s) != language)
            .map_or(scripts.len(), |n| start + n);
        let segment = &scripts[start..end];
        state.borrow_mut().script_base = start;
        let input = Input {
            request: request.settled(),
            ..input.clone()
        };
        let mut changed = input.request.clone();
        let result = if language {
            match python {
                Some(host) => python::run(segment, &input, &mut changed, &state, host, limits),
                None => Err(ScriptError {
                    kind: ErrorKind::Thrown,
                    message: "Python scripts can't run here".into(),
                    location: None,
                }),
            }
        } else {
            Engine {
                scripts: segment,
                state: &state,
                limits,
                deadline,
                cancel,
            }
            .run(&input, &mut changed)
        };
        match result {
            Ok(()) => request.carry_on(changed),
            Err(e) => error = Some(e),
        }
        let mut state = state.borrow_mut();
        state.test_base = state.tests.iter().map(|(i, _)| i + 1).max().unwrap_or(0);
        drop(state);
        start = end;
    }

    let state = Rc::try_unwrap(state).map_or_else(|rc| rc.borrow().clone(), RefCell::into_inner);
    let mut tests = state.tests;
    tests.sort_by_key(|(index, _)| *index);
    Outcome {
        request,
        runtime: state.runtime,
        changes: state.changes,
        logs: state.logs,
        tests: tests.into_iter().map(|(_, t)| t).collect(),
        control: state.control,
        error,
    }
}

/// Whether a JavaScript script can be read, without running it.
///
/// # Errors
///
/// Returns what is wrong and where, as running it would.
pub fn check_syntax(script: &Script) -> Result<(), ScriptError> {
    let input = Input {
        phase: Phase::Tests,
        request: ScriptRequest::new(&crate::model::Request::default()),
        response: None,
        variables: Variables::default(),
        runtime: BTreeMap::new(),
        info: Info::default(),
    };
    let limits = Limits::default();
    let deadline = Instant::now() + limits.time;
    let cancel = Arc::new(AtomicBool::new(false));
    let scripts = std::slice::from_ref(script);
    let state = Rc::new(RefCell::new(State::new(&input, scripts, deadline, &cancel)));
    let engine = Engine {
        scripts,
        state: &state,
        limits,
        deadline,
        cancel: &cancel,
    };
    engine.in_context(|ctx| engine.function(ctx, script).map(|_| ()))
}

/// Every place a script uses a part of the script APIs Butter doesn't
/// provide, such as `pm.sendRequest` or `require(…)`, once each.
pub fn unsupported(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for path in UNSUPPORTED {
        let aliases = match path.strip_prefix("pm.") {
            Some(rest) => vec![(*path).to_owned(), format!("insomnia.{rest}")],
            None => vec![(*path).to_owned()],
        };
        for name in aliases {
            if names(source, &name).next().is_some() && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    if names(source, "require").any(|end| source[end..].trim_start().starts_with('(')) {
        found.push("require".to_owned());
    }
    found
}

/// Where `name` appears in `source` as a whole name, not as part of a longer
/// one or a property of something else: the positions just after it.
fn names<'a>(source: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    let is_name = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    source.match_indices(name).filter_map(move |(at, _)| {
        let end = at + name.len();
        let before = source[..at].chars().next_back();
        let after = source[end..].chars().next();
        (!before.is_some_and(|c| is_name(c) || c == '.') && !after.is_some_and(is_name))
            .then_some(end)
    })
}

/// What scripts change while they run, shared with the host function.
#[derive(Debug, Clone)]
struct State {
    variables: Variables,
    runtime: BTreeMap<String, Json>,
    changes: Vec<VarChange>,
    logs: Vec<Log>,
    log_bytes: usize,
    /// With the order the tests were declared in.
    tests: Vec<(u64, TestResult)>,
    /// Added to the order the scripts report, which counts from 0 in each
    /// engine: the tests of the scripts run before.
    test_base: u64,
    /// Where the scripts running now start in `scripts`: Python reports a
    /// script by its place among those it was given.
    script_base: usize,
    control: Control,
    /// For the locations of failed tests.
    scripts: Vec<Script>,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
}

struct Engine<'a> {
    scripts: &'a [Script],
    state: &'a Rc<RefCell<State>>,
    limits: Limits,
    deadline: Instant,
    cancel: &'a Arc<AtomicBool>,
}

impl Engine<'_> {
    fn run(&self, input: &Input<'_>, request: &mut ScriptRequest) -> Result<(), ScriptError> {
        self.in_context(|ctx| self.run_in(ctx, input, request))
    }

    fn in_context(
        &self,
        work: impl FnOnce(&Ctx<'_>) -> Result<(), ScriptError>,
    ) -> Result<(), ScriptError> {
        let internal = |e: rquickjs::Error| ScriptError {
            kind: ErrorKind::Thrown,
            message: format!("the script engine couldn't start: {e}"),
            location: None,
        };
        let runtime = Runtime::new().map_err(internal)?;
        runtime.set_memory_limit(self.limits.memory);
        runtime.set_max_stack_size(1 << 20);
        let cancel = Arc::clone(self.cancel);
        let deadline = self.deadline;
        runtime.set_interrupt_handler(Some(Box::new(move || {
            cancel.load(Ordering::Relaxed) || Instant::now() >= deadline
        })));
        let context = Context::full(&runtime).map_err(internal)?;
        context.with(|ctx| work(&ctx))
    }

    /// A script as a function to call.
    fn function<'js>(&self, ctx: &Ctx<'js>, script: &Script) -> Result<Function<'js>, ScriptError> {
        let wrapped = format!("(async function () {{\n{}\n}})", script.source);
        self.eval(ctx, &wrapped, &label(script))
    }

    fn run_in(
        &self,
        ctx: &Ctx<'_>,
        input: &Input<'_>,
        request: &mut ScriptRequest,
    ) -> Result<(), ScriptError> {
        let prelude: Function = self.eval(ctx, PRELUDE, PRELUDE_NAME)?;
        let host = host_function(ctx, self.state)?;
        let api: rquickjs::Object = prelude
            .call((host, input_json(input), Json::from(UNSUPPORTED).to_string()))
            .catch(ctx)
            .map_err(|e| self.error(ctx, &e))?;
        let run_timer: Function = api
            .get("runTimer")
            .catch(ctx)
            .map_err(|e| self.error(ctx, &e))?;
        let finish: Function = api
            .get("finish")
            .catch(ctx)
            .map_err(|e| self.error(ctx, &e))?;

        for script in self.scripts {
            let function = self.function(ctx, script)?;
            let promise: Promise = function
                .call(())
                .catch(ctx)
                .map_err(|e| self.error(ctx, &e))?;
            self.drive(ctx, &run_timer)?;
            match promise.state() {
                PromiseState::Resolved => {}
                PromiseState::Rejected => {
                    let reason = promise.result::<Value>().map(|r| r.catch(ctx));
                    if let Some(Err(e)) = reason {
                        return Err(self.error(ctx, &e));
                    }
                }
                PromiseState::Pending => {
                    return Err(ScriptError {
                        kind: ErrorKind::Thrown,
                        message: "the script waits for a promise that never settles".into(),
                        location: self.location(&script_frame(script)),
                    });
                }
            }
        }

        let finished: String = finish
            .call(())
            .catch(ctx)
            .map_err(|e| self.error(ctx, &e))?;
        let finished: Finished = serde_json::from_str(&finished).map_err(|e| ScriptError {
            kind: ErrorKind::Thrown,
            message: format!("the script engine returned something unexpected: {e}"),
            location: None,
        })?;
        let mut state = self.state.borrow_mut();
        for (index, name) in finished.unfinished {
            let index = state.test_base + index;
            state.tests.push((
                index,
                TestResult {
                    name,
                    failure: Some(Failure {
                        message: "the test waits for a promise that never settles".into(),
                        expected: None,
                        actual: None,
                        location: None,
                    }),
                    skipped: None,
                },
            ));
        }
        drop(state);
        finished.request.apply(request);
        Ok(())
    }

    /// Compiles code, giving errors the right file and line.
    fn eval<'js, T: rquickjs::FromJs<'js>>(
        &self,
        ctx: &Ctx<'js>,
        code: &str,
        name: &str,
    ) -> Result<T, ScriptError> {
        let mut options = EvalOptions::default();
        options.filename = Some(name.to_owned());
        options.strict = false;
        options.backtrace_barrier = true;
        ctx.eval_with_options(code, options)
            .catch(ctx)
            .map_err(|e| self.error(ctx, &e))
    }

    /// Runs promise jobs and timers until there are none left, or the run
    /// is stopped.
    fn drive<'js>(&self, ctx: &Ctx<'js>, run_timer: &Function<'js>) -> Result<(), ScriptError> {
        loop {
            while ctx.execute_pending_job() {
                if let Some(e) = self.stopped() {
                    return Err(e);
                }
            }
            let ran: bool = run_timer
                .call(())
                .catch(ctx)
                .map_err(|e| self.error(ctx, &e))?;
            if !ran {
                return Ok(());
            }
            if let Some(e) = self.stopped() {
                return Err(e);
            }
        }
    }

    /// The error for a run that was cancelled or ran out of time.
    fn stopped(&self) -> Option<ScriptError> {
        if self.cancel.load(Ordering::Relaxed) {
            Some(ScriptError {
                kind: ErrorKind::Cancelled,
                message: "the script was stopped".into(),
                location: None,
            })
        } else if Instant::now() >= self.deadline {
            Some(ScriptError {
                kind: ErrorKind::TimedOut,
                message: format!(
                    "the script took longer than {} and was stopped",
                    seconds(self.limits.time)
                ),
                location: None,
            })
        } else {
            None
        }
    }

    /// A script error from something JavaScript threw.
    fn error<'js>(&self, ctx: &Ctx<'js>, caught: &CaughtError<'js>) -> ScriptError {
        if let Some(stopped) = self.stopped() {
            return stopped;
        }
        let (message, stack) = match caught {
            CaughtError::Exception(e) => {
                let name: Option<String> = e.get("name").ok();
                let message = e.message().unwrap_or_default();
                let message = match name {
                    Some(name) if name != "Error" && !name.is_empty() => {
                        format!("{name}: {message}")
                    }
                    _ => message,
                };
                (message, e.stack().unwrap_or_default())
            }
            // QuickJS throws `null` when memory runs out so completely that
            // it can't make the error.
            CaughtError::Value(v) if v.is_null() || v.is_undefined() => {
                let message = format!(
                    "the script stopped with {} instead of an error; this also happens when a script uses more than {} MiB of memory",
                    if v.is_null() { "null" } else { "undefined" },
                    self.limits.memory >> 20
                );
                (message, String::new())
            }
            CaughtError::Value(v) => (describe(ctx, v), String::new()),
            CaughtError::Error(e) => (e.to_string(), String::new()),
        };
        if message.contains("out of memory") {
            return ScriptError {
                kind: ErrorKind::OutOfMemory,
                message: format!(
                    "the script used more than {} MiB of memory and was stopped",
                    self.limits.memory >> 20
                ),
                location: self.location(&stack),
            };
        }
        ScriptError {
            kind: ErrorKind::Thrown,
            message,
            location: self.location(&stack),
        }
    }

    fn location(&self, stack: &str) -> Option<Location> {
        locate(self.scripts, stack)
    }
}

/// A stack frame pointing at a script's first line.
fn script_frame(script: &Script) -> String {
    format!("{}:{}:1", label(script), WRAPPER_LINES + 1)
}

/// The name a script has in stack traces.
fn label(script: &Script) -> String {
    script.file.display().to_string()
}

fn seconds(time: Duration) -> String {
    let secs = time.as_secs_f64();
    if secs.fract() == 0.0 {
        format!("{secs:.0} s")
    } else {
        format!("{secs:.1} s")
    }
}

/// A thrown value that isn't an error, as text.
fn describe<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> String {
    let text = ctx
        .json_stringify(value.clone())
        .ok()
        .flatten()
        .and_then(|s| s.to_string().ok());
    format!(
        "the script threw {}",
        text.unwrap_or_else(|| "a value that isn't an error".into())
    )
}

/// A value as variable text: strings as they are, anything else as JSON.
pub fn json_text(value: &Json) -> String {
    match value {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// What the prelude is given about the request, response and run.
fn input_json(input: &Input<'_>) -> String {
    let request = &input.request;
    let pairs = |list: &[(String, String)]| -> Json {
        list.iter()
            .map(|(n, v)| Json::from(vec![n.clone(), v.clone()]))
            .collect()
    };
    let response = input.response.map(|(response, time)| {
        serde_json::json!({
            "status": response.status,
            "statusText": response.reason,
            "headers": pairs(&response.headers),
            "body": String::from_utf8_lossy(&response.body),
            "size": response.body.len(),
            "time": u64::try_from(time.as_millis()).unwrap_or(u64::MAX),
        })
    });
    serde_json::json!({
        "phase": input.phase.as_str(),
        "request": {
            "name": request.name,
            "method": request.method,
            "url": request.url,
            "headers": pairs(&request.headers),
            "bodyMode": request.body_mode,
            "body": request.body,
            "timeout": request.timeout_ms,
            "maxRedirects": request.max_redirects,
        },
        "response": response,
        "info": {
            "collection": input.info.collection_name,
            "collectionDir": input.info.collection_dir.display().to_string(),
            "environment": input.info.environment,
        },
        "iteration": input.info.iteration.as_ref().map(|i| serde_json::json!({
            "index": i.index,
            "count": i.count,
            "data": i.data.iter().map(|(n, v)| (n.clone(), Json::String(v.clone()))).collect::<serde_json::Map<_, _>>(),
        })),
    })
    .to_string()
}

/// What `finish()` returns.
#[derive(Deserialize)]
struct Finished {
    request: FinishedRequest,
    /// Tests still waiting, with their order.
    unfinished: Vec<(u64, String)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinishedRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    /// Only there when the script changed it.
    #[serde(default)]
    body: Option<NewBody>,
    timeout: Option<u64>,
    max_redirects: Option<u32>,
}

impl FinishedRequest {
    fn apply(self, request: &mut ScriptRequest) {
        request.method = self.method;
        request.url = self.url;
        request.headers = self.headers;
        request.new_body = self.body;
        request.timeout_ms = self.timeout;
        request.max_redirects = self.max_redirects;
    }
}

/// A test result as the prelude reports it.
#[derive(Deserialize)]
struct ReportedTest {
    index: u64,
    name: String,
    failure: Option<ReportedFailure>,
    skipped: Option<String>,
}

#[derive(Deserialize)]
struct ReportedFailure {
    message: String,
    expected: Option<String>,
    actual: Option<String>,
    /// JavaScript's stack trace, to find where it failed in.
    #[serde(default)]
    stack: String,
    /// Python's: which of the run's scripts, and the line in it.
    #[serde(default)]
    script: Option<usize>,
    #[serde(default)]
    line: Option<u32>,
}

/// The one function the prelude calls into Rust with: `host(op, argsJson)`.
fn host_function<'js>(
    ctx: &Ctx<'js>,
    state: &Rc<RefCell<State>>,
) -> Result<Function<'js>, ScriptError> {
    let state = Rc::clone(state);
    Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, op: String, args: String| -> rquickjs::Result<Option<String>> {
            let args: Vec<Json> = serde_json::from_str(&args).unwrap_or_default();
            let result = state.borrow_mut().host_call(&op, &args);
            result.map_err(|message| Exception::throw_message(&ctx, &message))
        },
    )
    .map_err(|e| ScriptError {
        kind: ErrorKind::Thrown,
        message: format!("the script engine couldn't start: {e}"),
        location: None,
    })
}

impl State {
    fn new(
        input: &Input<'_>,
        scripts: &[Script],
        deadline: Instant,
        cancel: &Arc<AtomicBool>,
    ) -> Self {
        let mut variables = input.variables.clone();
        let mut runtime_layer = Layer::new(Source::Runtime);
        for (name, value) in &input.runtime {
            runtime_layer.set(name, &json_text(value), false);
        }
        match variables.layer_mut(&Source::Runtime) {
            Some(layer) => *layer = runtime_layer,
            None => variables.push(runtime_layer),
        }
        Self {
            variables,
            runtime: input.runtime.clone(),
            changes: Vec::new(),
            logs: Vec::new(),
            log_bytes: 0,
            tests: Vec::new(),
            test_base: 0,
            script_base: 0,
            control: Control::default(),
            scripts: scripts.to_vec(),
            deadline,
            cancel: Arc::clone(cancel),
        }
    }

    /// Answers a call from a script's API: `op` with its arguments. Returns
    /// the answer as JSON text, if there is one, or an error for the script
    /// to throw.
    fn host_call(&mut self, op: &str, args: &[Json]) -> Result<Option<String>, String> {
        let text = |i: usize| args.get(i).and_then(Json::as_str).unwrap_or_default();
        match op {
            "log" => {
                self.log(text(0), text(1));
                Ok(None)
            }
            "test" => {
                let reported = args.first().cloned().unwrap_or_default();
                if let Ok(test) = serde_json::from_value::<ReportedTest>(reported) {
                    let failure = test.failure.map(|f| Failure {
                        location: match (f.script, f.line) {
                            (Some(index), Some(line)) => self
                                .scripts
                                .get(self.script_base + index)
                                .map(|s| Location {
                                    file: s.file.clone(),
                                    line: line + s.line.max(1) - 1,
                                }),
                            _ => locate(&self.scripts, &f.stack),
                        },
                        message: f.message,
                        expected: f.expected,
                        actual: f.actual,
                    });
                    self.tests.push((
                        self.test_base + test.index,
                        TestResult {
                            name: test.name,
                            failure,
                            skipped: test.skipped,
                        },
                    ));
                }
                Ok(None)
            }
            "get" => Ok(self.get(text(0), text(1)).map(|v| v.to_string())),
            "keys" => Ok(Some(Json::Object(self.all(text(0))).to_string())),
            "set" => {
                let value = args.get(2).cloned().unwrap_or_default();
                let persist = args.get(3).and_then(Json::as_bool).unwrap_or(false);
                self.set(text(0), text(1), value, persist).map(|()| None)
            }
            "clear" => {
                let names: Vec<String> = self.runtime.keys().cloned().collect();
                for name in names {
                    self.set("runtime", &name, Json::Null, false).ok();
                }
                Ok(None)
            }
            "interpolate" => Ok(Some(self.variables.resolve(text(0)).text)),
            "sleep" => {
                let ms = args.first().and_then(Json::as_f64).unwrap_or(0.0);
                self.sleep(Duration::from_secs_f64(ms.clamp(0.0, 1e9) / 1000.0));
                Ok(None)
            }
            "control" => {
                match text(0) {
                    "skip" => self.control.skip_request = true,
                    "stop" => self.control.stop = true,
                    _ => self.control.next_request = Some(text(1).to_owned()),
                }
                Ok(None)
            }
            other => Err(format!("unknown host call `{other}`")),
        }
    }

    fn log(&mut self, level: &str, text: &str) {
        if self.logs.len() > MAX_LOGS || self.log_bytes > MAX_LOG_BYTES {
            return;
        }
        if self.logs.len() == MAX_LOGS || self.log_bytes + text.len() > MAX_LOG_BYTES {
            self.logs.push(Log {
                level: LogLevel::Warn,
                text: "more lines were logged than Butter keeps; the rest are left out".into(),
            });
            self.log_bytes = MAX_LOG_BYTES + 1;
            return;
        }
        let level = match level {
            "info" => LogLevel::Info,
            "warn" => LogLevel::Warn,
            "error" => LogLevel::Error,
            "debug" => LogLevel::Debug,
            _ => LogLevel::Log,
        };
        self.log_bytes += text.len();
        self.logs.push(Log {
            level,
            text: text.to_owned(),
        });
    }

    /// The layers a scope reads, highest priority first.
    fn layers(&self, scope: &str) -> impl Iterator<Item = &Layer> {
        self.variables.layers().iter().rev().filter(move |layer| {
            matches!(
                (scope, &layer.source),
                ("any", _)
                    | ("environment", Source::Environment(_))
                    | ("collection", Source::Collection)
                    | ("folder", Source::Folder(_))
                    | ("request", Source::Request)
            )
        })
    }

    fn get(&self, scope: &str, name: &str) -> Option<Json> {
        if matches!(scope, "any" | "runtime")
            && let Some(value) = self.runtime.get(name)
        {
            return Some(value.clone());
        }
        match scope {
            "runtime" => None,
            "process" => self.variables.process_env(name).map(Json::from),
            _ => self
                .layers(scope)
                .find_map(|layer| layer.get(name))
                .filter(|v| v.unavailable.is_none())
                .map(|v| Json::from(v.value.as_str())),
        }
    }

    fn all(&self, scope: &str) -> Map<String, Json> {
        let mut out = Map::new();
        if scope != "runtime" {
            let layers: Vec<&Layer> = self.layers(scope).collect();
            for layer in layers.into_iter().rev() {
                for (name, value) in layer.iter().filter(|(_, v)| v.unavailable.is_none()) {
                    out.insert(name.to_owned(), Json::from(value.value.as_str()));
                }
            }
        }
        if matches!(scope, "any" | "runtime") {
            out.extend(self.runtime.clone());
        }
        out
    }

    /// Sets a variable; `null` removes it.
    fn set(&mut self, scope: &str, name: &str, value: Json, persist: bool) -> Result<(), String> {
        if name.trim().is_empty() || name.contains("{{") || name.contains("}}") {
            return Err(format!("`{name}` can't be a variable name"));
        }
        let (source, change) = match scope {
            "runtime" => (Source::Runtime, None),
            "environment" => {
                let source = self
                    .variables
                    .layers()
                    .iter()
                    .find(|l| matches!(l.source, Source::Environment(_)))
                    .map(|l| l.source.clone())
                    .ok_or_else(|| format!("can't set `{name}`: no environment is selected"))?;
                (source, Some(Scope::Environment))
            }
            "collection" => (Source::Collection, Some(Scope::Collection)),
            other => return Err(format!("variables can't be set in `{other}`")),
        };
        if self.variables.layer_mut(&source).is_none() {
            self.variables.push(Layer::new(source.clone()));
        }
        let layer = self.variables.layer_mut(&source).expect("pushed above");
        let text = (!value.is_null()).then(|| json_text(&value));
        match &text {
            Some(text) => {
                let secret = layer.get(name).is_some_and(|v| v.secret);
                layer.set(name, text, secret);
            }
            None => {
                layer.remove(name);
            }
        }
        match change {
            None if value.is_null() => {
                self.runtime.remove(name);
            }
            None => {
                self.runtime.insert(name.to_owned(), value);
            }
            Some(scope) => {
                self.changes
                    .retain(|c| !(c.scope == scope && c.name == name));
                self.changes.push(VarChange {
                    scope,
                    name: name.to_owned(),
                    value: text,
                    persist,
                });
            }
        }
        Ok(())
    }

    /// Waits, waking early when the run is cancelled or out of time.
    fn sleep(&self, time: Duration) {
        let until = (Instant::now() + time).min(self.deadline);
        while !self.cancel.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= until {
                break;
            }
            std::thread::sleep((until - now).min(Duration::from_millis(20)));
        }
    }
}

/// The first place in a stack trace that is in one of the scripts.
fn locate(scripts: &[Script], stack: &str) -> Option<Location> {
    stack.lines().find_map(|frame| {
        scripts.iter().find_map(|script| {
            let name = format!("{}:", label(script));
            let at = frame.find(&name)? + name.len();
            let digits = frame[at..].split(|c: char| !c.is_ascii_digit()).next()?;
            let line: u32 = digits.parse().ok()?;
            Some(Location {
                file: script.file.clone(),
                line: line.saturating_sub(WRAPPER_LINES).max(1) + script.line.max(1) - 1,
            })
        })
    })
}
