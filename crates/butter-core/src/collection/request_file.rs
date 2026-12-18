//! Editing one request file and saving only what changed.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::bru_map;
use crate::bru::{Block, Document, ParseError};
use crate::model::{Method, Request};

/// Why a collection file couldn't be read or written.
#[derive(Debug)]
pub enum FileError {
    Io { path: PathBuf, source: io::Error },
    Parse { path: PathBuf, source: ParseError },
}

impl FileError {
    /// The file the error is about.
    pub fn path(&self) -> &Path {
        match self {
            FileError::Io { path, .. } | FileError::Parse { path, .. } => path,
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            FileError::Parse { path, source } => write!(
                f,
                "{}:{}: {}",
                path.display(),
                source.line(),
                source.message()
            ),
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FileError::Io { source, .. } => Some(source),
            FileError::Parse { source, .. } => Some(source),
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
    doc: Document,
    saved: String,
}

impl RequestFile {
    /// Reads and parses a request file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't valid.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, FileError> {
        let path = path.into();
        let saved = fs::read_to_string(&path).map_err(|source| FileError::Io {
            path: path.clone(),
            source,
        })?;
        let doc = Document::parse(&saved).map_err(|source| FileError::Parse {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path, doc, saved })
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The request as it currently stands, including unsaved edits.
    pub fn request(&self) -> Request {
        let stem = self
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        bru_map::request(&self.doc, &stem)
    }

    /// The parsed file, for edits the methods below don't cover.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The parsed file, for editing.
    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    /// Whether there are edits that haven't been saved.
    pub fn is_modified(&self) -> bool {
        self.doc.to_string() != self.saved
    }

    /// Renames the request.
    pub fn set_name(&mut self, name: &str) {
        self.meta().set("name", name);
    }

    /// Sets the request's position within its folder.
    pub fn set_seq(&mut self, seq: u32) {
        self.meta().set("seq", &seq.to_string());
    }

    /// Sets the URL.
    pub fn set_url(&mut self, url: &str) {
        let name = self.method_block_name();
        self.dict(&name).set("url", url);
    }

    /// Changes the HTTP method, keeping the URL and everything else.
    pub fn set_method(&mut self, method: Method) {
        let current = self.method_block_name();
        let wanted = method.as_str().to_ascii_lowercase();
        if let Some(block) = self.doc.block_mut(&current) {
            block.rename(&wanted);
        }
    }

    /// Writes the file if it has unsaved edits. The new contents are written
    /// to a temporary file first and then moved into place, so the file is
    /// never left half-written.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn save(&mut self) -> Result<(), FileError> {
        let text = self.doc.to_string();
        if text == self.saved {
            return Ok(());
        }
        write_atomically(&self.path, &text).map_err(|source| FileError::Io {
            path: self.path.clone(),
            source,
        })?;
        self.saved = text;
        Ok(())
    }

    /// The name of the method block, creating a `get` block if there is none.
    fn method_block_name(&mut self) -> String {
        if let Some((method, _)) = bru_map::method_block(&self.doc) {
            return method.as_str().to_ascii_lowercase();
        }
        self.doc.push_block(Block::dict("get"));
        "get".to_owned()
    }

    fn meta(&mut self) -> &mut crate::bru::Dict {
        self.dict("meta")
    }

    /// A dictionary block, created at the end of the file if missing.
    fn dict(&mut self, name: &str) -> &mut crate::bru::Dict {
        if self.doc.block(name).is_none() {
            self.doc.push_block(Block::dict(name));
        }
        self.doc
            .block_mut(name)
            .and_then(Block::as_dict_mut)
            .expect("the block exists and was created as a dictionary")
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
