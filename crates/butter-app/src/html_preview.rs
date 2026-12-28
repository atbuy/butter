//! Makes a page from a response safe and simple enough to show in Butter:
//! its text, headings, lists, tables and links, and nothing that loads from
//! the network or runs. Also gives a page its address, so that a browser
//! finds its styles and images.
//!
//! The markup that comes out is always balanced, holds only the elements
//! named here, and never nests deeper than [`DEEPEST`]: what draws it works
//! recursively, and a server decides what comes in.

use std::fmt::Write as _;

use url::Url;

/// Elements nested deeper than this lose their tags, not their text.
const DEEPEST: usize = 40;
/// A page is cut after this much markup.
const LONGEST: usize = 100_000;
/// The most empty cells a `colspan` adds.
const WIDEST_SPAN: usize = 20;

/// Elements left out with everything in them.
const SKIPPED: [&str; 19] = [
    "script", "style", "title", "template", "svg", "math", "iframe", "object", "canvas", "audio",
    "video", "select", "textarea", "noframes", "noembed", "applet", "map", "datalist", "progress",
];
/// Inline elements that are kept, all without their attributes.
const INLINE: [&str; 14] = [
    "a", "b", "strong", "i", "em", "u", "s", "del", "code", "mark", "sub", "sup", "q", "cite",
];
const HEADINGS: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];
/// Elements that start a block, and what each is kept as.
const BLOCKS: [(&str, &str); 38] = [
    ("address", "div"),
    ("article", "div"),
    ("aside", "div"),
    ("blockquote", "blockquote"),
    ("center", "div"),
    ("dd", "dd"),
    ("details", "div"),
    ("dialog", "div"),
    ("dir", "ul"),
    ("div", "div"),
    ("dl", "dl"),
    ("dt", "dt"),
    ("fieldset", "div"),
    ("figcaption", "div"),
    ("figure", "div"),
    ("footer", "div"),
    ("form", "div"),
    ("h1", "h1"),
    ("h2", "h2"),
    ("h3", "h3"),
    ("h4", "h4"),
    ("h5", "h5"),
    ("h6", "h6"),
    ("header", "div"),
    ("legend", "div"),
    ("li", "li"),
    ("main", "div"),
    ("menu", "ul"),
    ("nav", "div"),
    ("ol", "ol"),
    ("p", "p"),
    ("pre", "pre"),
    ("search", "div"),
    ("section", "div"),
    ("summary", "p"),
    ("ul", "ul"),
    ("listing", "pre"),
    ("xmp", "pre"),
];

/// What a page is made of, as pieces of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Text(&'a str),
    /// The attributes, unread, are in the second part.
    Open(&'a str, &'a str),
    Close(&'a str),
}

/// A page as simple markup for the preview, and whether it was cut.
pub struct Page {
    pub html: String,
    pub cut: bool,
    /// There is nothing to read on it.
    pub blank: bool,
}

/// The page in `html`, which came from `url`.
pub fn simplify(html: &str, url: Option<&Url>) -> Page {
    let tokens = tokens(html);
    let base = page_base(&tokens, url);
    let layout = layout_tables(&tokens);
    let mut out = Writer {
        out: String::new(),
        open: Vec::new(),
        base,
        covered: 0,
        blank: true,
    };
    let mut tables: Vec<bool> = Vec::new();
    let mut cut = false;
    for (ix, token) in tokens.iter().enumerate() {
        if out.out.len() > LONGEST {
            cut = true;
            break;
        }
        match *token {
            Token::Text(text) => out.text(text),
            Token::Open(tag, attrs) => {
                let tag = tag.to_ascii_lowercase();
                if tag == "table" {
                    let is_layout = layout.binary_search(&ix).is_ok();
                    tables.push(is_layout);
                    out.open_table(is_layout);
                } else {
                    out.open(&tag, attrs, tables.last().copied());
                }
            }
            Token::Close(tag) => {
                let tag = tag.to_ascii_lowercase();
                let is_layout = tables.last().copied();
                if tag == "table" {
                    tables.pop();
                }
                out.close(&tag, is_layout);
            }
        }
    }
    out.close_to(0);
    Page {
        html: out.out,
        cut,
        blank: out.blank,
    }
}

