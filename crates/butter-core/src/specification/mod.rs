//! The API description a collection was made from: remembering which file
//! it is, checking responses against it, and finding what no test covers.
//!
//! The file is named by `specification` in `collection.butter`, or in a
//! `folder.butter` for the requests inside, as a path relative to the
//! collection, so it is the same for everyone. In collections of other files
//! [`sync::FILE`] has it: other programs rewrite their settings files, and
//! leave out what they don't know. A description kept elsewhere on this
//! computer is in `.butter/local.json`. It can also be an address, whose
//! copies are kept in the collection (see [`address`]).
//!
//! Only files on this computer are read, and nothing they refer to.

pub mod across;
pub mod address;
pub mod elsewhere;
mod schema;
mod sent;
pub mod sync;

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use toml_edit::{DocumentMut, Item, value};

pub use crate::import::openapi::outline::{Answer, Content, Field, Limits, Outline};
pub use address::Address;
pub use elsewhere::{Elsewhere, Fit, Others, Standing, Unlike};
pub use schema::Problem;
pub(crate) use schema::ascii_classes;
use schema::{At, Checker, Rules, grouped};

use crate::assertions::{self, AssertionResult, Operator};
use crate::collection::{Collection, Folder, Format, Node, RequestEntry};
use crate::git::Repo;
use crate::http::Response;
use crate::import::openapi::{self, outline};
use crate::import::structured::{self, Value};
use crate::import::{Source, operation_key};
use crate::local::LocalSettings;
use crate::model::{Defaults, Example, KeyValue, Method, Request};

/// The key in `collection.butter` and `folder.butter`.
const KEY: &str = "specification";
/// The key beside it, for an address: the environment the requests follow.
const KEY_ENVIRONMENT: &str = "specification_environment";
/// The largest description read, in bytes.
const MAX_FILE: u64 = 64 * 1024 * 1024;

const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// An API description, read from its file.
#[derive(Debug)]
pub struct Specification {
    file: PathBuf,
    root: Value,
    source: Source,
}

/// One operation of a description.
#[derive(Debug, Clone, Copy)]
pub struct Operation<'a> {
    /// In capitals.
    pub method: &'a str,
    /// As the description has it: `/orders/{id}`.
    pub path: &'a str,
    pub summary: Option<&'a str>,
    /// The path's entry, which has parameters for all its operations.
    item: &'a Value,
    value: &'a Value,
}

impl Operation<'_> {
    /// `GET /orders/{id}`.
    pub fn name(&self) -> String {
        format!("{} {}", self.method, self.path)
    }

    /// Its `operationId`, which stays when its path changes.
    pub fn id(&self) -> Option<&str> {
        self.value.str("operationId").filter(|id| !id.is_empty())
    }

    /// What a request for it is called: its summary, its id, or its method
    /// and path.
    pub fn title(&self) -> String {
        match self.method.parse::<Method>() {
            Ok(method) => openapi::op_name(self.value, method, self.path),
            Err(_) => self.name(),
        }
    }
}

const MATCHES: &str = "matches";
const THE_SPECIFICATION: &str = "the specification";

/// Whether `result` is from [`Checked::assertions`], rather than an
/// assertion of the request, which has a place in its file.
pub fn is_check(result: &AssertionResult) -> bool {
    result.location.is_none() && result.operator == MATCHES && result.expected == THE_SPECIFICATION
}

/// How a response compares with the specification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    /// The operation it was compared with, such as `GET /orders/{id}`, and
    /// the response of it, such as `200`, `4XX` or `default`.
    pub operation: String,
    pub response: Option<String>,
    pub problems: Vec<Problem>,
    /// What couldn't be checked, and why.
    pub notes: Vec<String>,
}

impl Checked {
    pub fn matches(&self) -> bool {
        self.problems.is_empty()
    }

    /// The outcome as assertions, for a run's report: one that passed, or
    /// one for each problem.
    pub fn assertions(&self) -> Vec<AssertionResult> {
        let result = |target: &str, problem: Option<&Problem>| AssertionResult {
            target: target.to_owned(),
            operator: MATCHES.to_owned(),
            expected: THE_SPECIFICATION.to_owned(),
            passed: problem.is_none(),
            actual: problem.and_then(|p| p.found.clone()),
            message: problem.map(Problem::text),
            location: None,
        };
        if self.problems.is_empty() {
            return vec![result("the response", None)];
        }
        self.problems
            .iter()
            .map(|p| result(&p.place, Some(p)))
            .collect()
    }
}

fn rules(source: Source) -> Rules {
    match source {
        Source::OpenApi { major: 3, minor } if minor > 0 => Rules::New,
        _ => Rules::Old,
    }
}

/// Tells whether values fit schemas of one description.
pub(crate) struct Fitting<'a>(Checker<'a>);

impl<'a> Fitting<'a> {
    pub(crate) fn new(root: &'a Value, source: Source) -> Self {
        Self(Checker::new(root, rules(source)))
    }

    /// Whether `schema` has nothing against `value`.
    pub(crate) fn fits(&mut self, schema: &'a Value, value: &Value) -> bool {
        self.0.fits(schema, value, &At::Root(""))
    }
}

