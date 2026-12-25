//! Sending a collection, or one folder of it, out to other formats: `.bru`
//! files, OpenCollection files, a workspace export (version 5), a
//! collection file (format 2.1), and an OpenAPI 3.1 description.
//!
//! [`export`] writes the single-file formats as text; [`export_folder`]
//! writes a new `.bru` or OpenCollection collection into a folder. Either
//! way a [`Report`] tells what the format can't hold, or holds in a
//! different form, so nothing is left out without a note.
//!
//! A folder goes out as a collection of its own: what it holds, with the
//! headers, auth, variables and scripts it inherits made its own, and the
//! collection's environments.
//!
//! Secret values are left out unless asked for: their variables are there,
//! empty, to be filled in. When asked for, they are written into the file
//! as plain text, or, for a collection in a folder, copied to the new
//! collection's secret store.
//!
//! ```no_run
//! use butter_core::collection::Collection;
//! use butter_core::export::{self, Format, Options};
//! use butter_core::secrets::MemoryStore;
//!
//! let collection = Collection::open("shop").unwrap();
//! let exported = export::export(
//!     &collection,
//!     None,
//!     &Options::new(Format::OpenApi),
//!     &MemoryStore::new(),
//! )
//! .unwrap();
//! std::fs::write("shop.yaml", exported.text).unwrap();
//! ```

mod collection_v2;
mod openapi;
mod schema;
mod workspace;

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::collection::{
    Collection, EditError, Format as FileKind, ImportSettings, Node, OpenError, Problem,
    RequestEntry, RequestFile,
};
use crate::import::{Import, Item, Level, Report, Source};
use crate::model::{About, Auth, Defaults, Environment, Example, KeyValue, Request};
use crate::secrets::SecretStore;

/// A format Butter exports to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    /// `.bru` files, in a folder.
    Bru,
    /// OpenCollection YAML files, in a folder.
    OpenCollection,
    /// A workspace export, version 5 (YAML).
    Workspace,
    /// A collection file, format 2.1 (JSON), with an environment file for
    /// each environment.
    Collection,
    /// An OpenAPI 3.1 description (YAML or JSON).
    OpenApi,
}

impl Format {
    pub const ALL: [Format; 5] = [
        Format::Bru,
        Format::OpenCollection,
        Format::Workspace,
        Format::Collection,
        Format::OpenApi,
    ];

    /// The name the command line knows it by.
    pub fn key(self) -> &'static str {
        match self {
            Format::Bru => "bru",
            Format::OpenCollection => "opencollection",
            Format::Workspace => "workspace",
            Format::Collection => "collection",
            Format::OpenApi => "openapi",
        }
    }

    /// Its name in sentences and menus.
    pub fn label(self) -> &'static str {
        match self {
            Format::Bru => ".bru files",
            Format::OpenCollection => "OpenCollection files",
            Format::Workspace => "workspace export (version 5)",
            Format::Collection => "collection file (format 2.1)",
            Format::OpenApi => "OpenAPI 3.1 description",
        }
    }

    /// The extension of the file written; `None` for the formats written
    /// as a collection in a folder.
    pub fn extension(self) -> Option<&'static str> {
        match self {
            Format::Bru | Format::OpenCollection => None,
            Format::Workspace | Format::OpenApi => Some("yaml"),
            Format::Collection => Some("json"),
        }
    }
}

