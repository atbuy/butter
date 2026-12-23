//! Turning YAML text into a [`Node`] tree that knows where each part is.

use std::fmt;

use super::node::{Entry, Item, Kind, Node, Slot, Style};

/// Why YAML text couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    line: usize,
    message: String,
    /// The text may be valid YAML that the editor doesn't cover.
    unsupported: bool,
}

impl ParseError {
    fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
            unsupported: false,
        }
    }

    fn unsupported(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
            unsupported: true,
        }
    }

    /// The line the problem is on, counting from 1.
    pub fn line(&self) -> usize {
        self.line
    }

    /// What went wrong.
    pub fn message(&self) -> &str {
        &self.message
    }

    pub(super) fn is_unsupported(&self) -> bool {
        self.unsupported
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

/// One line of the text.
#[derive(Debug)]
struct Line {
    start: usize,
    /// Where the line's text ends, before `\n` or `\r\n`.
    end: usize,
    /// Where the next line starts.
    next: usize,
    /// Leading spaces.
    indent: usize,
}

struct Parser<'t> {
    text: &'t str,
    lines: Vec<Line>,
}

/// Parses `text` with the editor's parser.
pub(super) fn parse(text: &str) -> Result<Node> {
    let parser = Parser::new(text);
    parser.document()
}

impl<'t> Parser<'t> {
    fn new(text: &'t str) -> Self {
        let mut lines = Vec::new();
        let mut start = if text.starts_with('\u{feff}') { 3 } else { 0 };
        while start < text.len() || lines.is_empty() {
            let rest = &text[start..];
            let (end, next) = match rest.find('\n') {
                Some(i) => {
                    let end = if rest[..i].ends_with('\r') { i - 1 } else { i };
                    (start + end, start + i + 1)
                }
                None => (text.len(), text.len()),
            };
            let indent = text[start..end].bytes().take_while(|b| *b == b' ').count();
            lines.push(Line {
                start,
                end,
                next,
                indent,
            });
            if next >= text.len() {
                break;
            }
            start = next;
        }
        Self { text, lines }
    }

