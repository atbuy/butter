//! Finding tests that can't fail.
//!
//! A request's assertions and JavaScript tests run again on changed copies
//! of a response: another status, a field that is missing or has another
//! type, other values, empty lists. Nothing is sent. A check that passes on
//! every copy says nothing about the API, and is reported. A change that no
//! check notices is a gap, which may be fine.
//!
//! Python tests aren't sandboxed, so they don't run dozens of times over.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Map, Value as Json, json};

use crate::assertions::AssertionResult;
use crate::http::Response;
use crate::model::Request;
use crate::script::{Location, TestResult};
use crate::secrets::{MemoryStore, SecretStore as _};
use crate::sending::{Memory, PythonAccess, Report, Scripts, Send};

/// How long to try one request's tests for, as a rule.
pub const BUDGET: Duration = Duration::from_secs(10);
/// The longest one script may take on a changed response.
const SCRIPT: Duration = Duration::from_secs(1);
/// The most fields changed one by one.
const FIELDS: usize = 80;
/// The most names taken from tests, to look for in the response.
const WORDS: usize = 200;
/// The largest body whose lists are made longer.
const GROWS: usize = 256 * 1024;
/// The most gaps a note names.
const NAMED: usize = 6;

/// How a request's tests did on changed responses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Examined {
    /// How many assertions and tests were looked at: those that pass on the
    /// response as it is.
    pub checks: usize,
    /// How many fail on it, and weren't looked at.
    pub failing: usize,
    /// How many changed responses they ran on.
    pub tried: usize,
    /// Those that passed on all of them.
    pub weak: Vec<Weak>,
    /// Changes no check noticed, such as `res.body.id is missing`. Only known
    /// when no check fails on the response as it is.
    pub unnoticed: Vec<String>,
    /// What wasn't looked at, and why.
    pub notes: Vec<String>,
}

/// An assertion or test that can't fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Weak {
    /// The assertion as written, or the test's name.
    pub name: String,
    pub location: Option<Location>,
}

impl Weak {
    /// What is wrong with it.
    pub fn why(tried: usize) -> String {
        format!("it passed on all {tried} changed responses, so it can't notice a broken API")
    }
}

impl Examined {
    /// The outcome as assertions, for a run's report: one for each weak
    /// check, or one that passed.
    pub fn assertions(&self) -> Vec<AssertionResult> {
        let result = |target: &str, weak: Option<&Weak>| AssertionResult {
            target: target.to_owned(),
            operator: "can fail".to_owned(),
            expected: String::new(),
            passed: weak.is_none(),
            actual: None,
            message: weak.map(|_| Weak::why(self.tried)),
            location: weak.and_then(|w| w.location.clone()),
        };
        if self.weak.is_empty() {
            // Without a verdict, there is nothing to say.
            return if self.checks == 0 || self.tried == 0 || !self.notes.is_empty() {
                Vec::new()
            } else {
                vec![result("every test", None)]
            };
        }
        self.weak
            .iter()
            .map(|weak| result(&format!("“{}”", weak.name), Some(weak)))
            .collect()
    }

    /// The gaps in one line.
    pub fn gaps(&self) -> Option<String> {
        if self.unnoticed.is_empty() {
            return None;
        }
        let shown: Vec<&str> = self
            .unnoticed
            .iter()
            .take(NAMED)
            .map(String::as_str)
            .collect();
        let more = self.unnoticed.len() - shown.len();
        Some(format!(
            "no test notices when {}{}",
            shown.join(", or "),
            if more > 0 {
                format!(" (and {more} more)")
            } else {
                String::new()
            }
        ))
    }
}