impl Format {
    /// The collection format it writes, for the formats written as a
    /// collection in a folder (with [`export_folder`]).
    pub fn collection_format(self) -> Option<FileKind> {
        match self {
            Format::Bru => Some(FileKind::Bru),
            Format::OpenCollection => Some(FileKind::OpenCollection),
            Format::Workspace | Format::Collection | Format::OpenApi => None,
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl FromStr for Format {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Format::ALL
            .into_iter()
            .find(|f| f.key().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| {
                format!(
                    "`{s}` isn't a format Butter exports to: choose bru, opencollection, workspace, collection or openapi"
                )
            })
    }
}

/// How to export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub format: Format,
    /// Write secret values. Left out by default: their variables are
    /// written empty.
    pub include_secrets: bool,
    /// Write an OpenAPI description as JSON rather than YAML.
    pub json: bool,
}

impl Options {
    /// Secrets left out, YAML where there is a choice.
    pub fn new(format: Format) -> Self {
        Self {
            format,
            include_secrets: false,
            json: false,
        }
    }
}

/// An export to a file format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    /// The file's text.
    pub text: String,
    /// Files that go beside it, by the name of what they hold, with their
    /// text: the environments of a collection file.
    pub environment_files: Vec<(String, String)>,
    /// What the format can't hold, or holds in a different form.
    pub report: Report,
    /// The requests and folders exported.
    pub counts: (usize, usize),
    /// How many secret values were written into it.
    pub secrets: usize,
}

/// An export to a new collection in a folder.
#[derive(Debug)]
pub struct ExportedFolder {
    /// The new collection's folder.
    pub root: PathBuf,
    pub report: Report,
    pub counts: (usize, usize),
    /// How many secret values were copied to the new collection's store.
    pub secrets: usize,
    /// Secret values that couldn't be stored: (environment, variable).
    pub unstored: Vec<(String, String)>,
}

/// Why nothing was exported.
#[derive(Debug)]
pub enum ExportError {
    /// The collection has files that can't be read.
    Problems(Vec<Problem>),
    /// The folder isn't in the collection.
    NotFound(PathBuf),
    /// The path is a request, not a folder.
    NotAFolder(PathBuf),
    /// The format is written into a folder: use [`export_folder`].
    NeedsFolder(Format),
    /// The new collection couldn't be made or written.
    Write(EditError),
    /// The new collection couldn't be read back.
    ReadBack(OpenError),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::Problems(problems) => {
                let first = &problems[0];
                write!(
                    f,
                    "{} can't be read ({}){}: fix it first",
                    first.path.display(),
                    first.message,
                    match problems.len() {
                        1 => String::new(),
                        n => format!(", and {} more file{}", n - 1, if n == 2 { "" } else { "s" }),
                    }
                )
            }
            ExportError::NotFound(path) => {
                write!(f, "{} isn't a folder of the collection", path.display())
            }
            ExportError::NotAFolder(path) => write!(
                f,
                "{} is a request: export the folder it is in, or the whole collection",
                path.display()
            ),
            ExportError::NeedsFolder(format) => {
                write!(f, "{format} are written into a folder")
            }
            ExportError::Write(err) => write!(f, "can't write the new collection: {err}"),
            ExportError::ReadBack(err) => {
                write!(f, "the new collection can't be read back: {err}")
            }
        }
    }
}

impl std::error::Error for ExportError {}

/// Exports the collection, or the folder at `folder` (relative to the
/// collection, or absolute), to a file format. Secret values come from
/// `store` when [`Options::include_secrets`] asks for them.
///
/// # Errors
///
/// Returns an error when the collection has files that can't be read, the
/// folder isn't one of the collection's, or the format is written into a
/// folder.
pub fn export(
    collection: &Collection,
    folder: Option<&Path>,
    options: &Options,
    store: &dyn SecretStore,
) -> Result<Exported, ExportError> {
    if options.format.collection_format().is_some() {
        return Err(ExportError::NeedsFolder(options.format));
    }
    let mut tree = Tree::of(collection, folder, options.include_secrets, store)?;
    let secrets = tree.secrets;
    if secrets > 0 {
        tree.report.add(
            Level::Changed,
            "Secret values are written into the file as plain text: keep it private.",
            "",
        );
    }
    let counts = tree.counts();
    let (text, environment_files) = match options.format {
        Format::Workspace => (workspace::write(&mut tree), Vec::new()),
        Format::Collection => collection_v2::write(&mut tree),
        Format::OpenApi => (openapi::write(&mut tree, options.json), Vec::new()),
        Format::Bru | Format::OpenCollection => unreachable!("handled above"),
    };
    Ok(Exported {
        text,
        environment_files,
        report: tree.report,
        counts,
        secrets,
    })
}

