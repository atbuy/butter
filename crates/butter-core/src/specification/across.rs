//! Two versions of an API description beside each other, such as those of
//! two environments: what differs, and what of it breaks those who call the
//! first when it gets the second's version.
//!
//! What is sent may be accepted more widely, and what is answered may say
//! more. The other way round breaks callers. Words, examples and the order
//! things are written in are not compared.

use std::collections::{HashMap, HashSet};
use std::fmt;

use super::{Operation, Specification, media_type};
use crate::import::openapi::outline::{
    self, Answer, Content, Field, Limit, Limits, Outline, Within,
};
use crate::import::operation_key;

/// The most fields compared of one body. When schemas lead to each other so
/// much that there are more, only the levels that fit are compared. Past it
/// in the first one, fields that only one side lists are left out, as the
/// other may have them too.
const MOST_FIELDS: usize = 1000;
/// How many schemas inside each other are compared.
const DEEPEST: usize = 8;

/// How two versions differ, in the order the second has its operations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Across {
    pub different: Vec<Pair>,
    /// Operations the second doesn't have, which breaks callers.
    pub only_from: Vec<Named>,
    pub only_to: Vec<Named>,
    /// How many operations are the same.
    pub same: usize,
}

/// An operation only one of them has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// `GET /orders/{id}`.
    pub operation: String,
    pub title: String,
}

/// An operation both have, and that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// As the second has it.
    pub operation: String,
    pub title: String,
    /// What the first has it as, when that is another path or method.
    pub moved_from: Option<String>,
    pub differences: Vec<Apart>,
}

/// One value that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apart {
    pub place: Part,
    /// Such as `orders[].total`; empty for the whole of its place.
    pub name: String,
    /// What the first says, of what differs; `None` when it isn't there.
    pub from: Option<String>,
    pub to: Option<String>,
    pub breaks: bool,
}

/// Which part of an operation a value is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Operation,
    Path,
    Auth,
    /// A parameter, with where it goes: `path`, `query`, `header`, `cookie`
    /// or `form`.
    Parameter(String),
    Body,
    /// With its status, such as `200`, `4XX` or `default`.
    Response(String),
    /// A header of the response with this status.
    ResponseHeader(String),
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Part::Operation => "operation",
            Part::Path => "path",
            Part::Auth => "auth",
            Part::Body => "body",
            Part::Parameter(place) => place,
            Part::Response(code) => code,
            Part::ResponseHeader(code) => return write!(f, "{code} header"),
        })
    }
}

impl Pair {
    pub fn breaks(&self) -> bool {
        self.differences.iter().any(|one| one.breaks)
    }
}

impl Across {
    /// What changes for callers of `from` when it gets `to`'s version.
    pub fn of(from: &Specification, to: &Specification) -> Self {
        let (old, new) = (from.operations(), to.operations());
        let pairs = matched(&old, &new);
        let mut out = Self::default();
        for (ix, operation) in new.iter().enumerate() {
            let Some(was) = pairs.get(&ix).map(|was| &old[*was]) else {
                out.only_to.push(named(operation));
                continue;
            };
            let differences = compare((from, was), (to, operation));
            if differences.is_empty() {
                out.same += 1;
                continue;
            }
            let moved = key(was) != key(operation);
            out.different.push(Pair {
                operation: operation.name(),
                title: operation.title(),
                moved_from: moved.then(|| was.name()),
                differences,
            });
        }
        let kept: HashSet<usize> = pairs.into_values().collect();
        let gone = old.iter().enumerate().filter(|(ix, _)| !kept.contains(ix));
        out.only_from = gone.map(|(_, operation)| named(operation)).collect();
        out
    }

    /// How many operations differ, or are only in one of them.
    pub fn count(&self) -> usize {
        self.different.len() + self.only_from.len() + self.only_to.len()
    }

    /// How many of those break callers.
    pub fn breaking(&self) -> usize {
        self.different.iter().filter(|pair| pair.breaks()).count() + self.only_from.len()
    }
}

fn named(operation: &Operation<'_>) -> Named {
    Named {
        operation: operation.name(),
        title: operation.title(),
    }
}

fn key(operation: &Operation<'_>) -> String {
    operation_key(operation.method, operation.path)
}

