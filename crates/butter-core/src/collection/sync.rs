//! Importing a newer version of an API description into the collection
//! made from it.
//!
//! Requests are matched to operations by method and path shape
//! ([`operation_key`]). Operations with no request yet are added, in the
//! folder of their tag when it is there. Requests are never rewritten: the
//! user's edits stay, and only descriptions and examples they lack are
//! added. Those whose operation gained parameters, body fields
//! or another body type are listed for review, as are requests whose
//! operation is gone.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::add::{Added, Synced};
use super::examples::misfit;
use super::{Collection, EditError, FileError, Format, Node, RequestFile};
use crate::body_fields;
use crate::import::{Import, Item, Level, Report, operation_key};
use crate::model::{Body, KeyValue, Request};
use crate::secrets::SecretStore;

/// A request already in the collection.
struct Existing<'a> {
    request: &'a Request,
    path: &'a Path,
    /// The name of the folder it is in, if any.
    folder: Option<&'a str>,
    /// Where the report says it is: `folder / name`, from where the update
    /// starts.
    place: String,
}

impl Collection {
    /// Imports `import` into `dir` as an update of what an earlier import
    /// of the same description made there. `None` when nothing in `dir`
    /// matches its operations: it is a first import.
    ///
    /// Without a `store` for secret values nothing is written: it only says
    /// what would be done.
    pub(super) fn sync_import(
        &self,
        dir: &Path,
        import: &Import,
        store: Option<&dyn SecretStore>,
    ) -> Result<Option<Added>, EditError> {
        let incoming = incoming(&import.items);
        let Some(root) = self.sync_root(dir, &incoming) else {
            return Ok(None);
        };
        let dir = root.as_path();
        let existing = self.existing(dir);
        let mut report = Report::default();
        let mut unchanged = 0;
        let mut review = 0;
        for (_, request) in &incoming {
            if let Some(current) = existing.get(&key(request)) {
                let changes = changes(current.request, request);
                if changes.is_empty() {
                    unchanged += 1;
                } else {
                    review += 1;
                    report.add(
                        Level::Changed,
                        format!(
                            "The description now has {}: the request is kept as it is, for you to review.",
                            changes.join(", ")
                        ),
                        &current.place,
                    );
                }
            }
        }
        let wanted: HashSet<String> = incoming.iter().map(|(_, r)| key(r)).collect();
        let mut gone: Vec<&Existing<'_>> = existing
            .iter()
            .filter(|(k, e)| !wanted.contains(*k) && e.request.url.starts_with("{{baseUrl}}"))
            .map(|(_, e)| e)
            .collect();
        gone.sort_by(|a, b| a.place.cmp(&b.place));
        for request in gone {
            report.add(
                Level::Changed,
                "The description no longer has this operation: the request is kept as it is.",
                &request.place,
            );
        }

        let (plan, added_places) =
            self.plan(dir, &import.items, &|r| !existing.contains_key(&key(r)));
        // The import's notes about what is added.
        for note in import.report.notes() {
            for place in note.places.iter().filter(|p| added_places.contains(*p)) {
                report.add(note.level, note.message.clone(), place);
            }
        }
        let mut added = Added {
            home: Some(dir.to_path_buf()),
            ..Added::default()
        };
        if store.is_some() {
            added.paths = self.add_planned(plan)?;
        }
        let mut environments = Vec::new();
        for environment in &import.environments {
            let taken = self
                .environments
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case(&environment.name));
            if taken {
                report.add(
                    Level::Skipped,
                    format!(
                        "The environment {} is already there and is kept as it is.",
                        environment.name
                    ),
                    "",
                );
                continue;
            }
            environments.push(environment.name.clone());
            if let Some(store) = store {
                let (name, unstored) = self.add_environment(environment, store)?;
                added.environments.push(name);
                added.unstored.extend(unstored);
            }
        }
        added.examples_left_out.extend(self.misfits(&import.items));
        let described = self.add_descriptions(&incoming, &existing, store.is_some(), &mut report);
        let examples =
            self.add_new_examples(&import.items, &existing, store.is_some(), &mut report);
        added.sync = Some(Synced {
            added: added_places.len(),
            new: only(&import.items, &|r| !existing.contains_key(&key(r))),
            environments,
            examples,
            described,
            unchanged,
            review,
            report,
        });
        Ok(Some(added))
    }

    /// Adds those of a description's operations `wanted` picks, each in the
    /// folder of its tag. If one can't be written, none is.
    pub(crate) fn add_operations(
        &self,
        dir: &Path,
        items: &[Item],
        wanted: &dyn Fn(&Request) -> bool,
    ) -> Result<Vec<PathBuf>, EditError> {
        let root = self
            .sync_root(dir, &incoming(items))
            .unwrap_or_else(|| dir.to_path_buf());
        self.add_planned(self.plan(&root, items, wanted).0)
    }

    fn add_planned(&self, plan: Vec<(PathBuf, Vec<Item>)>) -> Result<Vec<PathBuf>, EditError> {
        let mut made: Vec<PathBuf> = Vec::new();
        for (target, items) in plan {
            match self.add_items(&target, &items) {
                Ok(paths) => made.extend(paths),
                Err(err) => {
                    for path in self.with_files_beside(&made) {
                        let full = self.root.join(path);
                        let _ = fs::remove_dir_all(&full).or_else(|_| fs::remove_file(&full));
                    }
                    return Err(err);
                }
            }
        }
        Ok(made)
    }

    /// `made`, and the scripts and examples in files beside its requests.
    pub(crate) fn with_files_beside(&self, made: &[PathBuf]) -> Vec<PathBuf> {
        made.iter()
            .flat_map(|path| self.request_files(path, path))
            .map(|(file, _)| file)
            .collect()
    }

    /// Fills in what requests already there don't say about their
    /// parameters, and their docs when empty. What they say stays. Only
    /// counts them unless `write` is set.
    fn add_descriptions(
        &self,
        incoming: &[(Option<&str>, &Request)],
        existing: &HashMap<String, Existing<'_>>,
        write: bool,
        report: &mut Report,
    ) -> usize {
        let mut count = 0;
        for (_, request) in incoming {
            let Some(current) = existing.get(&key(request)) else {
                continue;
            };
            let Some(described) = described(current.request, request) else {
                continue;
            };
            let save = || {
                let mut file = RequestFile::open(self.root.join(current.path))?;
                file.set_request(&described);
                if write { file.save() } else { Ok(()) }
            };
            match save() {
                Ok(()) => count += 1,
                Err(err) => report.add(
                    Level::Skipped,
                    format!("Descriptions couldn't be added to it: {err}."),
                    &current.place,
                ),
            }
        }
        count
    }

    /// Gives requests already there the examples of responses they have no
    /// example of. Those they have stay as they are. Only counts the new
    /// ones unless `write` is set.
    fn add_new_examples(
        &self,
        items: &[Item],
        existing: &HashMap<String, Existing<'_>>,
        write: bool,
        report: &mut Report,
    ) -> usize {
        let mut count = 0;
        for item in items {
            let (request, examples) = match item {
                Item::Folder { items, .. } => {
                    count += self.add_new_examples(items, existing, write, report);
                    continue;
                }
                Item::Request(request, examples) => (request, examples),
            };
            let Some(current) = existing.get(&key(request)).filter(|_| !examples.is_empty()) else {
                continue;
            };
            let add = || {
                let mut file = RequestFile::open(self.root.join(current.path))?;
                let have = file.examples()?;
                let mut added = 0;
                for example in examples.iter().filter(|e| {
                    let there = have
                        .iter()
                        .any(|h| h.name == e.name || h.response.status == e.response.status);
                    !there && (self.format != Format::Bru || misfit(e).is_none())
                }) {
                    file.insert_example(have.len() + added, example)?;
                    added += 1;
                }
                if write && added > 0 {
                    file.save()?;
                }
                Ok::<_, FileError>(added)
            };
            match add() {
                Ok(added) => count += added,
                Err(err) => report.add(
                    Level::Skipped,
                    format!("New examples couldn't be added to it: {err}."),
                    &current.place,
                ),
            }
        }
        count
    }

    /// Where an earlier import of these operations put them, inside `dir`:
    /// the folder that holds their tag folders (or them). `None` when no
    /// request there matches.
    fn sync_root(&self, dir: &Path, incoming: &[(Option<&str>, &Request)]) -> Option<PathBuf> {
        let existing = self.existing(dir);
        let mut counts: HashMap<PathBuf, usize> = HashMap::new();
        for (folder, request) in incoming {
            let Some(found) = existing.get(&key(request)) else {
                continue;
            };
            let parent = found.path.parent().unwrap_or(Path::new(""));
            let root = if folder.is_some() && found.folder == *folder {
                parent.parent().unwrap_or(Path::new(""))
            } else {
                parent
            };
            *counts.entry(root.to_path_buf()).or_default() += 1;
        }
        counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(root, _)| root)
    }

    /// The requests under `dir`, by operation key, with their places.
    fn existing(&self, dir: &Path) -> HashMap<String, Existing<'_>> {
        let mut out = HashMap::new();
        for (parents, entry) in self.requests() {
            if !entry.path.starts_with(dir) {
                continue;
            }
            let mut names: Vec<&str> = parents
                .iter()
                .filter(|f| f.path.starts_with(dir) && f.path != dir)
                .map(|f| f.name.as_str())
                .collect();
            names.push(&entry.request.name);
            out.entry(key(&entry.request)).or_insert(Existing {
                request: &entry.request,
                path: &entry.path,
                folder: parents.last().map(|f| f.name.as_str()),
                place: names.join(" / "),
            });
        }
        out
    }

    /// What to write where: new requests into the folder of their tag when
    /// `dir` has it, otherwise a new folder holding them. Also the places
    /// (as the import's notes name them) of what is added.
    fn plan(
        &self,
        dir: &Path,
        items: &[Item],
        wanted: &dyn Fn(&Request) -> bool,
    ) -> (Vec<(PathBuf, Vec<Item>)>, HashSet<String>) {
        let is_new = |item: &Item| match item {
            Item::Request(r, _) => wanted(r),
            Item::Folder { .. } => true,
        };
        let mut plan: Vec<(PathBuf, Vec<Item>)> = Vec::new();
        let mut places = HashSet::new();
        let mut top = Vec::new();
        for item in items {
            match item {
                Item::Request(r, _) if is_new(item) => {
                    places.insert(r.name.clone());
                    top.push(item.clone());
                }
                Item::Request(_, _) => {}
                Item::Folder {
                    name,
                    defaults,
                    items,
                } => {
                    let new: Vec<Item> = items.iter().filter(|i| is_new(i)).cloned().collect();
                    if new.is_empty() {
                        continue;
                    }
                    places.extend(new.iter().map(|i| format!("{name} / {}", i.name())));
                    let folder =
                        self.items_in(dir)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|n| match n {
                                Node::Folder(f) if f.name == *name => Some(f.path.clone()),
                                _ => None,
                            });
                    match folder {
                        Some(path) => plan.push((path, new)),
                        None => top.push(Item::Folder {
                            name: name.clone(),
                            defaults: defaults.clone(),
                            items: new,
                        }),
                    }
                }
            }
        }
        if !top.is_empty() {
            plan.push((dir.to_path_buf(), top));
        }
        (plan, places)
    }
}

