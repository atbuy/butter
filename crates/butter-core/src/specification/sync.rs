//! Keeping requests in step with the API description they come from.
//!
//! Three versions of each value are compared: what the description said at
//! the last sync, what it says now, and what the request has. The first is
//! kept in [`FILE`], beside the settings file that names the description, so
//! it is the same for everyone who has the collection. It holds only what
//! the description gives, never what the user wrote.
//!
//! Only the address, the parameters, the headers and the body are compared.
//! Tests, scripts, examples and whatever else a request has stay as they are.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Operation, Specification, files, likeness};
use crate::collection::request_file::write_atomically;
use crate::collection::{Collection, RequestEntry, RequestFile};
use crate::import::{Import, Item, openapi, operation_key};
use crate::model::{About, Body, FormPart, KeyValue, PartValue, Request};
use crate::url_params::{path_params_from_url, url_with_query};

mod backup;
mod fields;

use backup::Backup;
pub use backup::Undo;

/// What the description said at the last sync.
pub const FILE: &str = "spec-sync.json";
/// The version of [`FILE`] this version of Butter writes.
const FORMAT: u32 = 1;

// ----- What is compared -----

/// Where in a request a value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Address,
    Path,
    Query,
    Header,
    Body,
}

impl Place {
    /// In lower case, for text and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Place::Address => "address",
            Place::Path => "path",
            Place::Query => "query",
            Place::Header => "header",
            Place::Body => "body",
        }
    }

    fn same_name(self, a: &str, b: &str) -> bool {
        a == b || self == Place::Header && a.eq_ignore_ascii_case(b)
    }
}

/// A value, and whether it is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    pub value: String,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde asks for it")]
fn is_yes(value: &bool) -> bool {
    *value
}

impl Entry {
    fn new(name: &str, value: impl Into<String>, enabled: bool) -> Self {
        Self {
            name: name.to_owned(),
            value: value.into(),
            enabled,
        }
    }

    /// Whether a request with this does what `spec` says. Sending what is
    /// optional is the user's choice.
    fn satisfies(&self, spec: &Entry) -> bool {
        self.value == spec.value && (self.enabled || !spec.enabled)
    }
}

/// A body, as it is compared.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct BodyValues {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    kind: String,
    /// One that has no fields, whole.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fields: Vec<Entry>,
}