/// Which of `old` each of `new` is: the one with its method and path, or
/// else with its id, or else the only one with its method and name.
fn matched(old: &[Operation<'_>], new: &[Operation<'_>]) -> HashMap<usize, usize> {
    let mut left: HashMap<String, usize> = HashMap::new();
    for (ix, operation) in old.iter().enumerate() {
        left.entry(key(operation)).or_insert(ix);
    }
    let mut pairs = HashMap::new();
    for (ix, operation) in new.iter().enumerate() {
        if let Some(was) = left.remove(&key(operation)) {
            pairs.insert(ix, was);
        }
    }
    by_mark(&mut pairs, old, new, |operation| {
        operation.id().map(str::to_owned)
    });
    // Or its id changed too, as frameworks make it from the path.
    let mut rest = HashMap::new();
    let kept: HashSet<usize> = pairs.values().copied().collect();
    let left_old: Vec<usize> = (0..old.len()).filter(|ix| !kept.contains(ix)).collect();
    let left_new: Vec<usize> = (0..new.len())
        .filter(|ix| !pairs.contains_key(ix))
        .collect();
    by_mark(
        &mut rest,
        &left_old.iter().map(|ix| old[*ix]).collect::<Vec<_>>(),
        &left_new.iter().map(|ix| new[*ix]).collect::<Vec<_>>(),
        |operation| Some(format!("{} {}", operation.method, operation.title())),
    );
    pairs.extend(
        rest.into_iter()
            .map(|(new, old)| (left_new[new], left_old[old])),
    );
    pairs
}

