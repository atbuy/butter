//! A file's changes, as the Git panel shows them: hunk by hunk, with line
//! numbers on both sides, the words that changed within a line, and the
//! colours request files are read in.

use std::ops::Range;
use std::path::Path;

use butter_core::git::diff::{DiffLine, FileDiff, LineKind};
use gpui::{App, HighlightStyle, Hsla, StyledText, combine_highlights};
use gpui_component::ActiveTheme as _;

use crate::theme;

/// What a row of the diff is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// The hunk's `@@` line, with its buttons.
    Hunk(usize),
    /// A line of hunk `.0`.
    Line(usize, usize),
}

/// The rows of `diff`, top to bottom.
pub fn rows(diff: &FileDiff) -> Vec<Row> {
    let mut rows = Vec::new();
    for (h, hunk) in diff.hunks.iter().enumerate() {
        rows.push(Row::Hunk(h));
        rows.extend((0..hunk.lines.len()).map(|l| Row::Line(h, l)));
    }
    rows
}

/// How a request file's line is coloured: the name of each part's colour
/// in the syntax theme, or `None` for a `{{variable}}`.
pub fn spans(line: &str, path: &Path) -> Vec<(Range<usize>, Option<&'static str>)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let bru = ext == "bru";
    let yaml = matches!(ext, "yml" | "yaml");
    let mut out = Vec::new();
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    if rest.starts_with('#') || (bru && rest.starts_with("//")) {
        return vec![(indent..line.len(), Some("comment"))];
    }
    // A key before `=` (TOML) or `:` (.bru and YAML), after a YAML list's
    // `- `.
    let (indent, rest) = match rest.strip_prefix("- ") {
        Some(item) if yaml => (indent + 2, item),
        _ => (indent, rest),
    };
    let separator = if bru || yaml { ':' } else { '=' };
    let mut start = indent;
    if let Some(at) = rest.find(separator) {
        let key = rest[..at].trim_end();
        if !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.~\"'".contains(c))
        {
            out.push((indent..indent + key.len(), Some("property")));
            start = indent + at + 1;
        }
    }
    // Strings, numbers and words after it.
    let bytes = line.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' if !bru => {
                let from = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
                out.push((from..i, Some("string")));
            }
            b'0'..=b'9' if i == start || !bytes[i - 1].is_ascii_alphanumeric() => {
                let from = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                if i == bytes.len() || !bytes[i].is_ascii_alphabetic() {
                    out.push((from..i, Some("number")));
                }
            }
            b't' | b'f' if line[i..].starts_with("true") || line[i..].starts_with("false") => {
                let len = if bytes[i] == b't' { 4 } else { 5 };
                let before = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
                let after = bytes
                    .get(i + len)
                    .is_none_or(|b| !b.is_ascii_alphanumeric());
                if before && after {
                    out.push((i..i + len, Some("boolean")));
                }
                i += len;
            }
            _ => i += 1,
        }
    }
    // Variables, over whatever they sit in.
    let mut from = 0;
    while let Some(open) = line[from..].find("{{") {
        let open = from + open;
        let Some(close) = line[open..].find("}}") else {
            break;
        };
        let close = open + close + 2;
        out.retain(|(r, _)| r.end <= open || r.start >= close || r.start < open && r.end > close);
        out.push((open..close, None));
        from = close;
    }
    out.sort_by_key(|(r, _)| r.start);
    // Spans inside a string stay, as the variable's colour wins there.
    let mut kept: Vec<(Range<usize>, Option<&'static str>)> = Vec::new();
    for (range, style) in out {
        match kept.last() {
            Some((last, _)) if range.start < last.end => {
                if style.is_none() {
                    kept.push((range, style));
                }
            }
            _ => kept.push((range, style)),
        }
    }
    kept
}

/// The line's text, coloured, with its changed words marked.
pub fn styled_line(line: &DiffLine, path: &Path, cx: &App) -> StyledText {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    let syntax: Vec<(Range<usize>, HighlightStyle)> = spans(&line.text, path)
        .into_iter()
        .filter_map(|(range, name)| {
            let style = match name {
                Some(name) => theme.highlight_theme.style(name)?,
                None => HighlightStyle {
                    color: Some(colors.variable),
                    ..HighlightStyle::default()
                },
            };
            Some((range, style))
        })
        .collect();
    let mark = change_color(line.kind, cx).opacity(0.35);
    let words = line.changed.iter().map(|r| {
        (
            r.clone(),
            HighlightStyle {
                background_color: Some(mark),
                ..HighlightStyle::default()
            },
        )
    });
    let highlights: Vec<_> = combine_highlights(syntax, words).collect();
    StyledText::new(line.text.replace('\t', " ")).with_highlights(highlights)
}

/// The colour of added or removed lines.
pub fn change_color(kind: LineKind, cx: &App) -> Hsla {
    let colors = theme::colors(cx);
    match kind {
        LineKind::Added => colors.status_success,
        LineKind::Removed => colors.status_client_error,
        LineKind::Context => cx.theme().muted_foreground,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named<'a>(line: &'a str, path: &str) -> Vec<(&'a str, Option<&'static str>)> {
        spans(line, Path::new(path))
            .into_iter()
            .map(|(r, s)| (&line[r], s))
            .collect()
    }

    #[test]
    fn request_lines_are_coloured_by_part() {
        assert_eq!(
            named(r#"url = "{{baseUrl}}/orders""#, "a.butter"),
            [
                ("url", Some("property")),
                (r#""{{baseUrl}}/orders""#, Some("string")),
                ("{{baseUrl}}", None),
            ]
        );
        assert_eq!(
            named(
                "  { name = \"limit\", value = 10, enabled = false },",
                "a.butter"
            )
            .into_iter()
            .filter(|(_, s)| *s != Some("string"))
            .collect::<Vec<_>>(),
            [("10", Some("number")), ("false", Some("boolean"))]
        );
        assert_eq!(
            named("# a note", "a.butter"),
            [("# a note", Some("comment"))]
        );
        assert_eq!(
            named("  url: {{host}}/x", "a.bru"),
            [("url", Some("property")), ("{{host}}", None)]
        );
        assert_eq!(
            named("    - name: X-Team", "folder.yml"),
            [("name", Some("property"))]
        );
        assert_eq!(
            named("  url: \"{{baseUrl}}/x\"", "a.yml"),
            [
                ("url", Some("property")),
                ("\"{{baseUrl}}/x\"", Some("string")),
                ("{{baseUrl}}", None),
            ]
        );
    }
}
