//! What differs between two responses, line by line.
//!
//! JSON is compared by its structure: the order of an object's keys, spacing
//! and how a number or string is written don't count as differences, and an
//! item added to a list doesn't make the ones after it differ. Other text is
//! compared by its lines, and headers by their names.
//!
//! Fields can be ignored, such as a timestamp that changes on every send.
//! They stay in the result, marked, and don't count.
//!
//! Secrets never reach the result: they become [`MASK`] on both sides. Two
//! secrets that aren't the same still count as a difference where that can
//! be known, which it can't for a response from the history: its secrets
//! were masked when it was kept.

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher as _};
use std::ops::Range;

use crate::git::diff::word_changes;
use crate::history::MASK;
use crate::json_format::{self, Token};
use crate::vars::mask_secrets;

/// How deep JSON is followed; deeper than this it is compared as text.
const DEEPEST: usize = 128;
/// The most pairs of lines or items compared one by one; past it, only what
/// appears once on each side is matched up.
const MOST_PAIRS: usize = 4_000_000;
/// The most pairs of changed items weighed to find those that belong
/// together; past it, they are paired in their order.
const MOST_WEIGHED: usize = 10_000;

/// One of the two responses.
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub body: &'a [u8],
    pub headers: &'a [(String, String)],
    /// The values to hide, on both sides.
    pub secrets: &'a [String],
    /// Whether it comes from the history, its secrets masked already.
    pub kept: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Same,
    Different,
    /// Different, in a field that is ignored.
    Ignored,
}

/// A line of the comparison: the line of each side's text shown there,
/// counted from 0, when the side has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub state: RowState,
    /// The field it belongs to, for [`Comparison::field`].
    field: usize,
}

/// One side as shown, in one buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Text {
    text: String,
    /// Where each line starts.
    starts: Vec<usize>,
}

impl Text {
    fn push(&mut self, line: &str) -> usize {
        self.starts.push(self.text.len());
        if line.contains(is_marker) {
            for part in line.split_inclusive(is_marker) {
                let plain = part.trim_end_matches(is_marker);
                self.text.push_str(plain);
                if plain.len() < part.len() {
                    self.text.push_str(MASK);
                }
            }
        } else {
            self.text.push_str(line);
        }
        self.starts.len() - 1
    }

    fn line(&self, ix: usize) -> &str {
        let end = self.starts.get(ix + 1).copied().unwrap_or(self.text.len());
        &self.text[self.starts[ix]..end]
    }
}

/// Two texts next to each other, and what differs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    left: Text,
    right: Text,
    pub rows: Vec<Row>,
    /// The names of the fields the rows belong to; the first is no field.
    fields: Vec<String>,
    /// How many values were changed, added or removed. A whole object that
    /// was added counts once.
    pub differences: usize,
    /// How many more are in ignored fields.
    pub ignored: usize,
    /// Whether it was compared as JSON.
    pub json: bool,
}

impl Comparison {
    /// The left text's line `ix`.
    pub fn left(&self, ix: usize) -> &str {
        self.left.line(ix)
    }

    /// The right text's line `ix`.
    pub fn right(&self, ix: usize) -> &str {
        self.right.line(ix)
    }

    /// The field a row belongs to, as it is ignored by.
    pub fn field(&self, row: &Row) -> Option<&str> {
        self.fields
            .get(row.field)
            .map(String::as_str)
            .filter(|f| !f.is_empty())
    }

    /// The parts of the row's two lines that differ, when both sides have
    /// one and they aren't the same.
    pub fn changed(&self, row: &Row) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let (Some(left), Some(right)) = (row.left, row.right) else {
            return (Vec::new(), Vec::new());
        };
        if row.state == RowState::Same {
            return (Vec::new(), Vec::new());
        }
        // A comma only says that something follows.
        let end = |line: &'_ str| -> usize {
            if self.json {
                line.strip_suffix(',').map_or(line.len(), str::len)
            } else {
                line.len()
            }
        };
        let (left, right) = (self.left(left), self.right(right));
        word_changes(&left[..end(left)], &right[..end(right)])
    }

    fn add(&mut self, left: Option<&str>, right: Option<&str>, state: RowState, field: usize) {
        let left = left.map(|line| self.left.push(line));
        let right = right.map(|line| self.right.push(line));
        self.rows.push(Row {
            left,
            right,
            state,
            field,
        });
    }

    fn count(&mut self, state: RowState) {
        match state {
            RowState::Same => {}
            RowState::Different => self.differences += 1,
            RowState::Ignored => self.ignored += 1,
        }
    }
}

/// How two bodies compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bodies {
    Text(Comparison),
    /// At least one is binary data: only whether they are the same.
    Binary {
        same: bool,
    },
}

/// Compares two bodies, passing over the fields in `ignored`, such as
/// `orders[].updatedAt`.
pub fn bodies(left: Side<'_>, right: Side<'_>, ignored: &[String]) -> Bodies {
    if !is_text(left.body) || !is_text(right.body) {
        return Bodies::Binary {
            same: left.body == right.body,
        };
    }
    let hide = Hide::new(left, right);
    let left = hide.text(&String::from_utf8_lossy(left.body));
    let right = hide.text(&String::from_utf8_lossy(right.body));
    Bodies::Text(json(&left, &right, ignored).unwrap_or_else(|| {
        // JSON next to something else is still laid out to be read.
        let laid_out = |text: String| match Reader::read(&text, &mut Fields::new(&[])) {
            Some(node) if node.is_long() => json_format::format(&text).unwrap_or(text),
            _ => text,
        };
        lines(&laid_out(left), &laid_out(right))
    }))
}