impl Specification {
    /// Reads the description in `file`.
    ///
    /// # Errors
    ///
    /// Returns why it can't be used, as a sentence without its period.
    pub fn read(file: &Path) -> Result<Self, String> {
        let shown = file.display();
        let about = fs::metadata(file)
            .map_err(|err| format!("the specification {shown} can't be read: {err}"))?;
        if !about.is_file() || about.len() > MAX_FILE {
            return Err(format!("{shown} isn't an API description"));
        }
        let text = fs::read_to_string(file)
            .map_err(|err| format!("the specification {shown} can't be read: {err}"))?;
        Self::parse(file, &text)
    }

    fn parse(file: &Path, text: &str) -> Result<Self, String> {
        let shown = file.display();
        // Nothing of what is there is repeated: the path may lead anywhere.
        let not_one = || {
            format!(
                "{shown} isn't an API description Butter reads: OpenAPI 3.0 or 3.1, or Swagger 2.0"
            )
        };
        let source = crate::import::detect(text);
        let Some(source @ Source::OpenApi { .. }) = source else {
            return Err(not_one());
        };
        let root = structured::parse(text.trim_start_matches('\u{feff}'))
            .map_err(|err| format!("the specification {shown} can't be read: {err}"))?;
        if !root.get("paths").is_object() {
            return Err(format!("the specification {shown} has no paths"));
        }
        Ok(Self {
            file: file.to_path_buf(),
            root,
            source,
        })
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// What it is, such as `OpenAPI 3.1 description`.
    pub fn source(&self) -> Source {
        self.source
    }

    fn is_swagger(&self) -> bool {
        matches!(self.source, Source::OpenApi { major: 2, .. })
    }

    fn rules(&self) -> Rules {
        rules(self.source)
    }

    /// Follows a chain of `$ref`s; null when it leads nowhere.
    fn follow<'a>(&'a self, value: &'a Value) -> &'a Value {
        static NULL: Value = Value::Null;
        let mut value = value;
        for _ in 0..32 {
            match value.str("$ref") {
                None => return value,
                Some(target) => match resolve(&self.root, target) {
                    Ok(found) => value = found,
                    Err(_) => return &NULL,
                },
            }
        }
        &NULL
    }

    /// Every operation, in the order written.
    pub fn operations(&self) -> Vec<Operation<'_>> {
        let mut out = Vec::new();
        for (path, item) in self.root.get("paths").entries() {
            let item = self.follow(item);
            for (key, value) in item.entries() {
                let Some(method) = METHODS.iter().position(|m| m == key) else {
                    continue;
                };
                if value.is_object() {
                    out.push(Operation {
                        method: UPPER[method],
                        path,
                        summary: value
                            .str("summary")
                            .map(str::trim)
                            .filter(|s| !s.is_empty()),
                        item,
                        value,
                    });
                }
            }
        }
        out
    }

    /// The API's name, when it says one.
    pub fn title(&self) -> Option<&str> {
        let title = self.root.get("info").str("title")?.trim();
        (!title.is_empty()).then_some(title)
    }

    /// The API's version, when it says one.
    pub fn version(&self) -> Option<String> {
        let version = self.root.get("info").text("version").trim().to_owned();
        (!version.is_empty()).then_some(version)
    }

    /// Every operation under its tag, as an import puts them in folders:
    /// tags in the order they are listed, then as met. Those without one
    /// come last, under an empty name.
    pub fn by_tag(&self) -> Vec<(String, Vec<Operation<'_>>)> {
        let mut tags: Vec<(String, Vec<Operation<'_>>)> = Vec::new();
        for tag in self.root.array("tags") {
            let name = tag.text("name").trim().to_owned();
            if !name.is_empty() && !tags.iter().any(|(n, _)| *n == name) {
                tags.push((name, Vec::new()));
            }
        }
        let mut rest = Vec::new();
        for operation in self.operations() {
            match openapi::folder_of(operation.value, operation.path) {
                None => rest.push(operation),
                Some(tag) => match tags.iter_mut().find(|(n, _)| *n == tag) {
                    Some((_, list)) => list.push(operation),
                    None => tags.push((tag, vec![operation])),
                },
            }
        }
        tags.push((String::new(), rest));
        tags.retain(|(_, list)| !list.is_empty());
        tags
    }

    /// What `operation` takes and answers with, to be read.
    pub fn outline(&self, operation: &Operation<'_>) -> Outline {
        outline::outline(
            &self.root,
            self.source,
            operation.item,
            operation.value,
            None,
        )
    }

    /// What `operation` may answer, by the description's own examples or
    /// made from its schemas, each with its code: `200`, `4XX` or `default`.
    pub(crate) fn answers(&self, operation: &Operation<'_>) -> Vec<(String, Example)> {
        openapi::answers(&self.root, self.source, operation.value)
    }

    /// The operation named `GET /orders/{id}`, or by its `operationId`.
    pub fn operation(&self, name: &str) -> Option<Operation<'_>> {
        let name = name.trim();
        let operations = self.operations();
        let by_id = operations
            .iter()
            .find(|o| o.value.str("operationId") == Some(name))
            .copied();
        by_id.or_else(|| {
            let (method, path) = name.split_once(char::is_whitespace)?;
            let key = operation_key(method, path.trim());
            operations
                .into_iter()
                .find(|o| operation_key(o.method, o.path) == key)
        })
    }