/// The requests of `items` that `wanted` picks, in their folders.
fn only(items: &[Item], wanted: &dyn Fn(&Request) -> bool) -> Vec<Item> {
    let pick = |item: &Item| match item {
        Item::Request(request, _) => wanted(request).then(|| item.clone()),
        Item::Folder {
            name,
            defaults,
            items,
        } => {
            let items = only(items, wanted);
            (!items.is_empty()).then(|| Item::Folder {
                name: name.clone(),
                defaults: defaults.clone(),
                items,
            })
        }
    };
    items.iter().filter_map(pick).collect()
}

fn key(request: &Request) -> String {
    let method = request.method.map_or("GET", |m| m.as_str());
    operation_key(method, &request.url)
}

/// Every request of the import, with the folder it is in.
fn incoming(items: &[Item]) -> Vec<(Option<&str>, &Request)> {
    let mut out = Vec::new();
    for item in items {
        match item {
            Item::Request(r, _) => out.push((None, &**r)),
            Item::Folder { name, items, .. } => {
                out.extend(
                    incoming(items)
                        .into_iter()
                        .map(|(_, r)| (Some(name.as_str()), r)),
                );
            }
        }
    }
    out
}

/// `current` with the descriptions it lacks taken from `incoming`; `None`
/// when it lacks none.
fn described(current: &Request, incoming: &Request) -> Option<Request> {
    let mut out = current.clone();
    let fill = |to: &mut [KeyValue], from: &[KeyValue], any_case: bool| {
        for pair in to.iter_mut().filter(|p| p.about.is_empty()) {
            let same = |p: &&KeyValue| {
                p.name == pair.name || any_case && p.name.eq_ignore_ascii_case(&pair.name)
            };
            if let Some(from) = from.iter().find(same) {
                pair.about = from.about.clone();
            }
        }
    };
    fill(&mut out.path_params, &incoming.path_params, false);
    fill(&mut out.query, &incoming.query, false);
    fill(&mut out.headers, &incoming.headers, true);
    match (&mut out.body, &incoming.body) {
        (Body::Form(to), Body::Form(from)) => fill(to, from, false),
        (Body::Multipart(to), Body::Multipart(from)) => {
            for part in to.iter_mut().filter(|p| p.about.is_empty()) {
                if let Some(from) = from.iter().find(|p| p.name == part.name) {
                    part.about = from.about.clone();
                }
            }
        }
        _ => {}
    }
    if let Some(docs) = &incoming.docs {
        let now = out.docs.as_deref().unwrap_or_default();
        if now.trim().is_empty() || body_fields::only_adds(now, docs) {
            out.docs = Some(docs.clone());
        }
    }
    (out != *current).then_some(out)
}

