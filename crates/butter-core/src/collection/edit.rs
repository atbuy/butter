//! Changing a collection's tree on disk: new requests and folders, renaming,
//! duplicating, deleting, moving and reordering.
//!
//! Every change is a plain file operation, so Git sees a new file, a delete or
//! a rename. Positions within a folder are the `seq` (`.bru`) or `order`
//! (`.butter`) values in the files; reordering rewrites only the files whose
//! position changed, and only that one line in each.
//!
//! Paths are relative to the collection root, as everywhere in [`Collection`].
//! Each function works from the collection as it was loaded, so after a
//! change, load it again before the next one.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::request_file::write_atomically;
use super::{Collection, ENVIRONMENTS_DIR, FileError, Folder, Format, Node, RequestFile};
use crate::bru::{Block, Document};
use crate::butter;
use crate::model::{Auth, Defaults, Method, Request};
use crate::secrets::LOCAL_DIR;

/// The files that sit next to a request file and belong to it: its scripts,
/// as in `get-user.pre.js`, and its examples.
const SIDECARS: [&str; 7] = [
    "pre.js",
    "post.js",
    "test.js",
    "pre.py",
    "post.py",
    "test.py",
    super::examples::SUFFIX,
];

/// Why a change to the tree couldn't be made.
#[derive(Debug)]
pub enum EditError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// A file that had to be edited isn't valid.
    File(FileError),
    /// The name is empty or only spaces.
    EmptyName,
    /// The name has a line break, which no file format can hold.
    MultilineName,
    /// The name has a character a file name can't hold on some systems.
    BadCharacter,
    /// The name starts with a dot, which hides the file.
    LeadingDot,
    /// Another item already has this name.
    NameTaken(String),
    /// There is no request or folder at this path.
    NotFound(PathBuf),
    /// The destination isn't a folder of the collection.
    NoSuchFolder(PathBuf),
    /// A folder can't be moved into itself or a folder inside it.
    IntoItself(PathBuf),
    /// A new collection's folder already has files in it.
    NotEmpty(PathBuf),
    /// A new collection can't go inside another one: it would show up there
    /// as a folder.
    InsideCollection(PathBuf),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            EditError::File(err) => err.fmt(f),
            EditError::EmptyName => f.write_str("the name is empty"),
            EditError::MultilineName => f.write_str("the name has a line break"),
            EditError::BadCharacter => {
                f.write_str("the name can't have any of / \\ : * ? \" < > |")
            }
            EditError::LeadingDot => f.write_str("the name can't start with a dot"),
            EditError::NameTaken(name) => write!(f, "there is already one named “{name}”"),
            EditError::NotFound(path) => write!(f, "{} is not in the collection", path.display()),
            EditError::NoSuchFolder(path) => {
                write!(f, "{} is not a folder of the collection", path.display())
            }
            EditError::IntoItself(path) => write!(
                f,
                "{} can't be moved into itself or a folder inside it",
                path.display()
            ),
            EditError::NotEmpty(path) => write!(f, "{} already has files in it", path.display()),
            EditError::InsideCollection(root) => {
                write!(f, "it would be inside the collection in {}", root.display())
            }
        }
    }
}

impl std::error::Error for EditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EditError::Io { source, .. } => Some(source),
            EditError::File(err) => Some(err),
            _ => None,
        }
    }
}

impl From<FileError> for EditError {
    fn from(err: FileError) -> Self {
        EditError::File(err)
    }
}

/// Requests and folders are numbered separately: a folder always lists its
/// sub-folders first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Request,
    Folder,
}

impl Node {
    /// The file or folder, relative to the collection root.
    pub fn path(&self) -> &Path {
        match self {
            Node::Folder(folder) => &folder.path,
            Node::Request(entry) => &entry.path,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Node::Folder(folder) => &folder.name,
            Node::Request(entry) => &entry.request.name,
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Node::Folder(_) => Kind::Folder,
            Node::Request(_) => Kind::Request,
        }
    }
}

/// What a new collection's `.gitignore` keeps out of Git: the `.env` file
/// that `{{process.env.NAME}}` reads, which usually holds secrets.
const NEW_GITIGNORE: &str = "# Local values for {{process.env.NAME}}, often secrets.\n.env\n";