    /// The operation a request with this method and URL is for. The URL may
    /// have variables in it, and may start with a server and its base path.
    pub fn operation_for(&self, method: &str, url: &str) -> Option<Operation<'_>> {
        let key = operation_key(method, url);
        let (method, path) = key.split_once(' ')?;
        let whole: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let mut starts = vec![0];
        starts.extend(self.base_paths().iter().filter_map(|base| {
            let base: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
            whole.starts_with(&base).then_some(base.len())
        }));
        let operations = self.operations();
        let best = |segments: &[&str]| {
            operations
                .iter()
                .filter(|o| o.method == method)
                .filter_map(|o| Some((likeness(o.path, segments)?, *o)))
                // The first of those as alike.
                .rev()
                .max_by_key(|(alike, _)| *alike)
                .map(|(_, operation)| operation)
        };
        starts
            .iter()
            .find_map(|&start| best(&whole[start..]))
            // A base path only the environment knows: the longest end that
            // is an operation's.
            .or_else(|| (1..whole.len()).find_map(|start| best(&whole[start..])))
    }

    /// The addresses of the servers, which may be only a path.
    pub(crate) fn servers(&self) -> Vec<String> {
        if self.is_swagger() {
            let host = self.root.text("host");
            if host.is_empty() {
                return Vec::new();
            }
            let base = self.root.text("basePath");
            return ["https", "http"]
                .map(|scheme| format!("{scheme}://{host}{base}"))
                .to_vec();
        }
        self.root
            .array("servers")
            .iter()
            .map(|server| {
                let mut url = server.text("url");
                for (name, variable) in server.get("variables").entries() {
                    url = url.replace(&format!("{{{name}}}"), &variable.text("default"));
                }
                url
            })
            .collect()
    }

    /// The paths of the servers, such as `/v1`.
    pub(crate) fn base_paths(&self) -> Vec<String> {
        if self.is_swagger() {
            return vec![self.root.text("basePath")];
        }
        self.servers()
            .into_iter()
            .map(|url| match url.find("://") {
                Some(at) => {
                    let rest = &url[at + 3..];
                    rest.find('/').map_or_default(|at| rest[at..].to_owned())
                }
                None => url,
            })
            .collect()
    }

    /// Compares a response with what `operation` says of it: its status,
    /// content type, headers and body.
    pub fn check(&self, operation: &Operation<'_>, response: &Response) -> Checked {
        self.check_hiding(operation, response, &[])
    }

    /// As [`Self::check`], showing none of `secrets`.
    fn check_hiding(
        &self,
        operation: &Operation<'_>,
        response: &Response,
        secrets: &[String],
    ) -> Checked {
        let mut checked = Checked {
            operation: operation.name(),
            ..Checked::default()
        };
        let responses = operation.value.get("responses");
        let status = response.status.to_string();
        let range = format!("{}XX", &status[..1]);
        let found = responses
            .entries()
            .iter()
            .find(|(code, _)| *code == status)
            .or_else(|| {
                responses
                    .entries()
                    .iter()
                    .find(|(code, _)| code.eq_ignore_ascii_case(&range))
            })
            .or_else(|| responses.entries().iter().find(|(c, _)| c == "default"));
        let Some((code, described)) = found else {
            let known: Vec<&str> = codes(responses).collect();
            checked.problems.push(if known.is_empty() {
                Problem::new("res.status", "no responses are documented").found(status)
            } else {
                Problem::new(
                    "res.status",
                    format!("expected a documented status: {}", known.join(", ")),
                )
                .found(status)
            });
            return checked;
        };
        checked.response = Some(code.clone());
        let described = self.follow(described);
        if described.is_null() {
            checked.notes.push(format!(
                "the response {code} is in another file, which isn't read"
            ));
            return checked;
        }
        let mut rules = Checker::new(&self.root, self.rules()).hiding(secrets);
        self.check_headers(described, response, &mut rules);
        self.check_body(operation, described, response, &mut rules);
        checked.problems = grouped(rules.problems);
        checked.notes.extend(rules.notes);
        checked
    }

    fn check_headers<'a>(
        &'a self,
        described: &'a Value,
        response: &Response,
        checker: &mut Checker<'a>,
    ) {
        for (name, header) in described.get("headers").entries() {
            // Described by the content instead.
            if name.eq_ignore_ascii_case("content-type") {
                continue;
            }
            let header = self.follow(header);
            let place = format!("res.headers.{}", name.to_ascii_lowercase());
            let Some(text) = response.header(name) else {
                if header.is_true("required") {
                    checker.problems.push(Problem::new(place, "is missing"));
                }
                continue;
            };
            let schema = if self.is_swagger() {
                header
            } else {
                header.get("schema")
            };
            let kind = self.follow(schema).str("type").unwrap_or_default();
            // Lists and objects have ways of their own to be written.
            if !matches!(kind, "array" | "object") {
                checker.check(schema, &scalar(text.trim(), kind), &At::Root(&place));
            }
        }
    }

    fn check_body<'a>(
        &'a self,
        operation: &Operation<'a>,
        described: &'a Value,
        response: &Response,
        checker: &mut Checker<'a>,
    ) {
        let no_body = operation.method == "HEAD" || matches!(response.status, 204 | 205 | 304);
        // What is documented: media types, each with its schema.
        let content: Vec<(String, &Value)> = if self.is_swagger() {
            let schema = described.get("schema");
            let own = operation.value.array("produces");
            let produces = if own.is_empty() {
                self.root.array("produces")
            } else {
                own
            };
            match (schema.is_null(), produces.is_empty()) {
                (true, _) => Vec::new(),
                (false, true) => vec![("*/*".to_owned(), schema)],
                (false, false) => produces.iter().map(|m| (m.as_text(), schema)).collect(),
            }
        } else {
            described
                .get("content")
                .entries()
                .iter()
                .map(|(media, value)| (media.clone(), value.get("schema")))
                .collect()
        };
        if no_body || content.is_empty() {
            return;
        }
        let names = || {
            let names: Vec<&str> = content.iter().map(|(media, _)| media.as_str()).collect();
            names.join(" or ")
        };
        if response.body.is_empty() {
            checker.problems.push(
                Problem::new("res.body", format!("expected {}", names())).found("an empty body"),
            );
            return;
        }
        let Some(given) = response.header("content-type") else {
            checker.problems.push(
                Problem::new("res.headers.content-type", format!("expected {}", names()))
                    .found("none"),
            );
            return;
        };
        let given = media_type(given);
        let best = content
            .iter()
            .filter_map(|(media, schema)| Some((media_fit(&media_type(media), &given)?, *schema)))
            .max_by_key(|(fit, _)| *fit);
        let Some((_, schema)) = best else {
            checker.problems.push(
                Problem::new("res.headers.content-type", format!("expected {}", names()))
                    .found(given),
            );
            return;
        };
        if schema.is_null() {
            return;
        }
        if let Some(why) = &response.decode_error {
            checker
                .notes
                .insert(format!("the body isn't checked: {why}"));
        } else if !(given == "application/json" || given == "text/json" || given.ends_with("+json"))
        {
            checker
                .notes
                .insert(format!("the body isn't checked: it is {given}, not JSON"));
        } else {
            match serde_json::from_slice::<Value>(&response.body) {
                Ok(value) => checker.check(schema, &value, &At::Root("res.body")),
                Err(err) => checker.problems.push(Problem::new(
                    "res.body",
                    format!("expected JSON, but it can't be read: {err}"),
                )),
            }
        }
    }

    /// The part of the description about one operation, as YAML: the
    /// operation, and what it refers to.
    pub fn excerpt(&self, operation: &Operation<'_>) -> String {
        let mut item: Vec<(String, Value)> = operation
            .item
            .entries()
            .iter()
            .filter(|(key, _)| !METHODS.contains(&key.as_str()))
            .cloned()
            .collect();
        item.push((
            operation.method.to_ascii_lowercase(),
            operation.value.clone(),
        ));
        let item = Value::Object(item);
        let mut wanted = Vec::new();
        references(&item, &mut wanted);
        let mut out = Value::Object(vec![(
            "paths".to_owned(),
            Value::Object(vec![(operation.path.to_owned(), item)]),
        )]);
        for key in ["security", "produces"] {
            let shared = self.root.get(key);
            if !shared.is_null() && operation.value.get(key).is_null() {
                put(&mut out, &[key.to_owned()], shared.clone());
            }
        }
        let mut done = BTreeSet::new();
        while let Some(target) = wanted.pop() {
            if !done.insert(target.clone()) {
                continue;
            }
            if let Some(path) = target.strip_prefix("#/")
                && let Some(found) = pointer(&self.root, path)
            {
                references(found, &mut wanted);
                put(&mut out, &tokens(path), found.clone());
            }
        }
        out.to_yaml()
    }
}