struct Writer {
    out: String,
    /// The elements open, by the name they were written with.
    open: Vec<&'static str>,
    base: Option<Url>,
    /// How many more columns the cell being written covers.
    covered: usize,
    blank: bool,
}

impl Writer {
    fn text(&mut self, text: &str) {
        // Text between rows or list items would end up outside them.
        let between = matches!(self.open.last(), Some(&("table" | "tr" | "ul" | "ol")));
        let blank = text.trim().is_empty();
        if between && blank {
            return;
        }
        self.blank &= blank;
        if between {
            self.close_list_or_table();
        }
        // A lone `<` would start a tag; entities are left as they are.
        self.out.push_str(&text.replace('<', "&lt;"));
    }

    /// Text straight in a list or table belongs after it.
    fn close_list_or_table(&mut self) {
        while matches!(self.open.last(), Some(&("table" | "tr" | "ul" | "ol"))) {
            self.close_to(self.open.len() - 1);
        }
    }

    fn write_open(&mut self, tag: &'static str) {
        if self.open.len() < DEEPEST {
            self.out.push('<');
            self.out.push_str(tag);
            self.out.push('>');
            self.open.push(tag);
        }
    }

    fn close_to(&mut self, len: usize) {
        while self.open.len() > len {
            let Some(tag) = self.open.pop() else { return };
            // An empty cell would be left out, and those after it move.
            if tag == "td" && (self.out.ends_with("<td>") || self.out.ends_with("<b></b>")) {
                self.out.push_str("&nbsp;");
            }
            self.out.push_str("</");
            self.out.push_str(tag);
            self.out.push('>');
            if tag == "td" {
                let covered = std::mem::take(&mut self.covered);
                self.out.push_str(&"<td>&nbsp;</td>".repeat(covered));
            }
        }
    }

    /// Closes the innermost of `tags` and what is in it, unless one of
    /// `until` is around it first.
    fn close_nearest(&mut self, tags: &[&str], until: &[&str]) -> bool {
        for ix in (0..self.open.len()).rev() {
            if tags.contains(&self.open[ix]) {
                self.close_to(ix);
                return true;
            }
            if until.contains(&self.open[ix]) {
                return false;
            }
        }
        false
    }

    /// Whether what is being written can only hold a line of text: a
    /// heading or a cell.
    fn in_line(&self) -> bool {
        self.open
            .iter()
            .any(|tag| HEADINGS.contains(tag) || *tag == "td")
    }

    /// Ends a line in a heading or cell, unless nothing is on it yet.
    fn line_break(&mut self) {
        let written = self.out.trim_end();
        let nothing = ["<td>", "<br>", "<b>"]
            .iter()
            .any(|end| written.ends_with(end))
            || HEADINGS
                .iter()
                .any(|h| written.ends_with(&format!("<{h}>")));
        if !nothing {
            self.out.push_str("<br>");
        }
    }

    /// Opens a block. Inline elements around it end before it: they can't
    /// hold a block here, as `<b><p>…` would.
    fn block(&mut self, tag: &'static str) {
        self.close_nearest(&["p"], &["li", "dd", "blockquote", "div", "td"]);
        while self.open.last().is_some_and(|t| INLINE.contains(t)) {
            self.close_to(self.open.len() - 1);
        }
        if !matches!(tag, "li") {
            self.close_list_or_table();
        }
        self.write_open(tag);
    }

    fn end_heading(&mut self) {
        self.close_nearest(&HEADINGS, &["td"]);
    }

    fn open_table(&mut self, is_layout: bool) {
        self.end_heading();
        if is_layout {
            self.block("div");
        } else if self.in_line() {
            self.line_break();
        } else {
            self.block("table");
        }
    }

