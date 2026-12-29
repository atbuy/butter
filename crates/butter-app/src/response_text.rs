//! Turning response bytes into lines to show: JSON and XML indented, HTML
//! coloured, any bytes in hexadecimal, raw messages with their bodies, and
//! secrets hidden. Plain functions, run off the UI thread for large
//! responses.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

pub use butter_core::compare::is_text;
use butter_core::http::format_size;
use butter_core::json_format;
use butter_core::vars::mask_secrets;
use butter_core::xml_format;
use url::Url;

use crate::html_preview;
use crate::var_scope::MASK;

/// Lines longer than this are cut where shown; the rest is summed up.
const LONGEST_LINE: usize = 10_000;
/// Tabs are shown as this many spaces, so every character is one column.
const TAB: &str = "    ";
/// Search stops counting here.
pub const MOST_MATCHES: usize = 100_000;

/// The most bytes shown in hexadecimal.
const MOST_HEX: usize = 1024 * 1024;
const HEX_ROW: usize = 16;

/// What the Pretty view shows a body as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    /// Whatever the body is found to be.
    #[default]
    Auto,
    Json,
    Xml,
    Html,
    /// An HTML page as text, headings, lists and tables.
    Preview,
    Text,
    Hex,
}

impl Format {
    pub const ALL: [Format; 7] = [
        Format::Auto,
        Format::Json,
        Format::Xml,
        Format::Html,
        Format::Preview,
        Format::Text,
        Format::Hex,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Format::Auto => "Auto",
            Format::Json => "JSON",
            Format::Xml => "XML",
            Format::Html => "HTML",
            Format::Preview => "HTML preview",
            Format::Text => "Text",
            Format::Hex => "Hex",
        }
    }
}

/// A body ready to show in the Pretty view.
#[derive(Debug, Default)]
pub struct Body {
    /// The lines; `None` for a preview.
    pub doc: Option<Doc>,
    /// The page as simple, safe markup, for a preview.
    pub preview: Option<String>,
    /// Something the reader should know, such as that it isn't valid JSON.
    pub note: Option<&'static str>,
}

