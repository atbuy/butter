//! Sending a request with its scripts: the steps the app and the command
//! line share, so a request behaves the same in both.
//!
//! 1. [`Send::scripts`] finds the request's scripts and those of its folders
//!    and collection: sidecar `.js` files beside `.butter` files, blocks in
//!    `.bru` files.
//! 2. [`Send::before`] runs the pre-request scripts (collection, folders from
//!    the outside in, request) on the request with the collection's and
//!    folders' headers merged in, and prepares what they leave.
//! 3. The caller sends it; the HTTP client is async, this module isn't.
//! 4. [`Send::after`] captures the post-response variables, runs the
//!    post-response scripts (request, folders from the inside out,
//!    collection), checks the request's assertions, then runs the tests
//!    (collection, folders, request).
//!
//! [`locate`] turns a place a report points to back into the script, or
//! assertion, an editor shows.
//!
//! Scripts block while they run, so call [`Send::before`] and
//! [`Send::after`] off the UI thread. What scripts and captures set lasts in
//! a [`Memory`] the caller keeps from one send to the next; everything that
//! happened is in a [`Report`], kept with the send.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::assertions::{self, AssertionResult};
use crate::bru::Document;
use crate::capture;
use crate::collection::{Collection, EnvironmentFile, Folder, Format};
use crate::http::{Options, Response};
use crate::mock::Answered;
use crate::model::{Defaults, Environment, Request, Variable};
use crate::prepare::{self, Context, PrepareError, Prepared, Reach};
use crate::script::{
    self, Control, Info, Input, IterationInfo, Limits, Location, Log, Phase, Script, ScriptError,
    ScriptRequest, TestResult, json_text,
};
use crate::secrets::SecretStore;
use crate::specification::Elsewhere;
use crate::vars::{Layer, Source, Variables, mask_secrets};

/// The sidecar files a `.butter` file's scripts are kept in, by phase.
const JS_SIDECARS: [(Phase, &str); 3] = [
    (Phase::PreRequest, "pre.js"),
    (Phase::PostResponse, "post.js"),
    (Phase::Tests, "test.js"),
];
const PY_SIDECARS: [&str; 3] = ["pre.py", "post.py", "test.py"];

/// Whether a send runs the collection's Python scripts. They aren't
/// sandboxed, so they run only once the user allowed it for the collection.
#[derive(Debug, Clone, Copy, Default)]
pub enum PythonAccess<'a> {
    /// The user hasn't been asked yet: they don't run.
    #[default]
    Undecided,
    /// The user said not to run them.
    Refused,
    /// They run, with this interpreter.
    Allowed(&'a crate::python::Setup),
}

/// One request to send, and everything around it.
#[derive(Clone, Copy)]
pub struct Send<'a> {
    pub collection: &'a Collection,
    /// The request's folders, outermost first.
    pub folders: &'a [&'a Folder],
    /// The request's file, relative to the collection.
    pub path: &'a Path,
    /// The request as edited, saved or not.
    pub request: &'a Request,
    pub environment: Option<&'a Environment>,
    pub secrets: &'a dyn SecretStore,
    /// Values that win over every other, such as the command line's.
    pub overrides: Option<&'a Layer>,
    pub limits: Limits,
    /// Set from another thread to stop the scripts running.
    pub cancel: &'a Arc<AtomicBool>,
    /// The round of a collection run this send is in, when a run sends it.
    pub iteration: Option<Iteration<'a>>,
    /// Whether the Python scripts run. They never do when `reach` is
    /// confined: they aren't sandboxed, and an agent could have changed one
    /// since the user allowed them.
    pub python: PythonAccess<'a>,
    /// What the request and its scripts may use on this computer.
    pub reach: Reach,
}

/// One round of a collection run: which it is, and the data file's row it
/// uses. The row's values fill `{{placeholders}}` over every layer but the
/// runtime values scripts set.
#[derive(Debug, Clone, Copy)]
pub struct Iteration<'a> {
    /// Counted from 0.
    pub index: usize,
    pub count: usize,
    /// Column names and values, in the file's order; empty without a file.
    pub data: &'a [(String, String)],
}

/// The scripts that run around one send, each list in the order it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scripts {
    pub pre_request: Vec<Script>,
    pub post_response: Vec<Script>,
    pub tests: Vec<Script>,
    /// Python scripts that don't run, as they aren't allowed to.
    pub not_run: Vec<PathBuf>,
}

impl Scripts {
    pub fn is_empty(&self) -> bool {
        self.pre_request.is_empty() && self.post_response.is_empty() && self.tests.is_empty()
    }
}

