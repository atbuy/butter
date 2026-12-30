//! Converting a collection between Butter's format, `.bru` and OpenCollection
//! YAML, on purpose only: [`Collection::convert`] works out every file of the
//! other format and what can't go into it, and [`Conversion::apply`] writes
//! them.
//!
//! Every file keeps its folder and its name, only its extension changes, so
//! the change reads file by file. Scripts move between `.bru` blocks,
//! OpenCollection's `scripts` lists and the files beside `.butter` files. Secret values stay in the secret store: in
//! place nothing about them changes, and into a new folder they are copied
//! to the new folder's store. Other files of the collection, such as
//! `.butter/local.json`, are left as they are, or copied along.
//!
//! Each new file is read back before anything is written, and what doesn't
//! read back the same is reported as not carried over, so nothing is lost
//! without a word.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::examples::SUFFIX;
use super::request_file::{RequestFile, write_atomically};
use super::settings_file::new_folder_file;
use super::{
    CONFIG_FILE, Collection, EnvironmentFile, Folder, Format, Node, OPEN_COLLECTION_FILE, Problem,
    SettingsFile, bru_map, butter_map, default_ignore, oc_map, read_bru_config,
};
use crate::bru::Document;
use crate::butter::{self, normalize};
use crate::import::{Level, Report};
use crate::local::{CLIENT_CERTIFICATE_SECRETS, LocalSettings, PROXY_PASSWORD, PROXY_SECRETS};
use crate::model::{About, Auth, Body, Defaults, Environment, Example, KeyValue, Request};
use crate::secrets::{LOCAL_DIR, SECRETS_FILE, SecretError, SecretStore};
use crate::specification::{self, Link};

/// Script files beside `.butter` files, by the field they fill.
const JS_SCRIPTS: [&str; 3] = ["pre.js", "post.js", "test.js"];
/// Python scripts beside `.butter` files, which the other formats can't hold.
const PY_SCRIPTS: [&str; 3] = ["pre.py", "post.py", "test.py"];

/// What [`Collection::convert`] worked out: the files to write, the files
/// they replace, and what doesn't carry over.
#[derive(Debug)]
pub struct Conversion {
    /// The API descriptions named in the collection, by folder.
    specifications: Vec<(PathBuf, Link)>,
    pub from: Format,
    pub to: Format,
    /// The collection converted.
    pub source: PathBuf,
    /// Where the converted collection goes: `source` itself in place.
    pub target: PathBuf,
    /// What can't go into the other format, or goes in changed.
    pub report: Report,
    /// The new files, relative to `target`, with their text.
    files: Vec<(PathBuf, String)>,
    /// The files they replace, relative to `source`.
    replaced: Vec<PathBuf>,
    /// Other files copied into a new folder, relative to both.
    copied: Vec<PathBuf>,
    /// Secrets copied into a new folder's store: (environment, name).
    secrets: Vec<(String, String)>,
}

/// What [`Conversion::apply`] did.
#[derive(Debug, Default)]
pub struct Converted {
    /// New files written.
    pub written: usize,
    /// Old files removed (in place) or left behind (into a new folder).
    pub replaced: usize,
    /// Other files copied into the new folder.
    pub copied: usize,
    /// Secret values copied into the new folder's store.
    pub secrets: usize,
    /// Secret values that couldn't be copied: (environment, name, why).
    pub unstored: Vec<(String, String, SecretError)>,
}

/// Why a collection can't be converted.
#[derive(Debug)]
pub enum ConvertError {
    /// The collection is already in that format.
    SameFormat(Format),
    /// Files of the collection can't be read: converting would lose them.
    Problems(Vec<Problem>),
    /// The new folder has files in it already.
    NotEmpty(PathBuf),
    /// The new folder would be inside a collection: this one or another.
    InsideCollection(PathBuf),
    /// A file the conversion would write is there already.
    Exists(PathBuf),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The new files were written, but these old ones couldn't be removed.
    Unfinished {
        left: Vec<PathBuf>,
        source: io::Error,
    },
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConvertError::SameFormat(format) => {
                write!(f, "the collection is already in {}", format_name(*format))
            }
            ConvertError::Problems(problems) => {
                let n = problems.len();
                write!(
                    f,
                    "{n} {} of the collection can't be read, and converting would lose {}: {}",
                    if n == 1 { "file" } else { "files" },
                    if n == 1 { "it" } else { "them" },
                    problems
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                )
            }
            ConvertError::NotEmpty(path) => write!(f, "{} isn't empty", path.display()),
            ConvertError::InsideCollection(path) => write!(
                f,
                "a collection can't go inside another one, and {} is a collection",
                path.display()
            ),
            ConvertError::Exists(path) => write!(
                f,
                "{} is in the way: the converted collection needs that name",
                path.display()
            ),
            ConvertError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            ConvertError::Unfinished { left, source } => write!(
                f,
                "the new files were written, but {} old {} couldn't be removed ({source}): {}",
                left.len(),
                if left.len() == 1 { "file" } else { "files" },
                left.iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

impl std::error::Error for ConvertError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConvertError::Io { source, .. } | ConvertError::Unfinished { source, .. } => {
                Some(source)
            }
            _ => None,
        }
    }
}

/// A format's name in messages.
pub fn format_name(format: Format) -> &'static str {
    match format {
        Format::Butter => "Butter's format",
        Format::Bru => ".bru files",
        Format::OpenCollection => "OpenCollection",
    }
}