/// Exports the collection, or the folder at `folder`, as a new collection
/// in `format` (`.bru` or OpenCollection files) in the folder `into`, which
/// must be new or empty. Secret
/// values are copied from `from` to `to`, the new collection's store, when
/// `include_secrets` asks for them; they never go into the files. Each
/// request is read back from its new file, and anything that doesn't read
/// back the same is reported.
///
/// # Errors
///
/// Returns an error when the collection has files that can't be read, the
/// folder isn't one of the collection's, or the new collection can't be
/// written.
///
/// # Panics
///
/// Panics when `format` isn't one written into a folder.
pub fn export_folder(
    collection: &Collection,
    folder: Option<&Path>,
    into: &Path,
    format: Format,
    include_secrets: bool,
    from: &dyn SecretStore,
    to: &dyn SecretStore,
) -> Result<ExportedFolder, ExportError> {
    let kind = format
        .collection_format()
        .expect("export_folder writes .bru or OpenCollection files");
    let mut tree = Tree::of(collection, folder, include_secrets, from)?;
    let counts = tree.counts();
    Collection::create(into, &tree.name, kind).map_err(ExportError::Write)?;
    let new = Collection::open(into).map_err(ExportError::ReadBack)?;
    let import = Import {
        source: Source::Several,
        name: Some(tree.name.clone()),
        items: tree.items.clone(),
        defaults: Some(tree.defaults.clone()),
        environments: tree.environments.clone(),
        report: Report::default(),
    };
    let added = new
        .add_import(Path::new(""), &import, ImportSettings::Collection, to)
        .map_err(ExportError::Write)?;
    let written = Collection::open(into).map_err(ExportError::ReadBack)?;
    tree.compare(&written, format);
    let unstored: Vec<(String, String)> = added
        .unstored
        .iter()
        .map(|(environment, variable, _)| (environment.clone(), variable.clone()))
        .collect();
    Ok(ExportedFolder {
        root: written.root,
        report: tree.report,
        counts,
        secrets: tree.secrets.saturating_sub(unstored.len()),
        unstored,
    })
}

/// Where the file for `environment` goes beside an export at `out`:
/// `shop.json` and `local` make `shop.local.environment.json`.
pub fn environment_path(out: &Path, environment: &str) -> PathBuf {
    let stem = out
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let name: String = environment
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_ ".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    out.with_file_name(format!("{stem}.{name}.environment.json"))
}

/// The requests and folders an export of the collection, or of the folder
/// at `folder`, holds.
///
/// # Errors
///
/// As [`export`], when there is nothing to export.
pub fn counts(
    collection: &Collection,
    folder: Option<&Path>,
) -> Result<(usize, usize), ExportError> {
    Ok(Tree::of(
        collection,
        folder,
        false,
        &crate::secrets::MemoryStore::new(),
    )?
    .counts())
}

/// What is exported, in Butter's model, before it is written out.
struct Tree {
    name: String,
    defaults: Defaults,
    items: Vec<Item>,
    environments: Vec<Environment>,
    /// The collection's folder, to make file paths whole.
    root: PathBuf,
    report: Report,
    /// How many secret values were filled in.
    secrets: usize,
}