/// What scripts and post-response variables set, kept from one send to the
/// next: runtime values, and environment and collection values that weren't
/// saved to their files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memory {
    /// Runtime variables. Scripts can keep any JSON value in one.
    pub runtime: BTreeMap<String, Json>,
    /// Environment values set for this session, by environment; `None`
    /// when removed.
    environments: BTreeMap<String, BTreeMap<String, Option<String>>>,
    /// Collection values set for this session; `None` when removed.
    collection: BTreeMap<String, Option<String>>,
    /// What scripts ask to save isn't, as they run only to be tried.
    trial: bool,
}

impl Memory {
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy for running scripts again without keeping what they save.
    #[must_use]
    pub(crate) fn for_trial(&self) -> Self {
        Self {
            trial: true,
            ..self.clone()
        }
    }

    /// The runtime values as text, as they fill `{{placeholders}}`.
    pub fn runtime_text(&self) -> BTreeMap<String, String> {
        self.runtime
            .iter()
            .map(|(name, value)| (name.clone(), json_text(value)))
            .collect()
    }

    /// Environment values set for this session in `environment`: the value,
    /// or `None` when a script removed it.
    pub fn environment(&self, environment: &str) -> &BTreeMap<String, Option<String>> {
        static EMPTY: BTreeMap<String, Option<String>> = BTreeMap::new();
        self.environments.get(environment).unwrap_or(&EMPTY)
    }

    /// Collection values set for this session.
    pub fn collection(&self) -> &BTreeMap<String, Option<String>> {
        &self.collection
    }

    /// Forgets the session's values for `environment`, such as after it was
    /// edited and saved.
    pub fn forget_environment(&mut self, environment: &str) {
        self.environments.remove(environment);
    }

    /// Takes in what a send set, in the order it happened: values captured
    /// from the response, then each script's changes.
    pub fn record(&mut self, report: &Report, environment: Option<&str>) {
        for (name, value) in &report.captured {
            self.runtime
                .insert(name.clone(), Json::String(value.clone()));
        }
        for run in &report.runs {
            for set in &run.set {
                self.set(set, environment);
            }
        }
    }

    fn set(&mut self, set: &SetVar, environment: Option<&str>) {
        let text = set.value.as_ref().map(json_text);
        match set.scope {
            VarScope::Runtime => match &set.value {
                Some(value) => {
                    self.runtime.insert(set.name.clone(), value.clone());
                }
                None => {
                    self.runtime.remove(&set.name);
                }
            },
            VarScope::Environment => {
                if let Some(environment) = environment {
                    self.environments
                        .entry(environment.to_owned())
                        .or_default()
                        .insert(set.name.clone(), text);
                }
            }
            VarScope::Collection => {
                self.collection.insert(set.name.clone(), text);
            }
        }
    }

    /// Puts the session's values into `vars`, over the files' values.
    pub fn apply(&self, vars: &mut Variables) {
        if let Some(layer) = vars.layer_mut(&Source::Collection) {
            overlay(layer, &self.collection);
        }
        let environment = vars.layers().iter().find_map(|l| match &l.source {
            Source::Environment(name) => Some(name.clone()),
            _ => None,
        });
        if let Some(name) = environment
            && let Some(values) = self.environments.get(&name)
            && let Some(layer) = vars.layer_mut(&Source::Environment(name.clone()))
        {
            overlay(layer, values);
        }
        if let Some(layer) = vars.layer_mut(&Source::Runtime) {
            for (name, value) in &self.runtime {
                layer.set(name, &json_text(value), false);
            }
        }
    }
}

fn overlay(layer: &mut Layer, values: &BTreeMap<String, Option<String>>) {
    for (name, value) in values {
        match value {
            Some(value) => {
                let secret = layer.get(name).is_some_and(|v| v.secret);
                layer.set(name, value, secret);
            }
            None => {
                layer.remove(name);
            }
        }
    }
}

/// Where a variable a script set lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VarScope {
    Runtime,
    Environment,
    Collection,
}

/// A variable a script set or removed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetVar {
    pub scope: VarScope,
    pub name: String,
    /// `None` when it was removed.
    pub value: Option<Json>,
    /// Saved to the environment's file, or the secret store for a secret.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved: bool,
}

/// The scripts of one phase and how they went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseRun {
    pub phase: Phase,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logs: Vec<Log>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<TestResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set: Vec<SetVar>,
    /// The script that failed; the scripts after it in this phase didn't run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ScriptError>,
}