    /// The text of line `i` after its indentation.
    fn content(&self, i: usize) -> &'t str {
        let line = &self.lines[i];
        &self.text[line.start + line.indent..line.end]
    }

    /// Whether line `i` holds nothing but spaces or a comment.
    fn is_skippable(&self, i: usize) -> bool {
        let content = self.content(i).trim_start_matches([' ', '\t']);
        content.is_empty() || content.starts_with('#')
    }

    /// The first line from `from` on with something on it.
    fn next_content(&self, from: usize) -> Option<usize> {
        (from..self.lines.len()).find(|&i| !self.is_skippable(i))
    }

    fn is_doc_marker(&self, i: usize) -> bool {
        let line = &self.lines[i];
        line.indent == 0 && {
            let c = self.content(i);
            ["---", "..."].iter().any(|m| {
                c == *m || c.starts_with(&format!("{m} ")) || c.starts_with(&format!("{m}\t"))
            })
        }
    }

    fn document(&self) -> Result<Node> {
        let Some(mut first) = self.next_content(0) else {
            return Ok(Node::null(self.lines[0].start, 1));
        };
        if self.content(first).starts_with('%') {
            return Err(ParseError::unsupported(
                first + 1,
                "directives such as `%YAML` can't be edited",
            ));
        }
        if self.is_doc_marker(first) && self.content(first).starts_with("---") {
            let rest = self.content(first)[3..].trim_start();
            if !(rest.is_empty() || rest.starts_with('#')) {
                return Err(ParseError::unsupported(
                    first + 1,
                    "a value on the `---` line can't be edited",
                ));
            }
            match self.next_content(first + 1) {
                Some(next) => first = next,
                None => return Ok(Node::null(self.lines[first].end, first + 1)),
            }
        }
        self.check_structure_line(first)?;
        let line = &self.lines[first];
        let (node, last) = self.block(first, line.start + line.indent, None)?;
        if let Some(j) = self.next_content(last + 1) {
            if self.is_doc_marker(j) {
                return Err(ParseError::unsupported(
                    j + 1,
                    "more than one document in a file can't be edited",
                ));
            }
            return Err(ParseError::new(
                j + 1,
                "unexpected text here; check its indentation",
            ));
        }
        Ok(node)
    }

    /// Checks that a line holding structure isn't indented with tabs.
    fn check_structure_line(&self, i: usize) -> Result<()> {
        if self.content(i).starts_with('\t') {
            return Err(ParseError::new(i + 1, "YAML can't be indented with tabs"));
        }
        if self.is_doc_marker(i) {
            return Err(ParseError::unsupported(
                i + 1,
                "more than one document in a file can't be edited",
            ));
        }
        Ok(())
    }

    /// A node starting at byte `pos` of line `i`, in a block whose parent is
    /// indented by `parent` columns (`None` for the top). Returns the node and
    /// the last line it takes.
    fn block(&self, i: usize, pos: usize, parent: Option<usize>) -> Result<(Node, usize)> {
        let rest = &self.text[pos..self.lines[i].end];
        if is_seq_marker(rest) {
            self.seq(i, pos)
        } else if self.key_at(i, pos)?.is_some() {
            self.map(i, pos)
        } else if rest.starts_with('|') || rest.starts_with('>') {
            self.block_scalar(i, pos, parent)
        } else {
            let node = self.inline(i, pos)?;
            Ok((node, i))
        }
    }

    fn col(&self, i: usize, pos: usize) -> usize {
        pos - self.lines[i].start
    }

    fn mid_line(&self, i: usize, pos: usize) -> bool {
        let line = &self.lines[i];
        pos != line.start + line.indent
    }

    /// A block sequence whose first `-` is at byte `pos` of line `i`.
    fn seq(&self, first: usize, pos: usize) -> Result<(Node, usize)> {
        let col = self.col(first, pos);
        let mid_line = self.mid_line(first, pos);
        let mut items = Vec::new();
        let mut i = first;
        let mut dash = pos;
        let last = loop {
            let line = &self.lines[i];
            let after = dash + 1;
            let vpos = skip_spaces(self.text, after, line.end);
            let (value, last) = if vpos >= line.end || self.text[vpos..].starts_with('#') {
                match self.next_content(i + 1) {
                    Some(j) if self.lines[j].indent > col => {
                        self.check_structure_line(j)?;
                        let l = &self.lines[j];
                        self.block(j, l.start + l.indent, Some(col))?
                    }
                    _ => (Node::null(after, i + 1), i),
                }
            } else {
                self.block(i, vpos, Some(col))?
            };
            let start = if items.is_empty() && mid_line {
                pos
            } else {
                line.start
            };
            items.push(Item {
                value,
                slot: Slot {
                    start,
                    end: self.lines[last].next,
                    indent: col,
                    mid_line: items.is_empty() && mid_line,
                },
            });
            match self.next_content(last + 1) {
                Some(j) if self.lines[j].indent == col && is_seq_marker(self.content(j)) => {
                    i = j;
                    dash = self.lines[j].start + col;
                }
                Some(j) if self.lines[j].indent > col => {
                    return Err(self.indent_error(j));
                }
                _ => break last,
            }
        };
        let node = Node {
            kind: Kind::Seq(items),
            span: pos..self.lines[last].end,
            line: first + 1,
            flow: false,
        };
        Ok((node, last))
    }

    fn indent_error(&self, j: usize) -> ParseError {
        if self.content(j).starts_with('\t') {
            ParseError::new(j + 1, "YAML can't be indented with tabs")
        } else {
            ParseError::unsupported(
                j + 1,
                "this line is indented more than the one before; a value over several lines must be quoted or written as a block (`|`)",
            )
        }
    }

    /// A block mapping whose first key is at byte `pos` of line `i`.
    fn map(&self, first: usize, pos: usize) -> Result<(Node, usize)> {
        let col = self.col(first, pos);
        let mid_line = self.mid_line(first, pos);
        let mut entries: Vec<Entry> = Vec::new();
        let mut i = first;
        let mut kpos = pos;
        let last = loop {
            let line = &self.lines[i];
            let Some((key, colon)) = self.key_at(i, kpos)? else {
                return Err(ParseError::new(i + 1, "expected `key: value`"));
            };
            if entries.iter().any(|e| e.key == key) {
                return Err(ParseError::new(i + 1, format!("`{key}` appears twice")));
            }
            let after = colon + 1;
            let vpos = skip_spaces(self.text, after, line.end);
            let (value, last) = if vpos >= line.end || self.text[vpos..].starts_with('#') {
                match self.next_content(i + 1) {
                    Some(j) if self.lines[j].indent > col => {
                        self.check_structure_line(j)?;
                        let l = &self.lines[j];
                        self.block(j, l.start + l.indent, Some(col))?
                    }
                    Some(j) if self.lines[j].indent == col && is_seq_marker(self.content(j)) => {
                        self.seq(j, self.lines[j].start + col)?
                    }
                    _ => (Node::null(after, i + 1), i),
                }
            } else {
                let rest = &self.text[vpos..line.end];
                if rest.starts_with('|') || rest.starts_with('>') {
                    self.block_scalar(i, vpos, Some(col))?
                } else {
                    (self.inline(i, vpos)?, i)
                }
            };
            let first_entry = entries.is_empty();
            entries.push(Entry {
                key,
                value,
                slot: Slot {
                    start: if first_entry && mid_line {
                        pos
                    } else {
                        line.start
                    },
                    end: self.lines[last].next,
                    indent: col,
                    mid_line: first_entry && mid_line,
                },
            });
            match self.next_content(last + 1) {
                Some(j) if self.lines[j].indent == col => {
                    if self.is_doc_marker(j) {
                        break last;
                    }
                    if is_seq_marker(self.content(j)) {
                        return Err(ParseError::new(
                            j + 1,
                            "a list item can't follow `key: value` at the same indentation",
                        ));
                    }
                    i = j;
                    kpos = self.lines[j].start + col;
                }
                Some(j) if self.lines[j].indent > col => return Err(self.indent_error(j)),
                _ => break last,
            }
        };
        let node = Node {
            kind: Kind::Map(entries),
            span: pos..self.lines[last].end,
            line: first + 1,
            flow: false,
        };
        Ok((node, last))
    }

    /// The key at byte `pos` of line `i` and where its `:` is, if the line
    /// holds `key: …` there.
    fn key_at(&self, i: usize, pos: usize) -> Result<Option<(String, usize)>> {
        let end = self.lines[i].end;
        let rest = &self.text[pos..end];
        let line = i + 1;
        let colon_after = |p: usize| -> Option<usize> {
            let p = skip_spaces(self.text, p, end);
            let after = &self.text[p..end];
            (after == ":" || after.starts_with(": ") || after.starts_with(":\t")).then_some(p)
        };
        match rest.chars().next() {
            None | Some('#' | '[' | '{' | '|' | '>') => Ok(None),
            Some('"') => match double_quoted(&self.text[pos..end]) {
                Some((key, len)) => Ok(colon_after(pos + len).map(|c| (key, c))),
                None => Ok(None),
            },
            Some('\'') => match single_quoted(&self.text[pos..end]) {
                Some((key, len)) => Ok(colon_after(pos + len).map(|c| (key, c))),
                None => Ok(None),
            },
            Some('?') if rest == "?" || rest.starts_with("? ") => Err(ParseError::unsupported(
                line,
                "complex keys (`? key`) can't be edited",
            )),
            Some('-') if is_seq_marker(rest) => Ok(None),
            Some(_) => {
                let mut colon = None;
                let bytes = rest.as_bytes();
                for (j, &b) in bytes.iter().enumerate() {
                    if b == b'#' && j > 0 && matches!(bytes[j - 1], b' ' | b'\t') {
                        break;
                    }
                    if b == b':' && (j + 1 == bytes.len() || matches!(bytes[j + 1], b' ' | b'\t')) {
                        colon = Some(j);
                        break;
                    }
                }
                let Some(colon) = colon else {
                    return Ok(None);
                };
                let key = rest[..colon].trim_end();
                if key.is_empty() {
                    return Err(ParseError::new(line, "a key is missing before `:`"));
                }
                if let Some(c) = key.chars().next()
                    && matches!(c, '&' | '*' | '!')
                {
                    return Err(unsupported_indicator(line, c));
                }
                if matches!(key.chars().next(), Some('%' | '@' | '`' | ',' | ']' | '}')) {
                    return Err(ParseError::new(
                        line,
                        format!("`{}` can't start a key; put it in quotes", &key[..1]),
                    ));
                }
                Ok(Some((key.to_owned(), pos + colon)))
            }
        }
    }

    /// A value written on one line, starting at byte `pos` of line `i`.
    fn inline(&self, i: usize, pos: usize) -> Result<Node> {
        let end = self.lines[i].end;
        let rest = &self.text[pos..end];
        let line = i + 1;
        let first = rest.chars().next().unwrap_or(' ');
        let (kind, len, flow) = match first {
            '"' => {
                let (text, len) = double_quoted(rest).ok_or_else(|| {
                    if rest.len() > 1 && double_quoted_open(rest) {
                        ParseError::unsupported(
                            line,
                            "a quoted value over several lines can't be edited",
                        )
                    } else {
                        ParseError::new(line, "a quoted value isn't closed, or has a bad escape")
                    }
                })?;
                (
                    Kind::Scalar {
                        text,
                        style: Style::Double,
                    },
                    len,
                    false,
                )
            }
            '\'' => {
                let (text, len) = single_quoted(rest).ok_or_else(|| {
                    ParseError::unsupported(
                        line,
                        "a quoted value over several lines can't be edited",
                    )
                })?;
                (
                    Kind::Scalar {
                        text,
                        style: Style::Single,
                    },
                    len,
                    false,
                )
            }
            '[' | '{' => {
                let mut flow = Flow {
                    text: self.text,
                    pos,
                    end,
                    line,
                };
                let node = flow.node()?;
                return self.after_value(i, flow.pos, node);
            }
            '&' | '*' | '!' => return Err(unsupported_indicator(line, first)),
            '%' | '@' | '`' | ',' | ']' | '}' => {
                return Err(ParseError::new(
                    line,
                    format!("`{first}` can't start a value; put the value in quotes"),
                ));
            }
            '-' | '?' | ':' if rest.len() == 1 || rest[1..].starts_with([' ', '\t']) => {
                return Err(ParseError::new(
                    line,
                    format!("`{first} ` can't start a value here; put the value in quotes"),
                ));
            }
            _ => {
                let len = plain_len(rest);
                let text = rest[..len].trim_end_matches([' ', '\t']);
                if text.contains(": ") || text.contains(":\t") || text.ends_with(':') {
                    return Err(ParseError::new(
                        line,
                        "a value can't contain `: ` unless it is in quotes",
                    ));
                }
                (
                    Kind::Scalar {
                        text: text.to_owned(),
                        style: Style::Plain,
                    },
                    text.len(),
                    false,
                )
            }
        };
        let node = Node {
            kind,
            span: pos..pos + len,
            line,
            flow,
        };
        self.after_value(i, pos + len, node)
    }

    /// Checks that only spaces and a comment follow a value on its line.
    fn after_value(&self, i: usize, at: usize, node: Node) -> Result<Node> {
        let end = self.lines[i].end;
        let rest = &self.text[at..end];
        let trimmed = rest.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || (trimmed.starts_with('#') && trimmed.len() < rest.len()) {
            Ok(node)
        } else {
            Err(ParseError::new(
                i + 1,
                format!("unexpected `{}` after the value", trimmed.trim_end()),
            ))
        }
    }

    /// A `|` or `>` value whose header is at byte `pos` of line `i`, inside
    /// something indented by `parent` columns (`None` at the top).
    fn block_scalar(&self, i: usize, pos: usize, parent: Option<usize>) -> Result<(Node, usize)> {
        let header = self.block_header(i, pos)?;
        let indent = match header.indent {
            Some(n) => Some(parent.unwrap_or(0) + n),
            None => (i + 1..self.lines.len())
                .find(|&j| !self.is_blank(j))
                .map(|j| self.lines[j].indent)
                .filter(|&n| parent.is_none_or(|p| n > p)),
        };

        // The lines of the value: blank ones, and ones indented enough.
        let mut content = Vec::new();
        let mut last_text = None;
        if let Some(indent) = indent {
            for j in i + 1..self.lines.len() {
                if self.is_blank(j) {
                    content.push(j);
                } else if self.lines[j].indent >= indent {
                    content.push(j);
                    last_text = Some(j);
                } else {
                    break;
                }
            }
        }
        let indent = indent.unwrap_or(0);
        // Blank lines after the last line of text belong to the value only
        // when it keeps its trailing line breaks.
        let (body, trailing): (Vec<usize>, Vec<usize>) = content
            .iter()
            .partition(|&&j| last_text.is_some_and(|last| j <= last));
        let strip = |j: usize| -> &str {
            let l = &self.lines[j];
            self.text.get(l.start + indent..l.end).unwrap_or_default()
        };
        let lines: Vec<&str> = body.iter().map(|&j| strip(j)).collect();
        let mut text = if header.style == Style::Literal {
            lines.iter().fold(String::new(), |mut out, line| {
                out.push_str(line);
                out.push('\n');
                out
            })
        } else {
            fold(&lines)
        };
        match header.chomp {
            Chomp::Strip => text.truncate(text.trim_end_matches('\n').len()),
            Chomp::Clip => {}
            Chomp::Keep => text.extend(trailing.iter().map(|_| '\n')),
        }
        let last = if header.chomp == Chomp::Keep {
            trailing.last().copied().or(last_text)
        } else {
            last_text
        }
        .unwrap_or(i);
        let node = Node {
            kind: Kind::Scalar {
                text,
                style: header.style,
            },
            span: pos..self.lines[last].end,
            line: i + 1,
            flow: false,
        };
        Ok((node, last))
    }

    /// Whether line `i` holds only spaces.
    fn is_blank(&self, i: usize) -> bool {
        let l = &self.lines[i];
        self.text[l.start..l.end].bytes().all(|b| b == b' ')
    }

    /// The header of a `|` or `>` value at byte `pos` of line `i`.
    fn block_header(&self, i: usize, pos: usize) -> Result<BlockHeader> {
        let header = &self.text[pos..self.lines[i].end];
        let mut chars = header.char_indices();
        let style = match chars.next() {
            Some((_, '|')) => Style::Literal,
            _ => Style::Folded,
        };
        let mut chomp = Chomp::Clip;
        let mut indent = None;
        let mut rest_at = header.len();
        for (j, c) in chars {
            match c {
                '-' if chomp == Chomp::Clip => chomp = Chomp::Strip,
                '+' if chomp == Chomp::Clip => chomp = Chomp::Keep,
                '1'..='9' if indent.is_none() => indent = c.to_digit(10).map(|d| d as usize),
                _ => {
                    rest_at = j;
                    break;
                }
            }
        }
        let after = &header[rest_at..];
        let trimmed = after.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || (trimmed.starts_with('#') && trimmed.len() < after.len()) {
            Ok(BlockHeader {
                style,
                chomp,
                indent,
            })
        } else {
            Err(ParseError::new(i + 1, "unexpected text after `|` or `>`"))
        }
    }
}