/// Runs the checks of `request` on changed copies of `response`. `sent` is the
/// request as its scripts left it, and `memory` what was set before the
/// response came; neither it nor any file is changed. When `budget` isn't
/// enough, no check is called weak.
pub fn examine(
    request: &Send<'_>,
    sent: &Request,
    response: &Response,
    time: Duration,
    memory: &Memory,
    budget: Duration,
) -> Examined {
    // Read once: a keyring is slow to ask hundreds of times.
    let secrets = MemoryStore::new();
    if let Some(environment) = request.environment {
        for variable in environment.variables.iter().filter(|v| v.secret) {
            if let Ok(Some(value)) = request.secrets.get(&environment.name, &variable.name) {
                let _ = secrets.set(&environment.name, &variable.name, &value);
            }
        }
    }
    let mut limits = request.limits;
    limits.time = limits.time.min(SCRIPT);
    let quiet = Send {
        secrets: &secrets,
        limits,
        python: PythonAccess::Refused,
        ..*request
    };
    let mut examined = Examined::default();
    if [
        request.request.python.tests.as_ref(),
        request.collection.defaults.python.tests.as_ref(),
    ]
    .into_iter()
    .chain(
        request
            .folders
            .iter()
            .map(|f| f.defaults.python.tests.as_ref()),
    )
    .flatten()
    .any(|script| !script.trim().is_empty())
    {
        examined
            .notes
            .push("Python tests aren't checked for whether they can fail".to_owned());
    }
    let mut trial = Trial {
        scripts: quiet.scripts(),
        send: quiet,
        sent,
        memory: memory.for_trial(),
        checks: Vec::new(),
        failing: 0,
        failed_before: false,
        unproven: BTreeSet::new(),
        until: Instant::now() + budget,
        tried: 0,
        cut: false,
    };
    trial.baseline(response, time);
    examined.checks = trial.checks.len();
    examined.failing = trial.failing;
    if trial.checks.is_empty() {
        return examined;
    }
    let gaps = trial.all(response, time);
    if examined.failing == 0 {
        // One that fails already may be the one that would notice.
        examined.unnoticed = gaps;
    }
    examined.tried = trial.tried;
    if trial.cut {
        // One of the changes left out could have made a check fail.
        examined
            .notes
            .push("the tests take too long to check whether each can fail".to_owned());
    } else {
        examined.weak = trial
            .unproven
            .iter()
            .map(|&at| Weak {
                name: trial.checks[at].name.clone(),
                location: trial.checks[at].location.clone(),
            })
            .collect();
    }
    examined
}

/// An assertion or test that passes on the response as it is.
struct Check {
    name: String,
    location: Option<Location>,
    place: Place,
}

enum Place {
    Assertion(usize),
    /// Which one of the tests with its name.
    Test(usize),
}

struct Trial<'a> {
    send: Send<'a>,
    scripts: Scripts,
    sent: &'a Request,
    memory: Memory,
    checks: Vec<Check>,
    failing: usize,
    /// A script fails on the response as it is.
    failed_before: bool,
    /// The checks that never failed so far.
    unproven: BTreeSet<usize>,
    until: Instant,
    tried: usize,
    /// Not every change was tried.
    cut: bool,
}