/// What one send's scripts did, kept with the send.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// The dynamic values made for the request, such as `$uuid`, with the
    /// values sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generated: Vec<(String, String)>,
    /// Post-response variables that got a value, in the order set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captured: Vec<(String, String)>,
    /// One for each phase that had scripts, in the order they ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<PhaseRun>,
    /// The request's assertions, checked after its post-response scripts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<AssertionResult>,
    /// How the request and its response compare with the API descriptions
    /// of other environments. It says nothing of whether it passed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<Elsewhere>,
    /// What answered, when the request went to the mock server. What its
    /// scripts ask to save isn't then, as it comes from a made-up response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mocked: Option<Answered>,
    /// Things worth knowing, such as scripts that didn't run or a value
    /// that couldn't be saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// What scripts asked of a collection run.
    #[serde(skip)]
    pub control: Control,
}

impl Report {
    /// Whether any script ran or assertion was checked.
    pub fn ran(&self) -> bool {
        !self.runs.is_empty() || !self.assertions.is_empty()
    }

    /// Whether the request was checked: it has assertions, or tests that
    /// weren't skipped. Their result then decides whether it passed, not its
    /// status.
    pub fn checked(&self) -> bool {
        !self.assertions.is_empty() || self.tests().any(|t| !t.skipped())
    }

    pub fn tests(&self) -> impl Iterator<Item = &TestResult> {
        self.runs.iter().flat_map(|r| &r.tests)
    }

    pub fn logs(&self) -> impl Iterator<Item = (Phase, &Log)> {
        self.runs
            .iter()
            .flat_map(|r| r.logs.iter().map(move |log| (r.phase, log)))
    }

    /// The scripts that failed, with their phase.
    pub fn errors(&self) -> impl Iterator<Item = (Phase, &ScriptError)> {
        self.runs
            .iter()
            .filter_map(|r| r.error.as_ref().map(|e| (r.phase, e)))
    }

    pub fn passed(&self) -> usize {
        self.tests().filter(|t| t.passed()).count()
    }

    pub fn failed(&self) -> usize {
        self.tests().filter(|t| t.failed()).count()
    }

    pub fn skipped(&self) -> usize {
        self.tests().filter(|t| t.skipped()).count()
    }

    /// No script, test or assertion failed.
    pub fn ok(&self) -> bool {
        self.errors().next().is_none()
            && self.failed() == 0
            && self.assertions.iter().all(|a| a.passed)
    }

    /// The report with every value in `secrets` hidden behind `mask`.
    #[must_use]
    pub fn masked(&self, secrets: &[String], mask: &str) -> Self {
        if secrets.is_empty() {
            return self.clone();
        }
        let hide = |text: &str| mask_secrets(text, secrets, mask);
        let hide_opt = |text: &Option<String>| text.as_deref().map(hide);
        let mut out = self.clone();
        for (_, value) in &mut out.captured {
            *value = hide(value);
        }
        for note in &mut out.notes {
            *note = hide(note);
        }
        for run in &mut out.runs {
            for log in &mut run.logs {
                log.text = hide(&log.text);
            }
            for test in &mut run.tests {
                test.name = hide(&test.name);
                test.skipped = hide_opt(&test.skipped);
                if let Some(failure) = &mut test.failure {
                    failure.message = hide(&failure.message);
                    failure.expected = hide_opt(&failure.expected);
                    failure.actual = hide_opt(&failure.actual);
                }
            }
            for set in &mut run.set {
                if let Some(value) = &set.value {
                    let text = json_text(value);
                    let hidden = hide(&text);
                    if hidden != text {
                        set.value = Some(Json::String(hidden));
                    }
                }
            }
            if let Some(error) = &mut run.error {
                error.message = hide(&error.message);
            }
        }
        for assertion in &mut out.assertions {
            assertion.target = hide(&assertion.target);
            assertion.expected = hide(&assertion.expected);
            assertion.actual = hide_opt(&assertion.actual);
            assertion.message = hide_opt(&assertion.message);
        }
        for one in &mut out.elsewhere {
            for difference in &mut one.differences {
                difference.place = hide(&difference.place);
                difference.message = hide(&difference.message);
            }
            for note in &mut one.notes {
                *note = hide(note);
            }
        }
        out
    }
}

/// A request ready to send, after its pre-request scripts.
#[derive(Debug, Clone)]
pub struct Ready {
    pub prepared: Prepared,
    /// The request as the scripts left it, with the collection's and
    /// folders' headers merged in. Post-response scripts see it as `req`.
    pub request: Request,
    /// A timeout set by a script.
    pub timeout: Option<Duration>,
    /// A redirect limit set by a script.
    pub max_redirects: Option<u32>,
}

