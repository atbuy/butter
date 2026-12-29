//! Editing one request file and saving only what changed.
//!
//! Every format is supported; which one a file uses comes from its extension.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::{bru_map, butter_map, oc_map};
use crate::bru::{Block, Document};
use crate::butter::TomlFile;
use crate::model::{KeyValue, Method, Request};

/// Why a collection file couldn't be read or written.
#[derive(Debug)]
pub enum FileError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The file isn't valid. `line` counts from 1.
    Parse {
        path: PathBuf,
        line: usize,
        message: String,
    },
    /// The file can't be changed safely, so edits to it weren't made: it
    /// uses YAML Butter can't edit without risking its meaning.
    ReadOnly {
        path: PathBuf,
        reason: String,
    },
}

impl FileError {
    /// The file the error is about.
    pub fn path(&self) -> &Path {
        match self {
            FileError::Io { path, .. }
            | FileError::Parse { path, .. }
            | FileError::ReadOnly { path, .. } => path,
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            FileError::Parse {
                path,
                line,
                message,
            } => write!(f, "{}:{line}: {message}", path.display()),
            FileError::ReadOnly { path, reason } => {
                write!(f, "{}: can't be changed safely: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FileError::Io { source, .. } => Some(source),
            FileError::Parse { .. } | FileError::ReadOnly { .. } => None,
        }
    }
}

/// A request file opened for editing.
///
/// Edits go through the parsed document, so saving rewrites only the lines
/// that changed and leaves everything else in the file exactly as it was.
#[derive(Debug, Clone)]
pub struct RequestFile {
    path: PathBuf,
    pub(super) doc: Doc,
    saved: String,
    /// A `.butter` file's scripts to write beside it when saving, in the
    /// order of [`SCRIPT_SUFFIXES`]. `None` leaves them as they are.
    pub(super) scripts: Option<[Option<String>; 6]>,
    /// Why an edit to a YAML file couldn't be made; saving reports it.
    pub(super) edit_error: Option<String>,
    /// A `.butter` file's examples, from the file beside it, once they are
    /// edited. `None` leaves that file as it is.
    pub(super) examples: Option<TomlFile>,
}

/// The files beside a `.butter` file that hold its scripts: JavaScript, then
/// Python, each pre-request, post-response, tests.
pub(super) const SCRIPT_SUFFIXES: [&str; 6] = [
    "pre.js", "post.js", "test.js", "pre.py", "post.py", "test.py",
];

/// The scripts of a request or settings, in the order of [`SCRIPT_SUFFIXES`].
pub(super) fn scripts_of(
    js: [Option<&String>; 3],
    python: &crate::model::PythonScripts,
) -> [Option<String>; 6] {
    let [pre, post, tests] = js;
    let [py_pre, py_post, py_tests] = python.as_array();
    [pre, post, tests, py_pre, py_post, py_tests].map(Option::<&String>::cloned)
}

/// Splits scripts in the order of [`SCRIPT_SUFFIXES`] into the JavaScript
/// ones and the Python ones.
pub(super) fn split_scripts(
    scripts: [Option<String>; 6],
) -> ([Option<String>; 3], crate::model::PythonScripts) {
    let [pre, post, tests, py_pre, py_post, py_tests] = scripts;
    (
        [pre, post, tests],
        crate::model::PythonScripts {
            pre_request: py_pre,
            post_response: py_post,
            tests: py_tests,
        },
    )
}

#[derive(Debug, Clone)]
pub(super) enum Doc {
    Bru(Document),
    Butter(TomlFile),
    Yaml(crate::yaml::Document),
}

impl fmt::Display for Doc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Doc::Bru(doc) => doc.fmt(f),
            Doc::Butter(doc) => doc.fmt(f),
            Doc::Yaml(doc) => doc.fmt(f),
        }
    }
}

