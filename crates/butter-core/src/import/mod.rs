//! Bringing requests in from elsewhere: cURL commands, HAR files, and the
//! collection, environment and workspace files other API clients export.
//!
//! [`read`] works out what a file or a piece of text is, by its content
//! alone, converts it to Butter's model, and returns an [`Import`]: the
//! requests and folders found, the collection's own settings and
//! environments, and a [`Report`] of everything that was left out or changed
//! on the way, and why. Nothing is dropped without a note in the report.
//! [`Collection::add_import`](crate::collection::Collection::add_import)
//! then writes it into a collection, in either file format.
//!
//! ```
//! use butter_core::import::{self, Options};
//!
//! let text = "curl -X POST https://api.example.com/users -H 'Content-Type: application/json' -d '{\"name\":\"Ada\"}'";
//! let import = import::read(text, &Options::default()).unwrap();
//! let request = import.requests().next().unwrap();
//! assert_eq!(request.url, "https://api.example.com/users");
//! assert!(import.report.is_complete());
//! ```

mod collection_v2;
mod convert;
pub mod curl;
pub mod har;
pub(crate) mod openapi;
mod shell;
pub(crate) mod structured;
mod workspace;

use std::collections::BTreeMap;
use std::fmt;

pub(crate) use convert::place;
pub use openapi::operation_key;
pub use shell::Dialect;

use crate::model::{Defaults, Environment, Example, Request};

/// What was read. Formats are told apart by their content and described in
/// neutral words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// One or more cURL commands, written for the given shell.
    Curl(Dialect),
    /// An HTTP archive, as browsers' developer tools save it.
    Har,
    /// A collection file in the widely used format 2.0 or 2.1 (`minor`).
    Collection { minor: u8 },
    /// An environment file that goes with such a collection.
    Environment,
    /// A workspace export, version 4 (JSON or YAML) or 5 (YAML).
    Workspace { version: u8 },
    /// An API description: OpenAPI 3.x, or Swagger 2.0 (`major` 2).
    OpenApi { major: u8, minor: u8 },
    /// Several files read together.
    Several,
}

impl Source {
    /// "a" or "an", as said before the source's name.
    pub fn article(self) -> &'static str {
        match self {
            Source::OpenApi { major, .. } if major != 2 => "an",
            _ => "a",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Curl(dialect) => write!(f, "cURL command ({dialect})"),
            Source::Har => f.write_str("HAR file"),
            Source::Collection { minor } => write!(f, "collection file (format 2.{minor})"),
            Source::Environment => f.write_str("environment file"),
            Source::Workspace { version } => write!(f, "workspace export (version {version})"),
            Source::OpenApi { major: 2, minor } => write!(f, "Swagger 2.{minor} description"),
            Source::OpenApi { major, minor } => write!(f, "OpenAPI {major}.{minor} description"),
            Source::Several => f.write_str("set of files"),
        }
    }
}

/// A request or folder to add to a collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A request and its examples.
    Request(Box<Request>, Vec<Example>),
    Folder {
        name: String,
        /// Headers, auth and variables the requests inside inherit.
        defaults: Box<Defaults>,
        items: Vec<Item>,
    },
}

impl Item {
    pub fn name(&self) -> &str {
        match self {
            Item::Request(request, _) => &request.name,
            Item::Folder { name, .. } => name,
        }
    }
}

/// The result of reading a file or text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub source: Source,
    /// The collection's name, when the source has one.
    pub name: Option<String>,
    /// Requests and folders, in order.
    pub items: Vec<Item>,
    /// What the collection gives every request: headers, auth, variables and
    /// scripts. `None` when the source has no such thing.
    pub defaults: Option<Defaults>,
    /// Environments, with secret values filled in (they go to the secret
    /// store, never into files).
    pub environments: Vec<Environment>,
    pub report: Report,
}

impl Import {
    /// An import of `items` with no name, settings or environments.
    pub(crate) fn of_items(source: Source, items: Vec<Item>, report: Report) -> Self {
        Self {
            source,
            name: None,
            items,
            defaults: None,
            environments: Vec::new(),
            report,
        }
    }

    /// Several imports as one: a collection file with its environment
    /// files, say. The first name and settings are kept; items,
    /// environments and notes are joined in order.
    pub fn merge(imports: Vec<Import>) -> Option<Import> {
        let mut imports = imports.into_iter();
        let mut merged = imports.next()?;
        for import in imports {
            merged.source = Source::Several;
            if merged.name.is_none() {
                merged.name = import.name;
            }
            if merged.defaults.is_none() {
                merged.defaults = import.defaults;
            }
            merged.items.extend(import.items);
            merged.environments.extend(import.environments);
            for note in import.report.notes {
                if note.places.is_empty() {
                    merged.report.add(note.level, note.message.clone(), "");
                }
                for place in &note.places {
                    merged.report.add(note.level, note.message.clone(), place);
                }
            }
        }
        Some(merged)
    }