/// What the first line of a `|` or `>` value says about it.
struct BlockHeader {
    style: Style,
    chomp: Chomp,
    /// An explicit indentation for the lines, relative to the parent.
    indent: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chomp {
    Strip,
    Clip,
    Keep,
}

/// Folds the lines of a `>` value: a line break between two lines of text
/// becomes a space, blank lines become line breaks, and lines indented more
/// keep their breaks.
fn fold(lines: &[&str]) -> String {
    let mut out = String::new();
    let mut seen_text = false;
    let mut breaks = 0;
    let mut prev_spaced = false;
    for line in lines {
        if line.is_empty() {
            breaks += 1;
            continue;
        }
        let spaced = line.starts_with([' ', '\t']);
        if seen_text {
            if breaks == 0 {
                out.push(if prev_spaced || spaced { '\n' } else { ' ' });
            } else {
                let n = if prev_spaced || spaced {
                    breaks + 1
                } else {
                    breaks
                };
                out.extend(std::iter::repeat_n('\n', n));
            }
        } else {
            out.extend(std::iter::repeat_n('\n', breaks));
        }
        out.push_str(line);
        breaks = 0;
        seen_text = true;
        prev_spaced = spaced;
    }
    if seen_text {
        out.push('\n');
    }
    out.extend(std::iter::repeat_n('\n', breaks));
    out
}

fn unsupported_indicator(line: usize, c: char) -> ParseError {
    let what = match c {
        '&' => "anchors (`&name`)",
        '*' => "aliases (`*name`)",
        _ => "tags (`!tag`)",
    };
    ParseError::unsupported(line, format!("{what} can't be edited"))
}

fn is_seq_marker(rest: &str) -> bool {
    rest == "-" || rest.starts_with("- ") || rest.starts_with("-\t")
}

fn skip_spaces(text: &str, mut pos: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < end && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    pos
}

/// The length of a plain value: up to a comment or the end of the line.
fn plain_len(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    for j in 1..bytes.len() {
        if bytes[j] == b'#' && matches!(bytes[j - 1], b' ' | b'\t') {
            return j;
        }
    }
    rest.len()
}

/// Whether `rest` opens a double-quoted value that the line doesn't close.
fn double_quoted_open(rest: &str) -> bool {
    let mut escaped = false;
    for c in rest[1..].chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return false,
            _ => {}
        }
    }
    true
}

