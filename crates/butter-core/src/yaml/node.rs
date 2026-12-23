//! The tree a parsed document gives, and how to find a place in it.

use std::ops::Range;

use super::Value;

/// One step of a [`Path`]: a mapping key or a sequence position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seg<'a> {
    Key(&'a str),
    Index(usize),
}

impl<'a> From<&'a str> for Seg<'a> {
    fn from(key: &'a str) -> Self {
        Seg::Key(key)
    }
}

impl From<usize> for Seg<'_> {
    fn from(index: usize) -> Self {
        Seg::Index(index)
    }
}

/// Where a node is: the keys and positions leading to it from the top.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Path<'a>(pub(crate) Vec<Seg<'a>>);

impl<'a> Path<'a> {
    /// The top of the document.
    pub fn root() -> Self {
        Path(Vec::new())
    }

    /// This path with one more step.
    #[must_use]
    pub fn join(&self, seg: impl Into<Seg<'a>>) -> Self {
        let mut segs = self.0.clone();
        segs.push(seg.into());
        Path(segs)
    }

    pub fn segs(&self) -> &[Seg<'a>] {
        &self.0
    }
}

impl<'a, const N: usize> From<&[&'a str; N]> for Path<'a> {
    fn from(keys: &[&'a str; N]) -> Self {
        Path(keys.iter().map(|k| Seg::Key(k)).collect())
    }
}

impl<'a> From<&[&'a str]> for Path<'a> {
    fn from(keys: &[&'a str]) -> Self {
        Path(keys.iter().map(|k| Seg::Key(k)).collect())
    }
}

impl<'a, const N: usize> From<&[Seg<'a>; N]> for Path<'a> {
    fn from(segs: &[Seg<'a>; N]) -> Self {
        Path(segs.to_vec())
    }
}

impl<'a> From<&[Seg<'a>]> for Path<'a> {
    fn from(segs: &[Seg<'a>]) -> Self {
        Path(segs.to_vec())
    }
}

impl<'a> From<&Path<'a>> for Path<'a> {
    fn from(path: &Path<'a>) -> Self {
        path.clone()
    }
}

/// How a scalar is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    Plain,
    Single,
    Double,
    /// `|`, `|-`, `|+`.
    Literal,
    /// `>`, `>-`, `>+`.
    Folded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Scalar { text: String, style: Style },
    Seq(Vec<Item>),
    Map(Vec<Entry>),
}

/// A value in a parsed document: a scalar, a sequence or a mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub(crate) kind: Kind,
    /// The node's text: a scalar's characters (quotes and a block's header
    /// and lines included), a block collection's lines, or a flow
    /// collection's brackets and what is between them. Empty for a value
    /// left out, as in `key:`.
    pub(crate) span: Range<usize>,
    /// The line the node starts on, counting from 1.
    pub(crate) line: usize,
    /// Written in flow style, `[a, b]` or `{k: v}`, or inside such a
    /// collection.
    pub(crate) flow: bool,
}

/// A `key: value` of a mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub key: String,
    pub value: Node,
    pub slot: Slot,
}

/// An item of a sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub value: Node,
    pub slot: Slot,
}

/// The text an entry or item takes up, for replacing or removing it whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    /// The start of its first line, or where it starts when it shares that
    /// line with what holds it, as the first key after `- ` does.
    pub start: usize,
    /// Just past the newline of its last line, or the end of the text.
    pub end: usize,
    /// The column its key or `-` is at.
    pub indent: usize,
    /// It starts partway along a line, after `- `.
    pub mid_line: bool,
}

impl Node {
    pub(crate) fn null(at: usize, line: usize) -> Self {
        Node {
            kind: Kind::Scalar {
                text: String::new(),
                style: Style::Plain,
            },
            span: at..at,
            line,
            flow: false,
        }
    }

    /// The line the node starts on, counting from 1.
    pub fn line(&self) -> usize {
        self.line
    }

    /// The line a scalar's text starts on: the line after the header of a
    /// `|` or `>` block, the node's own line otherwise.
    pub fn text_line(&self) -> usize {
        match &self.kind {
            Kind::Scalar {
                style: Style::Literal | Style::Folded,
                ..
            } => self.line + 1,
            _ => self.line,
        }
    }

    /// The node at `path` below this one.
    pub fn at(&self, path: &[Seg<'_>]) -> Option<&Node> {
        let mut node = self;
        for seg in path {
            node = match (seg, &node.kind) {
                (Seg::Key(key), Kind::Map(entries)) => {
                    &entries.iter().find(|e| e.key == *key)?.value
                }
                (Seg::Index(i), Kind::Seq(items)) => &items.get(*i)?.value,
                _ => return None,
            };
        }
        Some(node)
    }

    /// The value of `key`, for a mapping.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.at(&[Seg::Key(key)])
    }