/// Pairs those left over that have the same mark. One that is used twice
/// says nothing.
fn by_mark(
    pairs: &mut HashMap<usize, usize>,
    old: &[Operation<'_>],
    new: &[Operation<'_>],
    mark: impl Fn(&Operation<'_>) -> Option<String>,
) {
    let marks = |all: &[Operation<'_>]| {
        let mut marks: HashMap<String, Option<usize>> = HashMap::new();
        for (ix, operation) in all.iter().enumerate() {
            if let Some(mark) = mark(operation) {
                marks
                    .entry(mark)
                    .and_modify(|found| *found = None)
                    .or_insert(Some(ix));
            }
        }
        marks
    };
    let kept: HashSet<usize> = pairs.values().copied().collect();
    let before = marks(old);
    for (mark, ix) in marks(new) {
        if let (Some(ix), Some(Some(was))) = (ix, before.get(&mark))
            && !pairs.contains_key(&ix)
            && !kept.contains(was)
        {
            pairs.insert(ix, *was);
        }
    }
}

/// Both operations, to the same depth.
fn outlines(from: Side<'_>, to: Side<'_>) -> (Outline, Outline) {
    let read = |depth: usize| (outline(from, depth), outline(to, depth));
    let is_cut = |outline: &Outline| {
        let answers = outline.responses.iter().map(|answer| &answer.content);
        let mut contents = answers.chain([&outline.body]).flatten();
        contents.any(|content| content.cut)
    };
    let fits = |both: &(Outline, Outline)| !is_cut(&both.0) && !is_cut(&both.1);
    let whole = read(DEEPEST);
    if fits(&whole) {
        return whole;
    }
    let mut best = read(0);
    for depth in 1..DEEPEST {
        let more = read(depth);
        if !fits(&more) {
            break;
        }
        best = more;
    }
    best
}

fn outline((specification, operation): Side<'_>, depth: usize) -> Outline {
    outline::outline(
        &specification.root,
        specification.source,
        operation.item,
        operation.value,
        Some(Within {
            fields: MOST_FIELDS,
            depth,
        }),
    )
}

type Side<'a> = (&'a Specification, &'a Operation<'a>);

fn compare(from: Side<'_>, to: Side<'_>) -> Vec<Apart> {
    let mut out = Vec::new();
    let mut add = |place, from: Option<String>, to: Option<String>, breaks| {
        out.push(Apart {
            place,
            name: String::new(),
            from,
            to,
            breaks,
        });
    };
    if from.1.method != to.1.method {
        add(Part::Path, Some(from.1.name()), Some(to.1.name()), true);
    } else if key(from.1) != key(to.1) {
        let path = |side: Side<'_>| Some(side.1.path.to_owned());
        add(Part::Path, path(from), path(to), true);
    }
    let (was, now) = outlines(from, to);
    if was.deprecated != now.deprecated {
        let said = |deprecated: bool| deprecated.then(|| "deprecated".to_owned());
        add(
            Part::Operation,
            said(was.deprecated),
            said(now.deprecated),
            false,
        );
    }
    let (old, new) = (auth(from.0, from.1), auth(to.0, to.1));
    if old.iter().any(|way| !new.contains(way)) || new.iter().any(|way| !old.contains(way)) {
        let breaks = old.iter().any(|way| !new.contains(way));
        add(Part::Auth, Some(either(&old)), Some(either(&new)), breaks);
    }
    parameters(&was, &now, from.1.path, to.1.path, &mut out);
    let side = Compared {
        place: Part::Body,
        answered: false,
        cut: false,
    };
    side.contents(was.body.as_ref(), now.body.as_ref(), &mut out);
    answers(&was.responses, &now.responses, &mut out);
    out
}

/// The names in a path's `{…}`, in order.
fn in_path(path: &str) -> Vec<&str> {
    path.split('{')
        .skip(1)
        .filter_map(|rest| Some(rest.split_once('}')?.0))
        .collect()
}

fn parameters(was: &Outline, now: &Outline, from: &str, to: &str, out: &mut Vec<Apart>) {
    let (old_names, new_names) = (in_path(from), in_path(to));
    // Those in the path are matched by where they are, as callers never
    // write their names.
    let position = |place: &str, name: &str, names: &[&str]| match place {
        "path" => names.iter().position(|n| *n == name),
        _ => None,
    };
    let same = |old: &(String, Field), new: &(String, Field)| {
        let place = old.0.as_str();
        if place != new.0 {
            return false;
        }
        match place {
            "path" if old_names.len() == new_names.len() => {
                position(place, &old.1.name, &old_names) == position(place, &new.1.name, &new_names)
            }
            "header" => old.1.name.eq_ignore_ascii_case(&new.1.name),
            _ => old.1.name == new.1.name,
        }
    };
    // Butter and others send these by themselves, and OpenAPI ignores them.
    let counts = |one: &&(String, Field)| {
        let ignored = ["accept", "content-type", "authorization"];
        one.0 != "header" || !ignored.contains(&one.1.name.to_ascii_lowercase().as_str())
    };
    let compared = |place: &str| Compared {
        place: Part::Parameter(place.to_owned()),
        answered: false,
        cut: false,
    };
    for old in was.parameters.iter().filter(counts) {
        let new = now.parameters.iter().find(|new| same(old, new));
        // One that left the path is said with the path.
        if new.is_none() && old.0 == "path" {
            continue;
        }
        compared(&old.0).field(Some(&old.1), new.map(|new| &new.1), "", out);
    }
    for new in now.parameters.iter().filter(counts) {
        if new.0 != "path" && !was.parameters.iter().any(|old| same(old, new)) {
            compared(&new.0).field(None, Some(&new.1), "", out);
        }
    }
}

fn answers(was: &[Answer], now: &[Answer], out: &mut Vec<Apart>) {
    let find = |all: &[Answer], code: &str| {
        all.iter()
            .position(|answer| answer.code.eq_ignore_ascii_case(code))
    };
    let documented = || Some("documented".to_owned());
    for old in was {
        let place = Part::Response(old.code.clone());
        let Some(new) = find(now, &old.code).map(|ix| &now[ix]) else {
            out.push(Apart {
                place,
                name: String::new(),
                from: documented(),
                to: None,
                breaks: old.code.starts_with('2'),
            });
            continue;
        };
        let headers = Compared {
            place: Part::ResponseHeader(old.code.clone()),
            answered: true,
            cut: false,
        };
        let same = |a: &Field, b: &Field| a.name.eq_ignore_ascii_case(&b.name);
        for header in &old.headers {
            let new = new.headers.iter().find(|new| same(header, new));
            headers.field(Some(header), new, "", out);
        }
        for header in &new.headers {
            if !old.headers.iter().any(|old| same(old, header)) {
                headers.field(None, Some(header), "", out);
            }
        }
        let body = Compared {
            place,
            answered: true,
            cut: false,
        };
        body.contents(old.content.as_ref(), new.content.as_ref(), out);
    }
    for new in now.iter().filter(|new| find(was, &new.code).is_none()) {
        out.push(Apart {
            place: Part::Response(new.code.clone()),
            name: String::new(),
            from: None,
            to: documented(),
            breaks: false,
        });
    }
}

/// How the values of one place are compared.
struct Compared {
    place: Part,
    /// Whether callers read them, rather than send them.
    answered: bool,
    /// Whether not all of them are listed.
    cut: bool,
}

impl Compared {
    fn add(
        &self,
        name: &str,
        from: Option<String>,
        to: Option<String>,
        breaks: bool,
        out: &mut Vec<Apart>,
    ) {
        out.push(Apart {
            place: self.place.clone(),
            name: name.to_owned(),
            from,
            to,
            breaks,
        });
    }

    fn contents(mut self, was: Option<&Content>, now: Option<&Content>, out: &mut Vec<Apart>) {
        let whole = |content: &Content| {
            let mut words = vec![kind_of(&content.whole)];
            if words[0].is_empty() {
                words[0].clone_from(&content.media);
            }
            if !self.answered {
                words.push(presence(content.required, false).to_owned());
            }
            Some(words.join(", "))
        };
        let (was, now) = match (was, now) {
            (Some(was), Some(now)) => (was, now),
            (None, None) => return,
            (Some(was), None) => return self.add("", whole(was), None, self.answered, out),
            (None, Some(now)) => {
                let breaks = !self.answered && now.required;
                return self.add("", None, whole(now), breaks, out);
            }
        };
        let medias = |content: &Content| -> Vec<String> {
            content.medias.iter().map(|m| media_type(m)).collect()
        };
        let (old, new) = (medias(was), medias(now));
        let gone = old.iter().any(|media| !new.contains(media));
        if gone || new.iter().any(|media| !old.contains(media)) {
            self.add("", Some(either(&old)), Some(either(&new)), gone, out);
        }
        if !self.answered && was.required != now.required {
            let said = |content: &Content| Some(presence(content.required, false).to_owned());
            self.add("", said(was), said(now), now.required, out);
        }
        // Their fields say little about each other.
        if media_type(&was.media) != media_type(&now.media) {
            return;
        }
        self.cut = was.cut || now.cut;
        self.field(Some(&was.whole), Some(&now.whole), "", out);
    }

    /// A value and those inside it, below `parent`.
    fn field(&self, was: Option<&Field>, now: Option<&Field>, parent: &str, out: &mut Vec<Apart>) {
        let Some(either) = was.or(now) else {
            return;
        };
        let name = match (parent, either.name.as_str()) {
            ("", name) => name.to_owned(),
            (parent, "") => parent.to_owned(),
            (parent, name) => format!("{parent}.{name}"),
        };
        let (Some(was), Some(now)) = (was, now) else {
            if self.cut {
                return;
            }
            let said = |field: &Field| {
                let mut words = vec![kind_of(field)];
                words.extend(
                    field
                        .required
                        .map(|r| presence(r, self.answered).to_owned()),
                );
                words.retain(|word| !word.is_empty());
                if words.is_empty() {
                    "any value".to_owned()
                } else {
                    words.join(", ")
                }
            };
            let breaks = match now {
                None => self.answered != is_shape(either),
                Some(new) if self.answered => is_shape(new),
                Some(new) => new.required == Some(true),
            };
            return self.add(&name, was.map(said), now.map(said), breaks, out);
        };
        self.inside(was, now, &name, out);
    }

    /// A value both have, called `name`, and those inside it.
    fn inside(&self, was: &Field, now: &Field, name: &str, out: &mut Vec<Apart>) {
        self.values(was, now, name, out);
        // Of a list, they are what each of its items has.
        let below = if now.kind.starts_with("array") {
            format!("{name}[]")
        } else {
            name.to_owned()
        };
        let pairs = same_fields(&was.fields, &now.fields);
        for (ix, old) in was.fields.iter().enumerate() {
            let new = pairs.iter().find(|(was, _)| *was == ix);
            let new = new.map(|(_, now_ix)| &now.fields[*now_ix]);
            self.field(Some(old), new, &below, out);
        }
        for (ix, new) in now.fields.iter().enumerate() {
            if !pairs.iter().any(|(_, now)| *now == ix) {
                self.field(None, Some(new), &below, out);
            }
        }
    }

    /// What two versions of the same value say, of what differs.
    fn values(&self, was: &Field, now: &Field, name: &str, out: &mut Vec<Apart>) {
        let (mut from, mut to) = (Vec::new(), Vec::new());
        let mut breaks = false;
        // What is given must be among what is taken.
        let (given, taken) = if self.answered {
            (now, was)
        } else {
            (was, now)
        };
        if kinds(was) != kinds(now) || was.nullable != now.nullable {
            from.push(kind_of(was));
            to.push(kind_of(now));
            // A kind that isn't said may be any.
            let known = !was.kind.is_empty() && !now.kind.is_empty();
            let fits = |kind: &&str| kinds(taken).iter().any(|other| fits(kind, other));
            breaks |= known && !kinds(given).iter().all(fits);
            breaks |= known && given.nullable && !taken.nullable;
        }
        if let (Some(old), Some(new)) = (was.required, now.required)
            && old != new
        {
            from.push(presence(old, self.answered).to_owned());
            to.push(presence(new, self.answered).to_owned());
            breaks |= new != self.answered;
        }
        let among = |values: &[String], all: &[String]| values.iter().all(|v| all.contains(v));
        if !among(&was.allowed, &now.allowed) || !among(&now.allowed, &was.allowed) {
            let said = |field: &Field| {
                if field.allowed.is_empty() {
                    "any value".to_owned()
                } else {
                    either(&field.allowed)
                }
            };
            from.push(said(was));
            to.push(said(now));
            // Another value in an answer is news, and one that isn't
            // accepted any more is an error.
            breaks |= !self.answered
                && !now.allowed.is_empty()
                && (was.allowed.is_empty() || !among(&was.allowed, &now.allowed));
        }
        if !same_limits(&was.limits, &now.limits) {
            let said = |field: &Field| {
                if field.limits.words.is_empty() {
                    "no limits".to_owned()
                } else {
                    field.limits.words.join(", ")
                }
            };
            from.push(said(was));
            to.push(said(now));
            breaks |= !self.answered && is_tighter(&was.limits, &now.limits);
        }
        if was.default != now.default {
            let said = |field: &Field| match &field.default {
                Some(default) => format!("{default} if left out"),
                None => "no default".to_owned(),
            };
            from.push(said(was));
            to.push(said(now));
        }
        if !from.is_empty() {
            self.add(
                name,
                Some(from.join(", ")),
                Some(to.join(", ")),
                breaks,
                out,
            );
        }
    }
}

/// Whether it is one of several shapes a value can have, rather than a
/// value inside it.
fn is_shape(field: &Field) -> bool {
    field.required.is_none() && !field.name.is_empty() && field.name != "*"
}

/// Which fields are the same ones, by their name. A shape is also the same
/// when all in it is, as its name is only what the description calls it.
fn same_fields(was: &[Field], now: &[Field]) -> Vec<(usize, usize)> {
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut pair = |same: &dyn Fn(&Field, &Field) -> bool| {
        for (ix, old) in was.iter().enumerate() {
            if pairs.iter().any(|(was, _)| *was == ix) {
                continue;
            }
            let found = now.iter().enumerate().position(|(ix, new)| {
                is_shape(old) == is_shape(new)
                    && same(old, new)
                    && !pairs.iter().any(|(_, now)| *now == ix)
            });
            pairs.extend(found.map(|found| (ix, found)));
        }
    };
    pair(&|old, new| old.name == new.name);
    pair(&|old, new| {
        let mut out = Vec::new();
        let compared = Compared {
            place: Part::Body,
            answered: false,
            cut: false,
        };
        if is_shape(old) {
            compared.inside(old, new, "", &mut out);
        }
        is_shape(old) && out.is_empty()
    });
    pairs
}

fn presence(required: bool, answered: bool) -> &'static str {
    match (answered, required) {
        (false, true) => "required",
        (false, false) => "optional",
        (true, true) => "always there",
        (true, false) => "not always there",
    }
}

/// `a, b or c`.
fn either(values: &[String]) -> String {
    match values {
        [] => String::new(),
        [only] => only.clone(),
        [most @ .., last] => format!("{} or {last}", most.join(", ")),
    }
}

/// The kinds a value may be, in order.
fn kinds(field: &Field) -> Vec<&str> {
    let kinds = field.kind.split(" or ").filter(|kind| !kind.is_empty());
    let mut kinds: Vec<&str> = kinds.collect();
    kinds.sort_unstable();
    kinds
}

fn kind_of(field: &Field) -> String {
    match (field.kind.is_empty(), field.nullable) {
        (true, true) => "any value or null".to_owned(),
        (true, false) => String::new(),
        (false, true) => format!("{} or null", field.kind),
        (false, false) => field.kind.clone(),
    }
}

/// Whether every value of the kind `given` is one of the kind `taken`.
fn fits(given: &str, taken: &str) -> bool {
    if given == taken || (given == "integer" && taken == "number") {
        return true;
    }
    match (given.strip_prefix("array of "), taken) {
        (Some(_), "array") => true,
        (Some(item), _) => taken
            .strip_prefix("array of ")
            .is_some_and(|taken| fits(item, taken)),
        (None, _) => taken == "string" && given.starts_with("string ("),
    }
}

/// The number a limit is, and whether it is itself left out.
fn number(limit: Option<&Limit>) -> Option<(f64, bool)> {
    let (text, left_out) = limit?;
    Some((text.parse().ok()?, *left_out))
}

fn same_limits(was: &Limits, now: &Limits) -> bool {
    let ranges = |limits: &Limits| {
        let side = |side: &Option<Limit>| number(side.as_ref());
        limits
            .ranges
            .each_ref()
            .map(|(least, most)| (side(least), side(most)))
    };
    was.pattern == now.pattern && ranges(was) == ranges(now)
}

/// Whether `now` refuses values that `was` takes. Another pattern may.
fn is_tighter(was: &Limits, now: &Limits) -> bool {
    // `sign` turns a most into a least.
    let tighter = |was: &Option<Limit>, now: &Option<Limit>, sign: f64| match (
        number(was.as_ref()),
        number(now.as_ref()),
    ) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some((was, was_out)), Some((now, now_out))) => {
            let (was, now) = (was * sign, now * sign);
            now > was || (now >= was && now_out && !was_out)
        }
    };
    (now.pattern.is_some() && was.pattern != now.pattern)
        || was
            .ranges
            .iter()
            .zip(&now.ranges)
            .any(|(was, now)| tighter(&was.0, &now.0, 1.0) || tighter(&was.1, &now.1, -1.0))
}