fn place(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Collection {
    /// Works out how the collection reads in the format `to`: in place, or
    /// as a new collection in the folder `into`. Nothing is written until
    /// [`Conversion::apply`].
    ///
    /// # Errors
    ///
    /// Returns an error when the collection is in `to` already, has files
    /// that can't be read, or `into` can't take it.
    pub fn convert(&self, to: Format, into: Option<&Path>) -> Result<Conversion, ConvertError> {
        if self.format == to {
            return Err(ConvertError::SameFormat(to));
        }
        if !self.problems.is_empty() {
            return Err(ConvertError::Problems(self.problems.clone()));
        }
        let target = match into {
            Some(into) => self.check_target(into)?,
            None => self.root.clone(),
        };
        let mut plan = Planner {
            collection: self,
            to,
            report: Report::default(),
            files: Vec::new(),
            replaced: Vec::new(),
        };
        plan.collection_files();
        plan.folders(&self.items);
        plan.environments();
        let Planner {
            mut report,
            files,
            replaced,
            ..
        } = plan;
        if into.is_none() {
            for (path, _) in &files {
                if self.root.join(path).exists() {
                    return Err(ConvertError::Exists(self.root.join(path)));
                }
            }
        }
        let (copied, secrets) = if into.is_some() {
            let copied = self.other_files(&replaced, &mut report);
            (copied, self.secret_names())
        } else {
            (Vec::new(), Vec::new())
        };
        Ok(Conversion {
            specifications: specification::links(self),
            from: self.format,
            to,
            source: self.root.clone(),
            target,
            report,
            files,
            replaced,
            copied,
            secrets,
        })
    }

    /// `into` made absolute, when a collection can go there.
    fn check_target(&self, into: &Path) -> Result<PathBuf, ConvertError> {
        let io = |source| ConvertError::Io {
            path: into.to_path_buf(),
            source,
        };
        let target = std::path::absolute(into).map_err(io)?;
        match fs::read_dir(&target) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Err(ConvertError::NotEmpty(target));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(io(err)),
        }
        // The nearest folder that is there, to compare real paths.
        let existing = target
            .ancestors()
            .find(|p| p.exists())
            .and_then(|p| p.canonicalize().ok());
        let root = self
            .root
            .canonicalize()
            .unwrap_or_else(|_| self.root.clone());
        if let Some(existing) = existing {
            if existing.starts_with(&root) {
                return Err(ConvertError::InsideCollection(self.root.clone()));
            }
            if let Some(outer) = Collection::find_root(&existing) {
                return Err(ConvertError::InsideCollection(outer));
            }
        }
        Ok(target)
    }

    /// The files of the collection that aren't converted, to copy into a
    /// new folder: everything but the files replaced, `.git`, the folders
    /// the collection ignores, and the secrets file.
    fn other_files(&self, replaced: &[PathBuf], report: &mut Report) -> Vec<PathBuf> {
        let ignore: Vec<String> = self.ignore_list().unwrap_or_else(default_ignore);
        let mut out = Vec::new();
        let mut stack = vec![PathBuf::new()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(self.root.join(&dir)) else {
                continue;
            };
            let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
            entries.sort_by_key(fs::DirEntry::file_name);
            for entry in entries {
                let rel = dir.join(entry.file_name());
                let name = entry.file_name().to_string_lossy().into_owned();
                let ignored = ignore
                    .iter()
                    .map(|p| p.trim_matches('/'))
                    .any(|p| place(&rel) == p || (!p.contains('/') && name == p));
                if name == ".git" || rel == Path::new(LOCAL_DIR).join(SECRETS_FILE) {
                    continue;
                }
                if ignored {
                    report.add(
                        Level::Skipped,
                        format!(
                            "{} is ignored by the collection and isn't copied into the new folder.",
                            place(&rel)
                        ),
                        "",
                    );
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    stack.push(rel);
                } else if !replaced.contains(&rel) {
                    out.push(rel);
                }
            }
        }
        out.sort();
        out
    }

    /// The collection's ignore list as written, if it has one.
    fn ignore_list(&self) -> Option<Vec<String>> {
        match self.format {
            Format::Bru => read_bru_config(&self.root).ok()?.ignore,
            Format::Butter => {
                let text =
                    fs::read_to_string(self.root.join(Format::Butter.collection_file())).ok()?;
                let doc = toml_edit::Document::parse(normalize(&text).0).ok()?;
                let mut reader = butter_map::Reader::new(doc.raw());
                butter_map::config(&doc, &mut reader).1
            }
            Format::OpenCollection => {
                let text = fs::read_to_string(self.root.join(OPEN_COLLECTION_FILE)).ok()?;
                let doc = oc_map::parse(&text).ok()?;
                oc_map::config(&doc, &mut oc_map::Reader::new()).1
            }
        }
    }

    /// Every secret kept for the collection: the environments' secret
    /// variables, client certificate passwords and the proxy's password.
    fn secret_names(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .environments
            .iter()
            .flat_map(|e| {
                e.variables
                    .iter()
                    .filter(|v| v.secret)
                    .map(|v| (e.name.clone(), v.name.clone()))
            })
            .collect();
        if let Ok(local) = LocalSettings::load(&self.root) {
            for certificate in local.client_certificates() {
                out.push((
                    CLIENT_CERTIFICATE_SECRETS.to_owned(),
                    certificate.host.clone(),
                ));
            }
        }
        out.push((PROXY_SECRETS.to_owned(), PROXY_PASSWORD.to_owned()));
        out
    }
}

/// Works out the files of the other format.
struct Planner<'a> {
    collection: &'a Collection,
    to: Format,
    report: Report,
    files: Vec<(PathBuf, String)>,
    replaced: Vec<PathBuf>,
}