impl Collection {
    /// Makes a new, empty collection named `name` in the folder `root`,
    /// which is created if needed and must otherwise be empty.
    ///
    /// # Errors
    ///
    /// Returns an error when the name can't be used, `root` has files in it
    /// or is inside another collection, or a file can't be written.
    pub fn create(root: &Path, name: &str, format: Format) -> Result<(), EditError> {
        let name = check_name(name)?;
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |source| EditError::Io { path, source }
        };
        if let Some(outer) = root.parent().and_then(Collection::find_root) {
            return Err(EditError::InsideCollection(outer));
        }
        match fs::read_dir(root) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Err(EditError::NotEmpty(root.to_path_buf()));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(root).map_err(io(root))?;
            }
            Err(err) => return Err(io(root)(err)),
        }
        let marker = root.join(format.marker());
        let text = match format {
            Format::Butter => butter::write::collection(name, &Defaults::default()),
            Format::Bru => {
                let config = serde_json::json!({
                    "version": "1",
                    "name": name,
                    "type": "collection",
                    "ignore": ["node_modules", ".git"],
                });
                // `{:#}` prints a JSON value indented.
                format!("{config:#}\n")
            }
            Format::OpenCollection => {
                super::oc_map::text(&super::oc_map::collection_value(name, &Defaults::default()))
            }
        };
        write_atomically(&marker, &text).map_err(io(&marker))?;
        let gitignore = root.join(".gitignore");
        write_atomically(&gitignore, NEW_GITIGNORE).map_err(io(&gitignore))
    }

    /// The requests and folders directly in `dir`: the collection's top level
    /// for an empty path.
    pub fn items_in(&self, dir: &Path) -> Option<&[Node]> {
        if dir.as_os_str().is_empty() {
            return Some(&self.items);
        }
        match self.find(dir)? {
            Node::Folder(folder) => Some(&folder.items),
            Node::Request(_) => None,
        }
    }

    /// The request or folder at `path`.
    pub fn find(&self, path: &Path) -> Option<&Node> {
        let mut items = &self.items;
        let mut found = None;
        let mut sofar = PathBuf::new();
        for part in path.components() {
            sofar.push(part);
            let node = items.iter().find(|n| n.path() == sofar)?;
            if let Node::Folder(folder) = node {
                items = &folder.items;
            } else {
                items = const { &Vec::new() };
            }
            found = Some(node);
        }
        found
    }

    /// Creates a GET request named `name` at the end of `dir` and returns its
    /// path.
    ///
    /// # Errors
    ///
    /// Returns an error for an unusable name, a missing folder, or when the
    /// file can't be written.
    pub fn create_request(&self, dir: &Path, name: &str) -> Result<PathBuf, EditError> {
        let name = check_name(name)?;
        let siblings = self.siblings(dir, Kind::Request)?;
        let path = self.free_path(dir, name, Kind::Request, None);
        let seq = next_seq(&siblings);
        let text = match self.format {
            Format::Butter => butter::write::request(&Request {
                name: name.to_owned(),
                seq,
                method: Some(Method::Get),
                auth: Auth::Inherit,
                ..Request::default()
            }),
            Format::Bru => {
                let mut doc = Document::new();
                let mut meta = Block::dict("meta");
                if let Some(dict) = meta.as_dict_mut() {
                    dict.set("name", name);
                    dict.set("type", "http");
                    if let Some(seq) = seq {
                        dict.set("seq", &seq.to_string());
                    }
                }
                doc.push_block(meta);
                let mut get = Block::dict("get");
                if let Some(dict) = get.as_dict_mut() {
                    dict.set("url", "");
                    dict.set("body", "none");
                    dict.set("auth", "inherit");
                }
                doc.push_block(get);
                doc.to_string()
            }
            Format::OpenCollection => {
                super::oc_map::text(&super::oc_map::request_value(&Request {
                    name: name.to_owned(),
                    seq,
                    method: Some(Method::Get),
                    auth: Auth::Inherit,
                    ..Request::default()
                }))
            }
        };
        self.write_new(&path, &text)?;
        Ok(path)
    }

    /// Creates a folder named `name` at the end of `dir`'s folders and returns
    /// its path.
    ///
    /// # Errors
    ///
    /// Returns an error for an unusable name, a missing folder, or when the
    /// folder can't be made.
    pub fn create_folder(&self, dir: &Path, name: &str) -> Result<PathBuf, EditError> {
        let name = check_name(name)?;
        let siblings = self.siblings(dir, Kind::Folder)?;
        let path = self.free_path(dir, name, Kind::Folder, None);
        let full = self.root.join(&path);
        fs::create_dir(&full).map_err(|source| EditError::Io {
            path: full.clone(),
            source,
        })?;
        let settings = self.folder_file(&path);
        let text = self.new_folder_file(name, next_seq(&siblings));
        if let Err(err) = self.write_new(&settings, &text) {
            let _ = fs::remove_dir(&full);
            return Err(err);
        }
        Ok(path)
    }

    /// Renames a request or folder, and its file or folder on disk to match.
    /// Returns the new path, which is the old one when the file name already
    /// fits.
    ///
    /// # Errors
    ///
    /// Returns an error for an unusable name, an unknown item, or when a file
    /// can't be changed.
    pub fn rename(&self, item: &Path, name: &str) -> Result<PathBuf, EditError> {
        let name = check_name(name)?;
        let node = self.node(item)?;
        let dir = parent(item);
        let path = self.free_path(dir, name, node.kind(), Some(item));
        match node {
            Node::Request(_) => {
                let mut file = RequestFile::open(self.root.join(item))?;
                file.set_name(name);
                file.save()?;
                self.move_request_files(item, &path)?;
            }
            Node::Folder(folder) => {
                self.rename_path(item, &path)?;
                self.set_folder_name(&path, name, folder.seq)?;
            }
        }
        Ok(path)
    }

    /// Copies a request or folder, named "… copy", right after the original.
    /// Returns the copy's path.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown item or when files can't be copied.
    pub fn duplicate(&self, item: &Path) -> Result<PathBuf, EditError> {
        let node = self.node(item)?;
        let name = format!("{} copy", node.name());
        let dir = parent(item);
        let path = self.free_path(dir, &name, node.kind(), None);
        match node {
            Node::Request(_) => {
                for (from, to) in self.request_files(item, &path) {
                    copy_file(&self.root.join(from), &self.root.join(to))?;
                }
                let mut file = RequestFile::open(self.root.join(&path))?;
                file.set_name(&name);
                file.save()?;
            }
            Node::Folder(folder) => {
                copy_dir(&self.root.join(item), &self.root.join(&path))?;
                self.set_folder_name(&path, &name, folder.seq)?;
            }
        }
        let mut order: Vec<PathBuf> = self
            .siblings(dir, node.kind())?
            .iter()
            .map(|n| n.path().to_path_buf())
            .collect();
        let at = order
            .iter()
            .position(|p| p == item)
            .map_or(order.len(), |i| i + 1);
        order.insert(at, path.clone());
        self.number(node.kind(), &order)?;
        Ok(path)
    }

    /// Deletes a request (with its script files) or a folder and everything
    /// in it.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown item or when files can't be removed.
    pub fn delete(&self, item: &Path) -> Result<(), EditError> {
        match self.node(item)? {
            Node::Request(_) => {
                for (file, _) in self.request_files(item, item) {
                    let full = self.root.join(file);
                    fs::remove_file(&full)
                        .map_err(|source| EditError::Io { path: full, source })?;
                }
            }
            Node::Folder(_) => {
                let full = self.root.join(item);
                fs::remove_dir_all(&full).map_err(|source| EditError::Io { path: full, source })?;
            }
        }
        Ok(())
    }

    /// Moves a request or folder into `dir` (the top level for an empty
    /// path), at `index` among the requests or folders already there, and
    /// renumbers them to match. An index past the end puts it last. Moving
    /// within the same folder reorders it. Returns the item's new path.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown item or folder, a folder moved into
    /// itself, or when files can't be moved or written.
    pub fn place(&self, item: &Path, dir: &Path, index: usize) -> Result<PathBuf, EditError> {
        let node = self.node(item)?;
        let kind = node.kind();
        if kind == Kind::Folder && dir.starts_with(item) {
            return Err(EditError::IntoItself(item.to_path_buf()));
        }
        let mut order: Vec<PathBuf> = self
            .siblings(dir, kind)?
            .iter()
            .map(|n| n.path().to_path_buf())
            .filter(|p| p != item)
            .collect();
        let path = if parent(item) == dir {
            item.to_path_buf()
        } else {
            // A move keeps the file's own name, unless the folder it goes to
            // already has one by that name.
            let stem = match kind {
                Kind::Request => item.file_stem(),
                Kind::Folder => item.file_name(),
            }
            .map_or_default(|s| s.to_string_lossy().into_owned());
            let path = self.free_path_for_stem(dir, &stem, kind, None);
            match kind {
                Kind::Request => self.move_request_files(item, &path)?,
                Kind::Folder => self.rename_path(item, &path)?,
            }
            path
        };
        order.insert(index.min(order.len()), path.clone());
        self.number(kind, &order)?;
        Ok(path)
    }

    fn node(&self, item: &Path) -> Result<&Node, EditError> {
        self.find(item)
            .ok_or_else(|| EditError::NotFound(item.to_path_buf()))
    }

    /// The requests or folders in `dir`, in display order.
    pub(super) fn siblings(&self, dir: &Path, kind: Kind) -> Result<Vec<&Node>, EditError> {
        let items = self
            .items_in(dir)
            .ok_or_else(|| EditError::NoSuchFolder(dir.to_path_buf()))?;
        Ok(items.iter().filter(|n| n.kind() == kind).collect())
    }

    /// Gives each item its position in `order`, from 1, writing only the
    /// files whose position changes.
    fn number(&self, kind: Kind, order: &[PathBuf]) -> Result<(), EditError> {
        for (seq, path) in (1..).zip(order) {
            match kind {
                Kind::Request => {
                    let mut file = RequestFile::open(self.root.join(path))?;
                    if file.request().seq != Some(seq) {
                        file.set_seq(seq);
                        file.save()?;
                    }
                }
                Kind::Folder => {
                    let settings = self.folder_file(path);
                    if self.root.join(&settings).is_file() {
                        let mut file = RequestFile::open(self.root.join(&settings))?;
                        if file.request().seq != Some(seq) {
                            file.set_seq(seq);
                            file.save()?;
                        }
                    } else {
                        let name = self
                            .find(path)
                            .map(Node::name)
                            .or_else(|| path.file_name().and_then(|n| n.to_str()))
                            .unwrap_or_default()
                            .to_owned();
                        self.write_new(&settings, &self.new_folder_file(&name, Some(seq)))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Sets a folder's name in its settings file, creating the file if the
    /// folder has none and the name differs from the folder's own.
    fn set_folder_name(&self, dir: &Path, name: &str, seq: Option<u32>) -> Result<(), EditError> {
        let settings = self.folder_file(dir);
        if self.root.join(&settings).is_file() {
            let mut file = RequestFile::open(self.root.join(&settings))?;
            file.set_name(name);
            file.save()?;
        } else if dir.file_name().is_none_or(|n| n != name) {
            self.write_new(&settings, &self.new_folder_file(name, seq))?;
        }
        Ok(())
    }

    pub(super) fn new_folder_file(&self, name: &str, seq: Option<u32>) -> String {
        super::settings_file::new_folder_file(self.format, name, seq)
    }

    fn folder_file(&self, dir: &Path) -> PathBuf {
        dir.join(self.format.folder_file())
    }

    /// A path in `dir` for an item named `name`, made from the name and not
    /// yet taken: `Get user` gives `get-user.butter`, then `get-user-2.butter`.
    /// `current` is the item being renamed, which may keep its own path.
    pub(super) fn free_path(
        &self,
        dir: &Path,
        name: &str,
        kind: Kind,
        current: Option<&Path>,
    ) -> PathBuf {
        self.free_path_for_stem(dir, &file_stem(name), kind, current)
    }

    /// A path in `dir` with this file name (without extension), or with `-2`,
    /// `-3`… added when it is taken.
    fn free_path_for_stem(
        &self,
        dir: &Path,
        stem: &str,
        kind: Kind,
        current: Option<&Path>,
    ) -> PathBuf {
        let at_root = dir.as_os_str().is_empty();
        let ext = self.format.extension();
        let reserved = |stem: &str| match kind {
            Kind::Request => {
                format!("{stem}.{ext}") == self.format.folder_file()
                    || (at_root && format!("{stem}.{ext}") == self.format.collection_file())
            }
            Kind::Folder => {
                stem == LOCAL_DIR
                    || stem == ".git"
                    || stem == "node_modules"
                    || (at_root && stem == ENVIRONMENTS_DIR)
            }
        };
        (1..=u32::MAX)
            .map(|n| {
                let stem = if n == 1 {
                    stem.to_owned()
                } else {
                    format!("{stem}-{n}")
                };
                let file = match kind {
                    Kind::Request => format!("{stem}.{ext}"),
                    Kind::Folder => stem.clone(),
                };
                (stem, dir.join(file))
            })
            .find(|(stem, path)| {
                if current == Some(path.as_path()) {
                    return true;
                }
                // Another name that differs only in case is taken too, so the
                // collection still works on case-insensitive file systems.
                !reserved(stem) && !self.taken(path)
            })
            .map_or_default(|(_, path)| path)
    }

    /// Whether a file or folder by this name, in any letter case, exists.
    fn taken(&self, path: &Path) -> bool {
        let full = self.root.join(path);
        if full.exists() {
            return true;
        }
        let (Some(dir), Some(name)) = (full.parent(), full.file_name()) else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        fs::read_dir(dir).is_ok_and(|entries| {
            entries
                .filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().to_lowercase() == name)
        })
    }

    /// A request file and its script files, paired with where they go when
    /// the request becomes `to`. Only files that exist are listed.
    fn request_files(&self, from: &Path, to: &Path) -> Vec<(PathBuf, PathBuf)> {
        let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned());
        let (Some(from_stem), Some(to_stem)) = (stem(from), stem(to)) else {
            return Vec::new();
        };
        let mut files = vec![(from.to_path_buf(), to.to_path_buf())];
        for suffix in SIDECARS {
            let script = parent(from).join(format!("{from_stem}.{suffix}"));
            if self.root.join(&script).is_file() {
                files.push((script, parent(to).join(format!("{to_stem}.{suffix}"))));
            }
        }
        files
    }

    fn move_request_files(&self, from: &Path, to: &Path) -> Result<(), EditError> {
        if from == to {
            return Ok(());
        }
        for (a, b) in self.request_files(from, to) {
            self.rename_path(&a, &b)?;
        }
        Ok(())
    }

    fn rename_path(&self, from: &Path, to: &Path) -> Result<(), EditError> {
        if from == to {
            return Ok(());
        }
        let (from, to) = (self.root.join(from), self.root.join(to));
        // Renaming to a name that differs only in case goes through a
        // temporary name, for case-insensitive file systems.
        let differs_in_case =
            from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase();
        let result = if differs_in_case {
            let tmp = from.with_file_name(format!(".butter-rename-{}", std::process::id()));
            fs::rename(&from, &tmp).and_then(|()| fs::rename(&tmp, &to))
        } else {
            fs::rename(&from, &to)
        };
        result.map_err(|source| EditError::Io { path: from, source })
    }

    /// Writes a file that must not exist yet.
    pub(super) fn write_new(&self, path: &Path, text: &str) -> Result<(), EditError> {
        let full = self.root.join(path);
        if full.exists() {
            return Err(EditError::Io {
                path: full,
                source: io::Error::from(io::ErrorKind::AlreadyExists),
            });
        }
        write_atomically(&full, text).map_err(|source| EditError::Io { path: full, source })
    }
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

pub(super) fn check_name(name: &str) -> Result<&str, EditError> {
    let name = name.trim();
    if name.is_empty() {
        Err(EditError::EmptyName)
    } else if name.contains(['\n', '\r']) {
        Err(EditError::MultilineName)
    } else {
        Ok(name)
    }
}

/// The position after the last one in use, so a new item goes at the end.
/// When some siblings have no position, items without one are listed by
/// name after the others, so the new item gets none either and takes its
/// place among them by name, rather than every sibling being numbered.
pub(super) fn next_seq(siblings: &[&Node]) -> Option<u32> {
    let seqs: Option<Vec<u32>> = siblings
        .iter()
        .map(|n| match n {
            Node::Folder(Folder { seq, .. }) => *seq,
            Node::Request(entry) => entry.request.seq,
        })
        .collect();
    let last = seqs?.into_iter().max().unwrap_or(0);
    let count = u32::try_from(siblings.len()).unwrap_or(u32::MAX);
    Some(last.max(count).saturating_add(1))
}

/// A file name for an item: lower case, words joined by `-`, letters and
/// digits of any script kept. `Get user (v2)` gives `get-user-v2`.
pub fn file_stem(name: &str) -> String {
    let mut stem = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            stem.push(c);
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
    }
    while stem.ends_with('-') {
        stem.pop();
    }
    if stem.is_empty() {
        "untitled".to_owned()
    } else {
        stem
    }
}

fn copy_file(from: &Path, to: &Path) -> Result<(), EditError> {
    if to.exists() {
        return Err(EditError::Io {
            path: to.to_path_buf(),
            source: io::Error::from(io::ErrorKind::AlreadyExists),
        });
    }
    fs::copy(from, to)
        .map(drop)
        .map_err(|source| EditError::Io {
            path: from.to_path_buf(),
            source,
        })
}

/// Copies a folder and everything in it. Links are copied as the files they
/// point to; links to folders are skipped, as the collection doesn't follow
/// them either.
fn copy_dir(from: &Path, to: &Path) -> Result<(), EditError> {
    let io_err = |path: &Path| {
        let path = path.to_path_buf();
        move |source| EditError::Io { path, source }
    };
    fs::create_dir(to).map_err(io_err(to))?;
    for entry in fs::read_dir(from).map_err(io_err(from))? {
        let entry = entry.map_err(io_err(from))?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            if !entry.file_type().map_err(io_err(&source))?.is_symlink() {
                copy_dir(&source, &target)?;
            }
        } else {
            copy_file(&source, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> (tempfile::TempDir, PathBuf) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/collections")
            .join(name);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(name);
        copy_dir(&src, &root).unwrap();
        (dir, root)
    }

    fn open(root: &Path) -> Collection {
        Collection::open(root).unwrap()
    }

    /// Names in display order, folders marked with a slash.
    fn listing(c: &Collection, dir: &str) -> Vec<String> {
        c.items_in(Path::new(dir))
            .unwrap()
            .iter()
            .map(|n| match n {
                Node::Folder(f) => format!("{}/", f.name),
                Node::Request(r) => r.request.name.clone(),
            })
            .collect()
    }

    fn read(root: &Path, path: &str) -> String {
        fs::read_to_string(root.join(path)).unwrap()
    }

    #[test]
    fn file_stems_follow_the_name() {
        assert_eq!(file_stem("List orders"), "list-orders");
        assert_eq!(file_stem("  Get user (v2) "), "get-user-v2");
        assert_eq!(file_stem("Größe — ÖL"), "größe-öl");
        assert_eq!(file_stem("***"), "untitled");
    }

    #[test]
    fn new_requests_go_last_in_both_formats() {
        for name in ["shop", "shop-butter"] {
            let (_dir, root) = fixture(name);
            let c = open(&root);
            let path = c
                .create_request(Path::new("orders"), " Get order ")
                .unwrap();
            let ext = c.format.extension();
            assert_eq!(path, Path::new(&format!("orders/get-order.{ext}")));
            let c = open(&root);
            assert!(c.problems.is_empty(), "{:?}", c.problems);
            assert_eq!(
                listing(&c, "orders"),
                ["fulfilment/", "List orders", "Create order", "Get order"],
                "{name}"
            );
            let Some(Node::Request(entry)) = c.find(&path) else {
                panic!("no request at {}", path.display());
            };
            assert_eq!(entry.request.method, Some(Method::Get));
            assert_eq!(entry.request.auth, Auth::Inherit);
        }
    }

    #[test]
    fn new_files_are_minimal() {
        let (_dir, root) = fixture("shop");
        let c = open(&root);
        let r = c.create_request(Path::new(""), "New request").unwrap();
        let f = c.create_folder(Path::new(""), "New folder").unwrap();
        assert_eq!(
            read(&root, &r.to_string_lossy()),
            "meta {\n  name: New request\n  type: http\n  seq: 3\n}\n\nget {\n  url: \n  body: none\n  auth: inherit\n}\n"
        );
        assert_eq!(
            read(&root, "new-folder/folder.bru"),
            "meta {\n  name: New folder\n  seq: 3\n}\n"
        );
        assert_eq!(f, Path::new("new-folder"));

        let (_dir, root) = fixture("shop-butter");
        let c = open(&root);
        c.create_request(Path::new(""), "New request").unwrap();
        c.create_folder(Path::new(""), "New folder").unwrap();
        assert_eq!(
            read(&root, "new-request.butter"),
            "name = \"New request\"\norder = 3\nmethod = \"GET\"\nurl = \"\"\n"
        );
        assert_eq!(
            read(&root, "new-folder/folder.butter"),
            "name = \"New folder\"\norder = 3\n"
        );
    }

    #[test]
    fn new_items_next_to_unnumbered_ones_go_by_name() {
        let (_dir, root) = fixture("shop-butter");
        let c = open(&root);
        // The only folder in orders, fulfilment, has no position.
        let path = c.create_folder(Path::new("orders"), "Archive").unwrap();
        assert_eq!(
            read(&root, &format!("{}/folder.butter", path.display())),
            "name = \"Archive\"\n"
        );
        let c = open(&root);
        assert_eq!(listing(&c, "orders")[..2], ["Archive/", "fulfilment/"]);
    }

    #[test]
    fn names_never_reuse_a_file_or_a_reserved_name() {
        let (_dir, root) = fixture("shop-butter");
        let c = open(&root);
        let a = c
            .create_request(Path::new("orders"), "List Orders")
            .unwrap();
        assert_eq!(a, Path::new("orders/list-orders-2.butter"));
        let b = c.create_request(Path::new("orders"), "Folder").unwrap();
        assert_eq!(b, Path::new("orders/folder-2.butter"));
        let f = c.create_folder(Path::new(""), "Environments").unwrap();
        assert_eq!(f, Path::new("environments-2"));
        assert!(matches!(
            c.create_request(Path::new(""), "  "),
            Err(EditError::EmptyName)
        ));
        assert!(matches!(
            c.create_request(Path::new(""), "a\nb"),
            Err(EditError::MultilineName)
        ));
        assert!(matches!(
            c.create_request(Path::new("nowhere"), "x"),
            Err(EditError::NoSuchFolder(_))
        ));
    }

    #[test]
    fn new_folders_get_a_settings_file_with_their_position() {
        for name in ["shop", "shop-butter"] {
            let (_dir, root) = fixture(name);
            let c = open(&root);
            let path = c.create_folder(Path::new(""), "Admin tools").unwrap();
            assert_eq!(path, Path::new("admin-tools"));
            let c = open(&root);
            assert!(c.problems.is_empty(), "{:?}", c.problems);
            assert_eq!(
                listing(&c, ""),
                ["Authentication/", "Orders/", "Admin tools/", "Health check"]
            );
        }
    }

    #[test]
    fn renaming_a_request_changes_only_its_name_line_and_moves_its_scripts() {
        let (_dir, root) = fixture("shop-butter");
        fs::write(root.join("orders/list-orders.pre.js"), "// pre\n").unwrap();
        let before = read(&root, "orders/list-orders.butter");
        let c = open(&root);
        let path = c
            .rename(Path::new("orders/list-orders.butter"), "Open orders")
            .unwrap();
        assert_eq!(path, Path::new("orders/open-orders.butter"));
        assert!(!root.join("orders/list-orders.butter").exists());
        assert_eq!(read(&root, "orders/open-orders.pre.js"), "// pre\n");
        let after = read(&root, "orders/open-orders.butter");
        assert_eq!(
            after,
            before.replace("name = \"List orders\"", "name = \"Open orders\"")
        );
    }

    #[test]
    fn renaming_to_the_same_file_name_keeps_the_file() {
        let (_dir, root) = fixture("shop");
        let c = open(&root);
        let path = c
            .rename(Path::new("orders/list-orders.bru"), "List  ORDERS")
            .unwrap();
        assert_eq!(path, Path::new("orders/list-orders.bru"));
        assert!(read(&root, "orders/list-orders.bru").contains("name: List  ORDERS"));
    }

    #[test]
    fn renaming_a_folder_moves_it_and_sets_its_name() {
        for name in ["shop", "shop-butter"] {
            let (_dir, root) = fixture(name);
            let c = open(&root);
            let path = c.rename(Path::new("orders"), "Purchase orders").unwrap();
            assert_eq!(path, Path::new("purchase-orders"));
            let c = open(&root);
            assert!(c.problems.is_empty(), "{:?}", c.problems);
            assert_eq!(
                listing(&c, ""),
                ["Authentication/", "Purchase orders/", "Health check"]
            );
            assert_eq!(listing(&c, "purchase-orders").len(), 3);
        }
    }

    #[test]
    fn renaming_a_folder_without_a_settings_file_adds_one_only_when_needed() {
        let (_dir, root) = fixture("shop-butter");
        let c = open(&root);
        let fulfilment = Path::new("orders/fulfilment");
        assert!(!root.join(fulfilment).join("folder.butter").exists());
        let path = c.rename(fulfilment, "shipping").unwrap();
        assert!(!root.join(&path).join("folder.butter").exists());
        let c = open(&root);
        let path = c.rename(&path, "Shipping").unwrap();
        assert_eq!(
            read(&root, &format!("{}/folder.butter", path.display())),
            "name = \"Shipping\"\n"
        );
    }

    #[test]
    fn duplicates_go_right_after_the_original() {
        for name in ["shop", "shop-butter"] {
            let (_dir, root) = fixture(name);
            let c = open(&root);
            let ext = c.format.extension();
            let copy = c
                .duplicate(Path::new(&format!("orders/list-orders.{ext}")))
                .unwrap();
            assert_eq!(copy, Path::new(&format!("orders/list-orders-copy.{ext}")));
            let folder = c.duplicate(Path::new("auth")).unwrap();
            assert_eq!(folder, Path::new("authentication-copy"));
            let c = open(&root);
            assert!(c.problems.is_empty(), "{:?}", c.problems);
            assert_eq!(
                listing(&c, "orders"),
                [
                    "fulfilment/",
                    "List orders",
                    "List orders copy",
                    "Create order"
                ]
            );
            assert_eq!(
                listing(&c, ""),
                [
                    "Authentication/",
                    "Authentication copy/",
                    "Orders/",
                    "Health check"
                ]
            );
            assert_eq!(listing(&c, "authentication-copy"), listing(&c, "auth"));
        }
    }

    #[test]
    fn deleting_removes_the_request_and_its_scripts_or_the_folder() {
        let (_dir, root) = fixture("shop-butter");
        fs::write(root.join("health.test.js"), "test()\n").unwrap();
        let c = open(&root);
        c.delete(Path::new("health.butter")).unwrap();
        c.delete(Path::new("orders")).unwrap();
        assert!(!root.join("health.test.js").exists());
        assert_eq!(listing(&open(&root), ""), ["Authentication/"]);
        assert!(matches!(
            c.delete(Path::new("nope.butter")),
            Err(EditError::NotFound(_))
        ));
    }

    #[test]
    fn reordering_rewrites_only_the_position_lines_that_change() {
        let (_dir, root) = fixture("shop");
        let list = read(&root, "orders/list-orders.bru");
        let create = read(&root, "orders/create-order.bru");
        let c = open(&root);
        let path = c
            .place(Path::new("orders/create-order.bru"), Path::new("orders"), 0)
            .unwrap();
        assert_eq!(path, Path::new("orders/create-order.bru"));
        assert_eq!(
            listing(&open(&root), "orders"),
            ["fulfilment/", "Create order", "List orders"]
        );
        assert_eq!(
            read(&root, "orders/list-orders.bru"),
            list.replace("seq: 1", "seq: 2")
        );
        assert_eq!(
            read(&root, "orders/create-order.bru"),
            create.replace("seq: 2", "seq: 1")
        );
    }

    #[test]
    fn moving_into_another_folder_is_a_file_move() {
        for name in ["shop", "shop-butter"] {
            let (_dir, root) = fixture(name);
            let c = open(&root);
            let ext = c.format.extension();
            let from = format!("health.{ext}");
            let path = c
                .place(Path::new(&from), Path::new("orders/fulfilment"), 0)
                .unwrap();
            assert_eq!(path, Path::new(&format!("orders/fulfilment/health.{ext}")));
            assert!(!root.join(&from).exists());
            let c = open(&root);
            assert!(c.problems.is_empty(), "{:?}", c.problems);
            assert_eq!(
                listing(&c, "orders/fulfilment"),
                ["Health check", "Mark as shipped"]
            );
            assert_eq!(listing(&c, ""), ["Authentication/", "Orders/"]);

            let path = c
                .place(Path::new("orders/fulfilment"), Path::new(""), 0)
                .unwrap();
            assert_eq!(path, Path::new("fulfilment"));
            let c = open(&root);
            assert!(c.problems.is_empty(), "{:?}", c.problems);
            assert_eq!(
                listing(&c, ""),
                ["fulfilment/", "Authentication/", "Orders/"]
            );
            assert_eq!(
                listing(&c, "fulfilment"),
                ["Health check", "Mark as shipped"]
            );
        }
    }

    #[test]
    fn a_folder_cant_go_inside_itself() {
        let (_dir, root) = fixture("shop-butter");
        let c = open(&root);
        for dir in ["orders", "orders/fulfilment"] {
            assert!(matches!(
                c.place(Path::new("orders"), Path::new(dir), 0),
                Err(EditError::IntoItself(_))
            ));
        }
    }

    #[test]
    fn finds_nodes_by_path() {
        let (_dir, root) = fixture("shop-butter");
        let c = open(&root);
        assert_eq!(
            c.find(Path::new("orders/fulfilment/mark-shipped.butter"))
                .map(Node::name),
            Some("Mark as shipped")
        );
        assert!(c.find(Path::new("orders/nope")).is_none());
        assert!(c.find(Path::new("health.butter/x")).is_none());
        assert_eq!(c.items_in(Path::new("")).map(<[Node]>::len), Some(3));
    }

    #[test]
    fn new_collections_open_empty_in_both_formats() {
        for format in [Format::Butter, Format::Bru] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("apis/my-api");
            Collection::create(&root, "  My API ", format).unwrap();
            let c = open(&root);
            assert_eq!((c.name.as_str(), c.format), ("My API", format));
            assert!(c.items.is_empty() && c.problems.is_empty());
            assert!(read(&root, ".gitignore").lines().any(|l| l == ".env"));
            // Requests can be added straight away.
            c.create_request(Path::new(""), "First").unwrap();
            assert_eq!(listing(&open(&root), ""), ["First"]);
        }
        let dir = tempfile::tempdir().unwrap();
        Collection::create(dir.path(), "X", Format::Butter).unwrap();
        assert_eq!(
            read(dir.path(), "collection.butter"),
            "format = 1\nname = \"X\"\n"
        );
    }

    #[test]
    fn new_collections_need_an_empty_folder_outside_other_collections() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), "keep").unwrap();
        assert!(matches!(
            Collection::create(dir.path(), "X", Format::Butter),
            Err(EditError::NotEmpty(_))
        ));
        assert_eq!(read(dir.path(), "notes.txt"), "keep");

        let (_dir, shop) = fixture("shop-butter");
        assert!(matches!(
            Collection::create(&shop.join("orders/inner"), "X", Format::Butter),
            Err(EditError::InsideCollection(root)) if root == shop
        ));
        assert!(!shop.join("orders/inner").exists());

        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Collection::create(&dir.path().join("x"), " ", Format::Bru),
            Err(EditError::EmptyName)
        ));
    }
}