/// Compares two responses' headers, passing over those named in `ignored`.
/// Neither their order nor the case of their names counts.
pub fn headers(left: Side<'_>, right: Side<'_>, ignored: &[String]) -> Comparison {
    let hide = Hide::new(left, right);
    let read = |headers: &[(String, String)]| -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), hide.text(value)))
            .collect()
    };
    let (left, right) = (read(left.headers), read(right.headers));
    let mut out = Comparison {
        fields: vec![String::new()],
        ..Comparison::default()
    };
    let names = |side: &[(String, String)]| -> Vec<String> {
        side.iter().map(|(name, _)| name.clone()).collect()
    };
    for (l, r) in by_key(&names(&left), &names(&right)) {
        let (l, r) = (l.map(|ix| &left[ix]), r.map(|ix| &right[ix]));
        let Some((name, _)) = l.or(r) else { continue };
        let state = if l.map(|h| &h.1) == r.map(|h| &h.1) {
            RowState::Same
        } else if ignored.iter().any(|i| i.eq_ignore_ascii_case(name)) {
            RowState::Ignored
        } else {
            RowState::Different
        };
        out.fields.push(name.clone());
        let line = |(name, value): &(String, String)| format!("{name}: {value}");
        let field = out.fields.len() - 1;
        out.add(l.map(line).as_deref(), r.map(line).as_deref(), state, field);
        out.count(state);
    }
    out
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

// ----- Secrets -----

/// The first of the characters that stand for secrets while comparing, one
/// for each secret, so that two that aren't the same differ. They are in a
/// private range no real text uses, and are masked in what is shown.
const FIRST_MARKER: u32 = 0x10_0000;
const LAST_MARKER: u32 = 0x10_FFFD;

fn is_marker(c: char) -> bool {
    (FIRST_MARKER..=LAST_MARKER).contains(&u32::from(c))
}

struct Hide {
    /// Longest first, so a secret that contains another is hidden whole.
    secrets: Vec<String>,
    /// Whether two secrets that differ can be told apart.
    apart: bool,
}

impl Hide {
    fn new(left: Side<'_>, right: Side<'_>) -> Self {
        let mut secrets: Vec<String> = left
            .secrets
            .iter()
            .chain(right.secrets)
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        Self {
            secrets,
            apart: !left.kept && !right.kept,
        }
    }

    fn text(&self, text: &str) -> String {
        if !self.apart {
            return mask_secrets(text, &self.secrets, MASK);
        }
        let mut out = text.to_owned();
        for (secret, marker) in self.secrets.iter().zip(FIRST_MARKER..=LAST_MARKER) {
            if let Some(marker) = char::from_u32(marker)
                && out.contains(secret.as_str())
            {
                out = out.replace(secret.as_str(), marker.encode_utf8(&mut [0; 4]));
            }
        }
        out
    }
}

// ----- Lines -----

/// Compares two texts by their lines.
fn lines(left: &str, right: &str) -> Comparison {
    let left: Vec<&str> = left.lines().collect();
    let right: Vec<&str> = right.lines().collect();
    let hashes = |lines: &[&str]| lines.iter().map(hash_of).collect::<Vec<_>>();
    let mut out = Comparison::default();
    for step in steps(&hashes(&left), &hashes(&right)) {
        match step {
            Step::Same(l, r) => out.add(Some(left[l]), Some(right[r]), RowState::Same, 0),
            Step::Changed(l, r) => {
                for ix in 0..l.len().max(r.len()) {
                    out.add(
                        left[l.clone()].get(ix).copied(),
                        right[r.clone()].get(ix).copied(),
                        RowState::Different,
                        0,
                    );
                    out.count(RowState::Different);
                }
            }
        }
    }
    out
}

pub(crate) fn hash_of<T: Hash + ?Sized>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// What to do to go from one list to another.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Same(usize, usize),
    /// The items in the first range became those in the second.
    Changed(Range<usize>, Range<usize>),
}

/// The steps from `left` to `right`, in order.
pub(crate) fn steps(left: &[u64], right: &[u64]) -> Vec<Step> {
    let mut out = Vec::new();
    let (mut l, mut r) = (0, 0);
    let end = (left.len(), right.len());
    for (next_l, next_r) in matches(left, right).into_iter().chain([end]) {
        if next_l > l || next_r > r {
            out.push(Step::Changed(l..next_l, r..next_r));
        }
        if (next_l, next_r) != end {
            out.push(Step::Same(next_l, next_r));
        }
        (l, r) = (next_l + 1, next_r + 1);
    }
    out
}

/// The items that are the same on both sides and in the same order, as many
/// as can be found in reasonable time.
fn matches(left: &[u64], right: &[u64]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut todo = vec![(0..left.len(), 0..right.len())];
    while let Some((mut l, mut r)) = todo.pop() {
        while !l.is_empty() && !r.is_empty() && left[l.start] == right[r.start] {
            found.push((l.start, r.start));
            (l.start, r.start) = (l.start + 1, r.start + 1);
        }
        while !l.is_empty() && !r.is_empty() && left[l.end - 1] == right[r.end - 1] {
            (l.end, r.end) = (l.end - 1, r.end - 1);
            found.push((l.end, r.end));
        }
        if l.is_empty() || r.is_empty() {
            continue;
        }
        if l.len().saturating_mul(r.len()) <= MOST_PAIRS {
            longest_common(left, right, &l, &r, &mut found);
            continue;
        }
        // Too much to compare each with each: what appears once on both
        // sides splits it into smaller parts.
        let (mut from_l, mut from_r) = (l.start, r.start);
        let anchors = unique_in_order(left, right, &l, &r);
        if anchors.is_empty() {
            continue;
        }
        for (at_l, at_r) in anchors {
            found.push((at_l, at_r));
            todo.push((from_l..at_l, from_r..at_r));
            (from_l, from_r) = (at_l + 1, at_r + 1);
        }
        todo.push((from_l..l.end, from_r..r.end));
    }
    found.sort_unstable();
    found
}