/// The ways an operation lets callers say who they are, by what they are
/// rather than by what the description calls them.
fn auth(specification: &Specification, operation: &Operation<'_>) -> Vec<String> {
    let own = operation.value.get("security");
    let security = match own.as_array() {
        Some(own) => own,
        None => specification.root.array("security"),
    };
    let none = || "none".to_owned();
    if security.is_empty() {
        return vec![none()];
    }
    let root = &specification.root;
    let schemes = if specification.is_swagger() {
        root.get("securityDefinitions")
    } else {
        root.get("components").get("securitySchemes")
    };
    let mut ways = Vec::new();
    for way in security {
        let mut parts: Vec<String> = way
            .entries()
            .iter()
            .map(|(name, _)| {
                let scheme = specification.follow(schemes.get(name));
                match scheme.text("type").as_str() {
                    "http" => scheme.text("scheme").to_ascii_lowercase(),
                    "apiKey" => format!("API key {} in {}", scheme.text("name"), scheme.text("in")),
                    "oauth2" => "OAuth 2.0".to_owned(),
                    "openIdConnect" => "OpenID Connect".to_owned(),
                    "mutualTLS" => "client certificate".to_owned(),
                    "" => name.clone(),
                    other => other.to_owned(),
                }
            })
            .collect();
        parts.sort_unstable();
        let way = if parts.is_empty() {
            none()
        } else {
            parts.join(" and ")
        };
        if !ways.contains(&way) {
            ways.push(way);
        }
    }
    ways
}