impl BodyValues {
    fn of(body: &Body) -> Self {
        let whole = |kind: &str, text: &str| Self {
            kind: kind.to_owned(),
            text: text.trim().to_owned(),
            fields: Vec::new(),
        };
        let with = |kind: &str, fields: Vec<Entry>| Self {
            kind: kind.to_owned(),
            text: String::new(),
            fields,
        };
        match body {
            Body::None => Self::default(),
            Body::Json(text) => match fields::read(text) {
                Some(found) => with(
                    "json",
                    found
                        .iter()
                        .map(|f| Entry::new(&f.name, fields::tidy(&text[f.value.clone()]), true))
                        .collect(),
                ),
                None => whole("json", &fields::tidy(text)),
            },
            Body::Text(text) => whole("text", text),
            Body::Xml(text) => whole("xml", text),
            Body::Sparql(text) => whole("sparql", text),
            Body::Form(pairs) => with("form", entries(pairs)),
            Body::Multipart(parts) => with(
                "multipart form",
                parts
                    .iter()
                    .map(|p| Entry::new(&p.name, part_text(&p.value), p.enabled))
                    .collect(),
            ),
            Body::GraphQl { query, variables } => whole(
                "graphql",
                &format!("{}\n{}", query.trim(), variables.trim()),
            ),
            Body::File(found) => whole(
                "file",
                &found
                    .iter()
                    .map(|f| f.path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Body::Unknown(kind) => whole(kind, ""),
        }
    }

    /// Whether its fields can be told apart, and compared with `other`'s.
    fn by_field(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.text.is_empty()
            && other.text.is_empty()
            && !matches!(self.kind.as_str(), "" | "text" | "xml" | "sparql" | "file")
    }

    /// The whole of it as one value.
    fn as_entry(&self) -> Entry {
        let value = if !self.text.is_empty() {
            self.text.clone()
        } else if self.fields.is_empty() {
            self.kind.clone()
        } else {
            let names: Vec<_> = self.fields.iter().map(|f| f.name.as_str()).collect();
            format!("{}: {}", self.kind, names.join(", "))
        };
        Entry::new("", value, true)
    }
}

fn part_text(value: &PartValue) -> String {
    match value {
        PartValue::Text(text) => text.clone(),
        PartValue::Files(files) => files
            .iter()
            .map(|f| format!("@{}", f.display()))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn entries(pairs: &[KeyValue]) -> Vec<Entry> {
    pairs
        .iter()
        .map(|p| Entry::new(&p.name, &p.value, p.enabled))
        .collect()
}

/// `url` without its query and fragment.
fn address(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// What an operation gives a request, or what a request has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Values {
    /// The `operationId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    address: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    path: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    query: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    headers: Vec<Entry>,
    #[serde(default, skip_serializing_if = "is_empty")]
    body: BodyValues,
}

fn is_empty(body: &BodyValues) -> bool {
    *body == BodyValues::default()
}

impl Values {
    fn of(request: &Request, id: Option<&str>) -> Self {
        Self {
            id: id.map(str::to_owned),
            address: address(&request.url).to_owned(),
            path: entries(&request.path_params),
            query: entries(&request.query),
            headers: entries(&request.headers),
            body: BodyValues::of(&request.body),
        }
    }
}

/// The contents of [`FILE`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Synced {
    format: u32,
    /// The description's file, relative to the collection, where the
    /// collection's own files have no place for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    specification: Option<String>,
    /// The environment the requests follow, when that is an address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    /// By name, such as `GET /orders/{id}`.
    #[serde(default)]
    operations: BTreeMap<String, Values>,
}

impl Synced {
    fn write(&self, path: &Path) -> Result<(), String> {
        write_atomically(path, &self.text())
            .map_err(|err| format!("can't write {}: {err}", path.display()))
    }

    /// `None` when nothing was synced yet.
    fn read(path: &Path) -> Result<Option<Self>, String> {
        let shown = path.display();
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{shown} can't be read: {err}")),
        };
        let read: Self = serde_json::from_str(&text).map_err(|err| {
            format!("{shown} can't be read: {err}. If Git left a conflict in it, resolve it first")
        })?;
        if read.format > FORMAT {
            return Err(format!("{shown} was written by a newer version of Butter"));
        }
        Ok(Some(read))
    }

    fn text(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }
}

/// The description [`FILE`] in `dir` names.
pub(super) fn link(root: &Path, dir: &Path) -> Result<Option<String>, String> {
    let read = Synced::read(&root.join(dir).join(FILE))?;
    Ok(read.and_then(|synced| synced.specification))
}

/// The environment whose description the requests in `dir` follow.
pub(super) fn environment(root: &Path, dir: &Path) -> Option<String> {
    Synced::read(&root.join(dir).join(FILE)).ok()??.environment
}

/// Names the description in [`FILE`] in `dir`.
pub(super) fn set_link(
    root: &Path,
    dir: &Path,
    to: &str,
    environment: Option<&str>,
) -> Result<(), String> {
    edit(&root.join(dir).join(FILE), |synced| {
        synced.specification = Some(to.to_owned());
        synced.environment = environment.map(str::to_owned);
    })
}

pub(super) fn set_environment(root: &Path, dir: &Path, name: &str) -> Result<(), String> {
    edit(&root.join(dir).join(FILE), |synced| {
        synced.environment = Some(name.to_owned());
    })
}

fn edit(path: &Path, change: impl FnOnce(&mut Synced)) -> Result<(), String> {
    let before = Synced::read(path)?;
    let mut synced = before.clone().unwrap_or_default();
    synced.format = FORMAT;
    change(&mut synced);
    if before.as_ref() == Some(&synced) {
        return Ok(());
    }
    synced.write(path)
}

/// Leaves out which description it is; what was noted of it stays.
pub(super) fn remove_link(root: &Path, dir: &Path) -> Result<(), String> {
    let path = root.join(dir).join(FILE);
    match Synced::read(&path)? {
        Some(mut synced) if synced.specification.is_some() => {
            synced.specification = None;
            synced.environment = None;
            if synced.operations.is_empty() {
                fs::remove_file(&path)
                    .map_err(|err| format!("can't delete {}: {err}", path.display()))
            } else {
                synced.write(&path)
            }
        }
        _ => Ok(()),
    }
}

fn key_of(name: &str) -> String {
    let (method, path) = name.split_once(' ').unwrap_or(("GET", name));
    operation_key(method, path)
}

fn key_of_request(request: &Request) -> String {
    let method = request.method.map_or("GET", |m| m.as_str());
    operation_key(method, &request.url)
}

// ----- What changed -----

/// One value that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub place: Place,
    /// Empty for the address and for a whole body.
    pub name: String,
    /// What the request has; `None` when it isn't there.
    pub yours: Option<Entry>,
    /// What the description says; `None` when it no longer has it.
    pub spec: Option<Entry>,
    /// What it said at the last sync.
    pub was: Option<Entry>,
    /// The user changed it since the last sync.
    pub edited: bool,
    /// Whether the description's is taken unless the user says otherwise.
    pub take: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// An operation with no request.
    New,
    Changed {
        request: PathBuf,
        /// The path it had, when that changed.
        moved_from: Option<String>,
        differences: Vec<Difference>,
    },
    /// An operation that is no longer described, with a request.
    Removed { request: PathBuf },
}

/// An operation whose request isn't what the description says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Such as `GET /orders/{id}`.
    pub operation: String,
    /// What its request is called.
    pub name: String,
    pub kind: Kind,
}