/// A double-quoted value at the start of `s`: its text and how many bytes
/// it takes, quotes included. `None` if it isn't closed or has a bad escape.
pub(super) fn double_quoted(s: &str) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut chars = s.char_indices().skip(1);
    while let Some((j, c)) = chars.next() {
        match c {
            '"' => return Some((out, j + 1)),
            '\\' => {
                let (_, e) = chars.next()?;
                match e {
                    '0' => out.push('\0'),
                    'a' => out.push('\u{7}'),
                    'b' => out.push('\u{8}'),
                    't' | '\t' => out.push('\t'),
                    'n' => out.push('\n'),
                    'v' => out.push('\u{b}'),
                    'f' => out.push('\u{c}'),
                    'r' => out.push('\r'),
                    'e' => out.push('\u{1b}'),
                    ' ' => out.push(' '),
                    '"' => out.push('"'),
                    '/' => out.push('/'),
                    '\\' => out.push('\\'),
                    'N' => out.push('\u{85}'),
                    '_' => out.push('\u{a0}'),
                    'L' => out.push('\u{2028}'),
                    'P' => out.push('\u{2029}'),
                    'x' | 'u' | 'U' => {
                        let n = match e {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        let mut code = 0u32;
                        for _ in 0..n {
                            let (_, h) = chars.next()?;
                            code = code * 16 + h.to_digit(16)?;
                        }
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                }
            }
            _ => out.push(c),
        }
    }
    None
}

/// A single-quoted value at the start of `s`: its text and how many bytes
/// it takes. `''` stands for one quote.
pub(super) fn single_quoted(s: &str) -> Option<(String, usize)> {
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut j = 1;
    while j < bytes.len() {
        if bytes[j] == b'\'' {
            if bytes.get(j + 1) == Some(&b'\'') {
                out.push('\'');
                j += 2;
                continue;
            }
            return Some((out, j + 1));
        }
        let c = s[j..].chars().next()?;
        out.push(c);
        j += c.len_utf8();
    }
    None
}

/// A flow collection on one line: `[a, b]` or `{key: value}`.
struct Flow<'t> {
    text: &'t str,
    pos: usize,
    end: usize,
    line: usize,
}