impl Tree {
    fn of(
        collection: &Collection,
        folder: Option<&Path>,
        include_secrets: bool,
        store: &dyn SecretStore,
    ) -> Result<Self, ExportError> {
        if !collection.problems.is_empty() {
            return Err(ExportError::Problems(collection.problems.clone()));
        }
        let mut report = Report::default();
        let (name, defaults, nodes) = match folder {
            None => (
                collection.name.clone(),
                collection.defaults.clone(),
                &collection.items,
            ),
            Some(path) => {
                let rel = path.strip_prefix(&collection.root).unwrap_or(path);
                let rel = rel.strip_prefix(".").unwrap_or(rel);
                if rel.as_os_str().is_empty() {
                    (
                        collection.name.clone(),
                        collection.defaults.clone(),
                        &collection.items,
                    )
                } else {
                    let folder = match collection.find(rel) {
                        Some(Node::Folder(folder)) => folder,
                        Some(Node::Request(_)) => {
                            return Err(ExportError::NotAFolder(path.to_path_buf()));
                        }
                        None => return Err(ExportError::NotFound(path.to_path_buf())),
                    };
                    let mut defaults = collection.defaults.clone();
                    defaults.docs = None;
                    let mut joined = false;
                    for outer in collection.folders_of(rel) {
                        joined |= merge(&mut defaults, &outer.defaults);
                    }
                    if joined {
                        report.add(
                            Level::Changed,
                            "The scripts it inherits are joined with its own, outer ones first.",
                            &folder.name,
                        );
                    }
                    (folder.name.clone(), defaults, &folder.items)
                }
            }
        };
        let mut tree = Tree {
            name,
            defaults,
            items: Vec::new(),
            environments: Vec::new(),
            root: collection.root.clone(),
            report,
            secrets: 0,
        };
        tree.items = tree.items_of(nodes, "");
        tree.environments = tree.environments_of(&collection.environments, include_secrets, store);
        Ok(tree)
    }

    fn items_of(&mut self, nodes: &[Node], parent: &str) -> Vec<Item> {
        nodes
            .iter()
            .map(|node| match node {
                Node::Request(entry) => {
                    let at = place(parent, &entry.request.name);
                    self.note_python(&entry.path, &at);
                    let examples = self.examples(entry, &at);
                    Item::Request(Box::new(entry.request.clone()), examples)
                }
                Node::Folder(folder) => {
                    let at = place(parent, &folder.name);
                    self.note_python(&folder.path.join("folder"), &at);
                    Item::Folder {
                        name: folder.name.clone(),
                        defaults: Box::new(folder.defaults.clone()),
                        items: self.items_of(&folder.items, &at),
                    }
                }
            })
            .collect()
    }

    /// A request's examples, read whole.
    fn examples(&mut self, entry: &RequestEntry, at: &str) -> Vec<Example> {
        if entry.examples.is_empty() {
            return Vec::new();
        }
        let read = RequestFile::open(self.root.join(&entry.path)).and_then(|f| f.examples());
        read.unwrap_or_else(|err| {
            self.report.add(
                Level::Lost,
                format!("The examples couldn't be read: {err}."),
                at,
            );
            Vec::new()
        })
    }

