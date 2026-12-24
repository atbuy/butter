//! Reading and writing `.bru` files without losing anything.
//!
//! A `.bru` file is a sequence of named blocks:
//!
//! ```text
//! meta {
//!   name: Get user
//!   seq: 1
//! }
//!
//! body:json {
//!   { "id": 1 }
//! }
//!
//! vars:secret [
//!   password
//! ]
//! ```
//!
//! There are three kinds of block. A *dictionary* block holds `key: value` lines,
//! a *text* block holds free text such as a JSON body or a script, and a *list*
//! block holds one value per line.
//!
//! [`Document`] keeps every byte of the original file: blank lines, line endings,
//! indentation, key order and anything it doesn't understand. Turning a parsed
//! document back into text gives exactly the input, and an edit rewrites only the
//! lines it touches, so saving a one-field change produces a one-line diff.
//!
//! ```
//! use butter_core::bru::Document;
//!
//! let text = "meta {\n  name: Get user\n  seq: 1\n}\n";
//! let mut doc = Document::parse(text).unwrap();
//! assert_eq!(doc.to_string(), text);
//!
//! let meta = doc.block_mut("meta").unwrap().as_dict_mut().unwrap();
//! assert_eq!(meta.get("name"), Some("Get user"));
//! meta.set("seq", "2");
//! assert_eq!(doc.to_string(), "meta {\n  name: Get user\n  seq: 2\n}\n");
//! ```

mod annotation;
mod document;
mod parse;

pub use document::{Block, Body, Dict, Document, Entry, List, ListItem, Text};
pub use parse::ParseError;