    fn open(&mut self, tag: &str, attrs: &str, table: Option<bool>) {
        match tag {
            "br" => return self.out.push_str("<br>"),
            "img" => return self.image(attrs),
            "input" => {
                let button = attribute(attrs, "type")
                    .is_some_and(|t| ["submit", "button", "reset"].contains(&t.as_str()));
                if let (true, Some(value)) = (button, attribute(attrs, "value")) {
                    self.text(&value);
                }
                return;
            }
            "hr" => {
                if self.in_line() {
                    self.line_break();
                } else {
                    self.block("p");
                    self.close_to(self.open.len().saturating_sub(1));
                }
                return;
            }
            "tr" | "td" | "th" | "caption" if table == Some(true) => return self.block("div"),
            "caption" => {
                // Written before the table, which nothing is in yet.
                if self.open.last() == Some(&"table") && self.out.ends_with("<table>") {
                    self.open.pop();
                    self.out.truncate(self.out.len() - "<table>".len());
                    self.write_open("p");
                }
                return;
            }
            "tr" if table.is_some() => {
                self.close_nearest(&["tr"], &["table"]);
                if self.open.last() == Some(&"table") {
                    self.write_open("tr");
                }
                return;
            }
            "td" | "th" if table.is_some() => return self.cell(tag == "th", attrs),
            _ => {}
        }
        if let Some(tag) = INLINE.iter().find(|t| **t == tag) {
            if *tag == "a" {
                self.link(attrs);
            } else if matches!(self.open.last(), Some(&("table" | "tr" | "ul" | "ol"))) {
                self.close_list_or_table();
                self.write_open(tag);
            } else {
                self.write_open(tag);
            }
            return;
        }
        // Elements with no meaning here, such as `span`, leave their text.
        let Some((_, kept)) = BLOCKS.iter().find(|(name, _)| *name == tag) else {
            return;
        };
        // A heading holds no list or quote: it was never closed.
        if !matches!(*kept, "p" | "div") {
            self.end_heading();
        }
        if self.in_line() {
            self.line_break();
            return;
        }
        match *kept {
            "li" => {
                self.close_nearest(&["li"], &["ul", "ol"]);
                if !matches!(self.open.last(), Some(&("ul" | "ol"))) {
                    self.block("ul");
                }
            }
            "dt" | "dd" => {
                self.close_nearest(&["dt", "dd"], &["dl"]);
            }
            _ => {}
        }
        self.block(kept);
    }

    fn cell(&mut self, heading: bool, attrs: &str) {
        self.close_nearest(&["td"], &["table"]);
        if self.open.last() == Some(&"table") {
            self.write_open("tr");
        }
        if self.open.last() != Some(&"tr") {
            return;
        }
        // Cells aren't joined here, so the ones a wide cell covers are empty.
        let span = attribute(attrs, "colspan")
            .and_then(|n| n.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, WIDEST_SPAN);
        self.covered = span - 1;
        self.write_open("td");
        if heading {
            self.write_open("b");
        }
    }

    fn close(&mut self, tag: &str, table: Option<bool>) {
        match tag {
            "table" if table == Some(true) => {
                self.close_nearest(&["div"], &[]);
            }
            "table" => {
                self.close_nearest(&["table"], &[]);
            }
            "tr" | "td" | "th" | "caption" if table == Some(true) => {
                self.close_nearest(&["div"], &["table"]);
            }
            "td" | "th" => {
                self.close_nearest(&["td"], &["table"]);
            }
            "tr" => {
                self.close_nearest(&["tr"], &["table"]);
            }
            "caption" => {
                if self.close_nearest(&["p"], &["table", "div"]) {
                    self.write_open("table");
                }
            }
            _ if INLINE.contains(&tag) => {
                self.close_nearest(&[tag], &["p", "div", "li", "dd", "dt", "td", "blockquote"]);
            }
            _ => {
                let Some((_, kept)) = BLOCKS.iter().find(|(name, _)| *name == tag) else {
                    return;
                };
                if self.in_line() && !HEADINGS.contains(kept) {
                    return;
                }
                let until: &[&str] = match *kept {
                    "li" => &["ul", "ol", "td"],
                    "p" => &["div", "li", "dd", "blockquote", "td"],
                    _ => &["td"],
                };
                self.close_nearest(&[kept], until);
            }
        }
    }