impl Planner<'_> {
    fn from(&self) -> Format {
        self.collection.format
    }

    fn root(&self) -> &Path {
        &self.collection.root
    }

    /// Marks a file of the collection as replaced, if it is there.
    fn replace(&mut self, path: PathBuf) -> bool {
        let there = self.root().join(&path).is_file();
        if there {
            self.replaced.push(path);
        }
        there
    }

    /// Marks the `.js` scripts beside a `.butter` file as replaced, and
    /// notes Python ones, which stay.
    fn scripts_beside(&mut self, dir: &Path, stem: &str, at: &str) {
        if self.from() != Format::Butter {
            return;
        }
        for suffix in JS_SCRIPTS {
            self.replace(dir.join(format!("{stem}.{suffix}")));
        }
        for suffix in PY_SCRIPTS {
            if self
                .root()
                .join(dir)
                .join(format!("{stem}.{suffix}"))
                .is_file()
            {
                self.report.add(
                    Level::Inactive,
                    format!(
                        "{} can't hold Python scripts: they stay in their files beside it.",
                        capitalized(format_name(self.to))
                    ),
                    at,
                );
            }
        }
    }

    /// The `.js` scripts a `.butter` file gets beside it.
    fn write_scripts(&mut self, dir: &Path, stem: &str, scripts: [Option<&String>; 3]) {
        if self.to != Format::Butter {
            return;
        }
        for (suffix, text) in JS_SCRIPTS.into_iter().zip(scripts) {
            if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                self.files
                    .push((dir.join(format!("{stem}.{suffix}")), text.clone()));
            }
        }
    }

    fn collection_files(&mut self) {
        let collection = self.collection;
        let defaults = &collection.defaults;
        let ignore = collection.ignore_list();
        let at = place(Path::new(self.from().collection_file()));
        // What is read from the old files, for what isn't carried over.
        match self.from() {
            Format::Bru => {
                self.replace(PathBuf::from(CONFIG_FILE));
                self.bruno_json();
                let file = PathBuf::from(Format::Bru.collection_file());
                if self.replace(file.clone()) {
                    self.check_bru(&file, Kind::Settings);
                }
            }
            Format::Butter => {
                let file = PathBuf::from(Format::Butter.collection_file());
                self.replace(file.clone());
                self.check_butter(&file, Kind::Collection);
                self.scripts_beside(Path::new(""), "collection", &at);
            }
            Format::OpenCollection => {
                let file = PathBuf::from(OPEN_COLLECTION_FILE);
                self.replace(file.clone());
                self.check_yaml(&file, Kind::Collection);
            }
        }
        match self.to {
            Format::Butter => {
                let mut text = butter::write::collection(&collection.name, defaults);
                if let Some(ignore) = &ignore {
                    let list = ignore
                        .iter()
                        .map(|p| toml_edit::Value::from(p.as_str()).to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    text = insert_after_name(&text, &format!("ignore = [{list}]"));
                }
                self.check_settings_back(&text, Kind::Collection, defaults, &at);
                self.files
                    .push((PathBuf::from(Format::Butter.collection_file()), text));
                self.write_scripts(Path::new(""), "collection", scripts_of(defaults));
            }
            Format::Bru => {
                let config = serde_json::json!({
                    "version": "1",
                    "name": collection.name,
                    "type": "collection",
                    "ignore": ignore.unwrap_or_else(default_ignore),
                });
                self.files
                    .push((PathBuf::from(CONFIG_FILE), format!("{config:#}\n")));
                if *defaults != Defaults::default() {
                    let path = PathBuf::from(Format::Bru.collection_file());
                    let text = self.bru_settings(&path, Path::new(""), "", defaults);
                    self.check_settings_back(&text, Kind::Collection, defaults, &at);
                    self.files.push((path, text));
                }
            }
            Format::OpenCollection => {
                let mut value = oc_map::collection_value(&collection.name, defaults);
                // The format has no ignore list of its own: programs keep
                // theirs under `extensions`, as Butter does here.
                if let (Some(ignore), crate::yaml::Value::Map(entries)) = (&ignore, &mut value) {
                    let list = ignore
                        .iter()
                        .map(|p| crate::yaml::Value::str(p.as_str()))
                        .collect();
                    entries.push((
                        "extensions".to_owned(),
                        crate::yaml::Value::map([(
                            "butter",
                            crate::yaml::Value::map([("ignore", crate::yaml::Value::Seq(list))]),
                        )]),
                    ));
                }
                let text = oc_map::text(&value);
                self.check_settings_back(&text, Kind::Collection, defaults, &at);
                self.files.push((PathBuf::from(OPEN_COLLECTION_FILE), text));
            }
        }
    }

    /// Notes the settings in `bruno.json` that Butter doesn't use.
    fn bruno_json(&mut self) {
        let Ok(text) = fs::read_to_string(self.root().join(CONFIG_FILE)) else {
            return;
        };
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&text) else {
            return;
        };
        let mut other: Vec<&str> = map
            .keys()
            .map(String::as_str)
            .filter(|k| !["version", "name", "type", "ignore"].contains(k))
            .collect();
        // The same order whether or not JSON keys keep theirs.
        other.sort_unstable();
        if !other.is_empty() {
            self.report.add(
                Level::Skipped,
                format!(
                    "Settings in {CONFIG_FILE} that Butter doesn't use are left out: {}.",
                    other.join(", ")
                ),
                "",
            );
        }
    }

    fn folders(&mut self, items: &[Node]) {
        for item in items {
            match item {
                Node::Folder(folder) => {
                    self.folder(folder);
                    self.folders(&folder.items);
                }
                Node::Request(entry) => self.request(&entry.path, &entry.request),
            }
        }
    }

    fn folder(&mut self, folder: &Folder) {
        let from_file = folder.path.join(self.from().folder_file());
        let at = place(&from_file);
        let had_file = self.replace(from_file.clone());
        if had_file {
            match self.from() {
                Format::Bru => self.check_bru(&from_file, Kind::Settings),
                Format::Butter => self.check_butter(&from_file, Kind::Folder),
                Format::OpenCollection => self.check_yaml(&from_file, Kind::Folder),
            }
        }
        self.scripts_beside(&folder.path, "folder", &at);
        let inherit = Defaults {
            auth: Auth::Inherit,
            ..Defaults::default()
        };
        if !had_file && folder.defaults == inherit {
            return;
        }
        let path = folder.path.join(self.to.folder_file());
        let text = match self.to {
            Format::Butter => butter::write::folder(&folder.name, folder.seq, &folder.defaults),
            Format::Bru => {
                let start = new_folder_file(Format::Bru, &folder.name, folder.seq);
                self.bru_settings(&path, &folder.path, &start, &folder.defaults)
            }
            Format::OpenCollection => oc_map::text(&oc_map::folder_value(
                &folder.name,
                folder.seq,
                &folder.defaults,
            )),
        };
        self.check_folder_back(&text, folder, &at);
        self.files.push((path, text));
        self.write_scripts(&folder.path, "folder", scripts_of(&folder.defaults));
    }

    /// A `.bru` settings file holding `defaults`, starting from `start`.
    fn bru_settings(&self, path: &Path, dir: &Path, start: &str, defaults: &Defaults) -> String {
        match SettingsFile::written(self.root().join(path), dir, start) {
            Ok(mut file) => {
                file.set_defaults(defaults);
                file.text()
            }
            Err(_) => start.to_owned(),
        }
    }

    fn request(&mut self, path: &Path, request: &Request) {
        let at = place(path);
        self.replaced.push(path.to_path_buf());
        match self.from() {
            Format::Bru => self.check_bru(path, Kind::Request),
            Format::Butter => self.check_butter(path, Kind::Request),
            Format::OpenCollection => self.check_yaml(path, Kind::Request),
        }
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let stem = path
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned());
        self.scripts_beside(&dir, &stem, &at);
        let examples = self.examples(path, &at);
        let new_path = path.with_extension(self.to.extension());
        let text = match request_text(self.to, &self.root().join(&new_path), request) {
            Ok(text) => text,
            Err(err) => {
                self.report.add(
                    Level::Lost,
                    format!("The request couldn't be written: {err}."),
                    &at,
                );
                return;
            }
        };
        let back = match self.to {
            Format::Butter => super::parse_butter_request(&text, &stem).ok().map(|mut r| {
                r.script_pre_request.clone_from(&request.script_pre_request);
                r.script_post_response
                    .clone_from(&request.script_post_response);
                r.tests.clone_from(&request.tests);
                r
            }),
            Format::Bru => Document::parse(&text)
                .ok()
                .map(|doc| bru_map::request(&doc, &stem)),
            Format::OpenCollection => oc_map::parse(&text)
                .ok()
                .map(|doc| oc_map::request(&doc, &mut oc_map::Reader::new(), &stem)),
        };
        match back {
            Some(back) => {
                let differ = request_differences(&held_request(self.to, request), &back);
                if !differ.is_empty() {
                    self.lost_fields(&differ, &at);
                }
            }
            None => self.unreadable(&at),
        }
        let text = self.write_examples(&new_path, text, &examples, &at);
        self.files.push((new_path, text));
        self.write_scripts(
            &dir,
            &stem,
            [
                request.script_pre_request.as_ref(),
                request.script_post_response.as_ref(),
                request.tests.as_ref(),
            ],
        );
    }

    /// The examples of the request file at `path`, noting what they have
    /// that Butter doesn't read. The file beside a `.butter` file goes.
    fn examples(&mut self, path: &Path, at: &str) -> Vec<Example> {
        let mut at = at.to_owned();
        if self.from() == Format::Butter {
            let beside = path.with_extension(SUFFIX);
            if !self.replace(beside.clone()) {
                return Vec::new();
            }
            at = place(&beside);
            let text = fs::read_to_string(self.root().join(&beside)).unwrap_or_default();
            if has_comment(&normalize(&text).0) {
                self.report
                    .add(Level::Changed, "Comments aren't carried over.", &at);
            }
        }
        let read = RequestFile::open(self.root().join(path))
            .and_then(|file| Ok((file.examples()?, file.unknown_in_examples())));
        match read {
            Ok((examples, unknown)) => {
                if !unknown.is_empty() {
                    self.report.add(
                        Level::Lost,
                        format!(
                            "Parts of examples Butter doesn't read aren't carried over: {}.",
                            unknown.join(", ")
                        ),
                        &at,
                    );
                }
                examples
            }
            Err(err) => {
                self.report.add(
                    Level::Lost,
                    format!("The examples couldn't be read: {err}."),
                    &at,
                );
                Vec::new()
            }
        }
    }

    /// The text of the request file at `path` with `examples`, those of a
    /// `.butter` file in a file beside it.
    fn write_examples(
        &mut self,
        path: &Path,
        text: String,
        examples: &[Example],
        at: &str,
    ) -> String {
        if examples.is_empty() {
            return text;
        }
        let Ok(file) = RequestFile::unsaved(self.root().join(path), &text) else {
            return text;
        };
        let mut file = file.without_examples();
        let mut written = Vec::new();
        for example in examples {
            match file.insert_example(written.len(), example) {
                Ok(()) => written.push(example.clone()),
                Err(err) => self.report.add(
                    Level::Lost,
                    format!("The example {} isn't carried over: {err}.", example.name),
                    at,
                ),
            }
        }
        if file.examples().ok().as_ref() != Some(&written) {
            self.lost_fields(&["examples"], at);
        }
        if let Some(beside) = file.examples_text() {
            self.files.push((path.with_extension(SUFFIX), beside));
        }
        file.text().unwrap_or(text)
    }

    fn environments(&mut self) {
        for environment in &self.collection.environments {
            let old = self.collection.environment_file(&environment.name);
            let at = place(&old);
            self.replaced.push(old.clone());
            match self.from() {
                Format::Bru => self.check_bru(&old, Kind::Environment),
                Format::Butter => self.check_butter(&old, Kind::Environment),
                Format::OpenCollection => self.check_yaml(&old, Kind::Environment),
            }
            let path = old.with_extension(self.to.extension());
            let text = environment_text(self.to, &self.root().join(&path), environment);
            let back = read_environment(self.to, &text, &environment.name);
            if back.as_ref() != Some(environment) {
                match back {
                    Some(_) => self.lost_fields(&["variables or color"], &at),
                    None => self.unreadable(&at),
                }
            }
            self.files.push((path, text));
        }
    }

    fn lost_fields(&mut self, fields: &[&str], at: &str) {
        self.report.add(
            Level::Lost,
            format!(
                "Not carried over as it is: {}. {} can't hold it as written.",
                fields.join(", "),
                format_name(self.to)
            ),
            at,
        );
    }

    fn descriptions_lost(&mut self, what: &str, at: &str) {
        self.report.add(
            Level::Lost,
            format!("Descriptions of {what} aren't carried over."),
            at,
        );
    }

    fn unreadable(&mut self, at: &str) {
        self.report
            .add(Level::Lost, "The converted file couldn't be read back.", at);
    }

    fn check_settings_back(&mut self, text: &str, kind: Kind, defaults: &Defaults, at: &str) {
        let back = read_settings(self.to, text, kind);
        match back {
            Some(back) => {
                let held = held_defaults(self.to, defaults);
                if back != held {
                    let differ = defaults_differences(&held, &back);
                    self.lost_fields(&differ, at);
                }
            }
            None => self.unreadable(at),
        }
    }

    fn check_folder_back(&mut self, text: &str, folder: &Folder, at: &str) {
        let meta = match self.to {
            Format::Butter => toml_edit::Document::parse(text.to_owned()).ok().map(|doc| {
                let mut reader = butter_map::Reader::new(doc.raw());
                butter_map::folder_meta(&doc, &mut reader)
            }),
            Format::Bru => Document::parse(text).ok().map(|d| bru_map::folder_meta(&d)),
            Format::OpenCollection => oc_map::parse(text)
                .ok()
                .map(|d| oc_map::folder_meta(&d, &mut oc_map::Reader::new())),
        };
        if let Some((name, seq)) = meta {
            let name = name.filter(|n| !n.trim().is_empty());
            let dir_name = folder
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            if name.or(dir_name).as_deref() != Some(folder.name.as_str()) || seq != folder.seq {
                self.lost_fields(&["name"], at);
            }
        }
        self.check_settings_back(text, Kind::Folder, &folder.defaults, at);
    }

    /// Notes what a `.bru` file has that the model doesn't: blocks of
    /// another body or auth than the one used, and blocks Butter doesn't
    /// know.
    fn check_bru(&mut self, path: &Path, kind: Kind) {
        let Ok(text) = fs::read_to_string(self.root().join(path)) else {
            return;
        };
        let Ok(doc) = Document::parse(&text) else {
            return;
        };
        let at = place(path);
        let (body_mode, auth_mode) = match kind {
            Kind::Request => bru_map::method_block(&doc)
                .and_then(|(_, b)| b.as_dict())
                .map_or_default(|d| {
                    (
                        d.get("body").unwrap_or("none").to_owned(),
                        d.get("auth").unwrap_or("none").to_owned(),
                    )
                }),
            _ => (
                String::new(),
                doc.block("auth")
                    .and_then(|b| b.as_dict())
                    .and_then(|d| d.get("mode"))
                    .unwrap_or(if path.parent() == Some(Path::new("")) {
                        "none"
                    } else {
                        "inherit"
                    })
                    .to_owned(),
            ),
        };
        let used_body = body_blocks(&body_mode);
        let mut unused = Vec::new();
        let mut unknown = Vec::new();
        for block in doc.blocks() {
            let name = block.name();
            let known = known_bru_block(kind, name);
            if known {
                continue;
            }
            if let Some(mode) = name.strip_prefix("auth:") {
                if mode != auth_mode {
                    unused.push(name.to_owned());
                }
                continue;
            }
            if kind == Kind::Request && name.starts_with("body:") {
                if !used_body.contains(&name) {
                    unused.push(name.to_owned());
                }
                continue;
            }
            unknown.push(name.to_owned());
        }
        // Descriptions Butter keeps in the file but doesn't read.
        let described = |block: &str| {
            let dict = doc.block(block).and_then(|b| b.as_dict());
            dict.is_some_and(|d| d.entries().any(|e| !e.description().is_empty()))
        };
        if kind == Kind::Environment && described("vars") {
            self.descriptions_lost("environment variables", &at);
        }
        if used_body.contains(&"body:file") && described("body:file") {
            self.descriptions_lost("body files", &at);
        }
        if !unused.is_empty() {
            self.report.add(
                Level::Skipped,
                format!(
                    "Settings that aren't used, for another body or auth than the one chosen, are left out: {}.",
                    unused.join(", ")
                ),
                &at,
            );
        }
        if !unknown.is_empty() {
            self.report.add(
                Level::Lost,
                format!(
                    "Blocks Butter doesn't read aren't carried over: {}.",
                    unknown.join(", ")
                ),
                &at,
            );
        }
    }

    /// Notes what a `.butter` file has that the model doesn't: keys Butter
    /// doesn't read, and comments.
    fn check_butter(&mut self, path: &Path, kind: Kind) {
        let Ok(text) = fs::read_to_string(self.root().join(path)) else {
            return;
        };
        let (text, _) = normalize(&text);
        let at = place(path);
        if has_comment(&text) {
            let message = if self.to == Format::Bru {
                "Comments aren't carried over: .bru files have no place for them."
            } else {
                "Comments aren't carried over."
            };
            self.report.add(Level::Changed, message, &at);
        }
        let Ok(doc) = toml_edit::Document::parse(text) else {
            return;
        };
        let known: &[&str] = match kind {
            Kind::Request => &[
                "format",
                "name",
                "order",
                "tags",
                "method",
                "url",
                "params",
                "path_params",
                "headers",
                "vars",
                "captures",
                "assertions",
                "settings",
                "docs",
                "body",
                "auth",
            ],
            Kind::Folder | Kind::Settings => &[
                "format",
                "name",
                "order",
                "specification",
                "specification_environment",
                "headers",
                "auth",
                "vars",
                "captures",
                "docs",
            ],
            Kind::Collection => &[
                "format",
                "name",
                "ignore",
                "specification",
                "specification_environment",
                "headers",
                "auth",
                "vars",
                "captures",
                "docs",
            ],
            Kind::Environment => &["format", "vars", "secrets", "color"],
        };
        let unknown: Vec<&str> = doc
            .as_table()
            .iter()
            .map(|(k, _)| k)
            .filter(|k| !known.contains(k))
            .collect();
        if !unknown.is_empty() {
            self.report.add(
                Level::Lost,
                format!(
                    "Keys Butter doesn't read aren't carried over: {}.",
                    unknown.join(", ")
                ),
                &at,
            );
        }
    }
}

