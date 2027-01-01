//! Paths of requests, as written in a collection or an API description,
//! and whether a path that was asked for is one of them.

use percent_encoding::percent_decode_str;

use crate::model::ExampleRequest;

/// How alike a path is to a pattern: how many segments are the same word
/// for word, then which, those further left first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Alike(usize, Vec<bool>);

/// A path with parameters in it.
#[derive(Debug, Clone)]
pub(super) struct Pattern {
    segments: Vec<Segment>,
    /// Paths it may come after, such as `/v1`.
    pub(super) bases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Text(String),
    /// A parameter, and the text around it.
    Parameter {
        before: String,
        name: String,
        after: String,
    },
}

/// Where the path of an address starts, and the path: `{{baseUrl}}` and
/// `/orders/:id?page=1`. `None` when it is empty.
pub(super) fn parts(url: &str) -> Option<(&str, &str)> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let mut at = url
        .split(['?', '#'])
        .next()
        .and_then(|address| address.find("://"))
        .map_or(0, |scheme| scheme + 3);
    while at < url.len() {
        let rest = &url[at..];
        if let Some(inside) = rest.strip_prefix("{{") {
            let Some(end) = inside.find("}}") else {
                break;
            };
            let is_first = at == 0;
            at += end + 4;
            // `{{baseUrl}}orders`, for an address that ends with a slash.
            if is_first && url[at..].starts_with(|c: char| c.is_alphanumeric()) {
                return Some(url.split_at(at));
            }
        } else if rest.starts_with(['/', '?', '#']) {
            return Some(url.split_at(at));
        } else {
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    Some((url, ""))
}

/// The segments and the query of what was asked for, decoded.
pub(super) fn split(target: &str) -> (Vec<String>, Vec<(String, String)>) {
    let target = target.split('#').next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    // The whole address, as sent to a proxy.
    let path = match path.find("://") {
        Some(_) => parts(path).map_or("", |(_, path)| path),
        None => path,
    };
    let query = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    (segments(path), query)
}

pub(super) fn segments(path: &str) -> Vec<String> {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(decoded)
        .collect()
}

fn decoded(text: &str) -> String {
    percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// `path` as it is, and without each of `bases` that it starts with.
fn without<'a>(bases: &'a [String], path: &'a [String]) -> impl Iterator<Item = &'a [String]> {
    let shorter = bases.iter().filter_map(move |base| {
        let base = segments(base);
        path.starts_with(&base).then(|| &path[base.len()..])
    });
    std::iter::once(path).chain(shorter)
}

/// What is left of a path as it was asked for after the longest of `bases`
/// it starts with.
pub(super) fn rest(bases: &[String], path: &str) -> String {
    let asked = segments(path);
    let base = bases
        .iter()
        .map(|base| segments(base))
        .filter(|base| asked.starts_with(base))
        .map(|base| base.len())
        .max()
        .unwrap_or_default();
    let mut left = path;
    for _ in 0..base {
        left = left.trim_start_matches('/');
        left = left.find('/').map_or("", |at| &left[at..]);
    }
    left.to_owned()
}

impl Segment {
    fn read(text: &str) -> Self {
        if let Some(name) = text.strip_prefix(':').filter(|name| !name.is_empty()) {
            return Segment::Parameter {
                before: String::new(),
                name: name.to_owned(),
                after: String::new(),
            };
        }
        match (text.find('{'), text.rfind('}')) {
            (Some(open), Some(close)) if open < close => Segment::Parameter {
                before: decoded(&text[..open]),
                name: text[open..=close].trim_matches(['{', '}']).to_owned(),
                after: decoded(&text[close + 1..]),
            },
            _ => Segment::Text(decoded(text)),
        }
    }

    /// Whether it is `given` word for word, or a parameter that can be it.
    fn fit(&self, given: &str) -> Option<bool> {
        match self {
            Segment::Text(text) => (text == given).then_some(true),
            Segment::Parameter { before, after, .. } => (given.len() > before.len() + after.len()
                && given.starts_with(before)
                && given.ends_with(after))
            .then_some(false),
        }
    }
}

impl Pattern {
    pub(super) fn new(path: &str, bases: Vec<String>) -> Self {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        Self {
            segments: path
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(Segment::read)
                .collect(),
            bases,
        }
    }

    /// With its parameters in braces: `/orders/{id}`.
    pub(super) fn text(&self) -> String {
        if self.segments.is_empty() {
            return "/".to_owned();
        }
        self.segments
            .iter()
            .map(|segment| match segment {
                Segment::Text(text) => format!("/{text}"),
                Segment::Parameter {
                    before,
                    name,
                    after,
                } => format!("/{before}{{{name}}}{after}"),
            })
            .collect()
    }

    /// How well it fits `path`, with or without one of its bases.
    pub(super) fn fit(&self, path: &[String]) -> Option<Alike> {
        without(&self.bases, path).find_map(|path| {
            if path.len() != self.segments.len() {
                return None;
            }
            let same: Vec<bool> = self
                .segments
                .iter()
                .zip(path)
                .map(|(segment, given)| segment.fit(given))
                .collect::<Option<_>>()?;
            Some(Alike(same.iter().filter(|same| **same).count(), same))
        })
    }

    /// How far off `path` is, when it is near enough to be a mistake: 0
    /// when it fits.
    pub(super) fn distance(&self, path: &[String]) -> Option<usize> {
        without(&self.bases, path)
            .filter_map(|path| self.distance_from(path))
            .min()
    }

    fn distance_from(&self, path: &[String]) -> Option<usize> {
        let own = self.segments.len();
        if own == path.len() {
            return self
                .segments
                .iter()
                .zip(path)
                .map(|(segment, given)| match segment {
                    _ if segment.fit(given).is_some() => Some(0),
                    Segment::Text(text) => mistyped(text, given),
                    Segment::Parameter { .. } => None,
                })
                .sum();
        }
        // The start is missing, or is there when it shouldn't be.
        let ends_alike = self
            .segments
            .iter()
            .rev()
            .zip(path.iter().rev())
            .all(|(segment, given)| segment.fit(given).is_some());
        let has_text = self
            .segments
            .iter()
            .rev()
            .take(path.len())
            .any(|segment| matches!(segment, Segment::Text(_)));
        (ends_alike && has_text).then(|| 2 + own.abs_diff(path.len()))
    }
}

/// How many letters differ, when few enough do for it to be a slip.
fn mistyped(meant: &str, given: &str) -> Option<usize> {
    let (meant, given) = (meant.to_lowercase(), given.to_lowercase());
    let meant: Vec<char> = meant.chars().collect();
    let given: Vec<char> = given.chars().collect();
    let most = (meant.len() / 3).min(2);
    if meant.len().abs_diff(given.len()) > most {
        return None;
    }
    let mut row: Vec<usize> = (0..=given.len()).collect();
    for (i, a) in meant.iter().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, b) in given.iter().enumerate() {
            let changed = corner + usize::from(a != b);
            corner = row[j + 1];
            row[j + 1] = changed.min(row[j] + 1).min(corner + 1);
        }
    }
    let distance = row[given.len()];
    (distance <= most).then_some(distance)
}