    /// A link keeps its address only when a browser can open it.
    fn link(&mut self, attrs: &str) {
        self.close_nearest(&["a"], &["div", "li", "td", "p"]);
        if matches!(self.open.last(), Some(&("table" | "tr" | "ul" | "ol"))) {
            self.close_list_or_table();
        }
        let address = attribute(attrs, "href")
            .filter(|href| !href.trim_start().starts_with('#'))
            .and_then(|href| {
                Url::options()
                    .base_url(self.base.as_ref())
                    .parse(href.trim())
                    .ok()
            })
            .filter(|url| ["http", "https", "mailto"].contains(&url.scheme()));
        if let Some(address) = address
            && self.open.len() < DEEPEST
        {
            // `Url` escapes quotes and angle brackets, except in a fragment
            // or an opaque path.
            let address = escape(address.as_str());
            self.out.push_str("<a href=\"");
            self.out.push_str(&address);
            self.out.push_str("\">");
            self.open.push("a");
        }
    }

    /// A picture's description stands in for it.
    fn image(&mut self, attrs: &str) {
        let text = match attribute(attrs, "alt") {
            Some(alt) if alt.trim().is_empty() => return,
            Some(alt) => alt,
            None => "Image".to_owned(),
        };
        if matches!(self.open.last(), Some(&("table" | "tr" | "ul" | "ol"))) {
            self.close_list_or_table();
        }
        self.blank = false;
        self.out.push('[');
        self.out.push_str(&text.replace('<', "&lt;"));
        self.out.push(']');
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The tables that lay a page out, as in most e-mails, by the place of their
/// token: those that hold blocks or another table, or say so.
fn layout_tables(tokens: &[Token]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut open: Vec<(usize, bool)> = Vec::new();
    let close = |(ix, is_layout): (usize, bool), found: &mut Vec<usize>| {
        if is_layout {
            found.push(ix);
        }
    };
    for (ix, token) in tokens.iter().enumerate() {
        match token {
            Token::Open(tag, attrs) if tag.eq_ignore_ascii_case("table") => {
                for table in &mut open {
                    table.1 = true;
                }
                let says_so = attribute(attrs, "role")
                    .is_some_and(|role| ["presentation", "none"].contains(&role.as_str()));
                open.push((ix, says_so));
            }
            Token::Open(tag, _) => {
                let tag = tag.to_ascii_lowercase();
                let holds = HEADINGS.contains(&tag.as_str())
                    || ["ul", "ol", "pre", "blockquote", "form", "dl"].contains(&tag.as_str());
                if holds && let Some(table) = open.last_mut() {
                    table.1 = true;
                }
            }
            Token::Close(tag) if tag.eq_ignore_ascii_case("table") => {
                if let Some(table) = open.pop() {
                    close(table, &mut found);
                }
            }
            _ => {}
        }
    }
    for table in open {
        close(table, &mut found);
    }
    found.sort_unstable();
    found
}

fn tokens(html: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < html.len() {
        let rest = &html[at..];
        let Some(lt) = rest.find('<') else {
            tokens.push(Token::Text(rest));
            break;
        };
        if lt > 0 {
            tokens.push(Token::Text(&rest[..lt]));
            at += lt;
            continue;
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            at += comment.find("-->").map_or(rest.len(), |end| end + 7);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            at += rest.find('>').map_or(rest.len(), |end| end + 1);
            continue;
        }
        let closes = rest.starts_with("</");
        let inside = &rest[if closes { 2 } else { 1 }..];
        if !inside.starts_with(|c: char| c.is_ascii_alphabetic()) {
            tokens.push(Token::Text(&rest[..1]));
            at += 1;
            continue;
        }
        let name_len = inside
            .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
            .unwrap_or(inside.len());
        let (name, after) = inside.split_at(name_len);
        let Some(end) = tag_end(after) else {
            // A tag that never ends takes the rest of the page with it.
            break;
        };
        at = html.len() - after.len() + end + 1;
        if closes {
            tokens.push(Token::Close(name));
            continue;
        }
        let empty = after[..end].ends_with('/');
        if SKIPPED.iter().any(|s| name.eq_ignore_ascii_case(s)) {
            if !empty || !["svg", "math"].iter().any(|s| name.eq_ignore_ascii_case(s)) {
                at = end_of(html, at, name);
            }
            continue;
        }
        tokens.push(Token::Open(name, &after[..end]));
    }
    tokens
}

/// Where the `>` of a tag is; one in a quoted value is part of the value.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut before = b' ';
    for (at, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (None, b'"' | b'\'') if before == b'=' => quote = Some(byte),
            (Some(open), _) if byte == open => quote = None,
            (None, b'>') => return Some(at),
            _ => {}
        }
        if !byte.is_ascii_whitespace() {
            before = byte;
        }
    }
    // A quote that is never closed: the first `>` ends it after all.
    quote.and_then(|_| text.find('>'))
}

