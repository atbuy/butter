//! Collections: a folder of requests, sub-folders and environments.
//!
//! [`Collection::open`] reads a whole collection folder. A file that can't be
//! read doesn't stop the rest from loading: it is reported in
//! [`Collection::problems`] instead, so one broken file never hides a whole
//! collection.

mod bru_map;

pub(crate) use bru_map::form_part;
mod request_file;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

pub use request_file::{FileError, RequestFile};

use crate::bru::Document;
use crate::model::{Defaults, Environment, Request};
use crate::secrets::LOCAL_DIR;

/// The file that marks a folder as a `.bru` collection.
pub const CONFIG_FILE: &str = "bruno.json";
/// The collection-wide settings file.
const COLLECTION_FILE: &str = "collection.bru";
/// A folder's settings file.
const FOLDER_FILE: &str = "folder.bru";
/// The folder that holds environments.
const ENVIRONMENTS_DIR: &str = "environments";

/// A collection loaded from disk.
#[derive(Debug, Clone)]
pub struct Collection {
    /// The collection folder.
    pub root: PathBuf,
    pub name: String,
    /// Settings from `collection.bru` that apply to every request.
    pub defaults: Defaults,
    /// Folders and requests at the top level, in display order.
    pub items: Vec<Node>,
    /// Environments, sorted by name.
    pub environments: Vec<Environment>,
    /// Files that couldn't be loaded, or were loaded with something missing.
    pub problems: Vec<Problem>,
}

/// An entry in the collection tree.
#[derive(Debug, Clone)]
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
    /// Settings from `folder.bru` that apply to the requests inside.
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
    /// The folder has no config file.
    NotACollection {
        path: PathBuf,
    },
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The config file isn't valid.
    Config {
        path: PathBuf,
        source: serde_json::Error,
    },
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NotACollection { path } => write!(
                f,
                "{} is not a collection: it has no {CONFIG_FILE} file",
                path.display()
            ),
            OpenError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            OpenError::Config { path, source } => {
                write!(f, "{} is not valid: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            OpenError::NotACollection { .. } => None,
            OpenError::Io { source, .. } => Some(source),
            OpenError::Config { source, .. } => Some(source),
        }
    }
}

/// The parts of the config file Butter uses. Other fields are left alone.
#[derive(Debug, Deserialize)]
struct Config {
    name: Option<String>,
    #[serde(default = "default_ignore")]
    ignore: Vec<String>,
}

fn default_ignore() -> Vec<String> {
    vec!["node_modules".to_owned(), ".git".to_owned()]
}

impl Collection {
    /// The collection folder holding `path`: the nearest folder, starting at
    /// `path` itself (or its folder, for a file) and going up, that has a
    /// config file.
    pub fn find_root(path: &Path) -> Option<PathBuf> {
        let start = if path.is_file() { path.parent()? } else { path };
        start
            .ancestors()
            .find(|dir| dir.join(CONFIG_FILE).is_file())
            .map(Path::to_path_buf)
    }

    /// Opens the collection in `root`.
    ///
    /// # Errors
    ///
    /// Returns an error when `root` isn't a collection or its configuration
    /// can't be read. Problems with individual files are not errors: they are
    /// listed in [`Collection::problems`].
    pub fn open(root: impl AsRef<Path>) -> Result<Self, OpenError> {
        let root = root.as_ref().to_path_buf();
        let config_path = root.join(CONFIG_FILE);
        let config_text = match fs::read_to_string(&config_path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(OpenError::NotACollection { path: root });
            }
            Err(source) => {
                return Err(OpenError::Io {
                    path: config_path,
                    source,
                });
            }
        };
        let config: Config =
            serde_json::from_str(&config_text).map_err(|source| OpenError::Config {
                path: config_path,
                source,
            })?;

        let mut loader = Loader {
            root: &root,
            ignore: config
                .ignore
                .iter()
                .map(|p| p.trim_matches('/').to_owned())
                .filter(|p| !p.is_empty())
                .collect(),
            problems: Vec::new(),
        };
        let defaults = loader
            .document(Path::new(COLLECTION_FILE))
            .map(|doc| bru_map::defaults(&doc, "none"))
            .unwrap_or_default();
        let items = loader.folder_items(Path::new(""));
        let environments = loader.environments();

        let name = config
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                root.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let problems = loader.problems;
        Ok(Self {
            root,
            name,
            defaults,
            items,
            environments,
            problems,
        })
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

    /// The environment with this name, ignoring letter case.
    pub fn environment(&self, name: &str) -> Option<&Environment> {
        self.environments
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }
}

struct Loader<'a> {
    root: &'a Path,
    ignore: Vec<String>,
    problems: Vec<Problem>,
}

impl Loader<'_> {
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
    fn document(&mut self, rel: &Path) -> Option<Document> {
        let text = match fs::read_to_string(self.root.join(rel)) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
            Err(err) => {
                self.problem(rel, None, format!("could not be read: {err}"));
                return None;
            }
        };
        match Document::parse(&text) {
            Ok(doc) => Some(doc),
            Err(err) => {
                self.problem(rel, Some(err.line()), err.message());
                None
            }
        }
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
            } else if rel.extension().is_some_and(|ext| ext == "bru")
                && file_name != FOLDER_FILE
                && !(at_root && file_name == COLLECTION_FILE)
            {
                if let Some(entry) = self.request(&rel) {
                    requests.push(entry);
                }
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
        let settings = self.document(&rel.join(FOLDER_FILE));
        let (name, seq) = settings
            .as_ref()
            .map(bru_map::folder_meta)
            .unwrap_or_default();
        let defaults = settings.as_ref().map_or_else(
            || Defaults {
                auth: crate::model::Auth::Inherit,
                ..Defaults::default()
            },
            |doc| bru_map::defaults(doc, "inherit"),
        );
        let dir_name = rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Folder {
            path: rel.to_path_buf(),
            name: name.filter(|n| !n.trim().is_empty()).unwrap_or(dir_name),
            seq,
            defaults,
            items: self.folder_items(rel),
        }
    }

    fn request(&mut self, rel: &Path) -> Option<RequestEntry> {
        let doc = self.document(rel)?;
        let stem = rel
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let request = bru_map::request(&doc, &stem);
        if request.method.is_none() {
            self.problem(
                rel,
                None,
                "has no method block, such as `get { … }` or `post { … }`",
            );
        }
        Some(RequestEntry {
            path: rel.to_path_buf(),
            request,
        })
    }

    fn environments(&mut self) -> Vec<Environment> {
        let dir = Path::new(ENVIRONMENTS_DIR);
        if !self.root.join(dir).is_dir() {
            return Vec::new();
        }
        let mut environments = Vec::new();
        for entry in self.entries(dir) {
            let rel = dir.join(entry.file_name());
            if rel.extension().is_none_or(|ext| ext != "bru") {
                continue;
            }
            if let Some(doc) = self.document(&rel) {
                let name = rel
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                environments.push(bru_map::environment(&doc, &name));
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
