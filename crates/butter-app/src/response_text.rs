//! Turning response bytes into lines to show: JSON pretty-printed, raw
//! messages with their bodies, binary data summed up, and secrets hidden.
//! Plain functions, run off the UI thread for large responses.

use std::fmt::Write as _;
use std::ops::Range;

use butter_core::http::format_size;
use butter_core::json_format;
use butter_core::vars::mask_secrets;

use crate::var_scope::MASK;

/// Lines longer than this are cut where shown; the rest is summed up.
const LONGEST_LINE: usize = 10_000;

/// What a view shows: its lines in one buffer, and how to colour them.
/// One buffer with line offsets keeps a response of a million lines to a
/// few allocations; strings are made only for the lines in view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doc {
    /// Every line, each followed by a newline.
    text: String,
    /// Where each line starts in `text`.
    starts: Vec<usize>,
    /// The lines that are labels between parts, such as "Request" in the
    /// raw view, in order.
    headings: Vec<usize>,
    /// The line with the most bytes, to size the view's width by.
    pub widest: usize,
    /// Whether the lines are JSON, to colour.
    pub json: bool,
}

impl Doc {
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// Line `ix`, without its newline.
    pub fn line(&self, ix: usize) -> &str {
        let start = self.starts[ix];
        let end = self.starts.get(ix + 1).copied().unwrap_or(self.text.len()) - 1;
        &self.text[start..end]
    }

    pub fn is_heading(&self, ix: usize) -> bool {
        self.headings.binary_search(&ix).is_ok()
    }

    fn push(&mut self, line: &str, heading: bool) {
        let ix = self.starts.len();
        self.starts.push(self.text.len());
        let count = line.chars().count();
        if count > LONGEST_LINE {
            let end = line
                .char_indices()
                .nth(LONGEST_LINE)
                .map_or(line.len(), |(i, _)| i);
            self.text.push_str(&line[..end]);
            let _ = write!(self.text, " … {} more characters", count - LONGEST_LINE);
        } else {
            self.text.push_str(line);
        }
        self.text.push('\n');
        if heading {
            self.headings.push(ix);
        } else if ix == 0 || self.line(ix).len() > self.line(self.widest).len() {
            self.widest = ix;
        }
    }

    fn push_text(&mut self, text: &str) {
        self.text.reserve(text.len() + text.len() / 8);
        for line in text.lines() {
            self.push(line.strip_suffix('\r').unwrap_or(line), false);
        }
    }
}

/// Whether a body is shown as text: valid UTF-8 without control
/// characters other than whitespace.
pub fn is_text(body: &[u8]) -> bool {
    std::str::from_utf8(body).is_ok_and(|text| {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}'))
    })
}

/// Whether a body with this content type and text is JSON.
fn looks_like_json(content_type: Option<&str>, text: &str) -> bool {
    let declared = content_type.is_some_and(|t| {
        let t = t.to_ascii_lowercase();
        t.contains("/json") || t.contains("+json")
    });
    let trimmed = text.trim_start();
    declared || trimmed.starts_with('{') || trimmed.starts_with('[')
}

/// The body as shown in the Pretty view: JSON reindented, other text as it
/// came. `None` for binary data.
pub fn pretty(body: &[u8], content_type: Option<&str>, secrets: &[String]) -> Option<Doc> {
    if !is_text(body) {
        return None;
    }
    let text = String::from_utf8_lossy(body);
    let text = mask_secrets(&text, secrets, MASK);
    let mut doc = Doc::default();
    if looks_like_json(content_type, &text)
        && let Ok(formatted) = json_format::format(&text)
    {
        doc.json = true;
        doc.push_text(&formatted);
    } else {
        doc.push_text(&text);
    }
    Some(doc)
}

/// A request and a response as they went over the wire, each under its
/// heading. Bodies that aren't text are summed up.
pub fn raw(request: &[u8], response: &[u8], secrets: &[String]) -> Doc {
    let mut doc = Doc::default();
    for (heading, message) in [("Request", request), ("Response", response)] {
        if !doc.is_empty() {
            doc.push("", false);
        }
        doc.push(heading, true);
        let (head, body) = split_message(message);
        doc.push_text(&mask_secrets(&String::from_utf8_lossy(head), secrets, MASK));
        if !body.is_empty() {
            doc.push("", false);
            if is_text(body) {
                let text = String::from_utf8_lossy(body);
                doc.push_text(&mask_secrets(&text, secrets, MASK));
            } else {
                doc.push(
                    &format!("[{} of binary data]", format_size(body.len())),
                    false,
                );
            }
        }
    }
    doc
}

/// A message's start line and headers, and its body.
fn split_message(message: &[u8]) -> (&[u8], &[u8]) {
    match message.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(at) => (&message[..at], &message[at + 4..]),
        None => (message, &[]),
    }
}

/// What a piece of a JSON line is, for colouring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonKind {
    Key,
    String,
    Number,
    Boolean,
    Null,
    Punctuation,
}