/// What to do about a [`Change`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Nothing, and ask again.
    Leave,
    /// Add the request of a new operation, or delete that of a removed one.
    Do,
    /// For a changed one: which differences follow the description. For a
    /// removed one: keep the request (whatever is in the list).
    Take(Vec<bool>),
}

impl Change {
    /// What is done unless the user says otherwise: the user's edits stay,
    /// and nothing is deleted.
    pub fn default_choice(&self) -> Choice {
        match &self.kind {
            Kind::New => Choice::Do,
            Kind::Changed { differences, .. } => {
                Choice::Take(differences.iter().map(|d| d.take).collect())
            }
            Kind::Removed { .. } => Choice::Take(Vec::new()),
        }
    }
}

/// How the requests in a folder differ from their description.
#[derive(Debug)]
pub struct Changes {
    dir: PathBuf,
    import: Import,
    /// What the description gives now, in its order.
    now: Vec<(String, Values)>,
    synced: Synced,
    /// Whether nothing was synced before, so nobody can tell who changed a
    /// value.
    pub first: bool,
    /// Operations whose request is what they say, or that have none by the
    /// user's choice.
    settled: HashSet<String>,
    pub list: Vec<Change>,
}

impl Changes {
    /// Compares the requests in `dir`, relative to the collection and empty
    /// for all of it, with the description they come from.
    ///
    /// # Errors
    ///
    /// Returns why they can't be compared, as a sentence without its period.
    pub fn of(
        collection: &Collection,
        dir: &Path,
        specification: &Specification,
    ) -> Result<Self, String> {
        let file = collection.root.join(dir).join(FILE);
        let synced = Synced::read(&file)?.unwrap_or_default();
        let first = synced.operations.is_empty();
        let import = openapi::read(&specification.root, specification.source)
            .map_err(|err| err.to_string())?;
        let given: HashMap<String, &Request> =
            import.requests().map(|r| (key_of_request(r), r)).collect();
        let operations: Vec<(Operation<'_>, &Request)> = specification
            .operations()
            .into_iter()
            .filter_map(|o| Some((o, *given.get(&operation_key(o.method, o.path))?)))
            .collect();
        let mut found = Self {
            dir: dir.to_path_buf(),
            now: operations
                .iter()
                .map(|(o, r)| (o.name(), Values::of(r, o.id())))
                .collect(),
            import: import.clone(),
            synced,
            first,
            settled: HashSet::new(),
            list: Vec::new(),
        };
        found.compare(&own_requests(collection, dir), specification, &operations);
        Ok(found)
    }

    fn compare(
        &mut self,
        entries: &[&RequestEntry],
        specification: &Specification,
        operations: &[(Operation<'_>, &Request)],
    ) {
        let known = self.synced.operations.iter();
        let before: Before<'_> = known.map(|n| (key_of(n.0), n)).collect();
        let now: HashSet<String> = self.now.iter().map(|(name, _)| key_of(name)).collect();
        // Those that were synced and are no longer described, by key.
        let gone = |entry: &RequestEntry| {
            let key = key_of_request(&entry.request);
            before.contains_key(&key) && !now.contains(&key)
        };
        let mut requests: HashMap<String, &RequestEntry> = HashMap::new();
        let mut unmatched: Vec<&RequestEntry> = Vec::new();
        for entry in entries {
            let method = entry.request.method.map_or("GET", |m| m.as_str());
            let operation = if gone(entry) {
                None
            } else {
                specification.operation_for(method, &entry.request.url)
            };
            match operation {
                Some(operation) => {
                    requests.entry(operation.name()).or_insert(entry);
                }
                None => unmatched.push(entry),
            }
        }
        let mut moved: HashSet<String> = HashSet::new();
        let mut list = Vec::new();
        for ((name, values), (operation, request)) in self.now.iter().zip(operations) {
            let key = key_of(name);
            let mut was = before.get(&key).map(|(_, values)| *values);
            let mut from = None;
            let mut entry = requests.get(name).copied();
            if entry.is_none() && was.is_none() {
                // The same operation, on another path?
                let same_id = operation.id().and_then(|id| {
                    let (old, old_values) = before
                        .iter()
                        .find(|(key, (_, v))| v.id.as_deref() == Some(id) && !now.contains(*key))
                        .map(|(_, found)| *found)?;
                    let entry = request_for(old, &unmatched, &before)?;
                    Some((entry, old.clone(), Some(old_values)))
                });
                // Or its id changed too, as frameworks make it from the path.
                let same_name = || {
                    let same = |other: &Request| {
                        other.name == request.name && other.method == request.method
                    };
                    // Only when it can't be another new one.
                    let new = operations.iter().filter(|(o, r)| {
                        same(r)
                            && !requests.contains_key(&o.name())
                            && !before.contains_key(&key_of(&o.name()))
                    });
                    if new.count() > 1 {
                        return None;
                    }
                    let entry = only(unmatched.iter().filter(|e| {
                        (self.first || old_of(e, &before, &now).is_some())
                            && same(&e.request)
                            && e.request.url.starts_with("{{baseUrl}}")
                    }))?;
                    Some(match old_of(entry, &before, &now) {
                        Some((old, values)) => (*entry, old.clone(), Some(values)),
                        None => (*entry, name_of(&entry.request), None),
                    })
                };
                if let Some((found, old, values)) = same_id.or_else(same_name) {
                    moved.insert(key_of(&old));
                    from = old.split_once(' ').map(|(_, path)| path.to_owned());
                    entry = Some(found);
                    was = values;
                }
            }
            let Some(entry) = entry else {
                if was.is_some() {
                    // The user deleted its request, or sent it elsewhere.
                    self.settled.insert(name.clone());
                } else {
                    list.push(Change {
                        operation: name.clone(),
                        name: request.name.clone(),
                        kind: Kind::New,
                    });
                }
                continue;
            };
            let yours = Values::of(&entry.request, None);
            let differences = differences(&yours, values, was, from.is_some());
            if differences.is_empty() {
                self.settled.insert(name.clone());
            } else {
                list.push(Change {
                    operation: name.clone(),
                    name: entry.request.name.clone(),
                    kind: Kind::Changed {
                        request: entry.path.clone(),
                        moved_from: from,
                        differences,
                    },
                });
            }
        }
        list.extend(self.removed(&now, &moved, &unmatched, &before));
        self.list = list;
    }

    /// Operations that were synced and are no longer described, when they
    /// have a request.
    fn removed(
        &self,
        now: &HashSet<String>,
        moved: &HashSet<String>,
        unmatched: &[&RequestEntry],
        before: &Before<'_>,
    ) -> Vec<Change> {
        self.synced
            .operations
            .keys()
            .filter_map(|name| {
                let key = key_of(name);
                if now.contains(&key) || moved.contains(&key) {
                    return None;
                }
                let entry = request_for(name, unmatched, before)?;
                Some(Change {
                    operation: name.clone(),
                    name: entry.request.name.clone(),
                    kind: Kind::Removed {
                        request: entry.path.clone(),
                    },
                })
            })
            .collect()
    }

    /// Changes the requests as chosen, one choice for each of
    /// [`Changes::list`], and notes what the description says now. If a file
    /// can't be written, everything is put back.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be done, as a sentence without its period.
    pub fn apply(&self, collection: &Collection, choices: &[Choice]) -> Result<Applied, String> {
        self.apply_undoable(collection, choices)
            .map(|(applied, _)| applied)
    }

    /// Like [`Changes::apply`], and gives what undoes it.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be done, as a sentence without its period.
    pub fn apply_undoable(
        &self,
        collection: &Collection,
        choices: &[Choice],
    ) -> Result<(Applied, Undo), String> {
        let mut backup = Backup::default();
        match self.write(collection, choices, &mut backup) {
            Ok(applied) => Ok((applied, backup.done(&collection.root))),
            Err(why) => Err(match backup.put_back() {
                Ok(()) => why,
                Err(err) => format!("{why}. Not everything could be put back: {err}"),
            }),
        }
    }

    fn write(
        &self,
        collection: &Collection,
        choices: &[Choice],
        backup: &mut Backup,
    ) -> Result<Applied, String> {
        let mut done = Applied::default();
        let mut synced = Synced {
            format: FORMAT,
            ..self.synced.clone()
        };
        let mut settle = |name: &str, old: Option<&str>| {
            let keys: Vec<String> = [Some(name), old]
                .into_iter()
                .flatten()
                .map(key_of)
                .collect();
            synced
                .operations
                .retain(|name, _| !keys.contains(&key_of(name)));
            if let Some((name, values)) = self.now.iter().find(|(n, _)| n == name) {
                synced.operations.insert(name.clone(), values.clone());
            }
        };
        for name in &self.settled {
            settle(name, None);
        }
        let mut new = HashSet::new();
        let mut delete = Vec::new();
        for (change, choice) in self.list.iter().zip(choices) {
            match (&change.kind, choice) {
                (_, Choice::Leave) => done.left += 1,
                (Kind::New, _) => {
                    new.insert(key_of(&change.operation));
                    settle(&change.operation, None);
                }
                (
                    Kind::Changed {
                        request,
                        moved_from,
                        differences,
                    },
                    choice,
                ) => {
                    let followed: Vec<&Difference> = differences
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| match choice {
                            Choice::Take(list) => list.get(*i).copied().unwrap_or(false),
                            _ => true,
                        })
                        .map(|(_, difference)| difference)
                        .collect();
                    if followed.is_empty() {
                        done.kept.push(request.clone());
                    } else {
                        let path = collection.root.join(request);
                        self.update(&change.operation, &path, &followed, backup)?;
                        done.updated.push(request.clone());
                    }
                    let method = change.operation.split(' ').next().unwrap_or("GET");
                    let old = moved_from.as_ref().map(|path| format!("{method} {path}"));
                    settle(&change.operation, old.as_deref());
                }
                (Kind::Removed { request }, choice) => {
                    settle(&change.operation, None);
                    if *choice == Choice::Do {
                        delete.push(request.clone());
                    } else {
                        done.kept.push(request.clone());
                    }
                }
            }
        }
        if !new.is_empty() {
            done.added = self.make(collection, &new, backup)?;
        }
        for request in delete {
            backup.beside(&collection.root.join(&request))?;
            collection.delete(&request).map_err(|e| e.to_string())?;
            done.deleted.push(request);
        }
        let file = collection.root.join(&self.dir).join(FILE);
        if synced != self.synced {
            backup.file(&file)?;
            synced.write(&file)?;
        }
        Ok(done)
    }

    /// Adds the requests of the operations with these keys, and says which
    /// they are.
    fn make(
        &self,
        collection: &Collection,
        keys: &HashSet<String>,
        backup: &mut Backup,
    ) -> Result<Vec<PathBuf>, String> {
        let made = collection
            .add_operations(&self.dir, &self.import.items, &|r| {
                keys.contains(&key_of_request(r))
            })
            .map_err(|err| err.to_string())?;
        let files = collection.with_files_beside(&made);
        backup.made(files.iter().map(|path| collection.root.join(path)));
        let after = Collection::open(&collection.root).map_err(|err| err.to_string())?;
        Ok(after
            .requests()
            .into_iter()
            .map(|(_, entry)| entry.path.clone())
            .filter(|path| made.iter().any(|made| path.starts_with(made)))
            .collect())
    }

    /// Adds the request of the operation named `GET /orders/{id}`, also one
    /// the user deleted before, and changes nothing else. Returns its path.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be added, as a sentence without its period.
    pub fn add(&self, collection: &Collection, operation: &str) -> Result<PathBuf, String> {
        let is_it = |c: &Change| c.kind == Kind::New && c.operation == operation;
        let added = if self.list.iter().any(is_it) {
            let choices: Vec<Choice> = self
                .list
                .iter()
                .map(|c| if is_it(c) { Choice::Do } else { Choice::Leave })
                .collect();
            self.apply(collection, &choices)?.added
        } else {
            let keys = HashSet::from([key_of(operation)]);
            self.make(collection, &keys, &mut Backup::default())?
        };
        added
            .into_iter()
            .next()
            .ok_or_else(|| format!("the specification has no {operation}"))
    }

    /// Puts what the description says for these values into a request's file.
    fn update(
        &self,
        operation: &str,
        path: &Path,
        followed: &[&Difference],
        backup: &mut Backup,
    ) -> Result<(), String> {
        let spec = self
            .given(operation)
            .ok_or_else(|| format!("the specification has no {operation}"))?;
        backup.beside(path)?;
        let mut file = RequestFile::open(path).map_err(|err| err.to_string())?;
        let mut wanted = file.request();
        for difference in followed {
            take(difference, spec, &mut wanted);
        }
        file.save_request(&wanted).map_err(|err| err.to_string())
    }

    /// The name of the folder an operation's request is in, by its tag;
    /// `None` when it is in none.
    pub fn folder_of(&self, operation: &str) -> Option<&str> {
        let key = key_of(operation);
        self.import.items.iter().find_map(|item| match item {
            Item::Folder { name, items, .. } => items
                .iter()
                .any(|item| matches!(item, Item::Request(r, _) if key_of_request(r) == key))
                .then_some(name.as_str()),
            Item::Request(..) => None,
        })
    }

    /// The request the description gives for an operation.
    pub fn given(&self, operation: &str) -> Option<&Request> {
        let key = key_of(operation);
        self.import.requests().find(|r| key_of_request(r) == key)
    }
}

/// What was synced last, by key.
type Before<'a> = HashMap<String, (&'a String, &'a Values)>;

/// How well a request with a value where an operation's path has a
/// parameter fits it, as `/orders/1042` does `/orders/{id}`.
fn alike(entry: &RequestEntry, operation: &str) -> Option<impl Ord + use<>> {
    let key = key_of_request(&entry.request);
    let (method, path) = key.split_once(' ')?;
    let (of, pattern) = operation.split_once(' ')?;
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    (method == of)
        .then(|| likeness(pattern, &segments))
        .flatten()
}

/// The operation a request was for, when that is no longer described.
fn old_of<'a>(
    entry: &RequestEntry,
    before: &Before<'a>,
    now: &HashSet<String>,
) -> Option<(&'a String, &'a Values)> {
    let key = key_of_request(&entry.request);
    if let Some(found) = before.get(&key) {
        return (!now.contains(&key)).then_some(*found);
    }
    before
        .iter()
        .filter(|(key, _)| !now.contains(*key))
        .filter_map(|(_, found)| Some((alike(entry, found.0)?, *found)))
        .max_by(|(a, (one, _)), (b, (other, _))| a.cmp(b).then_with(|| other.cmp(one)))
        .map(|(_, found)| found)
}

/// The request of an operation that is no longer described: the one with its
/// path, or else one that is alike and no other's.
fn request_for<'a>(
    operation: &str,
    unmatched: &[&'a RequestEntry],
    before: &Before<'_>,
) -> Option<&'a RequestEntry> {
    let key = key_of(operation);
    let own = |e: &&&RequestEntry| key_of_request(&e.request) == key;
    let fits = |e: &&&RequestEntry| {
        !before.contains_key(&key_of_request(&e.request)) && alike(e, operation).is_some()
    };
    unmatched
        .iter()
        .find(own)
        .or_else(|| unmatched.iter().find(fits))
        .copied()
}