#[allow(
    clippy::many_single_char_names,
    reason = "the two sides, their lengths and a place in each"
)]
fn longest_common(
    left: &[u64],
    right: &[u64],
    l: &Range<usize>,
    r: &Range<usize>,
    found: &mut Vec<(usize, usize)>,
) {
    let (n, m) = (l.len(), r.len());
    let (a, b) = (&left[l.clone()], &right[r.clone()]);
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut table = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[at(i, j)] = if a[i] == b[j] {
                table[at(i + 1, j + 1)] + 1
            } else {
                table[at(i + 1, j)].max(table[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            found.push((l.start + i, r.start + j));
            (i, j) = (i + 1, j + 1);
        } else if table[at(i + 1, j)] >= table[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// The items that appear once in each range, the longest run of them that is
/// in the same order on both sides.
fn unique_in_order(
    left: &[u64],
    right: &[u64],
    l: &Range<usize>,
    r: &Range<usize>,
) -> Vec<(usize, usize)> {
    let once = |side: &[u64], range: &Range<usize>| -> HashMap<u64, Option<usize>> {
        let mut seen = HashMap::new();
        for ix in range.clone() {
            seen.entry(side[ix])
                .and_modify(|at| *at = None)
                .or_insert(Some(ix));
        }
        seen
    };
    let (in_left, in_right) = (once(left, l), once(right, r));
    let pairs: Vec<(usize, usize)> = l
        .clone()
        .filter(|ix| in_left[&left[*ix]].is_some())
        .filter_map(|ix| Some((ix, (*in_right.get(&left[ix])?)?)))
        .collect();
    // The longest increasing run of the right side's places.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = vec![None; pairs.len()];
    for (ix, (_, place)) in pairs.iter().enumerate() {
        let length = ends.partition_point(|e| pairs[*e].1 < *place);
        before[ix] = length.checked_sub(1).map(|p| ends[p]);
        if length == ends.len() {
            ends.push(ix);
        } else {
            ends[length] = ix;
        }
    }
    let mut out = Vec::new();
    let mut at = ends.last().copied();
    while let Some(ix) = at {
        out.push(pairs[ix]);
        at = before[ix];
    }
    out.reverse();
    out
}

/// Pairs up two lists by their keys, whatever their order; the same key more
/// than once is paired in order. What only the right side has comes after
/// what it follows there.
fn by_key<K: Hash + Eq>(left: &[K], right: &[K]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut places: HashMap<&K, std::collections::VecDeque<usize>> = HashMap::new();
    for (ix, key) in left.iter().enumerate() {
        places.entry(key).or_default().push_back(ix);
    }
    let mut pair: Vec<Option<usize>> = vec![None; left.len()];
    // What is only on the right, by the left item it comes after; the first
    // is for what comes before all.
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); left.len() + 1];
    let mut last = 0;
    for (ix, key) in right.iter().enumerate() {
        if let Some(place) = places
            .get_mut(key)
            .and_then(std::collections::VecDeque::pop_front)
        {
            pair[place] = Some(ix);
            last = place + 1;
        } else {
            after[last].push(ix);
        }
    }
    let mut out = Vec::with_capacity(left.len().max(right.len()));
    out.extend(after[0].iter().map(|ix| (None, Some(*ix))));
    for (ix, right) in pair.into_iter().enumerate() {
        out.push((Some(ix), right));
        out.extend(after[ix + 1].iter().map(|ix| (None, Some(*ix))));
    }
    out
}

// ----- JSON -----

/// A field of either side: where it is, whichever item of a list it is in.
struct Field {
    /// Such as `orders[].total`; empty for the whole body.
    path: String,
    /// Itself, or for an item the list it is in: what a row offers to
    /// ignore.
    named: usize,
    ignored: bool,
}

struct Fields<'a> {
    list: Vec<Field>,
    known: HashMap<(usize, Option<Cow<'a, str>>), usize>,
    ignored: HashSet<&'a str>,
}

impl<'a> Fields<'a> {
    fn new(ignored: &'a [String]) -> Self {
        Self {
            list: vec![Field {
                path: String::new(),
                named: 0,
                ignored: false,
            }],
            known: HashMap::new(),
            ignored: ignored.iter().map(String::as_str).collect(),
        }
    }

    /// The field called `key` in `parent`, or its items for `None`.
    fn of(&mut self, parent: usize, key: Option<Cow<'a, str>>) -> usize {
        let id = (parent, key);
        if let Some(known) = self.known.get(&id) {
            return *known;
        }
        let outer = &self.list[parent];
        let (path, named) = match &id.1 {
            None => (format!("{}[]", outer.path), outer.named),
            Some(key) => (join(&outer.path, key), self.list.len()),
        };
        let field = Field {
            ignored: outer.ignored || self.ignored.contains(path.as_str()),
            path,
            named,
        };
        self.list.push(field);
        let ix = self.list.len() - 1;
        self.known.insert(id, ix);
        ix
    }
}

/// `key` inside the field at `path`: `path.key`, or `path["a key"]` where
/// the key could be read as more than one.
fn join(path: &str, key: &str) -> String {
    let plain =
        !key.is_empty() && !key.contains(|c: char| ".[]\"".contains(c) || c.is_whitespace());
    match (plain, path.is_empty()) {
        (true, true) => key.to_owned(),
        (true, false) => format!("{path}.{key}"),
        (false, _) => format!("{path}[{}]", serde_json::Value::from(key)),
    }
}

enum Kind<'a> {
    /// Anything but an object or an array, as written.
    Plain(&'a str),
    /// Keys as written, with their quotes.
    Object(Vec<(&'a str, Node<'a>)>),
    Array(Vec<Node<'a>>),
}

struct Node<'a> {
    kind: Kind<'a>,
    field: usize,
    /// The same for two values that are the same, ignored fields apart.
    hash: u64,
}

impl Node<'_> {
    /// Whether it takes more than a line.
    fn is_long(&self) -> bool {
        match &self.kind {
            Kind::Plain(_) => false,
            Kind::Object(members) => !members.is_empty(),
            Kind::Array(items) => !items.is_empty(),
        }
    }

    fn brackets(&self) -> (&'static str, &'static str) {
        match self.kind {
            Kind::Array(_) => ("[", "]"),
            _ => ("{", "}"),
        }
    }
}

/// Reads tokens as JSON, or as close to it as a body with masked values is.
struct Reader<'a, 'f> {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token<'a>>>,
    fields: &'f mut Fields<'a>,
}

impl<'a> Reader<'a, '_> {
    /// The whole text as one value, unless it isn't one.
    fn read(text: &'a str, fields: &mut Fields<'a>) -> Option<Node<'a>> {
        let tokens = json_format::tokens(text).ok()?;
        let mut reader = Reader {
            tokens: tokens.into_iter().peekable(),
            fields,
        };
        let node = reader.value(0, 0)?;
        reader.tokens.next().is_none().then_some(node)
    }

    fn value(&mut self, field: usize, depth: usize) -> Option<Node<'a>> {
        if depth > DEEPEST {
            return None;
        }
        let (kind, hash) = match self.tokens.next()? {
            Token::Atom(text) => (Kind::Plain(text), hash_of(&plain(text))),
            Token::Open('{') => {
                let mut members = Vec::new();
                // Added up, so their order makes no difference.
                let mut hash = 1u64;
                while !self.ends('}', members.is_empty())? {
                    let Token::Atom(key) = self.tokens.next()? else {
                        return None;
                    };
                    let name = unquoted(key)?;
                    if self.tokens.next()? != Token::Colon {
                        return None;
                    }
                    let field = self.fields.of(field, Some(name.clone()));
                    let value = self.value(field, depth + 1)?;
                    if !self.fields.list[field].ignored {
                        hash = hash.wrapping_add(hash_of(&(name, value.hash)));
                    }
                    members.push((key, value));
                }
                (Kind::Object(members), hash_of(&("object", hash)))
            }
            Token::Open(_) => {
                let items_field = self.fields.of(field, None);
                let mut items = Vec::new();
                let mut hash = DefaultHasher::new();
                "array".hash(&mut hash);
                while !self.ends(']', items.is_empty())? {
                    let value = self.value(items_field, depth + 1)?;
                    value.hash.hash(&mut hash);
                    items.push(value);
                }
                (Kind::Array(items), hash.finish())
            }
            Token::Close(_) | Token::Comma | Token::Colon => return None,
        };
        Some(Node { kind, field, hash })
    }

    /// Steps over `close`, or over the comma before what isn't the first.
    /// `None` when neither is there.
    fn ends(&mut self, close: char, first: bool) -> Option<bool> {
        if self.tokens.peek()? == &Token::Close(close) {
            self.tokens.next();
            return Some(true);
        }
        if !first && self.tokens.next()? != Token::Comma {
            return None;
        }
        Some(false)
    }
}