/// Where the element opened before `from` ends, its closing tag included.
fn end_of(html: &str, from: usize, name: &str) -> usize {
    let mut at = from;
    while let Some(next) = html[at..].find("</") {
        at += next + 2;
        let inside = &html[at..];
        let same = inside
            .get(..name.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
            && !inside[name.len()..].starts_with(|c: char| c.is_ascii_alphanumeric());
        if same {
            return at + inside.find('>').map_or(inside.len(), |end| end + 1);
        }
    }
    html.len()
}

/// The value of an attribute, its entities for `&`, quotes and angle
/// brackets read.
fn attribute(attrs: &str, wanted: &str) -> Option<String> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let (name, after) = rest.split_at(end.max(1).min(rest.len()));
        let after = after.trim_start();
        let (value, after) = match after.strip_prefix('=') {
            None => ("", after),
            Some(after) => {
                let after = after.trim_start();
                if let Some(quote @ ('"' | '\'')) = after.chars().next() {
                    let inside = &after[1..];
                    let end = inside.find(quote).unwrap_or(inside.len());
                    (&inside[..end], inside.get(end + 1..).unwrap_or(""))
                } else {
                    after.split_at(after.find(char::is_whitespace).unwrap_or(after.len()))
                }
            }
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(
                value
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&"),
            );
        }
        rest = after;
    }
}

/// What a page's relative links start from: its own `<base>`, if any, or
/// where it came from.
fn page_base(tokens: &[Token], url: Option<&Url>) -> Option<Url> {
    let own = tokens.iter().find_map(|token| match token {
        Token::Open(tag, attrs) if tag.eq_ignore_ascii_case("base") => attribute(attrs, "href"),
        _ => None,
    });
    match own {
        Some(href) => Url::options().base_url(url).parse(&href).ok(),
        None => None,
    }
    .or_else(|| url.cloned())
}

/// The page as a browser should open it from a file: with the address it
/// came from, so that its styles, images and links are found, and with the
/// charset the server gave, which a file has no header for.
pub fn for_browser(body: &[u8], url: Option<&Url>, content_type: Option<&str>) -> Vec<u8> {
    let charset = content_type
        .and_then(|t| {
            t.split(';')
                .filter_map(|part| part.split_once('='))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))
        })
        .map(|(_, value)| value.trim().trim_matches('"').to_owned())
        .filter(|value| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
        });
    // Two bytes a character: nothing here could be found or put in.
    let wide = charset
        .as_deref()
        .is_some_and(|c| c.to_ascii_lowercase().starts_with("utf-16"))
        || body.starts_with(&[0xff, 0xfe])
        || body.starts_with(&[0xfe, 0xff]);
    if wide {
        return body.to_vec();
    }
    let text = String::from_utf8_lossy(body);
    let mut added = String::new();
    if let Some(charset) = charset {
        let _ = write!(added, "<meta charset=\"{charset}\">");
    }
    if let Some(mut base) = page_base(&tokens(&text), url) {
        // The file is kept a while: no names, passwords or tokens in it.
        let _ = base.set_username("");
        let _ = base.set_password(None);
        base.set_query(None);
        base.set_fragment(None);
        let _ = write!(added, "<base href=\"{}\">", escape(base.as_str()));
    }
    let at = head_start(body);
    [&body[..at], added.as_bytes(), &body[at..]].concat()
}