const UPPER: [&str; 8] = [
    "GET", "PUT", "POST", "DELETE", "OPTIONS", "HEAD", "PATCH", "TRACE",
];

/// The documented statuses, without `default` and extensions.
fn codes(responses: &Value) -> impl Iterator<Item = &str> {
    responses
        .entries()
        .iter()
        .map(|(code, _)| code.as_str())
        .filter(|code| code.starts_with(|c: char| c.is_ascii_digit()))
}

/// How well a path fits a request's segments, in which `{}` stands for a
/// parameter: how many are the same word for word. `None` when it doesn't.
fn likeness(path: &str, segments: &[&str]) -> Option<usize> {
    let own: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if own.len() != segments.len() {
        return None;
    }
    let mut alike = 0;
    for (own, given) in own.iter().zip(segments) {
        match (own.find('{'), own.rfind('}')) {
            (Some(open), Some(close)) if open < close => {
                let (before, after) = (&own[..open], &own[close + 1..]);
                let fits = *given == "{}" && before.is_empty() && after.is_empty()
                    || given.len() >= before.len() + after.len()
                        && given.starts_with(before)
                        && given.ends_with(after);
                if !fits {
                    return None;
                }
            }
            _ if own == given => alike += 1,
            _ => return None,
        }
    }
    Some(alike)
}

/// A media type without its parameters, in lower case.
fn media_type(text: &str) -> String {
    let media = text.split(';').next().unwrap_or_default();
    media.trim().to_ascii_lowercase()
}

/// How closely a documented media type, or range, names `given`.
fn media_fit(documented: &str, given: &str) -> Option<u8> {
    if documented == given {
        return Some(3);
    }
    if documented == "*/*" {
        return Some(1);
    }
    let kind = documented.strip_suffix("/*")?;
    (given.split('/').next() == Some(kind)).then_some(2)
}

/// A header's text as the kind of value its schema has.
fn scalar(text: &str, kind: &str) -> Value {
    match kind {
        "integer" | "number" if text.parse::<f64>().is_ok_and(f64::is_finite) => {
            Value::Number(text.trim_start_matches('+').to_owned())
        }
        "boolean" if text == "true" || text == "false" => Value::Bool(text == "true"),
        _ => Value::String(text.to_owned()),
    }
}

