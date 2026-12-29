//! Collections: a folder of requests, sub-folders and environments.
//!
//! Three formats are read: Butter's own `.butter` files (a folder with a
//! `collection.butter`), `.bru` files (a folder with a `bruno.json`) and
//! OpenCollection YAML files (a folder with an `opencollection.yml`). All
//! give the same model, so nothing above this module cares which it is.
//!
//! [`Collection::open`] reads a whole collection folder. A file that can't be
//! read doesn't stop the rest from loading: it is reported in
//! [`Collection::problems`] instead, so one broken file never hides a whole
//! collection.

mod add;
mod apply;
mod bru_map;
mod butter_map;
mod convert;
mod edit;
mod env_file;
mod environments;
mod examples;
pub(crate) mod oc_map;
pub(crate) mod request_file;
mod settings_file;
mod sync;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

pub use add::{Added, ImportSettings, Synced};
pub use convert::{Conversion, ConvertError, Converted, format_name};
pub use edit::{EditError, Kind, file_stem};

/// Reads a request from `.butter` text, as [`crate::butter::write::request`]
/// writes it.
///
/// # Errors
///
/// Returns why the text isn't valid TOML.
pub fn parse_butter_request(text: &str, fallback_name: &str) -> Result<Request, String> {
    let parsed = toml_edit::Document::parse(text.to_owned()).map_err(|e| e.to_string())?;
    let mut reader = butter_map::Reader::new(parsed.raw());
    Ok(butter_map::request(&parsed, &mut reader, fallback_name))
}
/// The request in `text`, read as the file at `path` would be: `.bru` for
/// a `.bru` file, Butter's format otherwise. Scripts kept in files beside a
/// `.butter` file aren't part of it.
///
/// # Errors
///
/// Returns why the text can't be read.
pub fn read_request(path: &Path, text: &str) -> Result<Request, FileError> {
    RequestFile::unsaved(path.to_path_buf(), text).map(|file| file.request())
}

/// Adds a tag to a list: trimmed, and only once, compared without case.
pub(crate) fn push_tag(tags: &mut Vec<String>, tag: &str) {
    let tag = tag.trim();
    if !tag.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
        tags.push(tag.to_owned());
    }
}

/// Tags as typed: separated by commas or spaces.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for tag in text.split([',', ' ', '\t', '\n']) {
        push_tag(&mut tags, tag);
    }
    tags
}

/// The text of the file at `path` once it holds `request`, starting from
/// `text`: only the parts that differ are rewritten, as saving does.
/// Scripts kept in files beside a `.butter` file aren't written.
///
/// # Errors
///
/// Returns why `text` can't be read, or can't be changed safely.
pub fn write_request(path: &Path, text: &str, request: &Request) -> Result<String, FileError> {
    let mut file = RequestFile::unsaved(path.to_path_buf(), text)?;
    file.set_request(request);
    file.text()
}

/// The text of the environment file at `path` once `change` is made to its
/// environment, starting from `text`: only the parts that differ are
/// rewritten, as saving does, and secrets' values are left out.
///
/// # Errors
///
/// Returns why `text` can't be read.
pub fn rewrite_environment(
    path: &Path,
    text: &str,
    change: impl FnOnce(&mut Environment),
) -> Result<String, FileError> {
    let mut file = EnvironmentFile::unsaved(path.to_path_buf(), text)?;
    let mut environment = file.environment();
    change(&mut environment);
    file.set_environment(&environment);
    Ok(file.text())
}

/// Whether `path`, relative to a collection, is one of its environment
/// files.
pub fn is_environment_file(path: &Path) -> bool {
    let mut parts = path.components();
    parts
        .next()
        .is_some_and(|c| c.as_os_str() == ENVIRONMENTS_DIR)
        && parts.next().is_some()
        && parts.next().is_none()
        && path
            .extension()
            .is_some_and(|e| e == "butter" || e == "bru")
}

/// The folder of a collection's environment files.
pub fn environments_dir(root: &Path) -> PathBuf {
    root.join(ENVIRONMENTS_DIR)
}