impl Planner<'_> {
    /// Notes what an OpenCollection file has that the model doesn't: keys
    /// Butter doesn't read, the settings of another auth or body than the
    /// one used, and comments.
    fn check_yaml(&mut self, path: &Path, kind: Kind) {
        let Ok(text) = fs::read_to_string(self.root().join(path)) else {
            return;
        };
        let Ok(doc) = oc_map::parse(&text) else {
            return;
        };
        let at = place(path);
        if text.lines().any(|l| l.trim_start().starts_with('#')) || text.contains(" #") {
            self.report
                .add(Level::Changed, "Comments aren't carried over.", &at);
        }
        let known: &[&str] = match kind {
            Kind::Request => &[
                "info", "http", "graphql", "runtime", "settings", "docs", "examples",
            ],
            Kind::Folder | Kind::Settings => &["info", "request", "docs"],
            Kind::Collection => &[
                "opencollection",
                "info",
                "request",
                "docs",
                "bundled",
                "extensions",
            ],
            Kind::Environment => &["name", "color", "variables"],
        };
        // Descriptions Butter keeps in the file but doesn't read.
        let described = |path: &[&str]| {
            doc.get(path)
                .is_some_and(|l| l.items().any(|i| i.get("description").is_some()))
        };
        if kind == Kind::Environment && described(&["variables"]) {
            self.descriptions_lost("environment variables", &at);
        }
        let body = doc.get(&["http", "body", "type"] as &[&str]);
        if body.and_then(|t| t.as_str()) == Some("file") && described(&["http", "body", "data"]) {
            self.descriptions_lost("body files", &at);
        }
        let mut unknown: Vec<String> = doc
            .root()
            .entries()
            .map(|(k, _)| k)
            .filter(|k| !known.contains(k))
            .map(str::to_owned)
            .collect();
        // Within what Butter reads, the parts it doesn't.
        let inner: &[(&[&str], &[&str])] = match kind {
            Kind::Request => &[
                (&["info"], &["name", "type", "seq", "tags"]),
                (
                    &["http"],
                    &["method", "url", "headers", "params", "body", "auth"],
                ),
                (
                    &["graphql"],
                    &["method", "url", "headers", "params", "body", "auth"],
                ),
                (
                    &["runtime"],
                    &["variables", "scripts", "assertions", "actions", "auth"],
                ),
            ],
            Kind::Folder | Kind::Settings | Kind::Collection => &[
                (&["info"], &["name", "type", "seq", "tags", "version"]),
                (
                    &["request"],
                    &["headers", "auth", "variables", "actions", "scripts"],
                ),
            ],
            Kind::Environment => &[],
        };
        for (path, keys) in inner {
            if let Some(node) = doc.get(*path) {
                for (key, _) in node.entries() {
                    if !keys.contains(&key) {
                        unknown.push(format!("{}.{key}", path.join(".")));
                    }
                }
            }
        }
        if !unknown.is_empty() {
            self.report.add(
                Level::Lost,
                format!(
                    "Settings Butter doesn't read aren't carried over: {}.",
                    unknown.join(", ")
                ),
                &at,
            );
        }
    }
}