/// A key without its quotes.
fn unquoted(text: &str) -> Option<Cow<'_, str>> {
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    if inner.contains('\\') {
        return serde_json::from_str(text).ok().map(Cow::Owned);
    }
    Some(Cow::Borrowed(inner))
}

/// A value in the one form all ways to write it share: `1.50` and `15e-1`
/// are the same number, `"\u0041"` and `"A"` the same string.
fn plain(text: &str) -> (bool, Cow<'_, str>) {
    if text.starts_with('"') {
        return (true, unquoted(text).unwrap_or(Cow::Borrowed(text)));
    }
    let number = number(text).map_or(Cow::Borrowed(text), Cow::Owned);
    (false, number)
}

/// A number as its digits and power of ten. Not as a float, which can't
/// tell long ids apart.
fn number(text: &str) -> Option<String> {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (digits, power) = match rest.split_once(['e', 'E']) {
        Some((digits, power)) => (digits, power.parse::<i64>().ok()?),
        None => (rest, 0),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let all = format!("{whole}{fraction}");
    if whole.is_empty() || !all.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = all.trim_end_matches('0');
    let zeros = i64::try_from(all.len() - trimmed.len()).ok()?;
    let power = power
        .checked_sub(i64::try_from(fraction.len()).ok()?)?
        .checked_add(zeros)?;
    match trimmed.trim_start_matches('0') {
        "" => Some("0".to_owned()),
        digits => Some(format!("{sign}{digits}e{power}")),
    }
}

/// Compares two texts as JSON; `None` when either isn't.
fn json(left: &str, right: &str, ignored: &[String]) -> Option<Comparison> {
    let mut fields = Fields::new(ignored);
    let left = Reader::read(left, &mut fields)?;
    let right = Reader::read(right, &mut fields)?;
    // A lone word reads as a value too, such as "OK" sent as text.
    if [&left, &right]
        .iter()
        .any(|node| matches!(node.kind, Kind::Plain(_)))
    {
        return None;
    }
    let mut writer = Writer {
        out: Comparison {
            json: true,
            ..Comparison::default()
        },
        fields: &fields,
    };
    writer.pair([&left, &right], At::default());
    let mut out = writer.out;
    out.fields = fields.list.into_iter().map(|f| f.path).collect();
    Some(out)
}

/// Where a value is written, on each side.
#[derive(Clone, Copy, Default)]
struct At<'a> {
    depth: usize,
    keys: [Option<&'a str>; 2],
    /// Whether something follows it.
    commas: [bool; 2],
}

impl At<'_> {
    /// `text` as a line of side `side`: the start of a value.
    fn start(&self, side: usize, text: &str) -> String {
        let indent = "  ".repeat(self.depth);
        match self.keys[side] {
            Some(key) => format!("{indent}{key}: {text}"),
            None => format!("{indent}{text}"),
        }
    }

    fn end(&self, side: usize, mut line: String) -> String {
        if self.commas[side] {
            line.push(',');
        }
        line
    }

    fn close(&self, side: usize, bracket: &str) -> String {
        self.end(side, format!("{}{bracket}", "  ".repeat(self.depth)))
    }
}