/// What a `$ref` points at.
fn resolve<'v>(root: &'v Value, target: &str) -> Result<&'v Value, String> {
    let Some(place) = target.strip_prefix('#') else {
        return Err(format!(
            "what {target} describes isn't checked: it is in another file, which isn't read"
        ));
    };
    let found = match place.strip_prefix('/') {
        Some(path) => pointer(root, path),
        None if place.is_empty() => Some(root),
        None => schema::anchor(root, place),
    };
    found.ok_or_else(|| format!("{target} points at nothing in the specification"))
}

fn tokens(path: &str) -> Vec<String> {
    path.split('/')
        .map(|part| {
            let part = percent_encoding::percent_decode_str(part).decode_utf8_lossy();
            part.replace("~1", "/").replace("~0", "~")
        })
        .collect()
}

fn pointer<'v>(root: &'v Value, path: &str) -> Option<&'v Value> {
    let mut value = root;
    for part in tokens(path) {
        value = match value {
            Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            Value::Object(entries) => &entries.iter().find(|(key, _)| *key == part)?.1,
            _ => return None,
        };
    }
    Some(value)
}

/// Every `$ref` in `value`.
fn references(value: &Value, out: &mut Vec<String>) {
    for (key, value) in value.entries() {
        match value.as_str() {
            Some(target) if key == "$ref" => out.push(target.to_owned()),
            _ => references(value, out),
        }
    }
    for item in value.as_array().unwrap_or_default() {
        references(item, out);
    }
}

/// Puts `value` at a path of keys, making the objects on the way.
fn put(root: &mut Value, path: &[String], value: Value) {
    let Value::Object(entries) = root else {
        return;
    };
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    let at = entries
        .iter()
        .position(|(key, _)| key == first)
        .unwrap_or_else(|| {
            entries.push((first.clone(), Value::Object(Vec::new())));
            entries.len() - 1
        });
    if rest.is_empty() {
        entries[at].1 = value;
    } else {
        put(&mut entries[at].1, rest, value);
    }
}

// ----- Which file it is -----

/// Where [`remember`] wrote it down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remembered {
    /// In the collection's files, as this path.
    InCollection(String),
    /// In this computer's settings for the collection.
    OnThisComputer,
}

/// Remembers that the requests in `dir`, relative to the collection and
/// empty for all of it, come from the description in `file`.
///
/// # Errors
///
/// Returns why it couldn't be written down.
pub fn remember(collection: &Collection, dir: &Path, file: &Path) -> Result<Remembered, String> {
    let why = |err: &dyn std::fmt::Display| format!("can't remember the specification: {err}");
    let file = fs::canonicalize(file).map_err(|err| why(&err))?;
    let root = fs::canonicalize(&collection.root).map_err(|err| why(&err))?;
    // What others who have the collection have too.
    let shared = match Repo::discover(&root) {
        Some(repo) => fs::canonicalize(&repo.top).ok(),
        None => root.parent().map(Path::to_path_buf),
    };
    let relative = shared
        .filter(|shared| file.starts_with(shared))
        .and_then(|_| relative(&root, &file));
    let mut local = LocalSettings::load(&root)?;
    let before = local.clone();
    local.set_specification(dir, None);
    let remembered = if let Some(path) = relative {
        address::remove_copies(collection, dir);
        write_link(collection, dir, &path, None)?;
        Remembered::InCollection(path)
    } else {
        local.set_specification(dir, Some(&file.to_string_lossy()));
        Remembered::OnThisComputer
    };
    if local != before {
        local.save(&root).map_err(|err| why(&err))?;
    }
    // Without it the first sync only asks about more than it has to.
    let _ = sync::seed(&root, dir, &file);
    Ok(remembered)
}

/// Forgets the specification named for `dir`. Its file, the requests and
/// what was noted at the last sync stay; the copies of an address go.
///
/// # Errors
///
/// Returns why it couldn't be written down.
pub fn forget(collection: &Collection, dir: &Path) -> Result<(), String> {
    let root = &collection.root;
    address::remove_copies(collection, dir);
    let mut local = LocalSettings::load(root)?;
    if local.specification(dir).is_some() {
        local.set_specification(dir, None);
        local
            .save(root)
            .map_err(|err| format!("can't forget the specification: {err}"))?;
    }
    if collection.format != Format::Butter {
        return sync::remove_link(root, dir);
    }
    write_keys(collection, dir, &[(KEY, None), (KEY_ENVIRONMENT, None)])
}

/// `file` from `root`, with `/` between its parts: `../openapi.yaml`.
pub fn relative(root: &Path, file: &Path) -> Option<String> {
    let mut up = root.components().peekable();
    let mut down = file.components().peekable();
    while up.peek().is_some() && up.peek() == down.peek() {
        up.next();
        down.next();
    }
    let mut parts = vec!["..".to_owned(); up.count()];
    for part in down {
        parts.push(part.as_os_str().to_str()?.to_owned());
    }
    Some(parts.join("/"))
}

fn settings_path(collection: &Collection, dir: &Path) -> PathBuf {
    let name = if dir.as_os_str().is_empty() {
        collection.format.collection_file()
    } else {
        collection.format.folder_file()
    };
    collection.root.join(dir).join(name)
}