/// `text` with its first letter capitalized, to start a sentence.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_default(|c| c.to_uppercase().chain(chars).collect())
}

/// What a file is, for the blocks or keys it can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Request,
    /// A `.bru` folder or collection settings file.
    Settings,
    Folder,
    Collection,
    Environment,
}

/// Whether Butter reads a `.bru` block in a file of this kind. Body and
/// auth blocks are told apart by the mode chosen.
fn known_bru_block(kind: Kind, name: &str) -> bool {
    match kind {
        Kind::Request => {
            bru_map::METHOD_BLOCKS.contains(&name)
                || [
                    "meta",
                    "params:query",
                    "params:path",
                    "headers",
                    "vars:pre-request",
                    "vars:post-response",
                    "assert",
                    "script:pre-request",
                    "script:post-response",
                    "tests",
                    "docs",
                    "settings",
                    "example",
                ]
                .contains(&name)
        }
        Kind::Settings | Kind::Folder | Kind::Collection => [
            "meta",
            "headers",
            "auth",
            "vars:pre-request",
            "vars:post-response",
            "script:pre-request",
            "script:post-response",
            "tests",
            "docs",
        ]
        .contains(&name),
        Kind::Environment => ["vars", "vars:secret"].contains(&name),
    }
}

/// The `.bru` body blocks a body mode reads.
fn body_blocks(mode: &str) -> &'static [&'static str] {
    match mode {
        "json" => &["body:json"],
        "text" => &["body:text"],
        "xml" => &["body:xml"],
        "sparql" => &["body:sparql"],
        "formUrlEncoded" => &["body:form-urlencoded"],
        "multipartForm" => &["body:multipart-form"],
        "graphql" => &["body:graphql", "body:graphql:vars"],
        "file" => &["body:file"],
        _ => &[],
    }
}

