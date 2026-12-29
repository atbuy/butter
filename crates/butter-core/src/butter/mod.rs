//! Butter's own file format: TOML files with the `.butter` extension.
//!
//! A collection is a folder with a `collection.butter` file. Each request is
//! one `.butter` file; folders may have a `folder.butter`; environments live
//! in `environments/<name>.butter`. Scripts sit next to the request in their
//! own files, such as `create-order.pre.js`.
//!
//! ```toml
//! name = "Create order"
//! order = 2
//! method = "POST"
//! url = "{{baseUrl}}/orders"
//!
//! headers = [
//!   { name = "Content-Type", value = "application/json" },
//!   { name = "X-Debug", value = "1", enabled = false },
//! ]
//!
//! [body]
//! type = "json"
//! content = '''
//! {"sku": "TPS-001"}
//! '''
//! ```
//!
//! [`TomlFile`] reads and writes these files without changing anything that
//! wasn't edited: comments, spacing, key order, line endings and a missing
//! final newline all survive.

pub mod write;

use std::fmt;

use toml_edit::DocumentMut;

/// The extension of Butter's files.
pub const EXTENSION: &str = "butter";
/// The version of the format this Butter reads and writes.
pub const FORMAT_VERSION: i64 = 1;

/// Why a `.butter` file couldn't be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    line: usize,
    message: String,
}

impl ParseError {
    pub(crate) fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }

    /// The line the problem is on, counted from 1.
    pub fn line(&self) -> usize {
        self.line
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

/// The line a byte offset is on, counted from 1.
pub(crate) fn line_at(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// A `.butter` file, parsed for editing. Writing it back gives the same bytes
/// as were read, apart from the edits.
#[derive(Debug, Clone)]
pub struct TomlFile {
    doc: DocumentMut,
    /// Every line ended in `\r\n`.
    crlf: bool,
    /// The text ended with a line break.
    final_newline: bool,
}

impl TomlFile {
    /// Parses a file.
    ///
    /// # Errors
    ///
    /// Returns an error with its line when the text isn't valid TOML.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let (normalized, crlf) = normalize(text);
        let doc = normalized
            .parse::<DocumentMut>()
            .map_err(|err| syntax_error(&normalized, &err))?;
        Ok(Self {
            doc,
            crlf,
            final_newline: text.is_empty() || text.ends_with('\n'),
        })
    }

    /// A new, empty file.
    pub fn new() -> Self {
        Self {
            doc: DocumentMut::new(),
            crlf: false,
            final_newline: true,
        }
    }

    /// The document, for reading.
    pub fn document(&self) -> &DocumentMut {
        &self.doc
    }

    /// The document, for editing.
    pub fn document_mut(&mut self) -> &mut DocumentMut {
        &mut self.doc
    }

    /// Sets a top-level value, keeping the comment and spacing around the
    /// old value. New keys go after the existing top-level keys.
    pub fn set(&mut self, key: &str, value: impl Into<toml_edit::Value>) {
        let mut value = value.into();
        if let Some(old) = self.doc.get(key).and_then(toml_edit::Item::as_value) {
            *value.decor_mut() = old.decor().clone();
        }
        self.doc[key] = toml_edit::Item::Value(value);
    }
}

impl Default for TomlFile {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for TomlFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = self.doc.to_string();
        if !self.final_newline && text.ends_with('\n') {
            text.pop();
        }
        if self.crlf {
            text = text.replace('\n', "\r\n");
        }
        f.write_str(&text)
    }
}

/// The text with `\r\n` turned into `\n` when every line ends in `\r\n`,
/// and whether it did. Text with mixed line endings is left alone, and so is
/// text with a stray `\r` before one, which the parser has to see to refuse.
pub(crate) fn normalize(text: &str) -> (String, bool) {
    let lines = text.matches('\n').count();
    let crlf = lines > 0 && text.matches("\r\n").count() == lines && !text.contains("\r\r\n");
    if crlf {
        (text.replace("\r\n", "\n"), true)
    } else {
        (text.to_owned(), false)
    }
}

pub(crate) fn syntax_error(text: &str, err: &toml_edit::TomlError) -> ParseError {
    let line = err.span().map_or(1, |span| line_at(text, span.start));
    // The library's message spans several lines with a pointer under the
    // problem; its first line is the useful part.
    let message = err
        .message()
        .lines()
        .next()
        .unwrap_or("invalid TOML")
        .trim()
        .to_owned();
    ParseError::new(line, format!("not valid TOML: {message}"))
}