impl RequestFile {
    /// Reads and parses a request file: a `.bru` file as `.bru`, a `.yml`
    /// file as OpenCollection YAML, anything else as a `.butter` file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't valid.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, FileError> {
        let path = path.into();
        let text = fs::read_to_string(&path).map_err(|source| FileError::Io {
            path: path.clone(),
            source,
        })?;
        Self::unsaved(path, &text)
    }

    /// A file holding `text`, as if just read. Used for a file that isn't on
    /// disk yet: saving writes it only once something was changed.
    pub(super) fn unsaved(path: PathBuf, text: &str) -> Result<Self, FileError> {
        let parse_error = |line, message: &str| FileError::Parse {
            path: path.clone(),
            line,
            message: message.to_owned(),
        };
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let doc = if extension == "bru" {
            Doc::Bru(Document::parse(text).map_err(|e| parse_error(e.line(), e.message()))?)
        } else if matches!(extension, "yml" | "yaml") {
            Doc::Yaml(oc_map::parse(text).map_err(|e| parse_error(e.line(), e.message()))?)
        } else {
            Doc::Butter(TomlFile::parse(text).map_err(|e| parse_error(e.line(), e.message()))?)
        };
        Ok(Self {
            path,
            doc,
            saved: text.to_owned(),
            scripts: None,
            edit_error: None,
            examples: None,
        })
    }

    /// Why the file can't be edited, when it uses YAML Butter can't change
    /// without risking its meaning, such as anchors. It can still be read
    /// and sent.
    pub fn read_only(&self) -> Option<&str> {
        match &self.doc {
            Doc::Yaml(doc) => doc.read_only(),
            Doc::Bru(_) | Doc::Butter(_) => None,
        }
    }

    /// Makes an edit to a YAML file, keeping the first reason one couldn't
    /// be made for [`RequestFile::save`] to report.
    pub(super) fn edit_yaml(
        &mut self,
        edit: impl FnOnce(&mut crate::yaml::Document) -> Result<(), crate::yaml::EditError>,
    ) {
        if let Doc::Yaml(doc) = &mut self.doc
            && let Err(err) = edit(doc)
            && self.edit_error.is_none()
        {
            self.edit_error = Some(match err {
                crate::yaml::EditError::ReadOnly(reason)
                | crate::yaml::EditError::Broken(reason) => reason,
            });
        }
    }

    /// The parsed `.butter` file read as a document, for the readers in
    /// [`butter_map`]. A document always prints as valid TOML, so this only
    /// fails if that ever stops being true.
    pub(super) fn butter_parsed(&self) -> Option<toml_edit::Document<String>> {
        match &self.doc {
            Doc::Butter(file) => toml_edit::Document::parse(file.document().to_string()).ok(),
            Doc::Bru(_) | Doc::Yaml(_) => None,
        }
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file's text as it stands, unsaved edits included.
    /// The text with the edits made, or why they couldn't be made.
    pub(super) fn text(&self) -> Result<String, FileError> {
        match &self.edit_error {
            Some(reason) => Err(FileError::ReadOnly {
                path: self.path.clone(),
                reason: reason.clone(),
            }),
            None => Ok(self.doc.to_string()),
        }
    }

    /// The request as it currently stands, including unsaved edits. A
    /// `.butter` request's scripts are read from their files beside it.
    pub fn request(&self) -> Request {
        let stem = self
            .path
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned());
        match &self.doc {
            Doc::Bru(doc) => bru_map::request(doc, &stem),
            Doc::Yaml(doc) => oc_map::request(doc, &mut oc_map::Reader::new(), &stem),
            Doc::Butter(file) => {
                let text = file.document().to_string();
                // A document always prints as valid TOML, so this can't
                // fail; an empty request is the safe answer if it ever did.
                let Ok(parsed) = toml_edit::Document::parse(text) else {
                    return Request {
                        name: stem,
                        ..Request::default()
                    };
                };
                let mut reader = butter_map::Reader::new(parsed.raw());
                let mut request = butter_map::request(&parsed, &mut reader, &stem);
                (
                    [
                        request.script_pre_request,
                        request.script_post_response,
                        request.tests,
                    ],
                    request.python,
                ) = split_scripts(self.butter_scripts());
                request
            }
        }
    }

    /// A `.butter` file's scripts: those set to be saved, or else those in
    /// the files beside it. A file that can't be read counts as empty.
    pub(super) fn butter_scripts(&self) -> [Option<String>; 6] {
        if let Some(scripts) = &self.scripts {
            return scripts.clone();
        }
        let dir = self.path.parent().unwrap_or(Path::new("."));
        let stem = self
            .path
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned());
        SCRIPT_SUFFIXES.map(|suffix| {
            fs::read_to_string(dir.join(format!("{stem}.{suffix}")))
                .ok()
                .filter(|text| !text.trim().is_empty())
        })
    }

    /// The parsed `.bru` file, for edits the methods below don't cover.
    pub fn bru(&mut self) -> Option<&mut Document> {
        match &mut self.doc {
            Doc::Bru(doc) => Some(doc),
            Doc::Butter(_) | Doc::Yaml(_) => None,
        }
    }

    /// The parsed `.butter` file, for edits the methods below don't cover.
    pub fn butter(&mut self) -> Option<&mut TomlFile> {
        match &mut self.doc {
            Doc::Butter(doc) => Some(doc),
            Doc::Bru(_) | Doc::Yaml(_) => None,
        }
    }

    /// Whether there are edits that haven't been saved.
    pub fn is_modified(&self) -> bool {
        self.doc.to_string() != self.saved
    }

    /// Renames the request.
    pub fn set_name(&mut self, name: &str) {
        match &mut self.doc {
            Doc::Bru(_) => self.meta().set("name", name),
            Doc::Butter(file) => file.set("name", name),
            Doc::Yaml(_) => self.edit_yaml(|doc| doc.set(&["info", "name"], name)),
        }
    }

    /// Sets the request's position within its folder.
    pub fn set_seq(&mut self, seq: u32) {
        match &mut self.doc {
            Doc::Bru(_) => self.meta().set("seq", &seq.to_string()),
            Doc::Butter(file) => file.set("order", i64::from(seq)),
            Doc::Yaml(_) => self.edit_yaml(|doc| doc.set(&["info", "seq"], seq)),
        }
    }

    /// Sets the URL.
    pub fn set_url(&mut self, url: &str) {
        match &mut self.doc {
            Doc::Bru(_) => {
                let name = self.method_block_name();
                self.dict(&name).set("url", url);
            }
            Doc::Butter(file) => file.set("url", url),
            Doc::Yaml(doc) => {
                let block = yaml_block(doc);
                self.edit_yaml(|doc| doc.set(&[block, "url"], url));
            }
        }
    }

    /// Changes the HTTP method, keeping the URL and everything else.
    pub fn set_method(&mut self, method: Method) {
        match &mut self.doc {
            Doc::Bru(_) => {
                let current = self.method_block_name();
                let wanted = method.as_str().to_ascii_lowercase();
                if let Some(block) = self.bru_doc().block_mut(&current) {
                    block.rename(&wanted);
                }
            }
            Doc::Butter(file) => file.set("method", method.as_str()),
            Doc::Yaml(doc) => {
                let block = yaml_block(doc);
                self.edit_yaml(|doc| doc.set(&[block, "method"], method.as_str()));
            }
        }
    }

    /// Writes the file if it has unsaved edits. The new contents are written
    /// to a temporary file first and then moved into place, so the file is
    /// never left half-written. A `.butter` file's scripts are written to
    /// their files beside it; a script made empty has its file removed.
    ///
    /// # Errors
    ///
    /// Returns an error when the file or a script can't be written.
    pub fn save(&mut self) -> Result<(), FileError> {
        if let Some(reason) = self.edit_error.take() {
            return Err(FileError::ReadOnly {
                path: self.path.clone(),
                reason,
            });
        }
        let text = self.doc.to_string();
        if text != self.saved {
            write_atomically(&self.path, &text).map_err(|source| FileError::Io {
                path: self.path.clone(),
                source,
            })?;
            self.saved = text;
        }
        if let Some(scripts) = &self.scripts {
            save_scripts(&self.path, scripts)?;
            self.scripts = None;
        }
        self.save_examples()
    }

    /// Writes these assertions and JavaScript tests, and nothing else: the
    /// request's other scripts, Python ones included, and its settings aren't
    /// touched. Call it on a file just opened.
    ///
    /// # Errors
    ///
    /// Returns an error when a file can't be written, or when it wouldn't
    /// read back as asked. Nothing is changed then.
    pub fn save_checks(
        &mut self,
        assertions: &[KeyValue],
        tests: Option<&str>,
    ) -> Result<(), FileError> {
        let tests = tests.filter(|t| !t.trim().is_empty());
        let before = self.request();
        let mut wanted = before.clone();
        wanted.assertions = assertions.to_vec();
        wanted.tests = tests.map(str::to_owned);
        let beside = self.hold(&wanted, "these tests")?;
        if beside {
            save_script(&self.path, "test.js", tests)?;
        }
        self.save()
    }

    /// Writes everything of `request` but its scripts and tests, which stay
    /// as they are. Call it on a file just opened.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written, or when it wouldn't
    /// read back as asked. Nothing is changed then.
    pub fn save_request(&mut self, request: &Request) -> Result<(), FileError> {
        let now = self.request();
        let wanted = Request {
            script_pre_request: now.script_pre_request,
            script_post_response: now.script_post_response,
            tests: now.tests,
            python: now.python,
            ..request.clone()
        };
        self.hold(&wanted, "this request")?;
        self.save()
    }

    /// Makes the document hold `wanted`, checking that it reads back the
    /// same. Scripts in files beside it are left to the caller; returns
    /// whether that is where they are.
    fn hold(&mut self, wanted: &Request, what: &str) -> Result<bool, FileError> {
        self.set_request(wanted);
        let beside = self.scripts.take().is_some();
        let read = super::read_request(&self.path, &self.text()?)?;
        let tidy = |request: Request| {
            let mut request = if beside {
                without_scripts(request)
            } else {
                request
            };
            request.tests = request.tests.map(|t| t.trim().to_owned());
            request
        };
        if tidy(read) != tidy(wanted.clone()) {
            return Err(FileError::ReadOnly {
                path: self.path.clone(),
                reason: format!("it can't hold {what} as written"),
            });
        }
        Ok(beside)
    }

    /// The `.bru` document. Only called on `.bru` files.
    fn bru_doc(&mut self) -> &mut Document {
        self.bru().expect("only called for .bru files")
    }

    /// The name of the method block, creating a `get` block if there is none.
    fn method_block_name(&mut self) -> String {
        let doc = self.bru_doc();
        if let Some((method, _)) = bru_map::method_block(doc) {
            return method.as_str().to_ascii_lowercase();
        }
        doc.push_block(Block::dict("get"));
        "get".to_owned()
    }

    fn meta(&mut self) -> &mut crate::bru::Dict {
        self.dict("meta")
    }

    /// A dictionary block, created at the end of the file if missing.
    fn dict(&mut self, name: &str) -> &mut crate::bru::Dict {
        let doc = self.bru_doc();
        if doc.block(name).is_none() {
            doc.push_block(Block::dict(name));
        }
        doc.block_mut(name)
            .and_then(Block::as_dict_mut)
            .expect("the block exists and was created as a dictionary")
    }
}