/// How a view's lines are coloured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Syntax {
    #[default]
    Plain,
    Json,
    /// HTML or XML.
    Markup,
}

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
    pub syntax: Syntax,
    /// For markup: coloured pieces of `text`, in order, with the name of
    /// their colour. Worked out over the whole text, since tags, comments
    /// and quoted values can span lines.
    markup: Vec<(Range<usize>, &'static str)>,
    /// For JSON: each line that opens an object or array, with the line
    /// that closes it, in order.
    folds: Vec<(usize, usize)>,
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

    /// Where line `ix` starts in the whole text.
    pub fn start(&self, ix: usize) -> usize {
        self.starts[ix]
    }

    /// The line holding the byte at `offset` of the whole text.
    pub fn line_of(&self, offset: usize) -> usize {
        self.starts
            .partition_point(|s| *s <= offset)
            .saturating_sub(1)
    }

    /// The text between two offsets of the whole text.
    pub fn slice(&self, range: Range<usize>) -> &str {
        let end = range.end.min(self.text.len());
        &self.text[range.start.min(end)..end]
    }

    /// The whole text, lines joined by newlines.
    pub fn text(&self) -> &str {
        self.text.strip_suffix('\n').unwrap_or(&self.text)
    }

    /// The line that closes the object or array opened at line `ix`.
    pub fn fold_end(&self, ix: usize) -> Option<usize> {
        self.folds
            .binary_search_by_key(&ix, |(open, _)| *open)
            .ok()
            .map(|i| self.folds[i].1)
    }

    /// The coloured pieces of line `ix`, as ranges within it, with the
    /// name of their colour in the syntax theme.
    pub fn spans(&self, ix: usize) -> Vec<(Range<usize>, &'static str)> {
        match self.syntax {
            Syntax::Plain => Vec::new(),
            Syntax::Json => json_spans(self.line(ix))
                .into_iter()
                .map(|(range, kind)| (range, kind.style_name()))
                .collect(),
            Syntax::Markup => {
                let start = self.starts[ix];
                let end = start + self.line(ix).len();
                let first = self.markup.partition_point(|(r, _)| r.end <= start);
                self.markup[first..]
                    .iter()
                    .take_while(|(r, _)| r.start < end)
                    .map(|(r, name)| (r.start.max(start) - start..r.end.min(end) - start, *name))
                    .filter(|(r, _)| !r.is_empty())
                    .collect()
            }
        }
    }

    /// Where `query` appears, case ignored for ASCII letters, as ranges of
    /// the whole text, at most [`MOST_MATCHES`].
    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        if query.is_empty() {
            return Vec::new();
        }
        let needle = query.to_ascii_lowercase();
        let haystack = self.text.to_ascii_lowercase();
        haystack
            .match_indices(&needle)
            .take(MOST_MATCHES)
            .map(|(at, m)| at..at + m.len())
            .collect()
    }

    fn work_out_folds(&mut self) {
        let mut open = Vec::new();
        for ix in 0..self.len() {
            let line = self.line(ix).trim();
            let (closes, opens) = (line.starts_with(['}', ']']), line.ends_with(['{', '[']));
            if closes
                && let Some(start) = open.pop()
                && ix > start + 1
            {
                self.folds.push((start, ix));
            }
            if opens {
                open.push(ix);
            }
        }
        self.folds.sort_unstable();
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
            self.text.push_str(&line[..end].replace('\t', TAB));
            let _ = write!(self.text, " … {} more characters", count - LONGEST_LINE);
        } else if line.contains('\t') {
            self.text.push_str(&line.replace('\t', TAB));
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

/// Whether a body with this content type and text is JSON.
fn looks_like_json(content_type: Option<&str>, text: &str) -> bool {
    let declared = content_type.is_some_and(|t| {
        let t = t.to_ascii_lowercase();
        t.contains("/json") || t.contains("+json")
    });
    let trimmed = text.trim_start();
    declared || trimmed.starts_with('{') || trimmed.starts_with('[')
}

/// The body as text, or `None` for binary data: UTF-8, or else in the
/// charset the server or the page names, or the one browsers read text in
/// that names none.
fn decode<'a>(body: &'a [u8], content_type: Option<&str>) -> Option<Cow<'a, str>> {
    if is_text(body) {
        return Some(String::from_utf8_lossy(body));
    }
    let declared = content_type.unwrap_or_default().to_ascii_lowercase();
    let start = String::from_utf8_lossy(&body[..body.len().min(1024)]).to_ascii_lowercase();
    let in_page = if declared.contains("html") || declared.contains("xml") {
        charset(&start, &["charset=", "encoding="])
    } else {
        None
    };
    let encoding = charset(&declared, &["charset="])
        .or(in_page)
        .and_then(|name| encoding_rs::Encoding::for_label(name.as_bytes()))
        .or_else(|| {
            (declared.starts_with("text/") || declared.contains("xml"))
                .then_some(encoding_rs::WINDOWS_1252)
        })?;
    let (text, ..) = encoding.decode(body);
    is_text(text.as_bytes()).then_some(text)
}

/// The name after the first of `marks` in lowercase text.
fn charset<'a>(text: &'a str, marks: &[&str]) -> Option<&'a str> {
    let after = marks
        .iter()
        .find_map(|mark| text.find(mark).map(|at| &text[at + mark.len()..]))?
        .trim_start_matches(['"', '\'']);
    let end = after
        .find(|c: char| !(c.is_ascii_alphanumeric() || "-_:.".contains(c)))
        .unwrap_or(after.len());
    Some(&after[..end])
}

