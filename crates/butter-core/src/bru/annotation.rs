//! The `@name(…)` lines written above an entry, such as
//! `@description('The most to return.')`.

use super::document::{INDENT, Newline};

const TRIPLE: &str = "'''";
const DESCRIPTION: &str = "description";

/// One annotation, as written and as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Annotation {
    /// Its lines, indentation and line endings included.
    pub raw: String,
    pub name: String,
    pub value: Option<String>,
}

impl Annotation {
    /// Reads the annotation at the start of `lines` and how many of them it
    /// takes. `None` when the first isn't one: `@name: value` is an entry.
    pub fn read(lines: &[&str]) -> Option<(Self, usize)> {
        let first = lines.first()?;
        let line = first.trim();
        let rest = line.strip_prefix('@')?;
        let end = rest
            .find(|c: char| matches!(c, '(' | ')' | ':') || c.is_whitespace())
            .unwrap_or(rest.len());
        let (name, args) = rest.split_at(end);
        if name.is_empty() {
            return None;
        }
        let found = |raw: String, value: Option<String>, count| {
            let name = name.to_owned();
            Some((Self { raw, name, value }, count))
        };
        if args.is_empty() {
            return found((*first).to_owned(), None, 1);
        }
        let inner = args.strip_prefix('(')?;
        if let Some(value) = one_line(inner) {
            return found((*first).to_owned(), Some(value), 1);
        }
        // A text over several lines, up to a line ending with `''')`.
        let head = inner.strip_prefix(TRIPLE)?;
        let last = (1..lines.len()).find(|&i| lines[i].contains(TRIPLE))?;
        let tail = lines[last].trim_end().strip_suffix(')')?;
        let tail = tail.strip_suffix(TRIPLE)?;
        let mut text = vec![head];
        text.extend(
            lines[1..last]
                .iter()
                .map(|l| l.trim_end_matches(['\r', '\n'])),
        );
        text.push(tail);
        let mut value = dedent(text);
        if name == DESCRIPTION {
            value = value.replace(r"\'\'\'", TRIPLE).replace(r"\\'", r"\'");
        }
        found(lines[..=last].concat(), Some(value), last + 1)
    }

    pub fn is_description(&self) -> bool {
        self.name == DESCRIPTION
    }

    /// A description, written above an entry with this indentation.
    pub fn description(text: &str, indent: &str, newline: Newline) -> Self {
        let nl = newline.as_str();
        let arg = if text.contains('\n') {
            let text = text.replace(r"\'", r"\\'").replace(TRIPLE, r"\'\'\'");
            let mut out = format!("{TRIPLE}{nl}");
            for line in text.lines() {
                if !line.is_empty() {
                    out.extend([indent, INDENT, line]);
                }
                out.push_str(nl);
            }
            out + indent + TRIPLE
        } else if text.contains('\'') {
            format!("\"{}\"", text.replace('\\', r"\\").replace('"', "\\\""))
        } else {
            format!("'{text}'")
        };
        Self {
            raw: format!("{indent}@{DESCRIPTION}({arg}){nl}"),
            name: DESCRIPTION.to_owned(),
            value: Some(text.to_owned()),
        }
    }
}

/// The value of arguments closed on the same line, after their `(`.
fn one_line(inner: &str) -> Option<String> {
    if let Some(rest) = inner.strip_prefix(TRIPLE) {
        return rest
            .strip_suffix(')')?
            .strip_suffix(TRIPLE)
            .map(str::to_owned);
    }
    if let Some(rest) = inner.strip_prefix('\'')
        && let Some((value, ")")) = rest.split_once('\'')
    {
        return Some(value.to_owned());
    }
    if let Some(rest) = inner.strip_prefix('"')
        && let Some(value) = double_quoted(rest)
    {
        return Some(value);
    }
    match inner.split_once(')') {
        Some((value, "")) => Some(value.to_owned()),
        _ => None,
    }
}

/// The text of a double-quoted argument, when `")` ends it and the line.
fn double_quoted(rest: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return (chars.as_str() == ")").then_some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                c @ ('"' | '\\') => out.push(c),
                c => out.extend(['\\', c]),
            },
            c => out.push(c),
        }
    }
    None
}

/// The lines without the blank ones that the markers are on, and without
/// the indentation they share.
fn dedent(mut lines: Vec<&str>) -> String {
    if lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    if lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let shared = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let lines: Vec<&str> = lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                ""
            } else {
                &l[shared..]
            }
        })
        .collect();
    lines.join("\n")
}