/// What [`Changes::apply`] did, by the requests' paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Applied {
    pub added: Vec<PathBuf>,
    pub updated: Vec<PathBuf>,
    /// Those that differ, or are no longer described, by the user's choice.
    pub kept: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    /// Changes still to decide on.
    pub left: usize,
}

/// The folders of `collection` that name a description, with its file.
pub fn homes(collection: &Collection) -> Vec<(PathBuf, PathBuf)> {
    files(collection)
}

/// The requests a description in `dir` is for: not those in a folder with
/// one of its own.
fn own_requests<'a>(collection: &'a Collection, dir: &Path) -> Vec<&'a RequestEntry> {
    let deeper: Vec<PathBuf> = files(collection)
        .into_iter()
        .map(|(other, _)| other)
        .filter(|other| other != dir && other.starts_with(dir))
        .collect();
    collection
        .requests()
        .into_iter()
        .map(|(_, entry)| entry)
        .filter(|e| e.path.starts_with(dir) && !deeper.iter().any(|d| e.path.starts_with(d)))
        .collect()
}

/// Notes what the description says for each request that is just what it
/// gives, as after an import. What was noted before stays.
pub(super) fn seed(root: &Path, dir: &Path, file: &Path) -> Result<(), String> {
    let collection = Collection::open(root).map_err(|err| err.to_string())?;
    let changes = Changes::of(&collection, dir, &Specification::read(file)?)?;
    let mut synced = changes.synced.clone();
    synced.format = FORMAT;
    for (name, values) in &changes.now {
        let known = synced.operations.keys().any(|n| key_of(n) == key_of(name));
        if !known && changes.settled.contains(name) {
            synced.operations.insert(name.clone(), values.clone());
        }
    }
    if synced.operations.is_empty() || synced == changes.synced {
        return Ok(());
    }
    let path = root.join(dir).join(FILE);
    synced.write(&path)
}

