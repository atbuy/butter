use std::fmt;

use super::annotation::Annotation;
use super::document::{
    Block, Body, Dict, DictLine, Document, Entry, INDENT_WIDTH, Item, List, ListItem, ListLine,
    Newline, Text,
};

/// Why a `.bru` file couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    line: usize,
    message: String,
}

impl ParseError {
    fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }

    /// The line the problem starts on, counting from 1.
    pub fn line(&self) -> usize {
        self.line
    }

    /// What went wrong.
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

/// Blocks whose contents are free text rather than `key: value` lines.
const TEXT_BLOCKS: &[&str] = &[
    "body:json",
    "body:text",
    "body:xml",
    "body:sparql",
    "body:graphql",
    "body:graphql:vars",
    "script:pre-request",
    "script:post-response",
    "tests",
    "docs",
    "example",
    // The parts of an example, which is read as a document of its own.
    "request",
    "response",
];

/// The marker that opens and closes a multi-line value.
const MULTILINE: &str = "'''";
const LIST_OPEN: &str = "[";
const LIST_CLOSE: &str = "]";

/// The keys written outside the blocks of an example, which never open one,
/// even with a value of `{`.
const LOOSE_KEYS: [&str; 5] = ["name", "description", "url", "method", "mode"];

/// Parses a document, or with `nested` the inside of an `example` block,
/// where blocks are opened as `name: {` and `key: value` lines may stand
/// outside them: those are kept as a dictionary block without a name.
pub(super) fn document(text: &str, nested: bool) -> Result<Document, ParseError> {
    let newline = match text.find('\n') {
        Some(i) if text[..i].ends_with('\r') => Newline::CrLf,
        _ => Newline::Lf,
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut items = Vec::new();
    let mut trivia = String::new();
    let mut i = 0;
    while i < lines.len() {
        let found = header(content(lines[i]))
            .filter(|(name, _)| !nested || !LOOSE_KEYS.contains(&name.trim_end_matches(':')));
        if let Some((name, open)) = found {
            let name = if nested {
                name.trim_end_matches(':')
            } else {
                name
            };
            loose(std::mem::take(&mut trivia), nested, newline, &mut items)?;
            let (block, next) = block(&lines, i, name, open, newline)?;
            items.push(Item::Block(block));
            i = next;
        } else {
            // A multi-line value is one line, whatever is in it.
            let (_, next) = if nested {
                dict_line(&lines, i, newline)?
            } else {
                (DictLine::Other(String::new()), i + 1)
            };
            trivia.extend(lines[i..next].iter().copied());
            i = next;
        }
    }
    loose(trivia, nested, newline, &mut items)?;
    Ok(Document { items, newline })
}

/// Adds the lines found outside blocks.
fn loose(
    text: String,
    nested: bool,
    newline: Newline,
    items: &mut Vec<Item>,
) -> Result<(), ParseError> {
    if text.is_empty() {
        return Ok(());
    }
    if !nested || text.trim().is_empty() {
        items.push(Item::Trivia(text));
        return Ok(());
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut entries = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (line, next) = dict_line(&lines, i, newline)?;
        entries.push(line);
        i = next;
    }
    items.push(Item::Block(Block::loose(entries, newline)));
    Ok(())
}

/// A line without its line ending.
fn content(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// The line ending of a line, if it has one.
fn eol(line: &str) -> &str {
    &line[content(line).len()..]
}

/// Recognises a block's opening line, such as `body:json {`.
fn header(line: &str) -> Option<(&str, char)> {
    let line = line.trim_end();
    let open = line.chars().last().filter(|c| matches!(c, '{' | '['))?;
    let name = line[..line.len() - 1].trim_end();
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'));
    valid.then_some((name, open))
}

/// Whether a line closes a block: the closing bracket in the first column.
fn is_close(line: &str, close: char) -> bool {
    let line = content(line).trim_end();
    line.len() == 1 && line.starts_with(close)
}

fn block(
    lines: &[&str],
    start: usize,
    name: &str,
    open: char,
    newline: Newline,
) -> Result<(Block, usize), ParseError> {
    let close = if open == '[' { ']' } else { '}' };
    let never_closed = || {
        ParseError::new(
            start + 1,
            format!("block `{name}` is never closed: add a line with `{close}` after it"),
        )
    };
    let mut i = start + 1;
    let body = if open == '[' {
        let mut items = Vec::new();
        while i < lines.len() && !is_close(lines[i], close) {
            items.push(list_line(lines[i]));
            i += 1;
        }
        Body::List(List {
            lines: items,
            newline,
        })
    } else if TEXT_BLOCKS.contains(&name) {
        let mut text = Vec::new();
        while i < lines.len() && !is_close(lines[i], close) {
            text.push(lines[i].to_owned());
            i += 1;
        }
        Body::Text(Text {
            lines: text,
            newline,
        })
    } else {
        let mut entries = Vec::new();
        while i < lines.len() && !is_close(lines[i], close) {
            let (line, next) = dict_line(lines, i, newline)?;
            entries.push(line);
            i = next;
        }
        Body::Dict(Dict {
            lines: entries,
            newline,
        })
    };
    let footer = lines.get(i).ok_or_else(never_closed)?;
    let block = Block {
        name: name.to_owned(),
        header: lines[start].to_owned(),
        body,
        footer: (*footer).to_owned(),
    };
    Ok((block, i + 1))
}

/// Reads one `key: value` entry, which may continue over several lines.
fn dict_line(
    lines: &[&str],
    start: usize,
    newline: Newline,
) -> Result<(DictLine, usize), ParseError> {
    let mut annotations = Vec::new();
    let first = start;
    let mut start = start;
    while let Some((annotation, count)) = Annotation::read(&lines[start..]) {
        annotations.push(annotation);
        start += count;
    }
    // Above anything but an entry they are lines like any other.
    let stray = |annotations: &[Annotation]| {
        let raw = annotations.iter().map(|a| a.raw.as_str()).collect();
        Ok((DictLine::Other(raw), start))
    };
    let Some(&raw) = lines.get(start) else {
        return stray(&annotations);
    };
    let line = content(raw);
    let rest = line.trim_start();
    let indent = &line[..line.len() - rest.len()];
    let Some((key_raw, key, enabled, after_key)) = split_key(rest) else {
        if start > first {
            return stray(&annotations);
        }
        return Ok((DictLine::Other(raw.to_owned()), start + 1));
    };
    let value_start = after_key
        .char_indices()
        .find(|&(i, c)| i > 0 && c != ' ' && c != '\t')
        .map_or(after_key.len(), |(i, _)| i);
    let (sep, value_raw) = after_key.split_at(value_start);

    let mut entry = Entry {
        annotations,
        indent: indent.to_owned(),
        key_raw: key_raw.to_owned(),
        sep: sep.to_owned(),
        value_raw: value_raw.to_owned(),
        eol: eol(raw).to_owned(),
        newline,
        key,
        value: value_raw.trim().to_owned(),
        enabled,
    };

    if value_raw.trim() == LIST_OPEN {
        return list_value(lines, start, entry);
    }
    if value_raw.trim() != MULTILINE {
        return Ok((DictLine::Entry(entry), start + 1));
    }

    // A multi-line value runs until a line holding only `'''`, or that and
    // the type of a form part: `''' @contentType(text/plain)`.
    let end = (start + 1..lines.len())
        .find(|&i| {
            let line = content(lines[i]).trim();
            line == MULTILINE || part_type(line).is_some()
        })
        .ok_or_else(|| {
            ParseError::new(
                start + 1,
                format!(
                    "the multi-line value of `{}` is never ended: add a line with `{MULTILINE}`",
                    entry.key
                ),
            )
        })?;
    let inner_indent = indent.len() + INDENT_WIDTH;
    let value: Vec<&str> = lines[start + 1..end]
        .iter()
        .map(|line| strip_indent(content(line), inner_indent))
        .collect();
    let mut value_raw = format!("{value_raw}{}", eol(raw));
    for line in &lines[start + 1..end] {
        value_raw.push_str(line);
    }
    value_raw.push_str(content(lines[end]));
    entry.value_raw = value_raw;
    entry.value = value.join("\n");
    if let Some(part_type) = part_type(content(lines[end]).trim()) {
        entry.value.push(' ');
        entry.value.push_str(part_type);
    }
    eol(lines[end]).clone_into(&mut entry.eol);
    Ok((DictLine::Entry(entry), end + 1))
}

/// The `@contentType(…)` after the end of a form part's multi-line value.
fn part_type(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(MULTILINE)?.trim_start();
    (rest.starts_with("@contentType(") && rest.ends_with(')')).then_some(rest)
}

/// A list value, such as `tags: [`, one item a line, up to a line holding
/// only `]`. Its value is the items joined with `\n`.
fn list_value(
    lines: &[&str],
    start: usize,
    mut entry: Entry,
) -> Result<(DictLine, usize), ParseError> {
    let end = (start + 1..lines.len())
        .find(|&i| content(lines[i]).trim() == LIST_CLOSE)
        .ok_or_else(|| {
            ParseError::new(
                start + 1,
                format!(
                    "the list of `{}` is never ended: add a line with `{LIST_CLOSE}`",
                    entry.key
                ),
            )
        })?;
    let mut value_raw = format!("{}{}", entry.value_raw, eol(lines[start]));
    for line in &lines[start + 1..end] {
        value_raw.push_str(line);
    }
    value_raw.push_str(content(lines[end]));
    entry.value = lines[start + 1..end]
        .iter()
        .map(|line| content(line).trim())
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    entry.value_raw = value_raw;
    eol(lines[end]).clone_into(&mut entry.eol);
    Ok((DictLine::Entry(entry), end + 1))
}

/// Splits `key: value` (without indentation) into the key as written, the key,
/// whether it is enabled, and the rest of the line starting at the `:`.
fn split_key(rest: &str) -> Option<(&str, String, bool, &str)> {
    let enabled = !rest.starts_with('~');
    let unprefixed = rest.strip_prefix('~').unwrap_or(rest);
    let prefix = rest.len() - unprefixed.len();

    if let Some(quoted) = unprefixed.strip_prefix('"') {
        // A quoted key: `"a: b": value`, with `\"` and `\\` escapes.
        let mut key = String::new();
        let mut chars = quoted.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => key.push(chars.next()?.1),
                '"' => {
                    let end = prefix + 1 + i + 1;
                    let after = &rest[end..];
                    return after
                        .starts_with(':')
                        .then(|| (&rest[..end], key, enabled, after));
                }
                _ => key.push(c),
            }
        }
        return None;
    }

    let colon = rest.find(':')?;
    let key = rest[prefix..colon].trim_end();
    if key.is_empty() {
        return None;
    }
    Some((&rest[..colon], key.to_owned(), enabled, &rest[colon..]))
}

/// Removes up to `width` leading spaces or tabs.
fn strip_indent(line: &str, width: usize) -> &str {
    let n = line
        .bytes()
        .take(width)
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    &line[n..]
}

fn list_line(raw: &str) -> ListLine {
    let line = content(raw);
    let rest = line.trim_start();
    if rest.is_empty() {
        return ListLine::Other(raw.to_owned());
    }
    let indent = &line[..line.len() - rest.len()];
    let value_raw = rest.trim_end().trim_end_matches(',').trim_end();
    let after = &rest[value_raw.len()..];
    ListLine::Item(ListItem {
        indent: indent.to_owned(),
        value_raw: value_raw.to_owned(),
        after: after.to_owned(),
        eol: eol(raw).to_owned(),
        value: value_raw.trim_start_matches('~').to_owned(),
        enabled: !value_raw.starts_with('~'),
    })
}
