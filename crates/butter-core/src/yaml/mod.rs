//! Reading and editing YAML files without losing anything.
//!
//! [`Document`] keeps the exact text of a file. Reading it gives a tree of
//! [`Node`]s; an edit changes only the lines it has to, so comments, blank
//! lines, quoting, key order and anything Butter doesn't understand stay as
//! they were, and saving a one-field change gives a one-line diff.
//!
//! The parser covers the YAML that collection files use: block mappings and
//! sequences, plain and quoted values, literal and folded multi-line values,
//! comments, and flow collections written on one line. A file that is valid
//! YAML but uses something beyond that, such as anchors, tags or a value
//! spread over several lines in quotes, is still read, through a full YAML
//! reader, but opens read-only: [`Document::read_only`] says why, and edits
//! are refused rather than risking a change to the file's meaning.
//!
//! ```
//! use butter_core::yaml::{Document, Value};
//!
//! let text = "info:\n  name: Get user # shown in the tree\n  seq: 1\n";
//! let mut doc = Document::parse(text).unwrap();
//! assert_eq!(doc.to_string(), text);
//! assert_eq!(doc.get(&["info", "name"]).and_then(|n| n.as_str()), Some("Get user"));
//!
//! doc.set(&["info", "seq"], Value::Int(2)).unwrap();
//! assert_eq!(doc.to_string(), "info:\n  name: Get user # shown in the tree\n  seq: 2\n");
//! ```

mod edit;
mod node;
mod parse;
mod render;

pub use edit::EditError;
pub use node::{Node, Path, Seg};
pub use parse::ParseError;

use std::fmt;

/// A YAML value to write: what an edit puts into a document.
///
/// Mappings keep their key order. Strings are written plain when that reads
/// back as the same string, in double quotes otherwise, and as a literal block
/// (`|-`) when they span several lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Seq(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl Value {
    /// A string value.
    pub fn str(s: impl Into<String>) -> Self {
        Value::Str(s.into())
    }

    /// A mapping from `(key, value)` pairs, in order.
    pub fn map<K: Into<String>>(entries: impl IntoIterator<Item = (K, Value)>) -> Self {
        Value::Map(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// The value of `key`, for a mapping.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn is_scalar(&self) -> bool {
        !matches!(self, Value::Seq(_) | Value::Map(_))
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.to_owned())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Value::Int(n)
    }
}

impl From<u32> for Value {
    fn from(n: u32) -> Self {
        Value::Int(i64::from(n))
    }
}

/// `value` as the text of a new file. Top-level `spaced_keys` get a blank
/// line before them, except the first.
pub fn to_text(value: &Value, spaced_keys: &[&str]) -> String {
    render::document(value, spaced_keys)
}

/// The line ending a document uses. Lines an edit adds use the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Newline {
    Lf,
    CrLf,
}

impl Newline {
    fn of(text: &str) -> Self {
        match text.find('\n') {
            Some(i) if text[..i].ends_with('\r') => Newline::CrLf,
            _ => Newline::Lf,
        }
    }
}

/// A parsed YAML file that remembers its exact original text.
///
/// `Document::parse(s)?.to_string() == s` holds for every input that parses.
#[derive(Debug, Clone)]
pub struct Document {
    text: String,
    root: Node,
    newline: Newline,
    /// Why the file can't be edited, when it uses YAML beyond what the
    /// editor covers.
    read_only: Option<String>,
    /// Top-level keys that get a blank line before them when added.
    spaced_keys: &'static [&'static str],
}

impl Document {
    /// Parses YAML text.
    ///
    /// Valid YAML the editor doesn't cover gives a read-only document: see
    /// [`Document::read_only`].
    ///
    /// # Errors
    ///
    /// Returns where and why the text isn't valid YAML, or holds more than
    /// one document.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let newline = Newline::of(text);
        match parse::parse(text) {
            Ok(root) => Ok(Self {
                text: text.to_owned(),
                root,
                newline,
                read_only: None,
                spaced_keys: &[],
            }),
            Err(err) if err.is_unsupported() => {
                let root = parse::parse_foreign(text).map_err(|_| err.clone())?;
                Ok(Self {
                    text: text.to_owned(),
                    root,
                    newline,
                    read_only: Some(format!("line {}: {}", err.line(), err.message())),
                    spaced_keys: &[],
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Sets the top-level keys that get a blank line before them when an
    /// edit adds them, to match the style of the files.
    #[must_use]
    pub fn with_spaced_keys(mut self, keys: &'static [&'static str]) -> Self {
        self.spaced_keys = keys;
        self
    }

    /// Why the document can't be edited, when it uses YAML the editor
    /// doesn't cover, such as anchors or tags. Edits to such a document
    /// return [`EditError::ReadOnly`].
    pub fn read_only(&self) -> Option<&str> {
        self.read_only.as_deref()
    }

    /// The top of the document.
    pub fn root(&self) -> &Node {
        &self.root
    }

    /// The node at `path`, made of keys and sequence positions.
    pub fn get<'p>(&self, path: impl Into<Path<'p>>) -> Option<&Node> {
        self.root.at(&path.into().0)
    }
}

impl fmt::Display for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}