/// What the operation now has that the request doesn't, in words.
fn changes(current: &Request, incoming: &Request) -> Vec<String> {
    let mut out = Vec::new();
    let names = |list: &[crate::model::KeyValue]| -> Vec<String> {
        list.iter().map(|p| p.name.to_ascii_lowercase()).collect()
    };
    let has = names(&current.path_params);
    let wanted = names(&incoming.path_params);
    if has != wanted {
        out.push(format!(
            "the path parameters {}",
            incoming
                .path_params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let has = names(&current.query);
    for p in &incoming.query {
        if !has.contains(&p.name.to_ascii_lowercase()) {
            out.push(format!("the query parameter {}", p.name));
        }
    }
    let has = names(&current.headers);
    for h in &incoming.headers {
        if !has.contains(&h.name.to_ascii_lowercase()) {
            out.push(format!("the header {}", h.name));
        }
    }
    match (&current.body, &incoming.body) {
        (_, Body::None) => {}
        (Body::Json(a), Body::Json(b)) => {
            let fields = |text: &str| -> Option<Vec<String>> {
                match serde_json::from_str::<serde_json::Value>(text).ok()? {
                    serde_json::Value::Object(map) => Some(map.keys().cloned().collect()),
                    _ => None,
                }
            };
            if let (Some(has), Some(wanted)) = (fields(a), fields(b)) {
                for field in wanted.iter().filter(|f| !has.contains(f)) {
                    out.push(format!("the body field {field}"));
                }
            }
        }
        (a, b) if std::mem::discriminant(a) != std::mem::discriminant(b) => {
            out.push(format!("a {} body", body_kind(b)));
        }
        (Body::Form(a), Body::Form(b)) => {
            let has = names(a);
            for p in b
                .iter()
                .filter(|p| !has.contains(&p.name.to_ascii_lowercase()))
            {
                out.push(format!("the form field {}", p.name));
            }
        }
        _ => {}
    }
    out
}

fn body_kind(body: &Body) -> &'static str {
    match body {
        Body::None => "empty",
        Body::Json(_) => "JSON",
        Body::Text(_) => "text",
        Body::Xml(_) => "XML",
        Body::Sparql(_) => "SPARQL",
        Body::Form(_) => "form",
        Body::Multipart(_) => "multipart form",
        Body::GraphQl { .. } => "GraphQL",
        Body::File(_) => "file",
        Body::Unknown(_) => "other",
    }
}