    /// Whether this is a mapping.
    pub fn is_map(&self) -> bool {
        matches!(self.kind, Kind::Map(_))
    }

    /// Whether this is a sequence.
    pub fn is_seq(&self) -> bool {
        matches!(self.kind, Kind::Seq(_))
    }

    /// Whether this is null: left out, `null`, `Null`, `NULL` or `~`.
    pub fn is_null(&self) -> bool {
        matches!(&self.kind, Kind::Scalar { text, style: Style::Plain }
            if matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL"))
    }

    /// A scalar's text, as written once quotes and escapes are undone.
    /// Numbers and booleans give their text, null gives `None`, and so do
    /// collections.
    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            Kind::Scalar { text, .. } if !self.is_null() => Some(text),
            _ => None,
        }
    }

    /// A plain `true` or `false`, in any of YAML's spellings.
    pub fn as_bool(&self) -> Option<bool> {
        match &self.kind {
            Kind::Scalar {
                text,
                style: Style::Plain,
            } => match text.as_str() {
                "true" | "True" | "TRUE" => Some(true),
                "false" | "False" | "FALSE" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    /// A whole number, quoted or not.
    pub fn as_i64(&self) -> Option<i64> {
        self.as_str()?.trim().parse().ok()
    }

    /// A mapping's entries, in file order.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &Node)> {
        let entries: &[Entry] = match &self.kind {
            Kind::Map(entries) => entries,
            _ => &[],
        };
        entries.iter().map(|e| (e.key.as_str(), &e.value))
    }

    /// A sequence's items, in file order.
    pub fn items(&self) -> impl Iterator<Item = &Node> {
        let items: &[Item] = match &self.kind {
            Kind::Seq(items) => items,
            _ => &[],
        };
        items.iter().map(|i| &i.value)
    }

    /// The node as a [`Value`]. Plain scalars that look like numbers or
    /// booleans become those; everything else is a string.
    pub fn to_value(&self) -> Value {
        match &self.kind {
            Kind::Scalar { text, style } => {
                if self.is_null() {
                    Value::Null
                } else if *style == Style::Plain {
                    self.as_bool().map_or_else(
                        || {
                            text.parse::<i64>()
                                .ok()
                                .filter(|n| n.to_string() == *text)
                                .map_or_else(|| Value::Str(text.clone()), Value::Int)
                        },
                        Value::Bool,
                    )
                } else {
                    Value::Str(text.clone())
                }
            }
            Kind::Seq(items) => Value::Seq(items.iter().map(|i| i.value.to_value()).collect()),
            Kind::Map(entries) => Value::Map(
                entries
                    .iter()
                    .map(|e| (e.key.clone(), e.value.to_value()))
                    .collect(),
            ),
        }
    }

    /// Whether the node has everything `value` has: like [`Node::holds`],
    /// but a mapping may have more keys.
    pub(crate) fn covers(&self, value: &Value) -> bool {
        match (&self.kind, value) {
            (Kind::Seq(items), Value::Seq(values)) => {
                items.len() == values.len()
                    && items.iter().zip(values).all(|(i, v)| i.value.covers(v))
            }
            (Kind::Map(_), Value::Map(values)) => values
                .iter()
                .all(|(k, v)| self.get(k).is_some_and(|n| n.covers(v))),
            _ => self.holds(value),
        }
    }

    /// Whether the node holds `value`. A string is held by any scalar with
    /// that text, so a file's `value: 200` isn't quoted again just because
    /// Butter reads it as text; a number or boolean is held only by a plain
    /// one. Mappings compare in order.
    pub(crate) fn holds(&self, value: &Value) -> bool {
        match (&self.kind, value) {
            (Kind::Scalar { .. }, Value::Null) => self.is_null(),
            (Kind::Scalar { text, .. }, Value::Str(s)) => !self.is_null() && text == s,
            (Kind::Scalar { .. }, v) if v.is_scalar() => self.to_value() == *v,
            (Kind::Seq(items), Value::Seq(values)) => {
                items.len() == values.len()
                    && items.iter().zip(values).all(|(i, v)| i.value.holds(v))
            }
            (Kind::Map(entries), Value::Map(values)) => {
                entries.len() == values.len()
                    && entries
                        .iter()
                        .zip(values)
                        .all(|(e, (k, v))| e.key == *k && e.value.holds(v))
            }
            _ => false,
        }
    }
}