impl Flow<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..self.end].chars().next()
    }

    fn skip(&mut self) {
        self.pos = skip_spaces(self.text, self.pos, self.end);
    }

    fn open_error(&self) -> ParseError {
        ParseError::unsupported(
            self.line,
            "a bracketed list or mapping over several lines can't be edited",
        )
    }

    fn node(&mut self) -> Result<Node> {
        self.skip();
        match self.peek() {
            None => Err(self.open_error()),
            Some('[') => self.seq(),
            Some('{') => self.map(),
            Some(_) => self.scalar(false),
        }
    }

    /// Steps past a `,`, or stops at `close`.
    fn separator(&mut self, close: char) -> Result<()> {
        self.skip();
        match self.peek() {
            Some(',') => {
                self.pos += 1;
                Ok(())
            }
            Some(c) if c == close => Ok(()),
            None => Err(self.open_error()),
            Some(c) => Err(ParseError::new(
                self.line,
                format!("expected `,` or `{close}`, found `{c}`"),
            )),
        }
    }

    /// Whether the collection ends here, at `close`; steps past it if so.
    fn closes(&mut self, close: char) -> Result<bool> {
        self.skip();
        match self.peek() {
            None => Err(self.open_error()),
            Some(c) if c == close => {
                self.pos += 1;
                Ok(true)
            }
            Some(_) => Ok(false),
        }
    }

    fn seq(&mut self) -> Result<Node> {
        let start = self.pos;
        self.pos += 1;
        let mut items = Vec::new();
        while !self.closes(']')? {
            let value = self.node()?;
            let slot = Slot {
                start: value.span.start,
                end: value.span.end,
                indent: 0,
                mid_line: true,
            };
            items.push(Item { value, slot });
            self.separator(']')?;
        }
        Ok(self.flow_node(Kind::Seq(items), start))
    }

    fn map(&mut self) -> Result<Node> {
        let start = self.pos;
        self.pos += 1;
        let mut entries: Vec<Entry> = Vec::new();
        while !self.closes('}')? {
            let key_node = self.scalar(true)?;
            let key = key_node.as_str().unwrap_or_default().to_owned();
            if entries.iter().any(|e| e.key == key) {
                return Err(ParseError::new(self.line, format!("`{key}` appears twice")));
            }
            self.skip();
            let value = if self.peek() == Some(':') {
                self.pos += 1;
                self.skip();
                if matches!(self.peek(), Some(',' | '}')) {
                    Node::null(self.pos, self.line)
                } else {
                    self.node()?
                }
            } else {
                Node::null(self.pos, self.line)
            };
            let slot = Slot {
                start: key_node.span.start,
                end: value.span.end.max(key_node.span.end),
                indent: 0,
                mid_line: true,
            };
            entries.push(Entry {
                key,
                value: Node {
                    flow: true,
                    ..value
                },
                slot,
            });
            self.separator('}')?;
        }
        Ok(self.flow_node(Kind::Map(entries), start))
    }

    fn flow_node(&self, kind: Kind, start: usize) -> Node {
        Node {
            kind,
            span: start..self.pos,
            line: self.line,
            flow: true,
        }
    }

    /// A scalar inside a flow collection. A key ends at `:`.
    fn scalar(&mut self, key: bool) -> Result<Node> {
        let start = self.pos;
        let rest = &self.text[self.pos..self.end];
        let (text, len, style) = match self.peek() {
            Some('"') => {
                let (t, l) = double_quoted(rest).ok_or_else(|| self.open_error())?;
                (t, l, Style::Double)
            }
            Some('\'') => {
                let (t, l) = single_quoted(rest).ok_or_else(|| self.open_error())?;
                (t, l, Style::Single)
            }
            Some(c @ ('&' | '*' | '!')) => return Err(unsupported_indicator(self.line, c)),
            Some(c @ ('[' | '{')) if key => {
                return Err(ParseError::unsupported(
                    self.line,
                    format!("a `{c}` key can't be edited"),
                ));
            }
            _ => {
                let bytes = rest.as_bytes();
                let mut len = 0;
                while len < bytes.len() {
                    let b = bytes[len];
                    if matches!(b, b',' | b'[' | b']' | b'{' | b'}') {
                        break;
                    }
                    if b == b':'
                        && (len + 1 == bytes.len()
                            || matches!(bytes[len + 1], b' ' | b',' | b']' | b'}'))
                    {
                        break;
                    }
                    if b == b'#' && len > 0 && bytes[len - 1] == b' ' {
                        return Err(ParseError::new(
                            self.line,
                            "a comment can't go inside brackets",
                        ));
                    }
                    len += 1;
                }
                let t = rest[..len].trim_end();
                if t.is_empty() {
                    return Err(ParseError::new(
                        self.line,
                        "a value is missing in the brackets",
                    ));
                }
                (t.to_owned(), t.len(), Style::Plain)
            }
        };
        self.pos += len;
        Ok(Node {
            kind: Kind::Scalar { text, style },
            span: start..start + len,
            line: self.line,
            flow: true,
        })
    }
}