/// `request` without what may be in files beside it.
pub(super) fn without_scripts(request: Request) -> Request {
    Request {
        script_pre_request: None,
        script_post_response: None,
        tests: None,
        python: crate::model::PythonScripts::default(),
        ..request
    }
}

/// The mapping of a YAML request that holds its method and URL: `graphql`
/// for a GraphQL request, `http` otherwise.
fn yaml_block(doc: &crate::yaml::Document) -> &'static str {
    match doc
        .get(&["info", "type"])
        .and_then(crate::yaml::Node::as_str)
    {
        Some("graphql") => "graphql",
        _ => "http",
    }
}

/// Writes the scripts of the `.butter` file at `path` beside it, as
/// `<stem>.pre.js`, `<stem>.post.py` and so on: only those that differ from
/// what is there. A blank script removes its file.
fn save_scripts(path: &Path, scripts: &[Option<String>; 6]) -> Result<(), FileError> {
    for (suffix, script) in SCRIPT_SUFFIXES.into_iter().zip(scripts) {
        save_script(path, suffix, script.as_deref())?;
    }
    Ok(())
}

/// One of them, `<stem>.<suffix>`.
fn save_script(path: &Path, suffix: &str, script: Option<&str>) -> Result<(), FileError> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let stem = path
        .file_stem()
        .map_or_default(|s| s.to_string_lossy().into_owned());
    let file = dir.join(format!("{stem}.{suffix}"));
    let io_error = |source| FileError::Io {
        path: file.clone(),
        source,
    };
    let wanted = script.filter(|s| !s.trim().is_empty());
    let current = match fs::read_to_string(&file) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(io_error(err)),
    };
    match (wanted, current.as_deref()) {
        (Some(text), Some(old)) if text == old => Ok(()),
        (Some(text), _) => write_atomically(&file, text).map_err(io_error),
        (None, Some(_)) => fs::remove_file(&file).map_err(io_error),
        (None, None) => Ok(()),
    }
}

/// Writes `text` to a temporary file next to `path`, then renames it over
/// `path`. On the same file system the rename replaces the file in one step.
pub(crate) fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&tmp, meta.permissions())?;
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