impl Trial<'_> {
    fn report(&self, response: &Response, time: Duration) -> Report {
        let mut report = Report::default();
        self.send.after(
            &self.scripts,
            self.sent,
            response,
            time,
            &mut self.memory.clone(),
            &mut report,
        );
        report
    }

    fn baseline(&mut self, response: &Response, time: Duration) {
        let report = self.report(response, time);
        self.failed_before = report.errors().next().is_some();
        for (at, assertion) in report.assertions.iter().enumerate() {
            if assertion.passed {
                self.checks.push(Check {
                    name: assertion.label(),
                    location: assertion.location.clone(),
                    place: Place::Assertion(at),
                });
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for test in report.tests() {
            let nth = seen.iter().filter(|name| **name == test.name).count();
            seen.push(&test.name);
            if test.passed() {
                self.checks.push(Check {
                    name: test.name.clone(),
                    location: None,
                    place: Place::Test(nth),
                });
            }
        }
        let skipped = report.skipped();
        self.failing =
            report.assertions.len() + report.tests().count() - skipped - self.checks.len();
        self.unproven = (0..self.checks.len()).collect();
    }

    /// Runs the checks on a changed response, and tells whether any noticed.
    /// `None` when there is no time left.
    fn notices(&mut self, response: &Response, time: Duration) -> Option<bool> {
        if self.cut || Instant::now() > self.until || self.send.cancel.load(Ordering::Relaxed) {
            self.cut = true;
            return None;
        }
        let report = self.report(response, time);
        self.tried += 1;
        let error = report.errors().next().is_some() && !self.failed_before;
        // A test can be named after a value, so a failed one that is new
        // may be any of those that are gone.
        let known = |name: &str| self.checks.iter().any(|c| c.name == name);
        let renamed = report.tests().any(|t| t.failed() && !known(&t.name));
        let mut noticed = error;
        for (at, check) in self.checks.iter().enumerate() {
            let failed = match check.place {
                Place::Assertion(n) => report.assertions.get(n).is_some_and(|a| !a.passed),
                Place::Test(n) => report
                    .tests()
                    .filter(|t| t.name == check.name)
                    .nth(n)
                    .map_or(error || renamed, TestResult::failed),
            };
            if failed {
                noticed = true;
                self.unproven.remove(&at);
            }
        }
        Some(noticed)
    }

    /// Tries every change, and returns those that weren't noticed.
    fn all(&mut self, response: &Response, time: Duration) -> Vec<String> {
        let mut gaps = Vec::new();
        self.statuses(response, time, &mut gaps);
        self.notices(response, Duration::from_secs(3600));
        self.notices(response, Duration::ZERO);
        let words = self.words();
        self.headers(response, time, &words);
        if response.body.is_empty() {
            self.notices(&with_body(response, b"changed".to_vec()), time);
            return gaps;
        }
        for body in ["", "changed"] {
            self.notices(&with_body(response, body.into()), time);
        }
        if let Ok(body) = serde_json::from_slice::<Json>(&response.body) {
            self.json(response, time, &body, &words, &mut gaps);
        } else {
            let mut body = response.body.clone();
            body.extend(format!("\n{}", words.join("\n")).bytes());
            self.notices(&with_body(response, body), time);
        }
        gaps
    }

    fn statuses(&mut self, response: &Response, time: Duration, gaps: &mut Vec<String>) {
        let class = |status: u16| status / 100;
        let mut unnoticed = Vec::new();
        for status in [500, 404, 401, 400, 302, 204, 201, 200] {
            if status == response.status {
                continue;
            }
            let changed = Response {
                status,
                ..response.clone()
            };
            if self.notices(&changed, time) == Some(false) {
                unnoticed.push(status);
            }
        }
        // The one furthest from what came says the most.
        let worst = unnoticed
            .iter()
            .find(|s| class(**s) != class(response.status))
            .or(unnoticed.first());
        if let Some(status) = worst {
            gaps.push(format!("the status is {status}"));
        }
    }

    fn headers(&mut self, response: &Response, time: Duration, words: &[String]) {
        let with = |change: &dyn Fn(&str) -> Option<String>| Response {
            headers: response
                .headers
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), change(value)?)))
                .collect(),
            ..response.clone()
        };
        for changed in [
            with(&|_| None),
            with(&|_| Some("changed".to_owned())),
            with(&|_| Some(String::new())),
            with(&|_| Some("0".to_owned())),
            with(&|_| Some("999999999".to_owned())),
        ] {
            self.notices(&changed, time);
        }
        // For tests that a header isn't there.
        let mut more = response.clone();
        for word in words {
            if response.header(word).is_none() {
                more.headers.push((word.clone(), "added".to_owned()));
            }
        }
        self.notices(&more, time);
    }

    fn json(
        &mut self,
        response: &Response,
        time: Duration,
        body: &Json,
        words: &[String],
        gaps: &mut Vec<String>,
    ) {
        let grows = response.body.len() <= GROWS;
        let changed = |body: &Json| with_body(response, body.to_string().into_bytes());
        for other in [json!({}), json!([]), Json::Null, json!("changed"), json!(0)] {
            self.notices(&changed(&other), time);
        }
        // Everything at once: most checks fail here, which leaves less to do
        // one by one.
        let mut more = body.clone();
        add_words(&mut more, words);
        self.notices(&changed(&more), time);
        for kind in Kind::ALL {
            if kind.grows() && !grows {
                continue;
            }
            let mut all = body.clone();
            everywhere(&mut all, &|value| kind.change(value));
            if all != *body {
                self.notices(&changed(&all), time);
            }
        }

        let mut paths = Vec::new();
        fields(body, &mut Vec::new(), &mut paths);
        if paths.len() > FIELDS {
            paths.truncate(FIELDS);
        }
        for path in &paths {
            let name = shown(path);
            let mut one = body.clone();
            if matches!(path.last(), Some(Step::Key(_))) {
                drop_field(&mut one, path);
                if self.notices(&changed(&one), time) == Some(false) {
                    gaps.push(format!("{name} is missing"));
                    // Another type says nothing new then.
                    continue;
                }
            }
            let mut one = body.clone();
            at_path(&mut one, path, &|value| Kind::Type.change(value));
            if one != *body && self.notices(&changed(&one), time) == Some(false) {
                gaps.push(format!("{name} has another type"));
            }
        }
        // Values are only for the checks nothing made fail so far.
        for path in &paths {
            for kind in Kind::ALL {
                if self.unproven.is_empty() {
                    return;
                }
                if kind == Kind::Type || kind.grows() && !grows {
                    continue;
                }
                let mut one = body.clone();
                at_path(&mut one, path, &|value| kind.change(value));
                if one != *body {
                    self.notices(&changed(&one), time);
                }
            }
        }
    }

    /// The names tests mention: a test that a field isn't there can only
    /// fail once it is.
    fn words(&self) -> Vec<String> {
        let mut words = BTreeSet::new();
        let assertions = self.send.request.assertions.iter().filter(|a| a.enabled);
        let texts = assertions
            .flat_map(|a| [a.name.as_str(), a.value.as_str()])
            .chain(self.scripts.tests.iter().map(|s| s.source.as_str()));
        for text in texts {
            words.extend(
                text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '$')))
                    .filter(|w| w.len() > 1 && w.starts_with(|c: char| c.is_alphabetic()))
                    .map(str::to_owned),
            );
        }
        words.into_iter().take(WORDS).collect()
    }
}