fn scripts_of(defaults: &Defaults) -> [Option<&String>; 3] {
    [
        defaults.script_pre_request.as_ref(),
        defaults.script_post_response.as_ref(),
        defaults.tests.as_ref(),
    ]
}

/// `line` put after the `name = …` line of a new `.butter` file.
fn insert_after_name(text: &str, line: &str) -> String {
    let mut out = String::with_capacity(text.len() + line.len() + 1);
    let mut done = false;
    for l in text.split_inclusive('\n') {
        out.push_str(l);
        if !done && l.starts_with("name = ") {
            out.push_str(line);
            out.push('\n');
            done = true;
        }
    }
    if !done {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A request's file text in `format`. `path` is only for errors.
pub(super) fn request_text(
    format: Format,
    path: &Path,
    request: &Request,
) -> Result<String, super::FileError> {
    Ok(match format {
        Format::Butter => butter::write::request(request),
        Format::Bru => {
            // Starts from the file a new request gets, then makes it hold
            // the request, so it is laid out as any other.
            let mut doc = Document::new();
            let mut meta = crate::bru::Block::dict("meta");
            if let Some(dict) = meta.as_dict_mut() {
                dict.set("name", &request.name);
                dict.set("type", "http");
                if let Some(seq) = request.seq {
                    dict.set("seq", &seq.to_string());
                }
            }
            doc.push_block(meta);
            let mut get = crate::bru::Block::dict("get");
            if let Some(dict) = get.as_dict_mut() {
                dict.set("url", "");
                dict.set("body", "none");
                dict.set("auth", "inherit");
            }
            doc.push_block(get);
            let mut file = RequestFile::unsaved(path.to_path_buf(), &doc.to_string())?;
            file.set_request(request);
            file.doc.to_string()
        }
        Format::OpenCollection => oc_map::text(&oc_map::request_value(request)),
    })
}

fn environment_text(format: Format, path: &Path, environment: &Environment) -> String {
    match format {
        Format::Butter => butter::write::environment(environment),
        Format::Bru => match EnvironmentFile::unsaved(path.to_path_buf(), "") {
            Ok(mut file) => {
                file.set_environment(environment);
                file.text()
            }
            Err(_) => String::new(),
        },
        Format::OpenCollection => oc_map::text(&oc_map::environment_value(environment)),
    }
}

fn read_environment(format: Format, text: &str, name: &str) -> Option<Environment> {
    match format {
        Format::Butter => {
            let doc = toml_edit::Document::parse(text.to_owned()).ok()?;
            let mut reader = butter_map::Reader::new(doc.raw());
            Some(butter_map::environment(&doc, &mut reader, name))
        }
        Format::Bru => Some(bru_map::environment(&Document::parse(text).ok()?, name)),
        Format::OpenCollection => Some(oc_map::environment(
            &oc_map::parse(text).ok()?,
            &mut oc_map::Reader::new(),
            name,
        )),
    }
}

/// The settings a folder or collection file holds, scripts aside (those
/// are in files of their own in Butter's format, and checked there).
fn read_settings(format: Format, text: &str, kind: Kind) -> Option<Defaults> {
    let collection = kind == Kind::Collection;
    match format {
        Format::Butter => {
            let doc = toml_edit::Document::parse(text.to_owned()).ok()?;
            let mut reader = butter_map::Reader::new(doc.raw());
            let auth = if collection {
                Auth::None
            } else {
                Auth::Inherit
            };
            Some(butter_map::defaults(&doc, &mut reader, auth))
        }
        Format::Bru => Some(bru_map::defaults(
            &Document::parse(text).ok()?,
            if collection { "none" } else { "inherit" },
        )),
        Format::OpenCollection => Some(oc_map::defaults(
            &oc_map::parse(text).ok()?,
            &mut oc_map::Reader::new(),
            if collection {
                Auth::None
            } else {
                Auth::Inherit
            },
        )),
    }
    .map(|mut d| {
        if format == Format::Butter {
            // Read back from the files written beside it.
            d.script_pre_request = None;
            d.script_post_response = None;
            d.tests = None;
        }
        d
    })
}

/// The fields of a request that differ, by the names a user knows them by.
/// What a parameter is for, as formats with room only for a description
/// keep it.
fn hold(lists: &mut [&mut Vec<KeyValue>]) {
    for pair in lists.iter_mut().flat_map(|list| list.iter_mut()) {
        pair.about = About::from_text(&pair.about.as_text());
    }
}

/// `request` as a file of `format` can hold it.
fn held_request(format: Format, request: &Request) -> Request {
    let mut held = request.clone();
    if format != Format::Butter {
        hold(&mut [
            &mut held.query,
            &mut held.path_params,
            &mut held.headers,
            &mut held.vars_pre_request,
            &mut held.vars_post_response,
            &mut held.assertions,
        ]);
        match &mut held.body {
            Body::Form(fields) => hold(&mut [fields]),
            Body::Multipart(parts) => {
                for part in parts {
                    part.about = About::from_text(&part.about.as_text());
                }
            }
            _ => {}
        }
    }
    held
}

fn held_defaults(format: Format, defaults: &Defaults) -> Defaults {
    let mut held = defaults.clone();
    if format != Format::Butter {
        hold(&mut [
            &mut held.headers,
            &mut held.vars_pre_request,
            &mut held.vars_post_response,
        ]);
    }
    held
}

fn request_differences(a: &Request, b: &Request) -> Vec<&'static str> {
    let fields: [(&str, bool); 18] = [
        ("name", a.name == b.name),
        ("kind", a.kind == b.kind),
        ("order", a.seq == b.seq),
        ("method", a.method == b.method),
        ("URL", a.url == b.url),
        ("query parameters", a.query == b.query),
        ("path parameters", a.path_params == b.path_params),
        ("headers", a.headers == b.headers),
        ("body", a.body == b.body),
        ("auth", a.auth == b.auth),
        ("variables", a.vars_pre_request == b.vars_pre_request),
        (
            "captured values",
            a.vars_post_response == b.vars_post_response,
        ),
        ("assertions", a.assertions == b.assertions),
        (
            "pre-request script",
            a.script_pre_request == b.script_pre_request,
        ),
        (
            "post-response script",
            a.script_post_response == b.script_post_response,
        ),
        ("tests", a.tests == b.tests),
        ("docs", a.docs == b.docs),
        ("settings", a.settings == b.settings),
    ];
    fields
        .into_iter()
        .filter(|(_, same)| !same)
        .map(|(name, _)| name)
        .collect()
}

fn defaults_differences(a: &Defaults, b: &Defaults) -> Vec<&'static str> {
    let fields: [(&str, bool); 8] = [
        ("headers", a.headers == b.headers),
        ("auth", a.auth == b.auth),
        ("variables", a.vars_pre_request == b.vars_pre_request),
        (
            "captured values",
            a.vars_post_response == b.vars_post_response,
        ),
        (
            "pre-request script",
            a.script_pre_request == b.script_pre_request,
        ),
        (
            "post-response script",
            a.script_post_response == b.script_post_response,
        ),
        ("tests", a.tests == b.tests),
        ("docs", a.docs == b.docs),
    ];
    fields
        .into_iter()
        .filter(|(_, same)| !same)
        .map(|(name, _)| name)
        .collect()
}