pub use env_file::EnvironmentFile;
pub use examples::ExampleSummary;
pub use request_file::{FileError, RequestFile};
pub use settings_file::SettingsFile;

use crate::bru::Document;
use crate::butter::{FORMAT_VERSION, normalize, syntax_error};
use crate::model::{Auth, Defaults, Environment, Request};
use crate::secrets::LOCAL_DIR;

/// The file that marks a folder as a `.bru` collection.
pub const CONFIG_FILE: &str = "bruno.json";
/// The file that marks a folder as an OpenCollection collection, and holds
/// its settings.
pub const OPEN_COLLECTION_FILE: &str = "opencollection.yml";
/// The folder that holds environments.
const ENVIRONMENTS_DIR: &str = "environments";

/// The file format of a collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Butter's own TOML format, `.butter` files.
    Butter,
    /// `.bru` files.
    Bru,
    /// OpenCollection YAML, `.yml` files.
    OpenCollection,
}

impl Format {
    /// The file that marks a collection folder.
    pub fn marker(self) -> &'static str {
        match self {
            Format::Butter => "collection.butter",
            Format::Bru => CONFIG_FILE,
            Format::OpenCollection => OPEN_COLLECTION_FILE,
        }
    }

    /// The extension of request, folder and environment files.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Butter => crate::butter::EXTENSION,
            Format::Bru => "bru",
            Format::OpenCollection => "yml",
        }
    }

    /// The file with settings for the whole collection.
    pub fn collection_file(self) -> &'static str {
        match self {
            Format::Butter => "collection.butter",
            Format::Bru => "collection.bru",
            Format::OpenCollection => OPEN_COLLECTION_FILE,
        }
    }

    /// A folder's settings file.
    pub fn folder_file(self) -> &'static str {
        match self {
            Format::Butter => "folder.butter",
            Format::Bru => "folder.bru",
            Format::OpenCollection => "folder.yml",
        }
    }

    /// The format of the collection in `dir`, if `dir` is one. A folder with
    /// more than one marker is read as a Butter collection, then as `.bru`.
    pub fn of(dir: &Path) -> Option<Self> {
        [Format::Butter, Format::Bru, Format::OpenCollection]
            .into_iter()
            .find(|f| dir.join(f.marker()).is_file())
    }
}

/// A collection loaded from disk.
#[derive(Debug, Clone)]
pub struct Collection {
    /// The collection folder.
    pub root: PathBuf,
    pub format: Format,
    pub name: String,
    /// Settings from the collection file that apply to every request.
    pub defaults: Defaults,
    /// Folders and requests at the top level, in display order.
    pub items: Vec<Node>,
    /// Environments, sorted by name.
    pub environments: Vec<Environment>,
    /// Files that couldn't be loaded, or were loaded with something missing.
    pub problems: Vec<Problem>,
    /// OpenCollection files that were read in full but can't be edited in
    /// place, because they use YAML Butter doesn't write (such as anchors),
    /// each with the reason. Saving one is refused and leaves it as it is.
    pub read_only: Vec<Problem>,
}

/// An entry in the collection tree.
#[derive(Debug, Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "most of a collection is requests, so boxing them saves nothing"
)]
pub enum Node {
    Folder(Folder),
    Request(RequestEntry),
}

/// A folder of requests and sub-folders.
#[derive(Debug, Clone)]
pub struct Folder {
    /// The folder's path, relative to the collection root.
    pub path: PathBuf,
    pub name: String,
    pub seq: Option<u32>,
    /// Settings from the folder's settings file that apply to the requests inside.
    pub defaults: Defaults,
    /// Sub-folders first, then requests, each in display order.
    pub items: Vec<Node>,
}

/// A request and the file it came from.
#[derive(Debug, Clone)]
pub struct RequestEntry {
    /// The file's path, relative to the collection root.
    pub path: PathBuf,
    pub request: Request,
    /// Its examples, in order. [`RequestFile::examples`] reads them whole.
    pub examples: Vec<ExampleSummary>,
    /// Why the file can't be edited in place, when it can't: see
    /// [`Collection::read_only`].
    pub read_only: Option<String>,
}