fn with_body(response: &Response, body: Vec<u8>) -> Response {
    Response {
        encoded_size: body.len(),
        body,
        ..response.clone()
    }
}

/// How a value is changed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Type,
    Null,
    Low,
    Negative,
    Near,
    High,
    Empty,
    Shorter,
    Longer,
    Reversed,
}

impl Kind {
    const ALL: [Self; 10] = [
        Self::Type,
        Self::Null,
        Self::Low,
        Self::Negative,
        Self::Near,
        Self::High,
        Self::Empty,
        Self::Shorter,
        Self::Longer,
        Self::Reversed,
    ];

    fn grows(self) -> bool {
        self == Self::Longer
    }

    fn change(self, value: &mut Json) {
        match self {
            Self::Type => {
                *value = match value {
                    // As an API does that writes its numbers as text.
                    Json::Number(n) => Json::String(n.to_string()),
                    Json::String(_) => json!(1),
                    Json::Bool(b) => Json::String(b.to_string()),
                    Json::Null => json!("changed"),
                    Json::Array(_) => json!({}),
                    Json::Object(_) => json!([]),
                }
            }
            Self::Null if !value.is_array() && !value.is_object() => *value = Json::Null,
            Self::Low | Self::Negative | Self::Near | Self::High => self.value(value),
            Self::Empty | Self::Shorter | Self::Longer | Self::Reversed => {
                if let Json::Array(list) = value {
                    self.list(list);
                }
            }
            Self::Null => {}
        }
    }

    fn value(self, value: &mut Json) {
        match value {
            Json::Number(n) => {
                let number = n.as_f64().unwrap_or_default();
                *value = match self {
                    Self::Low => json!(0),
                    Self::Negative => json!(-number.abs() - 1.0),
                    // No whole number any more.
                    Self::Near => json!(number + 1.5),
                    _ => json!(1_000_000_000),
                };
            }
            Json::String(text) => match self {
                Self::Low => text.clear(),
                Self::Negative => "!".clone_into(text),
                Self::Near => text.push('x'),
                _ => *text = "~".repeat(2_000),
            },
            Json::Bool(b) if self == Self::Low => *b = !*b,
            _ => {}
        }
    }