impl Ready {
    /// `base` with the timeout and redirect limit scripts set. A limit of 0
    /// means redirects aren't followed.
    pub fn options(&self, base: &Options) -> Options {
        let mut options = base.clone();
        if let Some(timeout) = self.timeout {
            options.timeout = Some(timeout);
        }
        if let Some(limit) = self.max_redirects {
            options.max_redirects = usize::try_from(limit).unwrap_or(usize::MAX);
            options.follow_redirects = limit > 0;
        }
        options
    }
}

/// Why a request wasn't sent.
#[derive(Debug)]
pub enum NotReady {
    /// A pre-request script failed. It is in the report too.
    Script(ScriptError),
    /// A pre-request script asked for the request not to be sent.
    Skipped,
    /// A script file can't be read, or a script's change can't be made.
    Scripts(String),
    /// The request can't be prepared.
    Prepare(PrepareError),
}

impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotReady::Script(error) => write!(f, "the pre-request script failed: {error}"),
            NotReady::Skipped => f.write_str("a pre-request script skipped this request"),
            NotReady::Scripts(message) => f.write_str(message),
            NotReady::Prepare(error) => error.fmt(f),
        }
    }
}

impl Send<'_> {
    fn context(&self) -> Context<'_> {
        Context {
            collection: self.collection,
            folders: self.folders,
            reach: self.reach,
        }
    }

    fn python(&self) -> PythonAccess<'_> {
        if self.reach.is_confined() {
            PythonAccess::Refused
        } else {
            self.python
        }
    }

    /// The scripts that run around this request: its own and those of its
    /// folders and collection.
    pub fn scripts(&self) -> Scripts {
        let mut levels: Vec<Level<'_>> = Vec::with_capacity(self.folders.len() + 2);
        levels.push(Level::Defaults(
            PathBuf::new(),
            "collection",
            &self.collection.defaults,
        ));
        for folder in self.folders {
            levels.push(Level::Defaults(
                folder.path.clone(),
                "folder",
                &folder.defaults,
            ));
        }
        levels.push(Level::Request(self.path, self.request));

        let mut found = Scripts::default();
        let by_level: Vec<[Vec<Script>; 3]> = levels
            .iter()
            .map(|level| self.level_scripts(level, &mut found.not_run))
            .collect();
        for scripts in &by_level {
            found.pre_request.extend(scripts[0].iter().cloned());
            found.tests.extend(scripts[2].iter().cloned());
        }
        for scripts in by_level.iter().rev() {
            found.post_response.extend(scripts[1].iter().cloned());
        }
        found
    }

    /// One level's pre-request, post-response and test scripts, as the
    /// request or settings hold them, unsaved edits included.
    fn level_scripts(&self, level: &Level<'_>, not_run: &mut Vec<PathBuf>) -> [Vec<Script>; 3] {
        let root = &self.collection.root;
        let texts = level.texts();
        let mut out: [Option<Script>; 3] = [None, None, None];
        let mut python: [Option<Script>; 3] = [None, None, None];
        match self.collection.format {
            Format::Butter => {
                let (dir, stem) = level.sidecar_base();
                for (i, (_, suffix)) in JS_SIDECARS.iter().enumerate() {
                    if let Some(source) = texts[i].filter(|t| !t.trim().is_empty()) {
                        out[i] = Some(Script {
                            source: source.clone(),
                            file: dir.join(format!("{stem}.{suffix}")),
                            line: 1,
                        });
                    }
                }
                for (i, suffix) in PY_SIDECARS.iter().enumerate() {
                    let Some(source) = level.python()[i].filter(|t| !t.trim().is_empty()) else {
                        continue;
                    };
                    let file = dir.join(format!("{stem}.{suffix}"));
                    if matches!(self.python(), PythonAccess::Allowed(_)) {
                        python[i] = Some(Script {
                            source: source.clone(),
                            file,
                            line: 1,
                        });
                    } else {
                        not_run.push(file);
                    }
                }
            }
            Format::OpenCollection => {
                let file = level.yaml_file();
                // Where each script's code starts, from the file as saved.
                let document = fs::read_to_string(root.join(&file))
                    .ok()
                    .and_then(|text| crate::yaml::Document::parse(&text).ok());
                let parent = if matches!(level, Level::Request(..)) {
                    "runtime"
                } else {
                    "request"
                };
                let kinds = ["before-request", "after-response", "tests"];
                for (i, (text, kind)) in texts.into_iter().zip(kinds).enumerate() {
                    if let Some(source) = text.filter(|t| !t.trim().is_empty()) {
                        let line = document
                            .as_ref()
                            .and_then(|d| d.get(&[parent, "scripts"]))
                            .and_then(|scripts| {
                                scripts.items().find(|s| {
                                    s.get("type").and_then(crate::yaml::Node::as_str) == Some(kind)
                                })
                            })
                            .and_then(|s| s.get("code"))
                            .map_or(1, |code| u32::try_from(code.text_line()).unwrap_or(1));
                        out[i] = Some(Script {
                            source: source.clone(),
                            file: file.clone(),
                            line,
                        });
                    }
                }
            }
            Format::Bru => {
                let file = level.bru_file();
                // The line each block starts on, from the file as saved.
                let document = fs::read_to_string(root.join(&file))
                    .ok()
                    .and_then(|text| Document::parse(&text).ok());
                let blocks = ["script:pre-request", "script:post-response", "tests"];
                for (i, (text, block)) in texts.into_iter().zip(blocks).enumerate() {
                    if let Some(source) = text.filter(|t| !t.trim().is_empty()) {
                        let line = document
                            .as_ref()
                            .and_then(|d| d.block_line(block))
                            .unwrap_or(1);
                        out[i] = Some(Script {
                            source: source.clone(),
                            file: file.clone(),
                            line,
                        });
                    }
                }
            }
        }
        let [js_pre, js_post, js_tests] = out;
        let [py_pre, py_post, py_tests] = python;
        [
            js_pre.into_iter().chain(py_pre).collect(),
            js_post.into_iter().chain(py_post).collect(),
            js_tests.into_iter().chain(py_tests).collect(),
        ]
    }

    /// The variables for `request`, with the session's values and the
    /// overrides on top.
    fn variables(&self, memory: &Memory) -> Variables {
        let mut vars = Variables::for_request(
            self.collection,
            self.folders,
            self.request,
            self.environment,
            self.secrets,
        );
        self.reach.confine(&mut vars, &self.collection.root);
        memory.apply(&mut vars);
        if let Some(iteration) = self.iteration.filter(|i| !i.data.is_empty()) {
            let mut layer = Layer::new(Source::Data);
            for (name, value) in iteration.data {
                layer.set(name, value, false);
            }
            vars.insert_below(&Source::Runtime, layer);
        }
        if let Some(overrides) = self.overrides {
            vars.push(overrides.clone());
        }
        vars
    }

    /// Runs the pre-request scripts, then prepares the request they leave.
    /// What they set goes into `memory` and `report`.
    ///
    /// # Errors
    ///
    /// Returns why the request can't be sent: a script failed or skipped it,
    /// or it can't be prepared.
    pub fn before(
        &self,
        scripts: &Scripts,
        memory: &mut Memory,
        report: &mut Report,
    ) -> Result<Ready, NotReady> {
        for file in &scripts.not_run {
            let why = match self.python {
                _ if self.reach.is_confined() => "Python scripts don't run for agents",
                PythonAccess::Refused => {
                    "this collection's Python scripts are set not to run on this machine"
                }
                _ => "this collection's Python scripts haven't been allowed to run on this machine",
            };
            report
                .notes
                .push(format!("`{}` didn't run: {why}", file.display()));
        }
        let mut request = self.request.clone();
        request.headers = prepare::merged_headers(self.request, self.context());
        let mut timeout = None;
        let mut max_redirects = None;
        if !scripts.pre_request.is_empty() {
            let outcome = self.run_phase(
                Phase::PreRequest,
                &scripts.pre_request,
                ScriptRequest::new(&request),
                None,
                memory,
                report,
            );
            merge_control(&mut report.control, &outcome.control);
            if let Some(error) = outcome.error {
                return Err(NotReady::Script(error));
            }
            if outcome.control.skip_request {
                return Err(NotReady::Skipped);
            }
            outcome
                .request
                .apply(&mut request)
                .map_err(|why| NotReady::Scripts(format!("a pre-request script set {why}")))?;
            timeout = outcome.request.timeout_ms.map(Duration::from_millis);
            max_redirects = outcome.request.max_redirects;
        }
        let vars = self.variables(memory);
        let mut prepared =
            prepare::prepare_merged(&request, self.context(), &vars).map_err(NotReady::Prepare)?;
        for secret in secret_values(&vars) {
            if !prepared.secrets.contains(&secret) {
                prepared.secrets.push(secret);
            }
        }
        report.generated.clone_from(&prepared.generated);
        Ok(Ready {
            prepared,
            request,
            timeout,
            max_redirects,
        })
    }

    /// Captures the post-response variables, then runs the post-response
    /// scripts and the tests. What they set goes into `memory` and `report`.
    /// Returns warnings about variables that weren't captured.
    pub fn after(
        &self,
        scripts: &Scripts,
        sent: &Request,
        response: &Response,
        time: Duration,
        memory: &mut Memory,
        report: &mut Report,
    ) -> Vec<String> {
        let captured =
            capture::post_response(self.collection, self.folders, self.request, response);
        for (name, value) in &captured.values {
            memory
                .runtime
                .insert(name.clone(), Json::String(value.clone()));
        }
        report.captured.extend(captured.values);
        for (phase, list) in [
            (Phase::PostResponse, &scripts.post_response),
            (Phase::Tests, &scripts.tests),
        ] {
            if phase == Phase::Tests {
                // Assertions come after the post-response scripts, which can
                // set the variables they use, and before the tests.
                let vars = self.variables(memory);
                report.assertions = assertions::check_all(
                    &self.request.assertions,
                    &self.assertion_lines(),
                    response,
                    time,
                    &vars,
                );
            }
            if list.is_empty() {
                continue;
            }
            let outcome = self.run_phase(
                phase,
                list,
                ScriptRequest::new(sent),
                Some((response, time)),
                memory,
                report,
            );
            merge_control(&mut report.control, &outcome.control);
        }
        captured.warnings
    }

    /// Where each of the request's assertions is, in order: the file and
    /// line, from the file as saved.
    fn assertion_lines(&self) -> Vec<Option<Location>> {
        let count = self.request.assertions.len();
        let Ok(text) = fs::read_to_string(self.collection.root.join(self.path)) else {
            return vec![None; count];
        };
        let at = |line: u32| {
            Some(Location {
                file: self.path.to_path_buf(),
                line,
            })
        };
        match self.collection.format {
            Format::Bru => {
                let first = Document::parse(&text)
                    .ok()
                    .and_then(|d| d.block_line("assert"));
                // One pair a line, from the block's first line.
                (0..count)
                    .map(|i| first.and_then(|f| at(f + u32::try_from(i).unwrap_or(0))))
                    .collect()
            }
            Format::OpenCollection => {
                // Each assertion is an item of `runtime.assertions`.
                let lines: Vec<u32> = crate::yaml::Document::parse(&text)
                    .ok()
                    .and_then(|d| {
                        d.get(&["runtime", "assertions"]).map(|a| {
                            a.items()
                                .map(|i| u32::try_from(i.line()).unwrap_or(u32::MAX))
                                .collect()
                        })
                    })
                    .unwrap_or_default();
                (0..count)
                    .map(|i| lines.get(i).copied().and_then(at))
                    .collect()
            }
            Format::Butter => {
                // The line of each `check = "…"`, in the order they appear.
                let mut lines = text
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| is_check_line(l))
                    .map(|(i, _)| u32::try_from(i + 1).unwrap_or(u32::MAX));
                (0..count).map(|_| lines.next().and_then(at)).collect()
            }
        }
    }

    /// Runs one phase's scripts and keeps what they did.
    fn run_phase(
        &self,
        phase: Phase,
        scripts: &[Script],
        request: ScriptRequest,
        response: Option<(&Response, Duration)>,
        memory: &mut Memory,
        report: &mut Report,
    ) -> script::Outcome {
        let input = Input {
            phase,
            request,
            response,
            variables: self.variables(memory),
            runtime: memory.runtime.clone(),
            info: Info {
                collection_name: self.collection.name.clone(),
                collection_dir: self.collection.root.clone(),
                environment: self.environment.map(|e| e.name.clone()),
                iteration: self.iteration.map(|i| IterationInfo {
                    index: i.index,
                    count: i.count,
                    data: i.data.to_vec(),
                }),
            },
        };
        let python = match self.python() {
            PythonAccess::Allowed(setup) => Some(script::PythonHost {
                setup,
                root: &self.collection.root,
            }),
            PythonAccess::Undecided | PythonAccess::Refused => None,
        };
        let outcome = script::run_with(scripts, &input, self.limits, self.cancel, python);

        let mut set = Vec::new();
        for (name, value) in &outcome.runtime {
            if memory.runtime.get(name) != Some(value) {
                set.push(SetVar {
                    scope: VarScope::Runtime,
                    name: name.clone(),
                    value: Some(value.clone()),
                    saved: false,
                });
            }
        }
        for name in memory.runtime.keys() {
            if !outcome.runtime.contains_key(name) {
                set.push(SetVar {
                    scope: VarScope::Runtime,
                    name: name.clone(),
                    value: None,
                    saved: false,
                });
            }
        }
        for change in &outcome.changes {
            let scope = match change.scope {
                script::Scope::Environment => VarScope::Environment,
                script::Scope::Collection => VarScope::Collection,
            };
            let mut saved = false;
            if change.persist && !memory.trial && report.mocked.is_none() {
                match self.save(scope, &change.name, change.value.as_deref()) {
                    Ok(()) => saved = true,
                    Err(why) => report.notes.push(why),
                }
            }
            set.push(SetVar {
                scope,
                name: change.name.clone(),
                value: change.value.clone().map(Json::String),
                saved,
            });
        }
        let environment = self.environment.map(|e| e.name.as_str());
        for change in &set {
            memory.set(change, environment);
        }
        report.runs.push(PhaseRun {
            phase,
            logs: outcome.logs.clone(),
            tests: outcome.tests.clone(),
            set,
            error: outcome.error.clone(),
        });
        outcome
    }

    /// Saves a variable a script set with `{ persist: true }` to the
    /// environment's file, or the secret store for a secret.
    fn save(&self, scope: VarScope, name: &str, value: Option<&str>) -> Result<(), String> {
        let not_saved = |why: &str| format!("`{name}` wasn't saved: {why}");
        if self.reach.is_confined() {
            return Err(not_saved("agents can't change an environment"));
        }
        if scope != VarScope::Environment {
            return Err(not_saved("only environment variables can be saved"));
        }
        let Some(environment) = self.environment else {
            return Err(not_saved("no environment is selected"));
        };
        let path = self
            .collection
            .root
            .join(self.collection.environment_file(&environment.name));
        let mut file = EnvironmentFile::open(&path).map_err(|e| not_saved(&e.to_string()))?;
        let mut env = file.environment();
        let position = env.variables.iter().position(|v| v.name == name);
        let secret = position.is_some_and(|i| env.variables[i].secret);
        if secret {
            let result = match value {
                Some(value) => self.secrets.set(&environment.name, name, value),
                None => self.secrets.delete(&environment.name, name),
            };
            result.map_err(|e| not_saved(&e.to_string()))?;
            if value.is_some() {
                return Ok(());
            }
        }
        match (position, value) {
            (Some(i), Some(value)) => value.clone_into(&mut env.variables[i].value),
            (Some(i), None) => {
                env.variables.remove(i);
            }
            (None, Some(value)) => env.variables.push(Variable {
                name: name.to_owned(),
                value: value.to_owned(),
                enabled: true,
                secret: false,
            }),
            (None, None) => return Ok(()),
        }
        file.set_environment(&env);
        file.save().map_err(|e| not_saved(&e.to_string()))
    }
}