/// Something wrong with one file of a collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The file, relative to the collection root.
    pub path: PathBuf,
    /// The line the problem is on, when known.
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}:{line}: {}", self.path.display(), self.message),
            None => write!(f, "{}: {}", self.path.display(), self.message),
        }
    }
}

/// Why a collection couldn't be opened at all.
#[derive(Debug)]
pub enum OpenError {
    /// The folder has no collection file.
    NotACollection {
        path: PathBuf,
    },
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The collection file isn't valid.
    Config {
        path: PathBuf,
        message: String,
    },
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NotACollection { path } => write!(
                f,
                "{} is not a collection: it has no {}, {} or {} file",
                path.display(),
                Format::Butter.marker(),
                Format::Bru.marker(),
                Format::OpenCollection.marker()
            ),
            OpenError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            OpenError::Config { path, message } => write!(f, "{}: {message}", path.display()),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            OpenError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The parts of `bruno.json` Butter uses. Other fields are left alone.
#[derive(Debug, Deserialize)]
struct BruConfig {
    name: Option<String>,
    ignore: Option<Vec<String>>,
}

fn default_ignore() -> Vec<String> {
    vec!["node_modules".to_owned(), ".git".to_owned()]
}

/// A parsed settings, request or environment file.
enum Parsed {
    Bru(Document),
    Butter(toml_edit::Document<String>),
    Yaml(crate::yaml::Document),
}

/// A collection's name, ignore list and defaults, from its collection file.
type Settings = (Option<String>, Option<Vec<String>>, Defaults);

impl Collection {
    /// The collection folder holding `path`: the nearest folder, starting at
    /// `path` itself (or its folder, for a file) and going up, that has a
    /// collection file.
    pub fn find_root(path: &Path) -> Option<PathBuf> {
        let start = if path.is_file() { path.parent()? } else { path };
        start
            .ancestors()
            .find(|dir| Format::of(dir).is_some())
            .map(Path::to_path_buf)
    }

    /// Reads the collection in `root`.
    ///
    /// # Errors
    ///
    /// Returns an error when `root` isn't a collection or its collection file
    /// can't be used. Problems with individual files are not errors: they are
    /// listed in [`Collection::problems`].
    pub fn open(root: impl AsRef<Path>) -> Result<Self, OpenError> {
        let root = root.as_ref().to_path_buf();
        let Some(format) = Format::of(&root) else {
            return Err(OpenError::NotACollection { path: root });
        };
        let mut loader = Loader::new(&root, format);
        let (name, ignore, mut defaults) = loader.settings()?;
        loader.ignore = ignore
            .unwrap_or_else(default_ignore)
            .iter()
            .map(|p| p.trim_matches('/').to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        loader.attach_scripts(Path::new(""), "collection", &mut defaults);

        let items = loader.folder_items(Path::new(""));
        let environments = loader.environments();
        let name = name_or_folder(name, &root);
        let problems = loader.problems;
        let read_only = loader.read_only;
        Ok(Self {
            root,
            format,
            name,
            defaults,
            items,
            environments,
            problems,
            read_only,
        })
    }

    /// The name [`Collection::open`] would give the collection in `root`,
    /// found without reading its requests. `None` when `root` isn't a
    /// collection or its collection file can't be used.
    pub fn name_of(root: &Path) -> Option<String> {
        let (name, ..) = Loader::new(root, Format::of(root)?).settings().ok()?;
        Some(name_or_folder(name, root))
    }

    /// Every request with the folders it is in, depth first, in display order.
    pub fn requests(&self) -> Vec<(Vec<&Folder>, &RequestEntry)> {
        fn walk<'a>(
            items: &'a [Node],
            parents: &mut Vec<&'a Folder>,
            out: &mut Vec<(Vec<&'a Folder>, &'a RequestEntry)>,
        ) {
            for item in items {
                match item {
                    Node::Folder(folder) => {
                        parents.push(folder);
                        walk(&folder.items, parents, out);
                        parents.pop();
                    }
                    Node::Request(entry) => out.push((parents.clone(), entry)),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut Vec::new(), &mut out);
        out
    }

    /// The folders a file at `path` (relative to the root) is in, outer
    /// first. The file needn't exist yet, so a new request can be prepared
    /// with its folders' settings.
    pub fn folders_of(&self, path: &Path) -> Vec<&Folder> {
        let mut chain = Vec::new();
        let mut items = &self.items;
        loop {
            let inner = items.iter().find_map(|node| match node {
                Node::Folder(folder) if path.starts_with(&folder.path) => Some(folder),
                _ => None,
            });
            match inner {
                Some(folder) => {
                    chain.push(folder);
                    items = &folder.items;
                }
                None => return chain,
            }
        }
    }

    /// The environment with this name, ignoring letter case.
    pub fn environment(&self, name: &str) -> Option<&Environment> {
        self.environments
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }
}

/// A collection's name: the one its collection file gives, else its folder's.
fn name_or_folder(name: Option<String>, root: &Path) -> String {
    name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
        root.file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned())
    })
}