/// Reads `text` with a full YAML reader, for a file the editor's parser
/// doesn't cover. The nodes it gives have no positions.
pub(super) fn parse_foreign(text: &str) -> Result<Node> {
    use yaml_rust2::YamlLoader;
    let docs = YamlLoader::load_from_str(text)
        .map_err(|e| ParseError::new(e.marker().line(), e.info().to_owned()))?;
    if docs.len() > 1 {
        return Err(ParseError::new(1, "the file holds more than one document"));
    }
    match docs.first() {
        Some(doc) => foreign_node(doc),
        None => Ok(Node::null(0, 1)),
    }
}

/// A node from a full YAML reader's value, without positions.
fn foreign_node(y: &yaml_rust2::Yaml) -> Result<Node> {
    use yaml_rust2::Yaml;
    let slot = Slot {
        start: 0,
        end: 0,
        indent: 0,
        mid_line: false,
    };
    let scalar = |text: String, style| Kind::Scalar { text, style };
    let kind = match y {
        Yaml::String(s) => scalar(s.clone(), Style::Double),
        Yaml::Real(s) => scalar(s.clone(), Style::Plain),
        Yaml::Integer(n) => scalar(n.to_string(), Style::Plain),
        Yaml::Boolean(b) => scalar(b.to_string(), Style::Plain),
        Yaml::Null => scalar(String::new(), Style::Plain),
        Yaml::Array(items) => Kind::Seq(
            items
                .iter()
                .map(|i| {
                    Ok(Item {
                        value: foreign_node(i)?,
                        slot: slot.clone(),
                    })
                })
                .collect::<Result<_>>()?,
        ),
        Yaml::Hash(hash) => Kind::Map(
            hash.iter()
                .map(|(k, v)| {
                    let key = match k {
                        Yaml::String(s) | Yaml::Real(s) => s.clone(),
                        Yaml::Integer(n) => n.to_string(),
                        Yaml::Boolean(b) => b.to_string(),
                        _ => String::new(),
                    };
                    Ok(Entry {
                        key,
                        value: foreign_node(v)?,
                        slot: slot.clone(),
                    })
                })
                .collect::<Result<_>>()?,
        ),
        Yaml::Alias(_) | Yaml::BadValue => {
            return Err(ParseError::new(
                1,
                "the file has a value that can't be read",
            ));
        }
    };
    Ok(Node {
        kind,
        span: 0..0,
        line: 1,
        flow: false,
    })
}