    /// Notes Python scripts beside the file at `path`: none of the formats
    /// holds them.
    fn note_python(&mut self, path: &Path, at: &str) {
        let stem = path
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned());
        let dir = self.root.join(path.parent().unwrap_or(Path::new("")));
        if ["pre.py", "post.py", "test.py"]
            .iter()
            .any(|suffix| dir.join(format!("{stem}.{suffix}")).is_file())
        {
            self.report
                .add(Level::Lost, "Python scripts are left out.", at);
        }
    }

    fn environments_of(
        &mut self,
        environments: &[Environment],
        include_secrets: bool,
        store: &dyn SecretStore,
    ) -> Vec<Environment> {
        let mut out = Vec::new();
        for environment in environments {
            let mut environment = environment.clone();
            for variable in environment.variables.iter_mut().filter(|v| v.secret) {
                variable.value.clear();
                if !include_secrets {
                    continue;
                }
                match store.get(&environment.name, &variable.name) {
                    Ok(Some(value)) => {
                        variable.value = value;
                        self.secrets += 1;
                    }
                    Ok(None) => {}
                    Err(err) => self.report.add(
                        Level::Lost,
                        format!(
                            "The secret {} couldn't be read ({err}), so it is left empty.",
                            variable.name
                        ),
                        &environment.name,
                    ),
                }
            }
            if !include_secrets && environment.variables.iter().any(|v| v.secret) {
                self.report.add(
                    Level::Skipped,
                    "Secret values are left out: their variables are there, empty, to fill in.",
                    &environment.name,
                );
            }
            out.push(environment);
        }
        out
    }

    fn counts(&self) -> (usize, usize) {
        Import {
            source: Source::Several,
            name: None,
            items: self.items.clone(),
            defaults: None,
            environments: Vec::new(),
            report: Report::default(),
        }
        .counts()
    }

    /// Every request with its place, in order.
    fn requests(&self) -> Vec<(String, &Request)> {
        fn walk<'a>(items: &'a [Item], parent: &str, out: &mut Vec<(String, &'a Request)>) {
            for item in items {
                match item {
                    Item::Request(request, _) => {
                        out.push((place(parent, &request.name), request));
                    }
                    Item::Folder { name, items, .. } => walk(items, &place(parent, name), out),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.items, "", &mut out);
        out
    }

    /// Notes requests of `written` that don't read back as exported.
    fn compare(&mut self, written: &Collection, format: Format) {
        let theirs: Vec<&Request> = written
            .requests()
            .into_iter()
            .map(|(_, entry)| &entry.request)
            .collect();
        let ours = self.requests();
        let mut notes = Vec::new();
        for (i, (at, request)) in ours.iter().enumerate() {
            let Some(back) = theirs.get(i) else {
                notes.push((at.clone(), "The request couldn't be written.".to_owned()));
                continue;
            };
            let differs = differences(request, back);
            if !differs.is_empty() {
                notes.push((
                    at.clone(),
                    format!(
                        "Its {} doesn't read back the same from the {format}.",
                        differs.join(", ")
                    ),
                ));
            }
        }
        for (at, message) in notes {
            self.report.add(Level::Lost, message, &at);
        }
    }
}

/// The parts of two requests that differ, by name.
fn differences(a: &Request, b: &Request) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut check = |same: bool, what: &'static str| {
        if !same {
            out.push(what);
        }
    };
    check(a.method == b.method && a.url == b.url, "URL");
    check(
        a.query == b.query && a.path_params == b.path_params,
        "parameters",
    );
    check(a.headers == b.headers, "headers");
    check(a.body == b.body, "body");
    check(a.auth == b.auth, "auth");
    check(
        a.vars_pre_request == b.vars_pre_request && a.vars_post_response == b.vars_post_response,
        "variables",
    );
    check(a.assertions == b.assertions, "assertions");
    check(
        a.script_pre_request == b.script_pre_request
            && a.script_post_response == b.script_post_response
            && a.tests == b.tests,
        "scripts",
    );
    check(
        a.docs.as_deref().map(str::trim) == b.docs.as_deref().map(str::trim),
        "docs",
    );
    out
}

/// Makes `inner`'s settings part of `outer`, as a request inside both sees
/// them: `inner`'s headers and variables win, its auth unless it inherits,
/// scripts joined, outer first. Returns whether scripts were joined.
fn merge(outer: &mut Defaults, inner: &Defaults) -> bool {
    fn pairs(outer: &mut Vec<KeyValue>, inner: &[KeyValue], fold_case: bool) {
        for pair in inner {
            outer.retain(|p| {
                if fold_case {
                    !p.name.eq_ignore_ascii_case(&pair.name)
                } else {
                    p.name != pair.name
                }
            });
            outer.push(pair.clone());
        }
    }
    fn script(outer: &mut Option<String>, inner: Option<&String>) -> bool {
        match (outer.as_mut(), inner) {
            (Some(o), Some(i)) if !o.trim().is_empty() && !i.trim().is_empty() => {
                if !o.ends_with('\n') {
                    o.push('\n');
                }
                o.push_str(i);
                true
            }
            (_, Some(i)) if !i.trim().is_empty() => {
                *outer = Some(i.clone());
                false
            }
            _ => false,
        }
    }
    pairs(&mut outer.headers, &inner.headers, true);
    if inner.auth != Auth::Inherit {
        outer.auth = inner.auth.clone();
    }
    pairs(&mut outer.vars_pre_request, &inner.vars_pre_request, false);
    pairs(
        &mut outer.vars_post_response,
        &inner.vars_post_response,
        false,
    );
    let mut joined = script(
        &mut outer.script_pre_request,
        inner.script_pre_request.as_ref(),
    );
    joined |= script(
        &mut outer.script_post_response,
        inner.script_post_response.as_ref(),
    );
    joined |= script(&mut outer.tests, inner.tests.as_ref());
    outer.docs.clone_from(&inner.docs);
    joined
}