/// What Auto shows a body with this content type as.
pub fn detect(body: &[u8], content_type: Option<&str>) -> Format {
    let Some(text) = decode(body, content_type) else {
        return Format::Hex;
    };
    let declared = content_type.unwrap_or_default().to_ascii_lowercase();
    if looks_like_json(content_type, &text) {
        let says_so = declared.contains("/json") || declared.contains("+json");
        if says_so || is_json(&text) {
            return Format::Json;
        }
    }
    if !looks_like_markup(content_type, &text) {
        return Format::Text;
    }
    let start = text.trim_start();
    let xml = !declared.contains("html")
        && (declared.contains("xml")
            || start.starts_with("<?xml")
            || (!declared.contains("html")
                && !is_page(start)
                && xml_format::format(&text).is_some()));
    if xml { Format::Xml } else { Format::Html }
}

/// Whether text is valid JSON. The formatter alone takes nearly anything.
fn is_json(text: &str) -> bool {
    match serde_json::from_str::<serde::de::IgnoredAny>(text) {
        Ok(_) => true,
        // Nested deeper than the parser goes, which the formatter doesn't mind.
        Err(err) => err.to_string().starts_with("recursion limit"),
    }
}

/// Whether text starts as an HTML page does.
fn is_page(text: &str) -> bool {
    ["<!doctype html", "<html"].iter().any(|start| {
        text.get(..start.len())
            .is_some_and(|t| t.eq_ignore_ascii_case(start))
    })
}

/// Whether a body with this content type and text is HTML or XML.
fn looks_like_markup(content_type: Option<&str>, text: &str) -> bool {
    let declared = content_type.is_some_and(|t| {
        let t = t.to_ascii_lowercase();
        t.contains("html") || t.contains("xml")
    });
    declared || text.trim_start().starts_with('<')
}

/// Whether a content type is HTML, which can be opened in a browser.
pub fn is_html(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|t| t.to_ascii_lowercase().contains("text/html"))
}

/// JSON reindented, other text as it came. `None` for binary data.
fn pretty_text(
    body: &[u8],
    content_type: Option<&str>,
    secrets: &[String],
) -> Option<(String, Syntax)> {
    if !is_text(body) {
        return None;
    }
    let text = String::from_utf8_lossy(body);
    let text = mask_secrets(&text, secrets, MASK);
    if looks_like_json(content_type, &text)
        && let Ok(formatted) = json_format::format(&text)
    {
        return Some((formatted, Syntax::Json));
    }
    let syntax = if looks_like_markup(content_type, &text) {
        Syntax::Markup
    } else {
        Syntax::Plain
    };
    Some((text, syntax))
}

/// The body as text in a format, how to colour it, and what the reader
/// should know. This is what Copy copies: a preview's text is its page's.
pub fn body_text(
    body: &[u8],
    content_type: Option<&str>,
    secrets: &[String],
    format: Format,
) -> (String, Syntax, Option<&'static str>) {
    let format = match format {
        Format::Auto => detect(body, content_type),
        chosen => chosen,
    };
    if format == Format::Hex {
        return (hex(body, secrets), Syntax::Plain, None);
    }
    let text = decode(body, content_type).unwrap_or_else(|| String::from_utf8_lossy(body));
    let text = mask_secrets(&text, secrets, MASK);
    let empty = text.trim().is_empty();
    match format {
        Format::Json => match json_format::format(&text) {
            _ if empty => (text, Syntax::Plain, None),
            Ok(formatted) if is_json(&text) => (formatted, Syntax::Json, None),
            _ => (
                text,
                Syntax::Plain,
                Some("Not valid JSON, so it is shown as it came"),
            ),
        },
        Format::Xml => match xml_format::format(&text) {
            Some(formatted) => (formatted, Syntax::Markup, None),
            None if empty => (text, Syntax::Plain, None),
            None => (
                text,
                Syntax::Markup,
                Some("Not valid XML, so it is shown as it came"),
            ),
        },
        Format::Html | Format::Preview => (text, Syntax::Markup, None),
        Format::Auto | Format::Text | Format::Hex => (text, Syntax::Plain, None),
    }
}