impl JsonKind {
    /// The name of its colour in the editor's syntax theme.
    pub fn style_name(self) -> &'static str {
        match self {
            JsonKind::Key => "property",
            JsonKind::String => "string",
            JsonKind::Number => "number",
            JsonKind::Boolean => "boolean",
            JsonKind::Null => "constant",
            JsonKind::Punctuation => "punctuation",
        }
    }
}

/// The coloured pieces of one line of formatted JSON, as byte ranges.
pub fn json_spans(line: &str) -> Vec<(Range<usize>, JsonKind)> {
    let bytes = line.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
                let rest = line[i..].trim_start();
                let kind = if rest.starts_with(':') {
                    JsonKind::Key
                } else {
                    JsonKind::String
                };
                spans.push((start..i, kind));
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                i += 1;
                spans.push((start..i, JsonKind::Punctuation));
            }
            b if b.is_ascii_whitespace() => i += 1,
            _ => {
                while i < bytes.len()
                    && !matches!(bytes[i], b'{' | b'}' | b'[' | b']' | b':' | b',' | b'"')
                    && !bytes[i].is_ascii_whitespace()
                {
                    i += 1;
                }
                let kind = match &line[start..i] {
                    "true" | "false" => Some(JsonKind::Boolean),
                    "null" => Some(JsonKind::Null),
                    word if word.starts_with(|c: char| c == '-' || c.is_ascii_digit()) => {
                        Some(JsonKind::Number)
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    spans.push((start..i, kind));
                }
            }
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(doc: &Doc) -> Vec<&str> {
        (0..doc.len()).map(|ix| doc.line(ix)).collect()
    }

    #[test]
    fn json_is_reindented_and_marked() {
        let doc = pretty(br#"{"a":1,"b":[true,null]}"#, None, &[]).unwrap();
        assert!(doc.json);
        assert_eq!(
            texts(&doc),
            [
                "{",
                "  \"a\": 1,",
                "  \"b\": [",
                "    true,",
                "    null",
                "  ]",
                "}"
            ]
        );
        // The first of the longest lines.
        assert_eq!(doc.widest, 1);
    }

    #[test]
    fn other_text_is_shown_as_it_came_with_secrets_hidden() {
        let doc = pretty(
            b"hello s3cret\r\nsecond",
            Some("text/plain"),
            &["s3cret".into()],
        )
        .unwrap();
        assert!(!doc.json);
        assert_eq!(texts(&doc), [format!("hello {MASK}").as_str(), "second"]);
        assert!(pretty(&[0x89, b'P', b'N', b'G', 0, 0], Some("image/png"), &[]).is_none());
    }

    #[test]
    fn json_that_doesn_t_balance_is_shown_as_it_came() {
        let doc = pretty(b"{\"a\": [1, 2}", Some("application/json"), &[]).unwrap();
        assert!(!doc.json);
        assert_eq!(texts(&doc), ["{\"a\": [1, 2}"]);
    }

    #[test]
    fn very_long_lines_are_cut() {
        let body = "x".repeat(LONGEST_LINE + 5);
        let doc = pretty(body.as_bytes(), Some("text/plain"), &[]).unwrap();
        assert!(doc.line(0).ends_with(" … 5 more characters"));
    }

    #[test]
    fn raw_messages_come_under_headings_with_binary_bodies_summed_up() {
        let doc = raw(
            b"POST /login HTTP/1.1\r\nHost: x\r\n\r\npassword=s3cret",
            b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n\r\n\x89PNG\x00\x00",
            &["s3cret".into()],
        );
        assert_eq!(
            texts(&doc),
            [
                "Request",
                "POST /login HTTP/1.1",
                "Host: x",
                "",
                &format!("password={MASK}"),
                "",
                "Response",
                "HTTP/1.1 200 OK",
                "Content-Type: image/png",
                "",
                "[6 B of binary data]",
            ]
        );
        assert!(doc.is_heading(0) && doc.is_heading(6));
        assert!(!doc.is_heading(1));
    }

    #[test]
    fn json_lines_are_coloured_by_kind() {
        let line = r#"  "name": "a \"b\"", "n": -1.5e3, "ok": true, "x": null"#;
        let kinds: Vec<(&str, JsonKind)> = json_spans(line)
            .into_iter()
            .filter(|(_, k)| *k != JsonKind::Punctuation)
            .map(|(r, k)| (&line[r], k))
            .collect();
        assert_eq!(
            kinds,
            [
                ("\"name\"", JsonKind::Key),
                (r#""a \"b\"""#, JsonKind::String),
                ("\"n\"", JsonKind::Key),
                ("-1.5e3", JsonKind::Number),
                ("\"ok\"", JsonKind::Key),
                ("true", JsonKind::Boolean),
                ("\"x\"", JsonKind::Key),
                ("null", JsonKind::Null),
            ]
        );
    }
}