/// `parent / name`, the place a note names.
fn place(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent} / {name}")
    }
}

/// Builds ordered objects without noise.
mod build {
    use crate::import::structured::Value;

    pub(super) fn obj(entries: Vec<(&str, Value)>) -> Value {
        Value::Object(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
        )
    }

    pub(super) fn s(text: impl Into<String>) -> Value {
        Value::String(text.into())
    }

    pub(super) fn b(value: bool) -> Value {
        Value::Bool(value)
    }

    pub(super) fn arr(items: Vec<Value>) -> Value {
        Value::Array(items)
    }

    /// Adds `key: value` to an object.
    pub(super) fn push(object: &mut Value, key: &str, value: Value) {
        if let Value::Object(entries) = object {
            entries.push((key.to_owned(), value));
        }
    }
}

/// A script's text, or `None` when blank.
/// Writes what a parameter is for as its description.
fn push_about(value: &mut crate::import::structured::Value, about: &About) {
    if !about.is_empty() {
        build::push(value, "description", build::s(about.as_text()));
    }
}

fn script_text(script: Option<&String>) -> Option<&str> {
    script.map(String::as_str).filter(|s| !s.trim().is_empty())
}

/// Joins an after-response script and tests, which the formats keep as one
/// script.
fn after_response(
    post: Option<&String>,
    tests: Option<&String>,
    report: &mut Report,
    at: &str,
) -> Option<String> {
    match (script_text(post), script_text(tests)) {
        (Some(post), Some(tests)) => {
            report.add(
                Level::Changed,
                "The after-response script and the tests are joined into one script.",
                at,
            );
            let mut text = post.to_owned();
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(tests);
            Some(text)
        }
        (Some(one), None) | (None, Some(one)) => Some(one.to_owned()),
        (None, None) => None,
    }
}

/// Notes the parts of a request the single-file formats don't hold: values
/// captured from the response and assertions.
fn note_captures_and_assertions(request: &Request, report: &mut Report, at: &str) {
    if request
        .vars_post_response
        .iter()
        .any(|v| !v.name.is_empty())
    {
        report.add(
            Level::Lost,
            "Values captured from the response are left out: the format has no place for them.",
            at,
        );
    }
    if request.assertions.iter().any(|a| !a.name.is_empty()) {
        report.add(
            Level::Lost,
            "Assertions are left out: the format has no place for them.",
            at,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_parse_by_key() {
        assert_eq!("OpenAPI".parse::<Format>(), Ok(Format::OpenApi));
        assert_eq!("bru".parse::<Format>(), Ok(Format::Bru));
        assert!(
            "yaml"
                .parse::<Format>()
                .unwrap_err()
                .contains("choose bru, opencollection, workspace, collection or openapi")
        );
    }

    #[test]
    fn inner_settings_win() {
        let mut outer = Defaults {
            headers: vec![KeyValue::new("Accept", "a"), KeyValue::new("X-A", "1")],
            auth: Auth::Bearer { token: "t".into() },
            script_pre_request: Some("one();\n".into()),
            docs: Some("outer".into()),
            ..Defaults::default()
        };
        let inner = Defaults {
            headers: vec![KeyValue::new("accept", "b")],
            auth: Auth::Inherit,
            script_pre_request: Some("two();\n".into()),
            ..Defaults::default()
        };
        assert!(merge(&mut outer, &inner));
        assert_eq!(
            outer.headers,
            [KeyValue::new("X-A", "1"), KeyValue::new("accept", "b")]
        );
        assert_eq!(outer.auth, Auth::Bearer { token: "t".into() });
        assert_eq!(
            outer.script_pre_request.as_deref(),
            Some("one();\ntwo();\n")
        );
        assert_eq!(outer.docs, None);
    }
}