/// Writes down which description `dir` has, and for an address which
/// environment's the requests follow.
fn write_link(
    collection: &Collection,
    dir: &Path,
    to: &str,
    environment: Option<&str>,
) -> Result<(), String> {
    if collection.format == Format::Butter {
        write_keys(
            collection,
            dir,
            &[(KEY, Some(to)), (KEY_ENVIRONMENT, environment)],
        )
    } else {
        sync::set_link(&collection.root, dir, to, environment)
    }
}

/// Sets these keys of a settings file, or takes out those without a value.
fn write_keys(
    collection: &Collection,
    dir: &Path,
    keys: &[(&str, Option<&str>)],
) -> Result<(), String> {
    let file = settings_path(collection, dir);
    let shown = file.display();
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        // A folder needs no file of its own.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("can't read {shown}: {err}")),
    };
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|_| format!("{shown} isn't valid TOML"))?;
    let mut changed = false;
    let mut added = false;
    for (key, to) in keys {
        if doc.get(key).and_then(Item::as_str) == *to && doc.contains_key(key) == to.is_some() {
            continue;
        }
        changed = true;
        match (doc.get_mut(key), to) {
            (_, None) => {
                doc.remove(key);
            }
            (Some(item), Some(to)) => *item = value(*to),
            (None, Some(to)) => {
                doc.insert(key, value(*to));
                added = true;
            }
        }
    }
    if !changed {
        return Ok(());
    }
    if added {
        // Beside the name, not after everything else.
        let place = |key: &str| {
            ["format", "name", "order", KEY, KEY_ENVIRONMENT]
                .iter()
                .position(|k| *k == key)
        };
        doc.as_table_mut()
            .sort_values_by(|a, _, b, _| match (place(a.get()), place(b.get())) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            });
    }
    crate::collection::request_file::write_atomically(&file, &doc.to_string())
        .map_err(|err| format!("can't write {shown}: {err}"))
}

/// The specification named for `dir` itself, as it is written. An error
/// says why the file that may name it can't be read.
fn named(
    collection: &Collection,
    local: &LocalSettings,
    dir: &Path,
) -> Result<Option<String>, String> {
    if let Some(path) = local.specification(dir) {
        return Ok(Some(path.to_owned()));
    }
    let path = if collection.format == Format::Butter {
        in_settings(collection, dir, KEY)
    } else {
        sync::link(&collection.root, dir)?
    };
    Ok(path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty()))
}

fn in_settings(collection: &Collection, dir: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(settings_path(collection, dir)).ok()?;
    if !text.contains(key) {
        return None;
    }
    let doc: DocumentMut = text.parse().ok()?;
    Some(doc.get(key)?.as_str()?.to_owned())
}

/// The collection's folders, itself first as an empty path.
fn dirs(collection: &Collection) -> Vec<PathBuf> {
    fn folders(items: &[Node], out: &mut Vec<PathBuf>) {
        for node in items {
            if let Node::Folder(folder) = node {
                out.push(folder.path.clone());
                folders(&folder.items, out);
            }
        }
    }
    let mut dirs = vec![PathBuf::new()];
    folders(&collection.items, &mut dirs);
    dirs
}

/// The environment `dir` says its requests follow.
fn chosen(collection: &Collection, dir: &Path) -> Option<String> {
    let name = if collection.format == Format::Butter {
        in_settings(collection, dir, KEY_ENVIRONMENT)
    } else {
        sync::environment(&collection.root, dir)
    };
    name.filter(|name| !name.trim().is_empty())
}

/// Where a description comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// This file, which may not be there.
    File(PathBuf),
    Address(Address),
}

impl Link {
    /// The file read for requests sent with `environment`: the copy, for an
    /// address.
    pub fn file(&self, environment: Option<&str>) -> PathBuf {
        match self {
            Link::File(file) => file.clone(),
            Link::Address(address) => address.file(environment),
        }
    }

    fn of(collection: &Collection, dir: &Path, written: &str) -> Self {
        if address::is_address(written) {
            Link::Address(Address::new(collection, dir, written))
        } else {
            Link::File(tidy(&collection.root.join(written)))
        }
    }

    fn read(&self, environment: Option<&str>) -> Result<Specification, String> {
        let file = self.file(environment);
        match self {
            Link::Address(address) if !file.is_file() => Err(format!(
                "the specification at {} wasn't fetched yet: use `butter spec sync --fetch`, or Sync in the app",
                address.text
            )),
            _ => Specification::read(&file),
        }
    }
}

/// Where the description named for `dir` itself comes from.
pub fn link(collection: &Collection, dir: &Path) -> Option<Link> {
    let local = LocalSettings::load(&collection.root).unwrap_or_default();
    let written = named(collection, &local, dir).ok()??;
    Some(Link::of(collection, dir, &written))
}

/// Where the descriptions a collection names come from, each with the
/// folder it is for.
pub fn links(collection: &Collection) -> Vec<(PathBuf, Link)> {
    let local = LocalSettings::load(&collection.root).unwrap_or_default();
    dirs(collection)
        .into_iter()
        .filter_map(|dir| {
            let written = named(collection, &local, &dir).ok()??;
            let link = Link::of(collection, &dir, &written);
            Some((dir, link))
        })
        .collect()
}

/// The files a collection's requests follow, each with the folder it is
/// for: for an address, the copy of it.
pub fn files(collection: &Collection) -> Vec<(PathBuf, PathBuf)> {
    links(collection)
        .into_iter()
        .map(|(dir, link)| (dir, link.file(None)))
        .collect()
}