/// Whether TOML text has a comment: a `#` outside every string.
fn has_comment(text: &str) -> bool {
    #[derive(PartialEq)]
    enum In {
        Code,
        Basic,
        Literal,
        MultiBasic,
        MultiLiteral,
    }
    let bytes = text.as_bytes();
    let mut state = In::Code;
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        match state {
            In::Code => {
                if rest.starts_with(b"\"\"\"") {
                    state = In::MultiBasic;
                    i += 3;
                    continue;
                }
                if rest.starts_with(b"'''") {
                    state = In::MultiLiteral;
                    i += 3;
                    continue;
                }
                match bytes[i] {
                    b'#' => return true,
                    b'"' => state = In::Basic,
                    b'\'' => state = In::Literal,
                    _ => {}
                }
            }
            In::Basic => match bytes[i] {
                b'\\' => i += 1,
                b'"' | b'\n' => state = In::Code,
                _ => {}
            },
            In::Literal => {
                if matches!(bytes[i], b'\'' | b'\n') {
                    state = In::Code;
                }
            }
            In::MultiBasic => {
                if bytes[i] == b'\\' {
                    i += 1;
                } else if rest.starts_with(b"\"\"\"") {
                    // Up to two more quotes can end the string's content.
                    let mut end = 3;
                    while end < 5 && rest.get(end) == Some(&b'"') {
                        end += 1;
                    }
                    state = In::Code;
                    i += end;
                    continue;
                }
            }
            In::MultiLiteral => {
                if rest.starts_with(b"'''") {
                    let mut end = 3;
                    while end < 5 && rest.get(end) == Some(&b'\'') {
                        end += 1;
                    }
                    state = In::Code;
                    i += end;
                    continue;
                }
            }
        }
        i += 1;
    }
    false
}