struct Writer<'f, 'a> {
    out: Comparison,
    fields: &'f Fields<'a>,
}

impl Writer<'_, '_> {
    /// What a row of `node` offers to ignore.
    fn named(&self, node: &Node<'_>) -> usize {
        self.fields.list[node.field].named
    }

    fn state(&self, node: &Node<'_>) -> RowState {
        if self.fields.list[node.field].ignored {
            RowState::Ignored
        } else {
            RowState::Different
        }
    }

    /// Writes a value both sides have.
    fn pair(&mut self, nodes: [&Node<'_>; 2], at: At<'_>) {
        let [left, right] = nodes;
        let field = self.named(left);
        let pairs = match (&left.kind, &right.kind) {
            (Kind::Object(l), Kind::Object(r)) if left.is_long() && right.is_long() => {
                let names = |members: &[(&str, Node<'_>)]| -> Vec<String> {
                    members
                        .iter()
                        .map(|(key, _)| unquoted(key).unwrap_or_default().into_owned())
                        .collect()
                };
                by_key(&names(l), &names(r))
            }
            (Kind::Array(l), Kind::Array(r)) if left.is_long() && right.is_long() => items(l, r),
            _ => {
                self.replaced(nodes, at);
                return;
            }
        };
        let (open, close) = left.brackets();
        self.out.add(
            Some(&at.start(0, open)),
            Some(&at.start(1, open)),
            RowState::Same,
            field,
        );
        let last = |side: usize| {
            pairs
                .iter()
                .rposition(|(l, r)| [l, r][side].is_some())
                .unwrap_or(0)
        };
        let last = [last(0), last(1)];
        for (ix, (l, r)) in pairs.iter().enumerate() {
            let (l, r) = (l.map(|ix| child(left, ix)), r.map(|ix| child(right, ix)));
            let at = At {
                depth: at.depth + 1,
                keys: [l.and_then(|c| c.0), r.and_then(|c| c.0)],
                commas: last.map(|last| ix < last),
            };
            match (l, r) {
                (Some((_, l)), Some((_, r))) => self.pair([l, r], at),
                (Some((_, l)), None) => self.alone(0, l, at),
                (None, Some((_, r))) => self.alone(1, r, at),
                (None, None) => {}
            }
        }
        self.out.add(
            Some(&at.close(0, close)),
            Some(&at.close(1, close)),
            RowState::Same,
            field,
        );
    }

    /// Writes two values that can't be compared part by part.
    fn replaced(&mut self, [left, right]: [&Node<'_>; 2], at: At<'_>) {
        let same = left.hash == right.hash;
        let state = if same && !left.is_long() && !right.is_long() {
            RowState::Same
        } else if same {
            // Only ignored fields tell them apart.
            RowState::Ignored
        } else {
            self.state(left)
        };
        let field = self.named(left);
        let (mut l, mut r) = (Vec::new(), Vec::new());
        written(left, 0, at, &mut l);
        written(right, 1, at, &mut r);
        for ix in 0..l.len().max(r.len()) {
            let (l, r) = (l.get(ix), r.get(ix));
            self.out
                .add(l.map(String::as_str), r.map(String::as_str), state, field);
        }
        self.out.count(state);
    }

    /// Writes a value only side `side` has.
    fn alone(&mut self, side: usize, node: &Node<'_>, at: At<'_>) {
        let (state, field) = (self.state(node), self.named(node));
        let mut lines = Vec::new();
        written(node, side, at, &mut lines);
        for line in &lines {
            let (left, right) = if side == 0 {
                (Some(line.as_str()), None)
            } else {
                (None, Some(line.as_str()))
            };
            self.out.add(left, right, state, field);
        }
        self.out.count(state);
    }
}

/// The value at `ix` of an object or array, with its key.
fn child<'n, 'a>(node: &'n Node<'a>, ix: usize) -> (Option<&'a str>, &'n Node<'a>) {
    match &node.kind {
        Kind::Object(members) => (Some(members[ix].0), &members[ix].1),
        Kind::Array(items) => (None, &items[ix]),
        Kind::Plain(_) => (None, node),
    }
}

/// The lines of `node` on side `side`.
fn written(node: &Node<'_>, side: usize, at: At<'_>, lines: &mut Vec<String>) {
    let (open, close) = node.brackets();
    let count = match &node.kind {
        Kind::Plain(text) => {
            lines.push(at.end(side, at.start(side, text)));
            return;
        }
        Kind::Object(members) => members.len(),
        Kind::Array(items) => items.len(),
    };
    if count == 0 {
        lines.push(at.end(side, at.start(side, &format!("{open}{close}"))));
        return;
    }
    lines.push(at.start(side, open));
    for ix in 0..count {
        let (key, value) = child(node, ix);
        let at = At {
            depth: at.depth + 1,
            keys: [key; 2],
            commas: [ix + 1 < count; 2],
        };
        written(value, side, at, lines);
    }
    lines.push(at.close(side, close));
}

/// Pairs up the items of two arrays: those that are the same first, then,
/// between them, those most alike.
fn items(left: &[Node<'_>], right: &[Node<'_>]) -> Vec<(Option<usize>, Option<usize>)> {
    let hashes = |items: &[Node<'_>]| items.iter().map(|n| n.hash).collect::<Vec<_>>();
    let mut out = Vec::new();
    for step in steps(&hashes(left), &hashes(right)) {
        match step {
            Step::Same(l, r) => out.push((Some(l), Some(r))),
            Step::Changed(l, r) => {
                let (from_l, from_r) = (l.start, r.start);
                let pairs = alike(&left[l], &right[r]);
                out.extend(
                    pairs
                        .into_iter()
                        .map(|(a, b)| (a.map(|a| a + from_l), b.map(|b| b + from_r))),
                );
            }
        }
    }
    out
}

/// Pairs up changed items, in order, so that those paired have the most in
/// common.
#[allow(
    clippy::many_single_char_names,
    reason = "the two sides, their lengths and a place in each"
)]
fn alike(left: &[Node<'_>], right: &[Node<'_>]) -> Vec<(Option<usize>, Option<usize>)> {
    let (n, m) = (left.len(), right.len());
    if n.saturating_mul(m) > MOST_WEIGHED {
        return (0..n.max(m))
            .map(|ix| ((ix < n).then_some(ix), (ix < m).then_some(ix)))
            .collect();
    }
    let parts = |items: &[Node<'_>]| items.iter().map(parts).collect::<Vec<_>>();
    let (l, r) = (parts(left), parts(right));
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut weights = vec![0u64; (n + 1) * (m + 1)];
    let mut best = vec![0u64; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            weights[at(i, j)] = likeness(&l[i], &r[j]);
            best[at(i, j)] = (best[at(i + 1, j + 1)] + weights[at(i, j)])
                .max(best[at(i + 1, j)])
                .max(best[at(i, j + 1)]);
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && best[at(i, j)] == best[at(i + 1, j + 1)] + weights[at(i, j)] {
            out.push((Some(i), Some(j)));
            (i, j) = (i + 1, j + 1);
        } else if i < n && (j == m || best[at(i, j)] == best[at(i + 1, j)]) {
            out.push((Some(i), None));
            i += 1;
        } else {
            out.push((None, Some(j)));
            j += 1;
        }
    }
    out
}

/// What an item is made of, to tell how alike two are: its kind, and each
/// part's place with its value.
type Parts = (u8, HashMap<u64, u64>);

fn parts(node: &Node<'_>) -> Parts {
    match &node.kind {
        Kind::Plain(_) => (0, HashMap::new()),
        Kind::Object(members) => (
            1,
            members
                .iter()
                .map(|(key, value)| (hash_of(key), value.hash))
                .collect(),
        ),
        Kind::Array(items) => (
            2,
            items
                .iter()
                .enumerate()
                .map(|(ix, value)| (hash_of(&ix), value.hash))
                .collect(),
        ),
    }
}

/// How alike two items are: 1 for two of another kind, and up to 110.
fn likeness(left: &Parts, right: &Parts) -> u64 {
    if left.0 != right.0 {
        return 1;
    }
    let most = left.1.len().max(right.1.len()) as u64;
    if most == 0 {
        return 10;
    }
    let shared: u64 = left
        .1
        .iter()
        .filter_map(|(place, value)| Some(if right.1.get(place)? == value { 3 } else { 1 }))
        .sum();
    10 + shared * 100 / (most * 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(body: &str) -> Side<'_> {
        Side {
            body: body.as_bytes(),
            headers: &[],
            secrets: &[],
            kept: false,
        }
    }

    fn text(bodies: Bodies) -> Comparison {
        match bodies {
            Bodies::Text(comparison) => comparison,
            Bodies::Binary { .. } => panic!("compared as binary data"),
        }
    }

    fn compare(left: &str, right: &str) -> Comparison {
        text(bodies(side(left), side(right), &[]))
    }

    fn ignoring(left: &str, right: &str, ignored: &[&str]) -> Comparison {
        let ignored: Vec<String> = ignored.iter().map(|i| (*i).to_owned()).collect();
        text(bodies(side(left), side(right), &ignored))
    }

    /// The rows that aren't the same: `-` and `+` lines, `~` when ignored.
    fn changes(c: &Comparison) -> Vec<String> {
        let mut out = Vec::new();
        for row in c.rows.iter().filter(|r| r.state != RowState::Same) {
            let mark = if row.state == RowState::Ignored {
                "~"
            } else {
                ""
            };
            if let Some(ix) = row.left {
                out.push(format!("{mark}- {}", c.left(ix).trim()));
            }
            if let Some(ix) = row.right {
                out.push(format!("{mark}+ {}", c.right(ix).trim()));
            }
        }
        out
    }

    fn all(c: &Comparison, right: bool) -> Vec<&str> {
        c.rows
            .iter()
            .filter_map(|r| {
                if right {
                    r.right.map(|ix| c.right(ix))
                } else {
                    r.left.map(|ix| c.left(ix))
                }
            })
            .collect()
    }

    #[test]
    fn key_order_spacing_and_spelling_are_not_differences() {
        let c = compare(
            r#"{"a":1.50,"b":{"x":"A","y":[1,2]},"c":1e2}"#,
            "{ \"c\": 100,\n  \"b\": {\"y\": [1, 2], \"x\": \"\\u0041\"},\n \"a\": 1.5 }",
        );
        assert!(c.json);
        assert_eq!((c.differences, c.ignored), (0, 0));
        assert_eq!(changes(&c), Vec::<String>::new());
        assert_eq!(
            all(&c, false),
            [
                "{",
                "  \"a\": 1.50,",
                "  \"b\": {",
                "    \"x\": \"A\",",
                "    \"y\": [",
                "      1,",
                "      2",
                "    ]",
                "  },",
                "  \"c\": 1e2",
                "}"
            ]
        );
    }

    #[test]
    fn changed_added_and_removed_values_count_once_each() {
        let c = compare(
            r#"{"id":1,"status":"open","old":true,"total":129.5}"#,
            r#"{"id":1,"status":"shipped","total":"129.50","customer":{"id":88,"name":"Ada"}}"#,
        );
        assert_eq!(c.differences, 4);
        assert_eq!(
            changes(&c),
            [
                "- \"status\": \"open\",",
                "+ \"status\": \"shipped\",",
                "- \"old\": true,",
                "- \"total\": 129.5",
                "+ \"total\": \"129.50\",",
                "+ \"customer\": {",
                "+ \"id\": 88,",
                "+ \"name\": \"Ada\"",
                "+ }",
            ]
        );
        // The words that changed, without the comma that follows.
        let row = c.rows.iter().find(|r| r.state == RowState::Different);
        let row = row.unwrap();
        let (l, r) = c.changed(row);
        assert_eq!(&c.left(row.left.unwrap())[l[0].clone()], "open");
        assert_eq!(&c.right(row.right.unwrap())[r[0].clone()], "shipped");
        assert_eq!((l.len(), r.len()), (1, 1));
    }

    #[test]
    fn long_ids_are_told_apart() {
        let c = compare(r#"{"id":9007199254740993}"#, r#"{"id":9007199254740992}"#);
        assert_eq!(c.differences, 1);
        for (text, same) in [
            ("0.0", "-0"),
            ("10", "1e1"),
            ("0.05", "5E-2"),
            ("-1.0", "-1"),
        ] {
            assert_eq!(number(text), number(same), "{text} and {same}");
        }
        assert_ne!(number("1"), number("-1"));
        assert_ne!(number("10"), number("100"));
        assert_eq!(number("true"), None);
    }

    #[test]
    fn an_item_added_to_a_list_leaves_the_others_alone() {
        let c = compare(
            r#"[{"id":1,"s":"a"},{"id":2,"s":"b"},{"id":3,"s":"c"}]"#,
            r#"[{"id":0,"s":"z"},{"id":1,"s":"a"},{"id":2,"s":"CHANGED"},{"id":3,"s":"c"}]"#,
        );
        assert_eq!(c.differences, 2);
        assert_eq!(
            changes(&c),
            [
                "+ {",
                "+ \"id\": 0,",
                "+ \"s\": \"z\"",
                "+ },",
                "- \"s\": \"b\"",
                "+ \"s\": \"CHANGED\"",
            ]
        );
        // One gone and one new: the one that stayed is still found, though
        // it changed.
        let c = compare(
            r#"[{"id":1,"s":"a","t":1},{"id":2,"s":"b","t":2}]"#,
            r#"[{"id":2,"s":"b","t":9},{"id":3,"s":"c","t":3}]"#,
        );
        assert_eq!(c.differences, 3);
        assert!(changes(&c).contains(&"- \"t\": 2".to_owned()));
    }

    #[test]
    fn ignored_fields_stay_but_do_not_count() {
        let left = r#"{"at":"1","orders":[{"id":1,"at":"x"},{"id":2,"at":"y"}],"a key":1}"#;
        let right = r#"{"at":"2","orders":[{"id":1,"at":"X"},{"id":2}],"a key":2}"#;
        let c = compare(left, right);
        assert_eq!((c.differences, c.ignored), (4, 0));
        let fields: Vec<_> = c
            .rows
            .iter()
            .filter(|r| r.state == RowState::Different)
            .map(|r| c.field(r).unwrap())
            .collect();
        assert_eq!(fields, ["at", "orders[].at", "orders[].at", "[\"a key\"]"]);

        let c = ignoring(left, right, &["at"]);
        assert_eq!((c.differences, c.ignored), (3, 1));
        let c = ignoring(left, right, &["orders[].at", "[\"a key\"]", "at"]);
        assert_eq!((c.differences, c.ignored), (0, 4));
        assert_eq!(changes(&c)[0], "~- \"at\": \"1\",");
        // Everything in an ignored field is ignored.
        let c = ignoring(left, right, &["orders"]);
        assert_eq!((c.differences, c.ignored), (2, 2));
    }

    #[test]
    fn an_ignored_field_does_not_keep_items_apart() {
        let c = ignoring(
            r#"[{"id":1,"at":1},{"id":2,"at":1}]"#,
            r#"[{"id":9,"at":2},{"id":1,"at":2},{"id":2,"at":2}]"#,
            &["[].at"],
        );
        assert_eq!((c.differences, c.ignored), (1, 2));
        // Only the ignored field is in one of them.
        let c = ignoring(r#"{"a":{}}"#, r#"{"a":{"at":1}}"#, &["a.at"]);
        assert_eq!((c.differences, c.ignored), (0, 1));
    }

    #[test]
    fn items_of_a_list_offer_the_list() {
        let c = compare(r#"{"tags":["a"]}"#, r#"{"tags":["b"]}"#);
        let row = c.rows.iter().find(|r| r.state == RowState::Different);
        assert_eq!(c.field(row.unwrap()), Some("tags"));
        let c = compare("[1]", "[2]");
        assert!(c.rows.iter().all(|r| c.field(r).is_none()));
    }

    #[test]
    fn other_text_is_compared_by_its_lines() {
        let c = compare("one\ntwo\nthree\nfour", "one\n2\nthree\nmore\nfour");
        assert!(!c.json);
        assert_eq!(changes(&c), ["- two", "+ 2", "+ more"]);
        assert_eq!(c.differences, 2);
        // So is JSON that isn't whole, or against something else.
        assert!(!compare("{\"a\": 1", "{\"a\": 1").json);
        assert!(!compare("{\"a\": 1}", "<html>").json);
        assert_eq!(compare("", "").rows.len(), 0);
        // JSON on one side is laid out all the same.
        assert_eq!(compare("OK", "{\"a\":1}").rows.len(), 3);
        let deep = "[".repeat(100_000) + &"]".repeat(100_000);
        assert!(!compare(&deep, &deep).json);
    }

    #[test]
    fn json_values_of_another_kind_are_replaced_whole() {
        let c = compare(r#"{"c":"Ada","n":[]}"#, r#"{"c":{"name":"Ada"},"n":[1]}"#);
        assert_eq!(c.differences, 2);
        assert_eq!(
            changes(&c)[..3],
            ["- \"c\": \"Ada\",", "+ \"c\": {", "+ \"name\": \"Ada\""]
        );
        assert_eq!(compare("[1]", r#"{"a":1}"#).differences, 1);
    }

    #[test]
    fn binary_data_is_only_told_apart() {
        let png = Side {
            body: b"\x89PNG\0",
            ..side("")
        };
        assert_eq!(bodies(png, png, &[]), Bodies::Binary { same: true });
        assert_eq!(bodies(png, side("x"), &[]), Bodies::Binary { same: false });
    }

    #[test]
    fn secrets_are_hidden_and_still_told_apart() {
        let (one, two) = (["s3cret".to_owned()], ["0ther".to_owned()]);
        let left = Side {
            secrets: &one,
            ..side(r#"{"key":"s3cret","both":"s3cret 0ther"}"#)
        };
        let right = Side {
            secrets: &two,
            ..side(r#"{"key":"0ther","both":"s3cret 0ther"}"#)
        };
        let c = text(bodies(left, right, &[]));
        assert_eq!(c.differences, 1);
        let shown = format!("{c:?}");
        assert!(!shown.contains("s3cret") && !shown.contains("0ther"));
        assert!(!shown.contains(is_marker) && !shown.contains("\\u{10"));
        assert_eq!(c.left(1), format!("  \"key\": \"{MASK}\","));
        assert_eq!(c.right(2), format!("  \"both\": \"{MASK} {MASK}\""));

        // Next to one from the history, masked when it was kept, nothing
        // says whether they were the same.
        let masked = format!(r#"{{"key":"{MASK}","both":"{MASK} {MASK}"}}"#);
        let kept = Side {
            kept: true,
            ..side(&masked)
        };
        let c = text(bodies(kept, right, &[]));
        // "s3cret" isn't known to be one there.
        assert_eq!(c.differences, 1);
        let right = Side {
            secrets: &["0ther".to_owned(), "s3cret".to_owned()],
            ..right
        };
        assert_eq!(text(bodies(kept, right, &[])).differences, 0);
    }

    #[test]
    fn headers_are_compared_by_name() {
        let list = |headers: &[(&str, &str)]| -> Vec<(String, String)> {
            headers
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect()
        };
        let left = list(&[
            ("Content-Type", "text/plain"),
            ("Date", "1"),
            ("Set-Cookie", "a=1"),
            ("Set-Cookie", "b=1"),
            ("Deprecation", "true"),
        ]);
        let right = list(&[
            ("date", "2"),
            ("set-cookie", "a=1"),
            ("set-cookie", "b=2"),
            ("content-type", "text/plain"),
            ("cache-control", "private"),
        ]);
        let (left, right) = (
            Side {
                headers: &left,
                ..side("")
            },
            Side {
                headers: &right,
                ..side("")
            },
        );
        let c = headers(left, right, &["Date".to_owned()]);
        assert_eq!((c.differences, c.ignored), (3, 1));
        assert_eq!(
            changes(&c),
            [
                "+ cache-control: private",
                "~- date: 1",
                "~+ date: 2",
                "- set-cookie: b=1",
                "+ set-cookie: b=2",
                "- deprecation: true",
            ]
        );
        assert_eq!(c.field(&c.rows[1]), Some("cache-control"));
    }

    #[test]
    fn large_lists_are_compared_in_reasonable_time() {
        // Far more pairs than are compared one by one.
        let list = |skip: usize| {
            let items: Vec<String> = (0..20_000)
                .filter(|n| n % 1_000 != skip)
                .map(|n| format!(r#"{{"id":{n},"name":"item {n}"}}"#))
                .collect();
            format!("[{}]", items.join(","))
        };
        let started = std::time::Instant::now();
        let c = compare(&list(1), &list(500));
        assert_eq!(c.differences, 40);
        // Nothing in common, and nothing that appears once.
        let same = |line: &str| format!("{line}\n").repeat(5_000);
        assert_eq!(compare(&same("a"), &same("b")).differences, 5_000);
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }

    proptest::proptest! {
        #[test]
        fn both_sides_are_shown_whole(
            left in proptest::collection::vec(0u8..4, 0..12),
            right in proptest::collection::vec(0u8..4, 0..12),
        ) {
            let text = |items: &[u8]| {
                let lines: Vec<String> = items.iter().map(u8::to_string).collect();
                lines.join("\n")
            };
            let json = |items: &[u8]| {
                let items: Vec<String> = items.iter().map(|n| format!(r#"{{"n":{n}}}"#)).collect();
                format!("[{}]", items.join(","))
            };
            let c = compare(&text(&left), &text(&right));
            proptest::prop_assert_eq!(all(&c, false).join("\n"), text(&left).trim_end().to_owned());
            proptest::prop_assert_eq!(all(&c, true).join("\n"), text(&right).trim_end().to_owned());
            proptest::prop_assert_eq!(c.differences == 0, left == right);

            let (l, r) = (json(&left), json(&right));
            let c = compare(&l, &r);
            for (shown, whole) in [(all(&c, false), &l), (all(&c, true), &r)] {
                let whole = json_format::format(whole).unwrap();
                proptest::prop_assert_eq!(shown.join("\n"), whole.trim_end());
            }
            proptest::prop_assert_eq!(c.differences == 0, left == right);
        }
    }
}