fn read_bru_config(root: &Path) -> Result<BruConfig, OpenError> {
    let path = root.join(CONFIG_FILE);
    let text = fs::read_to_string(&path).map_err(|source| OpenError::Io {
        path: path.clone(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|err| OpenError::Config {
        path,
        message: format!("not valid JSON: {err}"),
    })
}

struct Loader<'a> {
    root: &'a Path,
    format: Format,
    ignore: Vec<String>,
    problems: Vec<Problem>,
    read_only: Vec<Problem>,
}

impl<'a> Loader<'a> {
    fn new(root: &'a Path, format: Format) -> Self {
        Self {
            root,
            format,
            ignore: Vec::new(),
            problems: Vec::new(),
            read_only: Vec::new(),
        }
    }

    /// The name, ignore list and defaults from the collection's own file.
    fn settings(&mut self) -> Result<Settings, OpenError> {
        match self.format {
            Format::Bru => {
                let config = read_bru_config(self.root)?;
                let defaults = match self.parse(Path::new(self.format.collection_file())) {
                    Some(Parsed::Bru(doc)) => bru_map::defaults(&doc, "none"),
                    _ => Defaults::default(),
                };
                Ok((config.name, config.ignore, defaults))
            }
            Format::Butter => self.butter_collection(),
            Format::OpenCollection => self.open_collection(),
        }
    }

    fn problem(&mut self, path: &Path, line: Option<usize>, message: impl Into<String>) {
        self.problems.push(Problem {
            path: path.to_path_buf(),
            line,
            message: message.into(),
        });
    }

    /// Whether a path, relative to the root, is excluded by the `ignore` list.
    fn is_ignored(&self, rel: &Path) -> bool {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        self.ignore.iter().any(|pattern| {
            rel_str == *pattern
                || rel_str.starts_with(&format!("{pattern}/"))
                || (!pattern.contains('/')
                    && rel
                        .components()
                        .any(|c| c.as_os_str().to_string_lossy() == *pattern))
        })
    }

    /// Reads and parses a file, reporting a problem if that fails.
    /// A missing file is not a problem.
    fn parse(&mut self, rel: &Path) -> Option<Parsed> {
        let text = match fs::read_to_string(self.root.join(rel)) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
            Err(err) => {
                self.problem(rel, None, format!("could not be read: {err}"));
                return None;
            }
        };
        match self.format {
            Format::Bru => match Document::parse(&text) {
                Ok(doc) => Some(Parsed::Bru(doc)),
                Err(err) => {
                    self.problem(rel, Some(err.line()), err.message());
                    None
                }
            },
            Format::Butter => {
                let (text, _) = normalize(&text);
                match toml_edit::Document::parse(text.clone()) {
                    Ok(doc) => Some(Parsed::Butter(doc)),
                    Err(err) => {
                        let err = syntax_error(&text, &err);
                        self.problem(rel, Some(err.line()), err.message());
                        None
                    }
                }
            }
            Format::OpenCollection => match oc_map::parse(&text) {
                Ok(doc) => {
                    self.note_read_only(rel, &doc);
                    Some(Parsed::Yaml(doc))
                }
                Err(err) => {
                    self.problem(rel, Some(err.line()), err.message());
                    None
                }
            },
        }
    }

    /// Notes an OpenCollection file that can't be edited in place.
    fn note_read_only(&mut self, rel: &Path, doc: &crate::yaml::Document) {
        if let Some(reason) = doc.read_only() {
            self.read_only.push(Problem {
                path: rel.to_path_buf(),
                line: None,
                message: reason.to_owned(),
            });
        }
    }

    /// Runs a reader over an OpenCollection file and records its problems.
    fn read_yaml<T>(
        &mut self,
        rel: &Path,
        doc: &crate::yaml::Document,
        read: impl FnOnce(&crate::yaml::Document, &mut oc_map::Reader) -> T,
    ) -> T {
        let mut reader = oc_map::Reader::new();
        let value = read(doc, &mut reader);
        for (line, message) in reader.problems {
            self.problem(rel, line, message);
        }
        value
    }

    /// The name, ignore list and defaults from `opencollection.yml`.
    fn open_collection(&mut self) -> Result<Settings, OpenError> {
        let rel = Path::new(OPEN_COLLECTION_FILE);
        let path = self.root.join(rel);
        let text = fs::read_to_string(&path).map_err(|source| OpenError::Io {
            path: path.clone(),
            source,
        })?;
        let doc = oc_map::parse(&text).map_err(|err| OpenError::Config {
            path: path.clone(),
            message: format!("line {}: {}", err.line(), err.message()),
        })?;
        self.note_read_only(rel, &doc);
        let (name, ignore, version) = self.read_yaml(rel, &doc, oc_map::config);
        if let Some(version) = version.filter(|v| oc_map::too_new(v)) {
            return Err(OpenError::Config {
                path,
                message: format!(
                    "it uses OpenCollection {version}, which needs a newer version of Butter (this one reads {})",
                    oc_map::VERSION
                ),
            });
        }
        let defaults = self.read_yaml(rel, &doc, |d, r| oc_map::defaults(d, r, Auth::None));
        Ok((name, ignore, defaults))
    }

    /// Runs a reader over a `.butter` file and records its problems.
    fn read<T>(
        &mut self,
        rel: &Path,
        doc: &toml_edit::Document<String>,
        read: impl FnOnce(&toml_edit::Document<String>, &mut butter_map::Reader<'_>) -> T,
    ) -> T {
        let mut reader = butter_map::Reader::new(doc.raw());
        let value = read(doc, &mut reader);
        for (line, message) in reader.problems {
            self.problem(rel, line, message);
        }
        value
    }

    /// The name, ignore list and defaults from `collection.butter`.
    fn butter_collection(&mut self) -> Result<Settings, OpenError> {
        let rel = Path::new(Format::Butter.collection_file());
        let path = self.root.join(rel);
        let text = fs::read_to_string(&path).map_err(|source| OpenError::Io {
            path: path.clone(),
            source,
        })?;
        let (text, _) = normalize(&text);
        let doc = toml_edit::Document::parse(text.clone()).map_err(|err| {
            let err = syntax_error(&text, &err);
            OpenError::Config {
                path: path.clone(),
                message: format!("line {}: {}", err.line(), err.message()),
            }
        })?;
        let (name, ignore, version) = self.read(rel, &doc, butter_map::config);
        if let Some(version) = version.filter(|v| *v > FORMAT_VERSION) {
            return Err(OpenError::Config {
                path,
                message: format!(
                    "it uses format {version}, which needs a newer version of Butter (this one reads format {FORMAT_VERSION})"
                ),
            });
        }
        let defaults = self.read(rel, &doc, |d, r| butter_map::defaults(d, r, Auth::None));
        Ok((name, ignore, defaults))
    }

    /// The directory entries of a folder, sorted by name so loading is
    /// the same on every machine.
    fn entries(&mut self, rel: &Path) -> Vec<fs::DirEntry> {
        match fs::read_dir(self.root.join(rel)) {
            Ok(entries) => {
                let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
                entries.sort_by_key(fs::DirEntry::file_name);
                entries
            }
            Err(err) => {
                self.problem(rel, None, format!("could not be read: {err}"));
                Vec::new()
            }
        }
    }

    fn folder_items(&mut self, dir: &Path) -> Vec<Node> {
        let mut folders = Vec::new();
        let mut requests = Vec::new();
        for entry in self.entries(dir) {
            let file_name = entry.file_name();
            let rel = dir.join(&file_name);
            let at_root = dir.as_os_str().is_empty();
            if self.is_ignored(&rel)
                || file_name == LOCAL_DIR
                || (at_root && file_name == ENVIRONMENTS_DIR)
            {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() && entry.path().is_dir() {
                self.problem(&rel, None, "links to folders are not followed");
            } else if file_type.is_dir() {
                folders.push(self.folder(&rel));
            } else if rel
                .extension()
                .is_some_and(|ext| ext == self.format.extension())
                && file_name != self.format.folder_file()
                && !(at_root && file_name == self.format.collection_file())
                && let Some(entry) = self.request(&rel)
            {
                requests.push(entry);
            }
        }
        sort_by_position(&mut folders, |f| (f.seq, f.name.clone()));
        sort_by_position(&mut requests, |r| (r.request.seq, r.request.name.clone()));
        folders
            .into_iter()
            .map(Node::Folder)
            .chain(requests.into_iter().map(Node::Request))
            .collect()
    }

    fn folder(&mut self, rel: &Path) -> Folder {
        let settings_path = rel.join(self.format.folder_file());
        let (name, seq, mut defaults) = match self.parse(&settings_path) {
            Some(Parsed::Bru(doc)) => {
                let (name, seq) = bru_map::folder_meta(&doc);
                (name, seq, bru_map::defaults(&doc, "inherit"))
            }
            Some(Parsed::Butter(doc)) => {
                let (name, seq) = self.read(&settings_path, &doc, butter_map::folder_meta);
                let defaults = self.read(&settings_path, &doc, |d, r| {
                    butter_map::defaults(d, r, Auth::Inherit)
                });
                (name, seq, defaults)
            }
            Some(Parsed::Yaml(doc)) => {
                let (name, seq) = self.read_yaml(&settings_path, &doc, oc_map::folder_meta);
                let defaults = self.read_yaml(&settings_path, &doc, |d, r| {
                    oc_map::defaults(d, r, Auth::Inherit)
                });
                (name, seq, defaults)
            }
            None => (
                None,
                None,
                Defaults {
                    auth: Auth::Inherit,
                    ..Defaults::default()
                },
            ),
        };
        self.attach_scripts(rel, "folder", &mut defaults);
        let dir_name = rel
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned());
        Folder {
            path: rel.to_path_buf(),
            name: name.filter(|n| !n.trim().is_empty()).unwrap_or(dir_name),
            seq,
            defaults,
            items: self.folder_items(rel),
        }
    }

    fn request(&mut self, rel: &Path) -> Option<RequestEntry> {
        let stem = rel
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned());
        let parsed = self.parse(rel)?;
        let examples = match &parsed {
            Parsed::Bru(doc) => examples::from_bru(doc),
            Parsed::Yaml(doc) => examples::from_yaml(doc),
            Parsed::Butter(_) => Ok(Vec::new()),
        };
        let read_only = match &parsed {
            Parsed::Yaml(doc) => doc.read_only().map(str::to_owned),
            Parsed::Bru(_) | Parsed::Butter(_) => None,
        };
        let mut request = match parsed {
            Parsed::Bru(doc) => {
                let request = bru_map::request(&doc, &stem);
                if request.method.is_none() {
                    self.problem(
                        rel,
                        None,
                        "has no method block, such as `get { … }` or `post { … }`",
                    );
                }
                request
            }
            Parsed::Butter(doc) => {
                let request = self.read(rel, &doc, |d, r| butter_map::request(d, r, &stem));
                if !doc.contains_key("method") {
                    self.problem(rel, None, "has no method, such as `method = \"GET\"`");
                }
                request
            }
            Parsed::Yaml(doc) => {
                match oc_map::file_kind(&doc) {
                    oc_map::FileKind::Request => {
                        self.read_yaml(rel, &doc, |d, r| oc_map::request(d, r, &stem))
                    }
                    oc_map::FileKind::Other(kind) => {
                        self.problem(
                        rel,
                        None,
                        format!("is a {kind} request, which Butter can't open yet; it is left as it is"),
                    );
                        return None;
                    }
                    // Not a request, such as other YAML kept in the folder.
                    oc_map::FileKind::None => return None,
                }
            }
        };
        if self.format == Format::Butter {
            let dir = rel.parent().unwrap_or(Path::new(""));
            let (pre, post, tests) = self.scripts(dir, &stem, "js");
            request.script_pre_request = pre;
            request.script_post_response = post;
            request.tests = tests;
            request.python = self.python_scripts(dir, &stem);
        }
        let (file, examples) = if self.format == Format::Butter {
            let file = rel.with_extension(examples::SUFFIX);
            let read = examples::read_beside(&self.root.join(&file));
            (file, read)
        } else {
            (rel.to_path_buf(), examples)
        };
        let examples = examples.unwrap_or_else(|(line, message)| {
            self.problem(&file, line, message);
            Vec::new()
        });
        Some(RequestEntry {
            path: rel.to_path_buf(),
            request,
            examples: examples.iter().map(ExampleSummary::of).collect(),
            read_only,
        })
    }

    /// Scripts for a folder or the collection, from their sidecar files.
    fn attach_scripts(&mut self, dir: &Path, stem: &str, defaults: &mut Defaults) {
        if self.format != Format::Butter {
            return;
        }
        let (pre, post, tests) = self.scripts(dir, stem, "js");
        defaults.script_pre_request = pre;
        defaults.script_post_response = post;
        defaults.tests = tests;
        defaults.python = self.python_scripts(dir, stem);
    }

    fn python_scripts(&mut self, dir: &Path, stem: &str) -> crate::model::PythonScripts {
        let (pre_request, post_response, tests) = self.scripts(dir, stem, "py");
        crate::model::PythonScripts {
            pre_request,
            post_response,
            tests,
        }
    }

    /// `<stem>.pre.<ext>`, `<stem>.post.<ext>` and `<stem>.test.<ext>` in
    /// `dir`.
    fn scripts(
        &mut self,
        dir: &Path,
        stem: &str,
        ext: &str,
    ) -> (Option<String>, Option<String>, Option<String>) {
        let mut read = |suffix: &str| {
            let rel = dir.join(format!("{stem}.{suffix}.{ext}"));
            match fs::read_to_string(self.root.join(&rel)) {
                Ok(text) => Some(text).filter(|t| !t.trim().is_empty()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(err) => {
                    self.problem(&rel, None, format!("could not be read: {err}"));
                    None
                }
            }
        };
        (read("pre"), read("post"), read("test"))
    }

    fn environments(&mut self) -> Vec<Environment> {
        let dir = Path::new(ENVIRONMENTS_DIR);
        if !self.root.join(dir).is_dir() {
            return Vec::new();
        }
        let mut environments = Vec::new();
        for entry in self.entries(dir) {
            let rel = dir.join(entry.file_name());
            if rel
                .extension()
                .is_none_or(|ext| ext != self.format.extension())
            {
                continue;
            }
            let name = rel
                .file_stem()
                .map_or_default(|s| s.to_string_lossy().into_owned());
            match self.parse(&rel) {
                Some(Parsed::Bru(doc)) => environments.push(bru_map::environment(&doc, &name)),
                Some(Parsed::Butter(doc)) => {
                    let env = self.read(&rel, &doc, |d, r| butter_map::environment(d, r, &name));
                    environments.push(env);
                }
                Some(Parsed::Yaml(doc)) => {
                    let env = self.read_yaml(&rel, &doc, |d, r| oc_map::environment(d, r, &name));
                    environments.push(env);
                }
                None => {}
            }
        }
        environments.sort_by_key(|e| e.name.to_lowercase());
        environments
    }
}

/// Sorts by `seq` (items without one go last), then by name, ignoring case.
fn sort_by_position<T>(items: &mut [T], key: impl Fn(&T) -> (Option<u32>, String)) {
    items.sort_by_cached_key(|item| {
        let (seq, name) = key(item);
        (seq.unwrap_or(u32::MAX), name.to_lowercase())
    });
}