/// How much of the query an example was saved with is in `query`, when it
/// was saved from this path. `None` when it was saved from another address,
/// or had variables in it so nobody knows.
pub(super) fn saved_from(
    request: &ExampleRequest,
    bases: &[String],
    path: &[String],
    query: &[(String, String)],
) -> Option<usize> {
    let (_, target) = parts(&request.url)?;
    let own = target.split(['?', '#']).next().unwrap_or_default();
    let own: Vec<String> = own
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            let value = segment.strip_prefix(':').and_then(|name| {
                let mut params = request.path_params.iter();
                params.find(|p| p.enabled && p.name == name)
            });
            let text = value.map_or(segment, |p| p.value.as_str());
            let known = !text.is_empty() && !text.contains("{{") && !text.starts_with(':');
            known.then(|| decoded(text))
        })
        .collect::<Option<_>>()?;
    if !without(bases, path).any(|path| path == own) {
        return None;
    }
    let saved: Vec<(String, String)> = if request.query.is_empty() {
        split(target).1
    } else {
        let sent = request.query.iter().filter(|p| p.enabled);
        sent.map(|p| (decoded(&p.name), decoded(&p.value)))
            .collect()
    };
    // A variable says nothing for or against it.
    let known = saved.iter().filter(|(_, value)| !value.contains("{{"));
    let mut shared = 0;
    for param in known {
        if !query.contains(param) {
            return None;
        }
        shared += 1;
    }
    Some(shared)
}