/// The body as the Pretty view shows it in a format. `url` is where it came
/// from, for the links of a preview.
pub fn body(
    body: &[u8],
    content_type: Option<&str>,
    secrets: &[String],
    format: Format,
    url: Option<&Url>,
) -> Body {
    let (text, syntax, note) = body_text(body, content_type, secrets, format);
    if format == Format::Preview && !text.trim().is_empty() {
        let page = html_preview::simplify(&text, url);
        return Body {
            doc: None,
            note: if page.blank {
                Some("This page has no text to show")
            } else {
                page.cut
                    .then_some("Only the first part of this page is shown")
            },
            preview: Some(page.html),
        };
    }
    Body {
        doc: Some(doc(&text, syntax)),
        preview: None,
        note,
    }
}

/// Bytes in rows: where the row starts, the bytes, and those that are ASCII.
/// Secrets are dots in both.
fn hex(body: &[u8], secrets: &[String]) -> String {
    let shown = &body[..body.len().min(MOST_HEX)];
    let mut hidden = vec![false; body.len()];
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        for at in (0..body.len()).filter(|at| body[*at..].starts_with(secret.as_bytes())) {
            hidden[at..at + secret.len()].fill(true);
        }
    }
    let mut out = String::with_capacity(shown.len() * 5);
    for (row, bytes) in shown.chunks(HEX_ROW).enumerate() {
        let start = row * HEX_ROW;
        let _ = write!(out, "{start:08x}  ");
        for ix in 0..HEX_ROW {
            match bytes.get(ix) {
                Some(_) if hidden[start + ix] => out.push_str("•• "),
                Some(byte) => {
                    let _ = write!(out, "{byte:02x} ");
                }
                None => out.push_str("   "),
            }
            if ix == HEX_ROW / 2 - 1 {
                out.push(' ');
            }
        }
        out.push(' ');
        for (ix, byte) in bytes.iter().enumerate() {
            out.push(match byte {
                _ if hidden[start + ix] => '•',
                b' '..=b'~' => char::from(*byte),
                _ => '.',
            });
        }
        out.push('\n');
    }
    if body.len() > shown.len() {
        let _ = writeln!(out, "… {} more", format_size(body.len() - shown.len()));
    }
    out
}

/// The body as the docs and examples show it. `None` for binary data.
pub fn pretty(body: &[u8], content_type: Option<&str>, secrets: &[String]) -> Option<Doc> {
    let (text, syntax) = pretty_text(body, content_type, secrets)?;
    Some(doc(&text, syntax))
}

fn doc(text: &str, syntax: Syntax) -> Doc {
    let mut doc = Doc {
        syntax,
        ..Doc::default()
    };
    doc.push_text(text);
    match syntax {
        Syntax::Json => doc.work_out_folds(),
        Syntax::Markup => doc.markup = markup_spans(&doc.text),
        Syntax::Plain => {}
    }
    doc
}

/// What is said about a piece of the text, such as a value the API spec
/// doesn't allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The piece, as a range of the whole text.
    pub range: Range<usize>,
    pub text: String,
}

/// A step from a JSON value into one it holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Step {
    Key(String),
    Item(usize),
}

/// Somewhere in the body that a problem is about, or that leads to one.
#[derive(Default)]
struct Spot {
    parent: usize,
    inside: HashMap<Step, usize>,
    /// The place as named, and what is wrong there.
    problems: Vec<(String, String)>,
    range: Option<Range<usize>>,
}