/// Where the first thing in the page's head goes: after `<head>`, or else
/// after `<html>` or the doctype.
fn head_start(body: &[u8]) -> usize {
    let mut at = if body.starts_with(&[0xef, 0xbb, 0xbf]) {
        3
    } else {
        0
    };
    loop {
        let rest = &body[at..];
        let blank = rest.iter().take_while(|b| b.is_ascii_whitespace()).count();
        let next = &rest[blank..];
        let is = |tag: &str| {
            next.get(..tag.len())
                .is_some_and(|n| n.eq_ignore_ascii_case(tag.as_bytes()))
                && next
                    .get(tag.len())
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
        };
        let len = if next.starts_with(b"<!--") {
            next.windows(3).position(|w| w == b"-->").map(|end| end + 3)
        } else if is("<!doctype") || is("<html") || is("<head") {
            next.iter().position(|b| *b == b'>').map(|end| end + 1)
        } else {
            None
        };
        match len {
            Some(len) if is("<head") => return at + blank + len,
            Some(len) => at += blank + len,
            None => return at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(html: &str) -> String {
        let url = Url::parse("https://shop.example/errors/page?id=1").unwrap();
        simplify(html, Some(&url)).html
    }

    #[test]
    fn a_simple_page_keeps_its_structure() {
        assert_eq!(
            page(
                "<!DOCTYPE html><html><head><title>Oops</title><style>p{}</style></head><body><h1 class=x>Not found</h1><p>No <b>such</b> order.</p><ul><li>One<li>Two</ul></body></html>"
            ),
            "<h1>Not found</h1><p>No <b>such</b> order.</p><ul><li>One</li><li>Two</li></ul>"
        );
    }

    #[test]
    fn nothing_that_loads_or_runs_is_left() {
        let html = page(
            "<script>alert('<p>x</p>')</script><img src=http://t/x.png alt='A chart' onerror=x()><img src=y><img src=z alt=''><iframe src=//t></iframe><link rel=stylesheet href=/s.css><video src=v>no</video><p style='background:url(//t)' onclick=x()>Hi</p><noscript>Turn scripts on</noscript>",
        );
        assert_eq!(html, "[A chart][Image]<p>Hi</p>Turn scripts on");
    }

    #[test]
    fn links_are_whole_and_only_to_pages_and_mail() {
        assert_eq!(
            page("<a href=/orders?a=1&amp;b=2>All</a> <a href='help'>Help</a>"),
            "<a href=\"https://shop.example/orders?a=1&amp;b=2\">All</a> <a href=\"https://shop.example/errors/help\">Help</a>"
        );
        assert_eq!(
            page(
                "<a href='javascript:x()'>a</a><a href=file:///etc/passwd>b</a><a href='#top'>c</a><a>d</a><a href=mailto:a@b.c>e</a>"
            ),
            "abcd<a href=\"mailto:a@b.c\">e</a>"
        );
        assert_eq!(
            page("<base href=/v2/><a href=x>x</a>"),
            "<a href=\"https://shop.example/v2/x\">x</a>"
        );
    }

    #[test]
    fn tables_of_data_stay_tables() {
        assert_eq!(
            page(
                "<table class=t><caption>Orders</caption><thead><tr><th>Id</th><th>Note</th></tr></thead><tfoot><tr><td colspan=2>End</td></tr></tfoot><tr><td>1<td></tr></table>"
            ),
            "<p>Orders</p><table><tr><td><b>Id</b></td><td><b>Note</b></td></tr><tr><td>End</td><td>&nbsp;</td></tr><tr><td>1</td><td>&nbsp;</td></tr></table>"
        );
    }

    #[test]
    fn lines_in_a_cell_stay_apart() {
        assert_eq!(
            page("<table><tr><td><p>One</p><p>Two</p></td></tr></table>"),
            "<table><tr><td>One<br>Two</td></tr></table>"
        );
    }

    #[test]
    fn tables_for_layout_become_blocks() {
        assert_eq!(
            page(
                "<table><tr><td><table><tr><td>Total</td><td>9</td></tr></table></td></tr><tr><td><h2>Hello</h2></td></tr></table>"
            ),
            "<div><div><div><table><tr><td>Total</td><td>9</td></tr></table></div></div><div><div><h2>Hello</h2></div></div></div>"
        );
        assert_eq!(
            page("<table role=presentation><tr><td>Hi</td></tr></table>"),
            "<div><div><div>Hi</div></div></div>"
        );
    }

    #[test]
    fn what_comes_out_is_balanced_and_never_deep() {
        let deep = "<div>".repeat(50_000) + "text" + &"<b><i>".repeat(50_000);
        let mixed = "<b></i><ul><td><p><table><li></b><h1><div><a href=x>".repeat(5_000);
        for html in [deep, mixed, "<table><tr>".repeat(20_000)] {
            let out = page(&html);
            let mut open = Vec::new();
            for token in tokens(&out) {
                match token {
                    Token::Open("br", _) | Token::Text(_) => {}
                    Token::Open(tag, _) => open.push(tag),
                    Token::Close(tag) => assert_eq!(open.pop(), Some(tag)),
                }
                assert!(open.len() <= DEEPEST);
            }
            assert!(open.is_empty(), "{open:?}");
        }
    }

    #[test]
    fn broken_markup_is_shown_as_far_as_it_goes() {
        assert_eq!(page("a < b & c <"), "a &lt; b & c &lt;");
        assert_eq!(
            page("<p>one</p><p class=\"x>two</p>"),
            "<p>one</p><p>two</p>"
        );
        assert_eq!(page("<p>one</p><a href='x"), "<p>one</p>");
        assert_eq!(page("<script>never closed"), "");
        assert_eq!(page("<é>x"), "&lt;é>x");
    }

    #[test]
    fn a_heading_that_is_never_closed_ends_at_a_list_or_table() {
        assert_eq!(
            page("<h1>Broken<p>One<ul><li>First</ul><h2>Two<table><tr><td>1<td>2</table>"),
            "<h1>Broken<br>One</h1><ul><li>First</li></ul><h2>Two</h2><table><tr><td>1</td><td>2</td></tr></table>"
        );
        assert_eq!(page("<h1>One<h2>Two</h2>"), "<h1>One</h1><h2>Two</h2>");
    }

    #[test]
    fn a_page_with_nothing_to_read_says_so() {
        assert!(
            simplify(
                "<title>App</title><div id=root> </div><script>x</script>",
                None
            )
            .blank
        );
        assert!(!simplify("<div>x</div>", None).blank);
        assert!(!simplify("<img src=x>", None).blank);
    }

    #[test]
    fn a_long_page_is_cut() {
        let page = simplify(&"<p>text</p>".repeat(100_000), None);
        assert!(page.cut);
        assert!(page.html.len() < LONGEST + 100 && page.html.ends_with("</p>"));
    }

    fn browser(body: &str, url: &str, content_type: &str) -> String {
        let url = Url::parse(url).unwrap();
        String::from_utf8(for_browser(body.as_bytes(), Some(&url), Some(content_type))).unwrap()
    }

    #[test]
    fn a_browser_gets_the_address_and_charset() {
        assert_eq!(
            browser(
                "<!doctype html>\n<html lang=en><head><title>x</title></head></html>",
                "https://me:pw@shop.example/a/b?token=1#c",
                "text/html; charset=ISO-8859-1"
            ),
            "<!doctype html>\n<html lang=en><head><meta charset=\"ISO-8859-1\"><base href=\"https://shop.example/a/b\"><title>x</title></head></html>"
        );
        assert_eq!(
            browser("<header>x</header>", "http://h/", "text/html"),
            "<base href=\"http://h/\"><header>x</header>"
        );
    }

    #[test]
    fn a_page_with_a_base_of_its_own_keeps_it() {
        assert_eq!(
            browser(
                "<head><base href=\"/v2/\"></head>",
                "http://h/a/b",
                "text/html"
            ),
            "<head><base href=\"http://h/v2/\"><base href=\"/v2/\"></head>"
        );
    }
}