impl Conversion {
    /// The new files, relative to [`Conversion::target`].
    pub fn written(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|(p, _)| p.as_path())
    }

    /// The files they replace, relative to [`Conversion::source`].
    pub fn replaced(&self) -> &[PathBuf] {
        &self.replaced
    }

    /// Other files copied into the new folder.
    pub fn copied(&self) -> &[PathBuf] {
        &self.copied
    }

    /// Whether the collection is converted where it is.
    pub fn in_place(&self) -> bool {
        self.source == self.target
    }

    /// Writes the converted collection. In place, the new files are
    /// written first and the old ones removed after, so a failure leaves
    /// the collection as it was. Into a new folder, the other files are
    /// copied along and the secret values copied from `from` to `to`; the
    /// old collection is left as it is.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be written (nothing is left
    /// changed), or an old file can't be removed afterwards.
    pub fn apply(
        &self,
        from: &dyn SecretStore,
        to: &dyn SecretStore,
    ) -> Result<Converted, ConvertError> {
        let mut done = Converted::default();
        let fresh = !self.in_place();
        if fresh {
            fs::create_dir_all(&self.target).map_err(|source| ConvertError::Io {
                path: self.target.clone(),
                source,
            })?;
        }
        let undo = |written: &[PathBuf]| {
            if fresh {
                let _ = fs::remove_dir_all(&self.target);
            } else {
                for path in written.iter().rev() {
                    let _ = fs::remove_file(self.target.join(path));
                }
            }
        };
        let mut written = Vec::new();
        for rel in &self.copied {
            let to = self.target.join(rel);
            let result = to
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| fs::copy(self.source.join(rel), &to).map(drop));
            if let Err(source) = result {
                undo(&written);
                return Err(ConvertError::Io { path: to, source });
            }
            done.copied += 1;
        }
        for (rel, text) in &self.files {
            let path = self.target.join(rel);
            let result = path
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| {
                    if path.exists() {
                        Err(io::Error::from(io::ErrorKind::AlreadyExists))
                    } else {
                        write_atomically(&path, text)
                    }
                });
            if let Err(source) = result {
                undo(&written);
                return Err(ConvertError::Io { path, source });
            }
            written.push(rel.clone());
        }
        done.written = written.len();
        // The collection works without them.
        if let Ok(converted) = Collection::open(&self.target) {
            for (dir, link) in &self.specifications {
                let _ = match link {
                    Link::File(file) => specification::remember(&converted, dir, file),
                    Link::Address(from) => specification::address::remember_address(
                        &converted,
                        dir,
                        &from.text,
                        from.follows.as_deref(),
                    ),
                };
            }
        }
        if fresh {
            for (environment, name) in &self.secrets {
                match from.get(environment, name) {
                    Ok(Some(value)) => match to.set(environment, name, &value) {
                        Ok(()) => done.secrets += 1,
                        Err(err) => done.unstored.push((environment.clone(), name.clone(), err)),
                    },
                    Ok(None) => {}
                    Err(err) => done.unstored.push((environment.clone(), name.clone(), err)),
                }
            }
            done.replaced = self.replaced.len();
            return Ok(done);
        }
        let mut left = Vec::new();
        let mut first = None;
        for rel in &self.replaced {
            if let Err(err) = fs::remove_file(self.source.join(rel))
                && err.kind() != io::ErrorKind::NotFound
            {
                left.push(rel.clone());
                first.get_or_insert(err);
                continue;
            }
            done.replaced += 1;
        }
        match first {
            Some(source) => Err(ConvertError::Unfinished { left, source }),
            None => Ok(done),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_are_found_outside_strings_only() {
        assert!(has_comment("# top\nname = \"a\"\n"));
        assert!(has_comment("name = \"a\" # after\n"));
        assert!(!has_comment("url = \"https://x.test/#frag\"\n"));
        assert!(!has_comment("a = 'it#s'\n"));
        assert!(!has_comment("docs = \"\"\"\n# Heading\n\"\"\"\n"));
        assert!(!has_comment("docs = '''\n# Heading\n'''\n"));
        assert!(has_comment("docs = \"\"\"\nx\"\"\" # then\n"));
        assert!(!has_comment("a = \"\\\"#\"\n"));
    }

    #[test]
    fn ignore_goes_after_the_name() {
        assert_eq!(
            insert_after_name("format = 1\nname = \"A\"\n\n[auth]\n", "ignore = [\"x\"]"),
            "format = 1\nname = \"A\"\nignore = [\"x\"]\n\n[auth]\n"
        );
    }
}