    fn list(self, list: &mut Vec<Json>) {
        match self {
            Self::Empty => list.clear(),
            Self::Shorter => {
                list.pop();
            }
            Self::Longer if !list.is_empty() => {
                // Small lists get long, large ones only twice as long.
                let small = list.len() < 20;
                let wanted = if small { 200 } else { list.len() * 2 };
                *list = list.iter().cycle().take(wanted).cloned().collect();
            }
            Self::Reversed => list.reverse(),
            _ => {}
        }
    }
}

/// Changes every value inside `value`, the innermost first.
fn everywhere(value: &mut Json, change: &dyn Fn(&mut Json)) {
    match value {
        Json::Array(list) => {
            for item in list {
                inside(item, change);
            }
        }
        Json::Object(map) => {
            for (_, item) in map {
                inside(item, change);
            }
        }
        other => change(other),
    }
}

fn inside(value: &mut Json, change: &dyn Fn(&mut Json)) {
    // A type given to the whole of a list would hide what is in it.
    match value {
        Json::Array(list) => {
            for item in list.iter_mut() {
                inside(item, change);
            }
            let kept = value.clone();
            change(value);
            if !value.is_array() {
                *value = kept;
            }
        }
        Json::Object(map) => {
            for (_, item) in map {
                inside(item, change);
            }
        }
        leaf => change(leaf),
    }
}

/// Gives every object the fields in `words` it doesn't have.
fn add_words(value: &mut Json, words: &[String]) {
    match value {
        Json::Array(list) => {
            for item in list {
                add_words(item, words);
            }
        }
        Json::Object(map) => {
            for (_, item) in map.iter_mut() {
                add_words(item, words);
            }
            add_to(map, words);
        }
        _ => {}
    }
}

fn add_to(map: &mut Map<String, Json>, words: &[String]) {
    for word in words {
        if !map.contains_key(word) {
            map.insert(word.clone(), json!("added"));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Key(String),
    /// Every entry of a list.
    Each,
}

/// The fields of `value`, those of a list's entries taken together.
fn fields(value: &Json, at: &mut Vec<Step>, found: &mut Vec<Vec<Step>>) {
    let mut add = |step: Step, item: &Json| {
        at.push(step);
        if !found.contains(at) {
            found.push(at.clone());
        }
        if found.len() <= FIELDS {
            fields(item, at, found);
        }
        at.pop();
    };
    match value {
        Json::Object(map) => {
            for (key, item) in map {
                add(Step::Key(key.clone()), item);
            }
        }
        Json::Array(list) => {
            // The first ones have every field there is, as a rule.
            for item in list.iter().take(20) {
                add(Step::Each, item);
            }
        }
        _ => {}
    }
}

/// Changes the values at `path`.
fn at_path(value: &mut Json, path: &[Step], change: &dyn Fn(&mut Json)) {
    match (path.split_first(), value) {
        (None, value) => change(value),
        (Some((Step::Key(key), rest)), Json::Object(map)) => {
            if let Some(item) = map.get_mut(key) {
                at_path(item, rest, change);
            }
        }
        (Some((Step::Each, rest)), Json::Array(list)) => {
            for item in list {
                at_path(item, rest, change);
            }
        }
        _ => {}
    }
}

fn drop_field(value: &mut Json, path: &[Step]) {
    if let Some((Step::Key(key), parent)) = path.split_last() {
        at_path(value, parent, &|value| {
            if let Json::Object(map) = value {
                map.remove(key);
            }
        });
    }
}

/// `res.body.items[*].price`.
fn shown(path: &[Step]) -> String {
    let mut out = "res.body".to_owned();
    for step in path {
        match step {
            Step::Each => out.push_str("[*]"),
            Step::Key(key)
                if key.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && key.chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                out.push('.');
                out.push_str(key);
            }
            Step::Key(key) => {
                out.push('[');
                out.push_str(&Json::from(key.as_str()).to_string());
                out.push(']');
            }
        }
    }
    out
}