    /// Every request, in order, folders included.
    pub fn requests(&self) -> impl Iterator<Item = &Request> {
        fn walk<'a>(items: &'a [Item], out: &mut Vec<&'a Request>) {
            for item in items {
                match item {
                    Item::Request(request, _) => out.push(request),
                    Item::Folder { items, .. } => walk(items, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut out);
        out.into_iter()
    }

    /// The number of requests and of folders.
    pub fn counts(&self) -> (usize, usize) {
        fn walk(items: &[Item], counts: &mut (usize, usize)) {
            for item in items {
                match item {
                    Item::Request(_, _) => counts.0 += 1,
                    Item::Folder { items, .. } => {
                        counts.1 += 1;
                        walk(items, counts);
                    }
                }
            }
        }
        let mut counts = (0, 0);
        walk(&self.items, &mut counts);
        counts
    }
}

/// `name`, or with ` 2`, ` 3`… when one of `examples` has it.
fn free_name(examples: &[Example], name: String) -> String {
    let taken = |name: &str| examples.iter().any(|e| e.name == name);
    if !taken(&name) {
        return name;
    }
    (2..=examples.len() + 2)
        .map(|n| format!("{name} {n}"))
        .find(|name| !taken(name))
        .unwrap_or(name)
}

/// Choices for reading. The defaults take everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// HAR: only requests to these hosts (as in the URL, with a port when
    /// it has one). Empty takes every host.
    pub hosts: Vec<String>,
    /// HAR: only requests of these kinds. Empty takes every kind.
    pub kinds: Vec<har::Kind>,
    /// Descriptions: the address it was fetched from, which the servers it
    /// names are relative to.
    pub address: Option<String>,
}

/// Why nothing could be imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// The text isn't a format Butter can import.
    NotRecognized,
    /// It is, but can't be read.
    Invalid { source: Source, message: String },
    /// It was read, but holds no requests (or none the filters let through).
    Empty(Source),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::NotRecognized => f.write_str(
                "this isn't something Butter can import: expected a cURL command, a HAR file, an OpenAPI or Swagger description, or a collection, environment or workspace export",
            ),
            ImportError::Invalid { source, message } => {
                write!(f, "can't read the {source}: {message}")
            }
            ImportError::Empty(source) => write!(f, "the {source} has no requests to import"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Works out what `text` is, by its content alone.
pub fn detect(text: &str) -> Option<Source> {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if curl::find_command(trimmed).is_some() {
        return Some(Source::Curl(Dialect::guess(trimmed)));
    }
    if trimmed.starts_with('{') {
        // HAR files can be large: their start tells them apart without
        // reading the whole file twice.
        let head: String = trimmed.chars().take(4096).collect();
        if head.contains("\"log\"") && !head.contains("\"info\"") && !head.contains("\"_type\"") {
            return Some(Source::Har);
        }
    }
    match structured::parse(trimmed) {
        Ok(value) => structured::classify(&value),
        // Told by its first lines, so the reading error can be shown.
        Err(_) => openapi::sniff(trimmed),
    }
}

/// Reads `text`, whatever it is.
///
/// # Errors
///
/// Returns an error when the text isn't a format Butter imports, can't be
/// read, or holds no requests.
pub fn read(text: &str, options: &Options) -> Result<Import, ImportError> {
    match detect(text) {
        Some(Source::Har) => har::read(text, options),
        Some(Source::Curl(_)) => curl::read(text),
        Some(source @ (Source::Collection { .. } | Source::Environment)) => {
            let value = structured::parse(text.trim_start_matches('\u{feff}'))
                .map_err(|message| ImportError::Invalid { source, message })?;
            collection_v2::read(&value, source)
        }
        Some(source @ Source::Workspace { .. }) => {
            let value = structured::parse(text.trim_start_matches('\u{feff}'))
                .map_err(|message| ImportError::Invalid { source, message })?;
            workspace::read(&value, source)
        }
        Some(source @ Source::OpenApi { .. }) => {
            let value = structured::parse(text.trim_start_matches('\u{feff}'))
                .map_err(|message| ImportError::Invalid { source, message })?;
            openapi::read_from(&value, source, options.address.as_deref())
        }
        Some(Source::Several) | None => Err(ImportError::NotRecognized),
    }
}

/// How much a note matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Something the source meant to send couldn't be carried over.
    Lost,
    /// It was carried over in a different form; the request still sends the
    /// same thing.
    Changed,
    /// Left out on purpose, without changing what is sent: options that only
    /// change how curl runs or prints, responses and timings of a HAR file,
    /// entries the filters didn't take.
    Skipped,
    /// Kept as it was, but Butter doesn't use it yet: scripts, until Butter
    /// runs scripts.
    Inactive,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Lost => "not imported",
            Level::Changed => "changed",
            Level::Skipped => "left out",
            Level::Inactive => "kept, not used yet",
        }
    }
}