/// The specifications a collection's requests come from.
#[derive(Debug, Default)]
pub struct Specifications {
    /// By the folder they are for, those deepest inside first.
    found: Vec<(PathBuf, Result<Specification, String>)>,
    /// See [`Specifications::only_known`].
    only_known: bool,
}

impl Specifications {
    /// Those the collection names, as its requests follow them.
    pub fn of(collection: &Collection) -> Self {
        Self::of_environment(collection, None)
    }

    /// Those that say what `environment` answers: its own where it has one,
    /// else the one the requests follow.
    pub fn of_environment(collection: &Collection, environment: Option<&str>) -> Self {
        let environment = environment
            .and_then(|name| collection.environment(name))
            .map(|e| e.name.as_str());
        let local = LocalSettings::load(&collection.root).unwrap_or_default();
        let mut dirs = dirs(collection);
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        let found = dirs
            .into_iter()
            .filter_map(|dir| {
                let path = match named(collection, &local, &dir) {
                    Ok(path) => path?,
                    Err(why) => return Some((dir, Err(why))),
                };
                let read = Link::of(collection, &dir, &path).read(environment);
                Some((dir, read))
            })
            .collect();
        Self {
            found,
            only_known: false,
        }
    }

    /// One, for every request.
    pub fn one(specification: Specification) -> Self {
        Self {
            found: vec![(PathBuf::new(), Ok(specification))],
            only_known: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    /// Says nothing of the requests they don't have in a run, for when
    /// nobody asked for this run's responses to be compared.
    #[must_use]
    pub fn only_known(mut self) -> Self {
        self.only_known = true;
        self
    }

    pub(crate) fn is_only_known(&self) -> bool {
        self.only_known
    }

    /// Why those that can't be used can't.
    pub fn problems(&self) -> impl Iterator<Item = &str> {
        self.found
            .iter()
            .filter_map(|(_, read)| read.as_ref().err().map(String::as_str))
    }

    /// The one for the request or folder at `path`, relative to the
    /// collection. `None` when it has none.
    pub fn at(&self, path: &Path) -> Option<Result<&Specification, &str>> {
        self.found
            .iter()
            .find(|(dir, _)| path.starts_with(dir))
            .map(|(_, read)| read.as_ref().map_err(String::as_str))
    }

    /// Each with the folder it is for, the collection's own first.
    pub fn all(&self) -> impl Iterator<Item = (&Path, &Specification)> {
        self.found
            .iter()
            .rev()
            .filter_map(|(dir, read)| Some((dir.as_path(), read.as_ref().ok()?)))
    }

    /// The operation of a request, by its URL as written, or else by the
    /// one it was sent to.
    pub fn operation_of(
        &self,
        entry: &RequestEntry,
        sent: Option<&str>,
    ) -> Option<(&Specification, Operation<'_>)> {
        self.operation_for(&entry.path, &entry.request, sent)
    }

    fn operation_for(
        &self,
        path: &Path,
        request: &Request,
        sent: Option<&str>,
    ) -> Option<(&Specification, Operation<'_>)> {
        let specification = self.at(path)?.ok()?;
        let method = request.method.map_or("GET", |m| m.as_str());
        let operation = specification
            .operation_for(method, &request.url)
            .or_else(|| specification.operation_for(method, sent?))?;
        Some((specification, operation))
    }

    /// Compares the response to a request with its specification. An error
    /// says why it can't be.
    ///
    /// # Errors
    ///
    /// Returns an error when the request has no specification, it can't be
    /// read, or it doesn't have the request's operation.
    pub fn check(
        &self,
        entry: &RequestEntry,
        sent: Option<&str>,
        response: &Response,
    ) -> Result<Checked, String> {
        match self.at(&entry.path) {
            None => return Err("no specification is named for it".to_owned()),
            Some(Err(why)) => return Err(why.to_owned()),
            Some(Ok(_)) => {}
        }
        let (specification, operation) = self.operation_of(entry, sent).ok_or_else(|| {
            "the specification has no operation with its method and path".to_owned()
        })?;
        Ok(specification.check(&operation, response))
    }

    /// As [`Self::check`], for the request at `path` as it is being edited.
    /// `None` when there is nothing to compare it with.
    pub fn check_edited(
        &self,
        path: &Path,
        request: &Request,
        sent: Option<&str>,
        response: &Response,
    ) -> Option<Checked> {
        let (specification, operation) = self.operation_for(path, request, sent)?;
        Some(specification.check(&operation, response))
    }

    /// The operations that aren't fully tested, for the requests in `start`.
    pub fn untested(&self, collection: &Collection, start: &Path) -> Coverage {
        let mut coverage = Coverage::default();
        for (dir, specification) in self.all() {
            if !(dir.starts_with(start) || start.starts_with(dir)) {
                continue;
            }
            let covered = self.covered(collection, dir).operations;
            for (operation, covered) in specification.operations().iter().zip(covered) {
                // Of a folder, only what it has requests for.
                let inside = covered.requests.iter().any(|path| path.starts_with(start));
                if !inside && !dir.starts_with(start) {
                    continue;
                }
                coverage.operations += 1;
                if let Some(missing) = covered.missing {
                    coverage.untested.push(Untested {
                        operation: operation.name(),
                        summary: operation.summary.map(str::to_owned),
                        requests: covered.requests,
                        missing,
                    });
                }
            }
        }
        coverage
    }

    /// What the requests cover of the specification named for `dir`: every
    /// operation in its order, and the requests it doesn't have.
    pub fn covered(&self, collection: &Collection, dir: &Path) -> Covered {
        let named = self.found.iter().find(|(d, _)| d == dir);
        let Some((_, Ok(specification))) = named else {
            return Covered::default();
        };
        let operations = specification.operations();
        let places: HashMap<String, usize> = operations
            .iter()
            .enumerate()
            .map(|(ix, o)| (o.name(), ix))
            .collect();
        let requests = collection.requests();
        let mut covering: Vec<Vec<&Found<'_>>> = vec![Vec::new(); operations.len()];
        let mut others = Vec::new();
        for request in &requests {
            let path = &request.1.path;
            // One with a specification of its own isn't for this one.
            let here = self
                .at(path)
                .is_some_and(|s| s.is_ok_and(|s| std::ptr::eq(s, specification)));
            if !here {
                continue;
            }
            let place = self
                .operation_of(request.1, None)
                .and_then(|(_, operation)| places.get(&operation.name()));
            match place {
                Some(&ix) => covering[ix].push(request),
                None => others.push(path.clone()),
            }
        }
        Covered {
            operations: operations
                .iter()
                .zip(covering)
                .map(|(operation, requests)| CoveredOperation {
                    missing: missing(collection, operation, &requests),
                    requests: requests.iter().map(|(_, e)| e.path.clone()).collect(),
                })
                .collect(),
            others,
        }
    }
}

/// What the requests of a collection cover of one specification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Covered {
    /// In the order of [`Specification::operations`].
    pub operations: Vec<CoveredOperation>,
    /// The files of the requests it doesn't have.
    pub others: Vec<PathBuf>,
}

/// What covers one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoveredOperation {
    /// The files of the requests for it.
    pub requests: Vec<PathBuf>,
    pub missing: Option<Missing>,
}