/// Keeps what a later phase asked for over an earlier one's.
fn merge_control(into: &mut Control, from: &Control) {
    into.skip_request |= from.skip_request;
    into.stop |= from.stop;
    if from.next_request.is_some() {
        into.next_request.clone_from(&from.next_request);
    }
}

/// Every secret value in `vars`, to hide wherever scripts' output is shown.
fn secret_values(vars: &Variables) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for layer in vars.layers() {
        for (_, value) in layer.iter() {
            if value.secret && value.unavailable.is_none() && !value.value.is_empty() {
                out.push(value.value.clone());
            }
        }
    }
    out.extend(vars.secret_process_env().map(str::to_owned));
    out.sort();
    out.dedup();
    out
}

/// A place scripts can be: the collection, a folder or the request.
enum Level<'a> {
    /// The folder (empty for the collection), the settings file's stem, and
    /// the settings.
    Defaults(PathBuf, &'static str, &'a Defaults),
    Request(&'a Path, &'a Request),
}

impl Level<'_> {
    /// The folder a `.butter` level's sidecar scripts are in, and their stem.
    fn sidecar_base(&self) -> (PathBuf, String) {
        match self {
            Level::Defaults(dir, stem, _) => (dir.clone(), (*stem).to_owned()),
            Level::Request(path, _) => (
                path.parent().map_or_default(Path::to_path_buf),
                path.file_stem()
                    .map_or_default(|s| s.to_string_lossy().into_owned()),
            ),
        }
    }

    /// The level's scripts by phase.
    fn texts(&self) -> [Option<&String>; 3] {
        match self {
            Level::Defaults(_, _, defaults) => [
                defaults.script_pre_request.as_ref(),
                defaults.script_post_response.as_ref(),
                defaults.tests.as_ref(),
            ],
            Level::Request(_, request) => [
                request.script_pre_request.as_ref(),
                request.script_post_response.as_ref(),
                request.tests.as_ref(),
            ],
        }
    }

    /// The level's Python scripts by phase.
    fn python(&self) -> [Option<&String>; 3] {
        match self {
            Level::Defaults(_, _, defaults) => defaults.python.as_array(),
            Level::Request(_, request) => request.python.as_array(),
        }
    }

    /// A `.bru` level's file.
    fn bru_file(&self) -> PathBuf {
        match self {
            Level::Defaults(dir, stem, _) => dir.join(format!("{stem}.bru")),
            Level::Request(path, _) => path.to_path_buf(),
        }
    }

    /// The OpenCollection file holding this level.
    fn yaml_file(&self) -> PathBuf {
        match self {
            Level::Defaults(dir, stem, _) if *stem == "collection" => {
                dir.join(crate::collection::OPEN_COLLECTION_FILE)
            }
            Level::Defaults(dir, _, _) => dir.join(Format::OpenCollection.folder_file()),
            Level::Request(path, _) => path.to_path_buf(),
        }
    }
}