/// The one there is, if there is just one.
fn only<T>(mut all: impl Iterator<Item = T>) -> Option<T> {
    all.next().filter(|_| all.next().is_none())
}

/// The operation a request looks to be for: `GET /orders/{id}`.
fn name_of(request: &Request) -> String {
    let method = request.method.map_or("GET", |m| m.as_str());
    format!("{method} {}", braces(address(&request.url)))
}

/// `{{baseUrl}}/orders/:id` as a description writes it: `/orders/{id}`.
fn braces(address: &str) -> String {
    let path = address.strip_prefix("{{baseUrl}}").unwrap_or(address);
    path.split('/')
        .map(|part| match part.strip_prefix(':') {
            Some(name) => format!("{{{name}}}"),
            None => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

// ----- Comparing -----

fn differences(
    yours: &Values,
    spec: &Values,
    was: Option<&Values>,
    moved: bool,
) -> Vec<Difference> {
    let mut out = Vec::new();
    // Without a last sync, another address is the user's own way to reach
    // the same operation.
    if was.is_some() || moved {
        let one = |address: &str| vec![Entry::new("", address, true)];
        let before = was.map(|w| one(&w.address));
        let (yours, spec) = (one(&yours.address), one(&spec.address));
        compare(Place::Address, &yours, &spec, before.as_deref(), &mut out);
    }
    let lists = [
        (Place::Path, &yours.path, &spec.path, was.map(|w| &w.path)),
        (
            Place::Query,
            &yours.query,
            &spec.query,
            was.map(|w| &w.query),
        ),
        (
            Place::Header,
            &yours.headers,
            &spec.headers,
            was.map(|w| &w.headers),
        ),
    ];
    for (place, yours, spec, was) in lists {
        compare(place, yours, spec, was.map(Vec::as_slice), &mut out);
    }
    let body = was.map(|w| &w.body);
    if yours.body.by_field(&spec.body) && body.is_none_or(|was| was.by_field(&spec.body)) {
        let was = body.map(|b| b.fields.as_slice());
        compare(
            Place::Body,
            &yours.body.fields,
            &spec.body.fields,
            was,
            &mut out,
        );
    } else if yours.body != spec.body && body != Some(&spec.body) {
        // An operation without a body says nothing about one that is sent.
        let edited = body.is_some_and(|was| *was != yours.body);
        if body.is_some() || !is_empty(&spec.body) {
            let entry = |b: &BodyValues| (!is_empty(b)).then(|| b.as_entry());
            out.push(Difference {
                place: Place::Body,
                name: String::new(),
                yours: entry(&yours.body),
                spec: entry(&spec.body),
                was: body.and_then(entry),
                edited,
                take: body.is_some() && !edited,
            });
        }
    }
    out
}

fn compare(
    place: Place,
    yours: &[Entry],
    spec: &[Entry],
    was: Option<&[Entry]>,
    out: &mut Vec<Difference>,
) {
    let get = |list: &[Entry], name: &str| {
        list.iter()
            .find(|e| place.same_name(&e.name, name))
            .cloned()
    };
    let mut names: Vec<&str> = Vec::new();
    for entry in spec.iter().chain(was.unwrap_or_default()) {
        if !names.iter().any(|n| place.same_name(n, &entry.name)) {
            names.push(&entry.name);
        }
    }
    for name in names {
        let (mine, says) = (get(yours, name), get(spec, name));
        let before = was.and_then(|was| get(was, name));
        let same = match (&mine, &says) {
            (Some(mine), Some(says)) => mine.satisfies(says),
            (None, None) => true,
            // The address says which there are.
            _ => place == Place::Path,
        };
        let unchanged = was.is_some()
            && match (&before, &says) {
                (Some(a), Some(b)) => a.value == b.value && a.enabled == b.enabled,
                (None, None) => true,
                _ => false,
            };
        if same || unchanged {
            continue;
        }
        let edited = was.is_some()
            && match (&mine, &before) {
                (Some(a), Some(b)) => a.value != b.value || a.enabled != b.enabled,
                (None, None) => false,
                _ => true,
            };
        out.push(Difference {
            place,
            name: name.to_owned(),
            yours: mine,
            spec: says,
            was: before,
            edited,
            take: was.is_some() && !edited,
        });
    }
}

// ----- Applying -----

/// Puts what the description says for one value into `request`.
fn take(difference: &Difference, spec: &Request, request: &mut Request) {
    let name = difference.name.as_str();
    match difference.place {
        Place::Address => {
            request.url = url_with_query(address(&spec.url), &request.query);
            let mut params = path_params_from_url(&request.path_params, &request.url);
            for param in &mut params {
                let had = request.path_params.iter().any(|p| p.name == param.name);
                if let Some(given) = spec.path_params.iter().find(|p| p.name == param.name)
                    && !had
                {
                    *param = given.clone();
                }
            }
            request.path_params = params;
        }
        Place::Path => put(
            &mut request.path_params,
            &spec.path_params,
            Place::Path,
            name,
        ),
        Place::Query => {
            put(&mut request.query, &spec.query, Place::Query, name);
            request.url = url_with_query(&request.url, &request.query);
        }
        Place::Header => put(&mut request.headers, &spec.headers, Place::Header, name),
        Place::Body => match (&mut request.body, &spec.body) {
            _ if name.is_empty() => request.body = spec.body.clone(),
            (Body::Json(yours), Body::Json(spec)) => {
                *yours = match fields::raw(spec, name) {
                    Some(value) => fields::set(yours, name, value),
                    None => fields::remove(yours, name),
                };
            }
            (Body::Form(yours), Body::Form(spec)) => put(yours, spec, Place::Body, name),
            (Body::Multipart(yours), Body::Multipart(spec)) => put(yours, spec, Place::Body, name),
            (yours, spec) => *yours = spec.clone(),
        },
    }
}

/// What has a name and can be switched off.
trait Named: Clone {
    fn name(&self) -> &str;
    fn enabled(&mut self) -> &mut bool;
    fn about(&mut self) -> &mut About;
}

impl Named for KeyValue {
    fn name(&self) -> &str {
        &self.name
    }
    fn enabled(&mut self) -> &mut bool {
        &mut self.enabled
    }
    fn about(&mut self) -> &mut About {
        &mut self.about
    }
}

impl Named for FormPart {
    fn name(&self) -> &str {
        &self.name
    }
    fn enabled(&mut self) -> &mut bool {
        &mut self.enabled
    }
    fn about(&mut self) -> &mut About {
        &mut self.about
    }
}

/// Makes `name` in `yours` what it is in `spec`: set, added at the end, or
/// removed.
fn put<T: Named>(yours: &mut Vec<T>, spec: &[T], place: Place, name: &str) {
    let at = yours.iter().position(|p| place.same_name(p.name(), name));
    let given = spec.iter().find(|p| place.same_name(p.name(), name));
    match (at, given) {
        (Some(at), Some(given)) => {
            let mut new = given.clone();
            // What is sent stays sent, and what the user wrote about it.
            *new.enabled() |= *yours[at].enabled();
            let about = yours[at].about().clone();
            if !about.is_empty() {
                *new.about() = about;
            }
            yours[at] = new;
        }
        (Some(at), None) => {
            yours.remove(at);
        }
        (None, Some(given)) => yours.push(given.clone()),
        (None, None) => {}
    }
}