/// What the tests cover of a specification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// How many operations were looked at.
    pub operations: usize,
    pub untested: Vec<Untested>,
}

/// An operation with something no test covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Untested {
    /// Such as `GET /orders/{id}`.
    pub operation: String,
    pub summary: Option<String>,
    /// The files of the requests for it.
    pub requests: Vec<PathBuf>,
    pub missing: Missing,
}

/// A request with the folders it is in.
type Found<'a> = (Vec<&'a Folder>, &'a RequestEntry);

/// What an operation lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// No request is for it.
    Request,
    /// Its requests have no assertions and no tests.
    Tests,
    /// These documented statuses aren't in any test.
    Statuses(Vec<String>),
}

fn missing(
    collection: &Collection,
    operation: &Operation<'_>,
    requests: &[&Found<'_>],
) -> Option<Missing> {
    if requests.is_empty() {
        return Some(Missing::Request);
    }
    let mut statuses = BTreeSet::new();
    let mut tested = false;
    for (folders, entry) in requests {
        let request = &entry.request;
        tested |= request.assertions.iter().any(|a| a.enabled)
            || request.tests.is_some()
            || request.python.tests.is_some();
        asserted(&request.assertions, &mut statuses);
        mentioned(request.tests.as_deref(), "//", &mut statuses);
        mentioned(request.python.tests.as_deref(), "#", &mut statuses);
        let inherited = folders.iter().map(|f| &f.defaults);
        for Defaults { tests, python, .. } in inherited.chain([&collection.defaults]) {
            mentioned(tests.as_deref(), "//", &mut statuses);
            mentioned(python.tests.as_deref(), "#", &mut statuses);
        }
    }
    if !tested {
        return Some(Missing::Tests);
    }
    let left: Vec<String> = codes(operation.value.get("responses"))
        .filter(|code| match code.parse::<u16>() {
            Ok(code) => !statuses.contains(&code),
            // `4XX`: any of them.
            Err(_) => !statuses
                .iter()
                .any(|s| code.starts_with(&(s / 100).to_string())),
        })
        .map(str::to_owned)
        .collect();
    (!left.is_empty()).then_some(Missing::Statuses(left))
}

static STATUS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[1-5][0-9]{2}\b").expect("a valid pattern"));

fn numbers(text: &str, out: &mut BTreeSet<u16>) {
    out.extend(
        STATUS
            .find_iter(text)
            .filter_map(|n| n.as_str().parse::<u16>().ok()),
    );
}

/// The statuses assertions ask for by number.
fn asserted(assertions: &[KeyValue], out: &mut BTreeSet<u16>) {
    for assertion in assertions
        .iter()
        .filter(|a| a.enabled && a.name.trim() == "res.status")
    {
        let (operator, value) = assertions::split(&assertion.value);
        if matches!(operator, Operator::Eq | Operator::In) {
            numbers(value, out);
        }
    }
}

/// The statuses on the lines of a script that speak of one.
fn mentioned(script: Option<&str>, comment: &str, out: &mut BTreeSet<u16>) {
    for line in script.unwrap_or_default().lines() {
        let code = line.split(comment).next().unwrap_or_default();
        if code.to_ascii_lowercase().contains("status") {
            numbers(code, out);
        }
    }
}

/// `path` without `..` and `.`, for messages.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

impl Coverage {
    /// One line for each operation with something missing.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for untested in &self.untested {
            let _ = writeln!(out, "{}  {}", untested.operation, untested.missing);
        }
        out
    }
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Missing::Request => f.write_str("no request"),
            Missing::Tests => f.write_str("no tests"),
            Missing::Statuses(codes) => write!(f, "not tested: {}", codes.join(", ")),
        }
    }
}