/// One thing that was left out or changed, and the requests it applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub level: Level,
    /// What happened and why, as a sentence.
    pub message: String,
    /// The requests it happened to, by name, in order. Empty when it applies
    /// to the import as a whole.
    pub places: Vec<String>,
}

/// Everything an import left out or changed. The same message for several
/// requests is one note listing them all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    notes: Vec<Note>,
    index: BTreeMap<(Level, String), usize>,
}

impl Report {
    /// Notes `message` for the request named `place` (or for the whole
    /// import, when `place` is empty).
    pub fn add(&mut self, level: Level, message: impl Into<String>, place: &str) {
        let message = message.into();
        let key = (level, message);
        let i = if let Some(&i) = self.index.get(&key) {
            i
        } else {
            self.notes.push(Note {
                level,
                message: key.1.clone(),
                places: Vec::new(),
            });
            self.index.insert(key, self.notes.len() - 1);
            self.notes.len() - 1
        };
        let places = &mut self.notes[i].places;
        if !place.is_empty() && places.last().is_none_or(|p| p != place) {
            places.push(place.to_owned());
        }
    }

    /// The notes, most serious first, otherwise in the order they were made.
    pub fn notes(&self) -> Vec<&Note> {
        let mut notes: Vec<&Note> = self.notes.iter().collect();
        notes.sort_by_key(|n| n.level);
        notes
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// Whether everything the source meant to send was carried over: no note
    /// is [`Level::Lost`].
    pub fn is_complete(&self) -> bool {
        self.notes.iter().all(|n| n.level != Level::Lost)
    }

    /// The report as plain text, one note per paragraph, as saved to a file
    /// or printed.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for note in self.notes() {
            out.push_str(note.level.as_str());
            out.push_str(": ");
            out.push_str(&note.message);
            out.push('\n');
            for place in &note.places {
                out.push_str("  - ");
                out.push_str(place);
                out.push('\n');
            }
        }
        out
    }
}

/// A request's name made from its method and URL: `GET /users/{id}`, the
/// path without its query, shortened when long.
pub(crate) fn request_name(method: &str, url: &str) -> String {
    const MOST: usize = 80;
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = rest.find('/').map_or("/", |i| &rest[i..]);
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let path = if path.is_empty() { "/" } else { path };
    let mut name = format!("{method} {path}");
    if name.chars().count() > MOST {
        name = name.chars().take(MOST - 1).collect::<String>() + "…";
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_formats() {
        assert!(matches!(
            detect("  curl https://x.test"),
            Some(Source::Curl(Dialect::Posix))
        ));
        assert!(matches!(
            detect("$ curl https://x.test"),
            Some(Source::Curl(_))
        ));
        assert_eq!(detect("{\"log\": {\"entries\": []}}"), Some(Source::Har));
        assert_eq!(detect("{\"info\": {}}"), None);
        assert_eq!(detect("hello"), None);
        assert_eq!(
            read("hello", &Options::default()),
            Err(ImportError::NotRecognized)
        );
    }

    #[test]
    fn report_merges_notes() {
        let mut report = Report::default();
        report.add(Level::Skipped, "Responses aren't imported.", "");
        report.add(Level::Lost, "x", "a");
        report.add(Level::Lost, "x", "b");
        report.add(Level::Lost, "x", "b");
        assert!(!report.is_complete());
        let notes = report.notes();
        assert_eq!(notes[0].places, ["a", "b"]);
        assert_eq!(notes[1].level, Level::Skipped);
        assert_eq!(
            report.to_text(),
            "not imported: x\n  - a\n  - b\nleft out: Responses aren't imported.\n"
        );
    }

    #[test]
    fn names_requests() {
        assert_eq!(
            request_name("GET", "https://x.test/users/1?a=b"),
            "GET /users/1"
        );
        assert_eq!(request_name("POST", "x.test"), "POST /");
        assert_eq!(request_name("GET", "{{base}}/items"), "GET /items");
        assert_eq!(
            request_name("GET", &format!("https://x.test/{}", "a".repeat(200)))
                .chars()
                .count(),
            80
        );
    }
}