/// The steps of a place in the body, such as `res.body.items[0].price`.
/// `None` for one that is elsewhere, such as `res.status`.
fn steps(place: &str) -> Option<Vec<Step>> {
    let mut rest = place.strip_prefix("res.body")?;
    let mut steps = Vec::new();
    while !rest.is_empty() {
        if let Some(key) = rest.strip_prefix('.') {
            let end = key.find(['.', '[']).unwrap_or(key.len());
            steps.push(Step::Key(key[..end].to_owned()));
            rest = &key[end..];
        } else if let Some(quoted) = rest.strip_prefix('[').filter(|r| r.starts_with('"')) {
            let end = string_end(quoted)?;
            steps.push(Step::Key(serde_json::from_str(&quoted[..end]).ok()?));
            rest = quoted[end..].strip_prefix(']')?;
        } else {
            let (index, after) = rest.strip_prefix('[')?.split_once(']')?;
            steps.push(Step::Item(index.parse().ok()?));
            rest = after;
        }
    }
    Some(steps)
}

/// Where the string `text` starts with ends, its closing quote included.
fn string_end(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// Marks what `problems` are about in a formatted JSON body: each is a place
/// and what is wrong there. What is missing is marked where the object it
/// should be in opens.
pub fn marks(doc: &Doc, problems: &[(String, String)]) -> Vec<Mark> {
    if doc.syntax != Syntax::Json {
        return Vec::new();
    }
    let mut spots = vec![Spot::default()];
    for (place, text) in problems {
        let Some(steps) = steps(place) else { continue };
        let mut at = 0;
        for step in steps {
            at = if let Some(next) = spots[at].inside.get(&step) {
                *next
            } else {
                let next = spots.len();
                spots[at].inside.insert(step, next);
                spots.push(Spot {
                    parent: at,
                    ..Spot::default()
                });
                next
            };
        }
        spots[at].problems.push((place.clone(), text.clone()));
    }
    if spots.iter().all(|spot| spot.problems.is_empty()) {
        return Vec::new();
    }
    find_spots(doc, &mut spots);
    let mut marks: Vec<Mark> = Vec::new();
    for ix in 0..spots.len() {
        let mut shown = ix;
        while spots[shown].range.is_none() && shown != 0 {
            shown = spots[shown].parent;
        }
        let Some(range) = &spots[shown].range else {
            continue;
        };
        for (place, text) in &spots[ix].problems {
            let text = if shown == ix {
                text.clone()
            } else {
                format!("{place} {text}")
            };
            match marks.iter_mut().find(|m| m.range == *range) {
                Some(mark) => {
                    mark.text.push('\n');
                    mark.text.push_str(&text);
                }
                None => marks.push(Mark {
                    range: range.clone(),
                    text,
                }),
            }
        }
    }
    marks.sort_by_key(|m| m.range.start);
    marks
}

/// Gives each spot the piece of the text its value is, or opens with. The
/// text has one value, or the end of one, on each line.
fn find_spots(doc: &Doc, spots: &mut [Spot]) {
    // The objects and arrays around the line: the spot each is, if any, and
    // for an array the index of its next item.
    let mut around: Vec<(Option<usize>, Option<usize>)> = Vec::new();
    for ix in 0..doc.len() {
        let line = doc.line(ix);
        let text = line.trim();
        if text.starts_with(['}', ']']) {
            around.pop();
            continue;
        }
        let mut start = doc.start(ix) + (line.len() - line.trim_start().len());
        let mut value = text.strip_suffix(',').unwrap_or(text);
        let spot = match around.last_mut() {
            None => (ix == 0).then_some(0),
            Some((spot, Some(next))) => {
                let step = Step::Item(*next);
                *next += 1;
                spot.and_then(|at| spots[at].inside.get(&step).copied())
            }
            Some((spot, None)) => {
                let Some(end) = string_end(value) else {
                    continue;
                };
                let key = &value[..end];
                let after = value[end..].trim_start_matches([':', ' ']);
                start += value.len() - after.len();
                value = after;
                spot.filter(|at| !spots[*at].inside.is_empty())
                    .and_then(|at| {
                        let step = Step::Key(serde_json::from_str(key).ok()?);
                        spots[at].inside.get(&step).copied()
                    })
            }
        };
        if let Some(at) = spot {
            spots[at].range = Some(start..start + value.len());
        }
        match value {
            "{" => around.push((spot, None)),
            "[" => around.push((spot, Some(0))),
            _ => {}
        }
    }
}

/// `text` as it is, without colors.
pub fn plain(text: &str) -> Doc {
    let mut doc = Doc::default();
    doc.push_text(text);
    doc
}

/// The coloured pieces of HTML or XML: tags, attribute names and values,
/// comments and declarations.
fn markup_spans(text: &str) -> Vec<(Range<usize>, &'static str)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    let find = |from: usize, what: &str| text[from..].find(what).map(|at| from + at);
    while let Some(lt) = find(i, "<") {
        i = lt;
        if text[i..].starts_with("<!--") {
            let end = find(i + 4, "-->").map_or(text.len(), |e| e + 3);
            spans.push((i..end, "comment"));
            i = end;
            continue;
        }
        if text[i..].starts_with("<!") || text[i..].starts_with("<?") {
            let end = find(i, ">").map_or(text.len(), |e| e + 1);
            spans.push((i..end, "keyword"));
            i = end;
            continue;
        }
        // A tag: `<name`, `</name`, attributes, then `>` or `/>`.
        let mut j = i + 1;
        if bytes.get(j) == Some(&b'/') {
            j += 1;
        }
        let name_end = j + text[j..]
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(text.len() - j);
        if name_end == j {
            i += 1;
            continue;
        }
        spans.push((i..name_end, "tag"));
        j = name_end;
        while j < bytes.len() {
            match bytes[j] {
                b'>' => {
                    spans.push((j..j + 1, "tag"));
                    j += 1;
                    break;
                }
                b'/' if bytes.get(j + 1) == Some(&b'>') => {
                    spans.push((j..j + 2, "tag"));
                    j += 2;
                    break;
                }
                quote @ (b'"' | b'\'') => {
                    let end = text[j + 1..]
                        .find(quote as char)
                        .map_or(text.len(), |e| j + 1 + e + 1);
                    spans.push((j..end, "string"));
                    j = end;
                }
                b if b.is_ascii_whitespace() || b == b'=' => j += 1,
                _ => {
                    let end = j + text[j..]
                        .find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))
                        .unwrap_or(text.len() - j);
                    spans.push((j..end.max(j + 1), "attribute"));
                    j = end.max(j + 1);
                }
            }
        }
        i = j;
    }
    spans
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
        assert_eq!(doc.syntax, Syntax::Json);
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
        assert_eq!(doc.syntax, Syntax::Plain);
        assert_eq!(texts(&doc), [format!("hello {MASK}").as_str(), "second"]);
        assert!(pretty(&[0x89, b'P', b'N', b'G', 0, 0], Some("image/png"), &[]).is_none());
    }

    #[test]
    fn auto_goes_by_the_type_and_the_text() {
        let cases: [(&[u8], Option<&str>, Format); 12] = [
            (b"{\"a\":1}", None, Format::Json),
            (b"{oops", Some("application/json"), Format::Json),
            (b"[INFO] started", Some("text/plain"), Format::Text),
            (b"<a><b/></a>", None, Format::Xml),
            (b"<a/>", Some("application/atom+xml"), Format::Xml),
            (
                b"<?xml version=\"1.0\"?><a/>",
                Some("text/plain"),
                Format::Xml,
            ),
            (b"<p>Hi</p>", Some("text/html"), Format::Html),
            (b"<p>Hi</p>", Some("application/xhtml+xml"), Format::Html),
            (b"\n<!DOCTYPE HTML><p>Hi", None, Format::Html),
            (b"<html></html>", None, Format::Html),
            (b"plain", None, Format::Text),
            (&[0, 159, 146, 150], None, Format::Hex),
        ];
        for (body, kind, format) in cases {
            assert_eq!(detect(body, kind), format, "{kind:?} {body:?}");
        }
    }

    #[test]
    fn text_in_other_charsets_is_read() {
        let latin = b"<p>Caf\xe9 \xa33</p>";
        for kind in ["text/html; charset=ISO-8859-1", "text/html"] {
            assert_eq!(decode(latin, Some(kind)).unwrap(), "<p>Café £3</p>");
        }
        let named = b"<meta charset=\"iso-8859-2\">\xb1";
        assert!(decode(named, Some("text/html")).unwrap().ends_with('ą'));
        let wide = b"\xff\xfeh\0i\0";
        assert_eq!(
            decode(wide, Some("text/plain; charset=utf-16")).unwrap(),
            "hi"
        );
        assert_eq!(decode(latin, Some("application/octet-stream")), None);
        assert_eq!(decode(b"\0\xff\x01", Some("text/plain")), None);
    }

    #[test]
    fn a_chosen_format_that_does_not_fit_shows_the_text_and_says_so() {
        let shown = |text: &str, format| {
            let shown = body(text.as_bytes(), Some("text/plain"), &[], format, None);
            (shown.doc.unwrap().text().to_owned(), shown.note)
        };
        assert_eq!(
            shown("hello", Format::Json),
            (
                "hello".into(),
                Some("Not valid JSON, so it is shown as it came")
            )
        );
        assert_eq!(
            shown("<a>", Format::Xml),
            (
                "<a>".into(),
                Some("Not valid XML, so it is shown as it came")
            )
        );
        assert_eq!(shown("", Format::Json), (String::new(), None));
        assert_eq!(shown("[1]", Format::Json), ("[\n  1\n]".into(), None));
        assert_eq!(shown("[1]", Format::Text), ("[1]".into(), None));
    }

    #[test]
    fn a_preview_is_safe_markup_with_secrets_hidden() {
        let html = b"<title>x</title><p>Token s3cret</p><img src=http://t/x>";
        let shown = body(
            html,
            Some("text/html"),
            &["s3cret".into()],
            Format::Preview,
            None,
        );
        assert!(shown.doc.is_none());
        assert_eq!(
            shown.preview.unwrap(),
            format!("<p>Token {MASK}</p>[Image]")
        );
        let shown = body(b"<script>x</script>", None, &[], Format::Preview, None);
        assert_eq!(shown.note, Some("This page has no text to show"));
    }

    #[test]
    fn hexadecimal_shows_every_byte_but_secrets() {
        let (text, ..) = body_text(
            b"key=abc\x00\xff!0123456789",
            None,
            &["abc".into()],
            Format::Hex,
        );
        assert_eq!(
            text,
            "00000000  6b 65 79 3d •• •• •• 00  ff 21 30 31 32 33 34 35  key=•••..!012345\n\
             00000010  36 37 38 39                                       6789\n"
        );
        let (text, ..) = body_text(&vec![0; MOST_HEX + 2048], None, &[], Format::Hex);
        assert!(
            text.ends_with("… 2.0 kB more\n"),
            "{}",
            &text[text.len() - 30..]
        );
    }

    #[test]
    fn json_that_doesn_t_balance_is_shown_as_it_came() {
        let doc = pretty(b"{\"a\": [1, 2}", Some("application/json"), &[]).unwrap();
        assert_eq!(doc.syntax, Syntax::Plain);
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
    fn objects_and_arrays_fold_to_their_closing_line() {
        let doc = pretty(br#"{"a":{"b":1,"c":2},"d":[],"e":[1]}"#, None, &[]).unwrap();
        // {  "a": {  "b": 1,  "c": 2  },  "d": [],  "e": [  1  ]  }
        assert_eq!(doc.fold_end(0), Some(9));
        assert_eq!(doc.fold_end(1), Some(4));
        assert_eq!(doc.line(6), "  \"e\": [");
        assert_eq!(doc.fold_end(6), Some(8));
        // An empty array stays on its line, with nothing to fold.
        assert_eq!(doc.fold_end(5), None);
    }

    #[test]
    fn markup_is_coloured_across_lines() {
        let doc = pretty(
            b"<!DOCTYPE html>\n<a href=\"/x\"\n   class='y'>Hi <!-- a\nnote --></a>",
            Some("text/html; charset=utf-8"),
            &[],
        )
        .unwrap();
        assert_eq!(doc.syntax, Syntax::Markup);
        let named = |ix: usize| -> Vec<(String, &str)> {
            doc.spans(ix)
                .into_iter()
                .map(|(r, name)| (doc.line(ix)[r].to_owned(), name))
                .collect()
        };
        assert_eq!(named(0), [("<!DOCTYPE html>".to_owned(), "keyword")]);
        assert_eq!(
            named(1),
            [
                ("<a".to_owned(), "tag"),
                ("href".to_owned(), "attribute"),
                ("\"/x\"".to_owned(), "string")
            ]
        );
        assert_eq!(
            named(2),
            [
                ("class".to_owned(), "attribute"),
                ("'y'".to_owned(), "string"),
                (">".to_owned(), "tag"),
                ("<!-- a".to_owned(), "comment")
            ]
        );
        assert_eq!(
            named(3),
            [
                ("note -->".to_owned(), "comment"),
                ("</a".to_owned(), "tag"),
                (">".to_owned(), "tag")
            ]
        );
    }

    #[test]
    fn search_ignores_case_and_maps_to_lines() {
        let doc = pretty(b"Alpha\nbeta ALPHA\n\talpha", Some("text/plain"), &[]).unwrap();
        let found = doc.find("alpha");
        assert_eq!(found.len(), 3);
        let lines: Vec<usize> = found.iter().map(|r| doc.line_of(r.start)).collect();
        assert_eq!(lines, [0, 1, 2]);
        // Tabs are shown as spaces.
        assert_eq!(doc.line(2), "    alpha");
        assert_eq!(doc.slice(found[1].clone()), "ALPHA");
        assert_eq!(doc.find(""), Vec::<std::ops::Range<usize>>::new());
    }

    #[test]
    fn problems_are_marked_where_they_are() {
        let text = r#"{"items":[{"price":"12","a b":[]},{"price":1}],"note":"},{"}"#;
        let body = pretty(text.as_bytes(), Some("application/json"), &[]).unwrap();
        let problem = |place: &str, text: &str| (place.to_owned(), text.to_owned());
        let marked = |problems: &[(String, String)]| -> Vec<(String, String)> {
            marks(&body, problems)
                .into_iter()
                .map(|m| (body.slice(m.range).to_owned(), m.text))
                .collect()
        };
        let found = marked(&[
            problem("res.status", "expected 200"),
            problem("res.body.note", "is too long"),
            problem("res.body.items[1].id", "is missing"),
            problem("res.body.items[1].name", "is missing"),
            problem("res.body.items[0].price", "expected a number"),
            problem("res.body.items[0][\"a b\"]", "expected a string"),
            problem("res.body.total", "is missing"),
        ]);
        let expected = [
            ("{", "res.body.total is missing"),
            ("\"12\"", "expected a number"),
            ("[]", "expected a string"),
            (
                "{",
                "res.body.items[1].id is missing\nres.body.items[1].name is missing",
            ),
            ("\"},{\"", "is too long"),
        ];
        assert_eq!(found, expected.map(|(at, text)| problem(at, text)).to_vec());
        // A body that is one value, and one that isn't JSON.
        let one = pretty(b"12", Some("application/json"), &[]).unwrap();
        let wrong = [problem("res.body", "expected a string")];
        assert_eq!(marks(&one, &wrong)[0].range, 0..2);
        assert_eq!(marks(&plain("12"), &wrong), []);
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