/// Whether a line of a `.butter` file starts an assertion.
fn is_check_line(line: &str) -> bool {
    let line = line.trim_start().trim_start_matches('{').trim_start();
    line.starts_with("check =") || line.starts_with("check=")
}

/// Where a [`Location`] is, as an editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub owner: Owner,
    pub part: Part,
    /// From 1: the line in the script's editor, or the assertion's row.
    pub line: u32,
    /// The script is the Python one of its part.
    pub python: bool,
}

/// Whose script or assertion a [`Spot`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// The request file, relative to the collection root.
    Request(PathBuf),
    /// The folder, relative to the collection root; empty for the
    /// collection.
    Folder(PathBuf),
}

/// Which script, or the assertions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    PreRequest,
    PostResponse,
    Tests,
    Assertions,
}

/// The script or assertion `location` (relative to the collection at
/// `root`) points into, read from the file as saved. `None` when it isn't in
/// one, such as a line of a `.bru` file outside its script blocks.
pub fn locate(root: &Path, location: &Location) -> Option<Spot> {
    let file = &location.file;
    let name = file.file_name()?.to_str()?;
    let dir = file.parent().map_or_default(Path::to_path_buf);
    // The settings files' stems: the collection's at the root, else a
    // folder's.
    let owner = |stem: &str| {
        let settings = if dir.as_os_str().is_empty() {
            "collection"
        } else {
            "folder"
        };
        if stem == settings {
            Owner::Folder(dir.clone())
        } else {
            Owner::Request(dir.join(format!("{stem}.{}", Format::Butter.extension())))
        }
    };
    for (suffix, part) in [
        (".pre.js", Part::PreRequest),
        (".post.js", Part::PostResponse),
        (".test.js", Part::Tests),
        (".pre.py", Part::PreRequest),
        (".post.py", Part::PostResponse),
        (".test.py", Part::Tests),
    ] {
        if let Some(stem) = name.strip_suffix(suffix) {
            return Some(Spot {
                owner: owner(stem),
                part,
                line: location.line,
                python: Path::new(suffix)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("py")),
            });
        }
    }
    let text = fs::read_to_string(root.join(file)).ok()?;
    if let Some(stem) = name.strip_suffix(".bru") {
        let document = Document::parse(&text).ok()?;
        let owner = if stem == "collection" || stem == "folder" {
            Owner::Folder(dir.clone())
        } else {
            Owner::Request(file.clone())
        };
        // The block holding the line: the one starting last before it.
        return [
            ("script:pre-request", Part::PreRequest),
            ("script:post-response", Part::PostResponse),
            ("tests", Part::Tests),
            ("assert", Part::Assertions),
        ]
        .into_iter()
        .filter_map(|(block, part)| Some((document.block_line(block)?, part)))
        .filter(|(first, _)| *first <= location.line)
        .max_by_key(|(first, _)| *first)
        .map(|(first, part)| Spot {
            owner,
            part,
            line: location.line - first + 1,
            python: false,
        });
    }
    // An assertion in a `.butter` request: its row is how many come before.
    let before = text
        .lines()
        .take(usize::try_from(location.line).ok()?)
        .filter(|l| is_check_line(l))
        .count();
    let last = text
        .lines()
        .nth(usize::try_from(location.line).ok()?.checked_sub(1)?)?;
    is_check_line(last).then(|| Spot {
        owner: Owner::Request(file.clone()),
        part: Part::Assertions,
        line: u32::try_from(before).unwrap_or(u32::MAX),
        python: false,
    })
}
