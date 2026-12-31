//! Checking a value against a schema of an API description.
//!
//! The three versions differ: Swagger 2.0 and OpenAPI 3.0 have schemas of
//! their own, with `nullable` and an `exclusiveMinimum` that is `true` or
//! `false`; OpenAPI 3.1 has JSON Schema 2020-12. What a keyword means is
//! told by its value where that is enough, and by the version where not.
//!
//! Values are those of a response, so what is `writeOnly` mustn't be there
//! and needn't be. In those of a request `readOnly` needn't be.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr};

use regex::Regex;

use super::resolve;
use crate::history::MASK;
use crate::import::structured::Value;
use crate::vars::mask_secrets;

/// How many problems are looked for before giving up on the rest.
const MAX_PROBLEMS: usize = 500;
/// The most of a value shown, in characters.
const SHOWN: usize = 80;
/// The most allowed values listed.
const LISTED: usize = 12;
/// What is said of something the specification doesn't have.
pub(super) const UNKNOWN: &str = "isn't in the specification";

/// Something in a response that the specification doesn't allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Where, as an assertion names it: `res.body.items[0].price`.
    pub place: String,
    /// What is expected there: `expected a number`, `is missing`.
    pub message: String,
    /// What is there instead, when showing it helps.
    pub found: Option<String>,
    /// How many more like it there are, in other items of the same list.
    pub more: usize,
}

impl Problem {
    pub(super) fn new(place: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            place: place.into(),
            message: message.into(),
            found: None,
            more: 0,
        }
    }

    pub(super) fn found(mut self, found: impl Into<String>) -> Self {
        self.found = Some(found.into());
        self
    }

    /// What is wrong, without the place:
    /// `expected a number, got "12" (and 3 more like it)`.
    pub fn text(&self) -> String {
        let mut text = self.message.clone();
        if let Some(found) = &self.found {
            let _ = write!(text, ", got {found}");
        }
        if self.more > 0 {
            let _ = write!(text, " (and {} more like it)", self.more);
        }
        text
    }
}

/// Which rules a schema follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rules {
    /// Swagger 2.0 and OpenAPI 3.0: beside a `$ref` nothing counts.
    Old,
    /// OpenAPI 3.1: JSON Schema 2020-12.
    New,
}

/// A place in the value being checked.
#[derive(Clone, Copy)]
pub(super) enum At<'p> {
    Root(&'p str),
    Key(&'p At<'p>, &'p str),
    Index(&'p At<'p>, usize),
}

impl At<'_> {
    fn write(&self, out: &mut String) {
        match self {
            At::Root(name) => out.push_str(name),
            At::Key(parent, key) => {
                parent.write(out);
                let plain = key
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '$'));
                if plain && !key.is_empty() {
                    let _ = write!(out, ".{key}");
                } else {
                    let _ = write!(out, "[{}]", serde_json::Value::from(*key));
                }
            }
            At::Index(parent, index) => {
                parent.write(out);
                let _ = write!(out, "[{index}]");
            }
        }
    }

    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

/// The properties and items a schema looked at, for `unevaluated…`.
#[derive(Default)]
struct Seen {
    keys: BTreeSet<String>,
    all_keys: bool,
    items: BTreeSet<usize>,
    all_items: bool,
    /// Whether any schema names fields.
    named: bool,
}

impl Seen {
    fn add(&mut self, other: Seen) {
        self.keys.extend(other.keys);
        self.items.extend(other.items);
        self.all_keys |= other.all_keys;
        self.all_items |= other.all_items;
        self.named |= other.named;
    }
}

pub(super) struct Checker<'a> {
    root: &'a Value,
    rules: Rules,
    pub(super) problems: Vec<Problem>,
    /// What couldn't be checked, and why.
    pub(super) notes: BTreeSet<String>,
    /// The schemas and values being checked, to stop at a schema that
    /// leads to itself.
    active: Vec<(*const Value, *const Value)>,
    patterns: HashMap<&'a str, Option<Regex>>,
    /// Values that are never shown.
    secrets: &'a [String],
    /// Whether the value was sent, rather than answered.
    sent: bool,
    /// The fields of a value that was sent which no schema names, though
    /// none rules them out.
    pub(super) unknown: Vec<Problem>,
}

impl<'a> Checker<'a> {
    pub(super) fn new(root: &'a Value, rules: Rules) -> Self {
        Self {
            root,
            rules,
            problems: Vec::new(),
            notes: BTreeSet::new(),
            active: Vec::new(),
            patterns: HashMap::new(),
            secrets: &[],
            sent: false,
            unknown: Vec::new(),
        }
    }

    /// Shows none of `secrets`.
    pub(super) fn hiding(mut self, secrets: &'a [String]) -> Self {
        self.secrets = secrets;
        self
    }

    /// For what was sent, rather than answered.
    pub(super) fn of_sent(mut self) -> Self {
        self.sent = true;
        self
    }

    pub(super) fn check(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) {
        self.visit(schema, value, at);
    }

    /// Whether `schema` has nothing against `value`.
    pub(super) fn fits(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) -> bool {
        self.trial(schema, value, at).0.is_empty()
    }

    /// Looks at a value for the first time, rather than with another part
    /// of its schema.
    fn visit(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) {
        let seen = self.look(schema, value, at);
        let Value::Object(entries) = value else {
            return;
        };
        if !self.sent || !seen.named || seen.all_keys {
            return;
        }
        for (key, _) in entries.iter().filter(|(key, _)| !seen.keys.contains(key)) {
            if self.unknown.len() < MAX_PROBLEMS {
                self.unknown
                    .push(Problem::new(At::Key(at, key).text(), UNKNOWN));
            }
        }
    }

    /// As [`shown`], without a secret in it. They are hidden first, as one
    /// that was cut short wouldn't be recognized.
    fn shown(&self, value: &Value) -> String {
        if self.secrets.is_empty() {
            return shown(value);
        }
        match value {
            Value::String(text) => shown(&Value::String(mask_secrets(text, self.secrets, MASK))),
            other => mask_secrets(&shown(other), self.secrets, MASK),
        }
    }

    fn problem(&mut self, at: &At<'_>, message: impl Into<String>) {
        self.problems.push(Problem::new(at.text(), message));
    }

    fn wrong(&mut self, at: &At<'_>, message: impl Into<String>, value: &Value) {
        let found = self.shown(value);
        self.problems
            .push(Problem::new(at.text(), message).found(found));
    }

    /// The problems `schema` has with `value`, kept apart from the rest.
    fn trial(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) -> (Vec<Problem>, Seen) {
        let known = self.unknown.len();
        let before = std::mem::take(&mut self.problems);
        let seen = self.look(schema, value, at);
        self.unknown.truncate(known);
        (std::mem::replace(&mut self.problems, before), seen)
    }

    fn look(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) -> Seen {
        if let Value::Bool(allowed) = schema {
            if !allowed {
                self.problem(at, UNKNOWN);
            }
            return Seen::default();
        }
        let this = (std::ptr::from_ref(schema), std::ptr::from_ref(value));
        if !schema.is_object() || self.problems.len() >= MAX_PROBLEMS || self.active.contains(&this)
        {
            return Seen::default();
        }
        self.active.push(this);
        let seen = self.object_schema(schema, value, at);
        self.active.pop();
        seen
    }

    fn object_schema(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) -> Seen {
        // Often written beside a `$ref` too, where it strictly has no say.
        if value.is_null()
            && self.rules == Rules::Old
            && (schema.is_true("nullable") || schema.is_true("x-nullable"))
        {
            return Seen::default();
        }
        let mut seen = Seen::default();
        for key in ["$ref", "$dynamicRef"] {
            let Some(target) = schema.str(key) else {
                continue;
            };
            match resolve(self.root, target) {
                Ok(found) => seen.add(self.look(found, value, at)),
                Err(why) => {
                    self.notes.insert(why);
                }
            }
            if self.rules == Rules::Old {
                return seen;
            }
        }
        if !self.kind(schema, value, at) {
            return seen;
        }
        self.allowed(schema, value, at);
        match value {
            Value::Number(number) => self.number(schema, number, at),
            Value::String(text) => self.string(schema, text, at),
            Value::Array(items) => seen.add(self.array(schema, items, at)),
            Value::Object(entries) => seen.add(self.object(schema, entries, value, at)),
            Value::Null | Value::Bool(_) => {}
        }
        seen.add(self.combined(schema, value, at));
        self.unevaluated(schema, value, at, &mut seen);
        seen
    }

    /// Whether the value has the type asked for.
    fn kind(&mut self, schema: &Value, value: &Value, at: &At<'_>) -> bool {
        let kinds: Vec<&str> = match schema.get("type") {
            Value::String(kind) => vec![kind],
            Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
            _ => return true,
        };
        let fits = kinds.iter().any(|kind| match (*kind, value) {
            ("null", Value::Null)
            | ("boolean", Value::Bool(_))
            | ("number", Value::Number(_))
            | ("string", Value::String(_))
            | ("array", Value::Array(_))
            | ("object", Value::Object(_)) => true,
            ("integer", Value::Number(number)) => is_integer(number),
            ("null" | "boolean" | "number" | "string" | "array" | "object" | "integer", _) => false,
            // `file`, or something newer.
            _ => true,
        });
        if !fits {
            let names: Vec<&str> = kinds
                .iter()
                .map(|kind| match *kind {
                    "null" => "null",
                    "boolean" => "true or false",
                    "number" => "a number",
                    "integer" => "a whole number",
                    "string" => "text",
                    "array" => "a list",
                    _ => "an object",
                })
                .collect();
            self.wrong(at, format!("expected {}", names.join(" or ")), value);
        }
        fits
    }

    fn allowed(&mut self, schema: &Value, value: &Value, at: &At<'_>) {
        if let Some(only) = own(schema, "const")
            && !same(only, value)
        {
            self.wrong(at, format!("expected {}", shown(only)), value);
        }
        if let Some(values) = schema.get("enum").as_array()
            && !values.iter().any(|one| same(one, value))
        {
            let mut names: Vec<String> = values.iter().take(LISTED).map(shown).collect();
            if values.len() > LISTED {
                names.push(format!("{} more", values.len() - LISTED));
            }
            let message = match names.as_slice() {
                [only] => format!("expected {only}"),
                _ => format!("expected one of {}", names.join(", ")),
            };
            self.wrong(at, message, value);
        }
    }

    fn number(&mut self, schema: &Value, number: &str, at: &At<'_>) {
        let value = Value::Number(number.to_owned());
        let limit = |key: &str| match schema.get(key) {
            Value::Number(limit) => Some(limit.as_str()),
            _ => None,
        };
        for (key, exclusive, beyond, words, strict) in [
            (
                "minimum",
                "exclusiveMinimum",
                Ordering::Less,
                "at least",
                "more than",
            ),
            (
                "maximum",
                "exclusiveMaximum",
                Ordering::Greater,
                "at most",
                "less than",
            ),
        ] {
            let sides = [
                limit(key).map(|limit| (limit, schema.is_true(exclusive))),
                limit(exclusive).map(|limit| (limit, true)),
            ];
            for (limit, open) in sides.into_iter().flatten() {
                let order = compare(number, limit);
                if order == beyond || (open && order == Ordering::Equal) {
                    let words = if open { strict } else { words };
                    self.wrong(at, format!("expected {words} {limit}"), &value);
                }
            }
        }
        if let Some(step) = limit("multipleOf")
            && !is_multiple(number, step)
        {
            self.wrong(at, format!("expected a multiple of {step}"), &value);
        }
        let (lowest, highest) = match schema.str("format") {
            Some("int32") => ("-2147483648", "2147483647"),
            Some("int64") => ("-9223372036854775808", "9223372036854775807"),
            _ => return,
        };
        if compare(number, lowest) == Ordering::Less
            || compare(number, highest) == Ordering::Greater
        {
            let format = schema.text("format");
            self.wrong(at, format!("expected a number that fits {format}"), &value);
        }
    }

    fn string(&mut self, schema: &'a Value, text: &str, at: &At<'_>) {
        let value = || Value::String(text.to_owned());
        let length = text.chars().count();
        if let Some(least) = size(schema, "minLength")
            && length < least
        {
            let message = format!("expected at least {}", count(least, "character"));
            self.wrong(at, message, &value());
        }
        if let Some(most) = size(schema, "maxLength")
            && length > most
        {
            let message = format!("expected at most {}", count(most, "character"));
            self.wrong(at, message, &value());
        }
        if let Some(pattern) = schema.str("pattern")
            && self.matches(pattern, text) == Some(false)
        {
            self.wrong(at, format!("expected text matching {pattern}"), &value());
        }
        if let Some(format) = schema.str("format")
            && let Some(expected) = misses_format(format, text)
        {
            self.wrong(at, format!("expected {expected} ({format})"), &value());
        }
    }

    /// `None`, with a note, when the pattern is one Butter can't use.
    fn matches(&mut self, pattern: &'a str, text: &str) -> Option<bool> {
        let regex = self
            .patterns
            .entry(pattern)
            .or_insert_with(|| Regex::new(&ascii_classes(pattern)).ok());
        if regex.is_none() {
            self.notes
                .insert(format!("the pattern {pattern} can't be checked"));
        }
        regex.as_ref().map(|regex| regex.is_match(text))
    }

    fn array(&mut self, schema: &'a Value, items: &[Value], at: &At<'_>) -> Seen {
        let mut seen = Seen::default();
        if let Some(least) = size(schema, "minItems")
            && items.len() < least
        {
            let found = items.len().to_string();
            let message = format!("expected at least {}", count(least, "item"));
            self.problems
                .push(Problem::new(at.text(), message).found(found));
        }
        if let Some(most) = size(schema, "maxItems")
            && items.len() > most
        {
            let found = items.len().to_string();
            let message = format!("expected at most {}", count(most, "item"));
            self.problems
                .push(Problem::new(at.text(), message).found(found));
        }
        if schema.is_true("uniqueItems")
            && let Some((first, second)) = repeated(items)
        {
            self.problem(
                at,
                format!("expected no item twice, but [{first}] and [{second}] are the same"),
            );
        }
        // The first items one by one, and a schema for the rest.
        let (first, rest) = match schema.get("items") {
            Value::Array(first) => (first.as_slice(), own(schema, "additionalItems")),
            _ => (schema.array("prefixItems"), own(schema, "items")),
        };
        for (index, item) in items.iter().enumerate() {
            let Some(schema) = first.get(index).or(rest) else {
                break;
            };
            self.visit(schema, item, &At::Index(at, index));
            seen.items.insert(index);
        }
        if let Some(wanted) = own(schema, "contains") {
            let mut found = 0;
            for (index, item) in items.iter().enumerate() {
                if self.trial(wanted, item, &At::Index(at, index)).0.is_empty() {
                    found += 1;
                    seen.items.insert(index);
                }
            }
            let least = size(schema, "minContains").unwrap_or(1);
            let most = size(schema, "maxContains").unwrap_or(usize::MAX);
            if found < least || found > most {
                self.problem(
                    at,
                    format!("has the wrong number of items of the kind asked for: {found}"),
                );
            }
        }
        seen
    }

    fn object(
        &mut self,
        schema: &'a Value,
        entries: &[(String, Value)],
        value: &Value,
        at: &At<'_>,
    ) -> Seen {
        let mut seen = Seen::default();
        let has = |name: &str| entries.iter().any(|(key, _)| key == name);
        let properties = schema.get("properties");
        seen.named = !properties.entries().is_empty();
        // What one side alone may have.
        let theirs = if self.sent { "readOnly" } else { "writeOnly" };
        for name in schema.array("required").iter().filter_map(Value::as_str) {
            if !has(name) && !self.is_marked(properties.get(name), theirs) {
                self.problem(&At::Key(at, name), "is missing");
            }
        }
        for (key, least) in [("minProperties", true), ("maxProperties", false)] {
            let Some(limit) = size(schema, key) else {
                continue;
            };
            let words = if least { "at least" } else { "at most" };
            if (least && entries.len() < limit) || (!least && entries.len() > limit) {
                let message = format!("expected {words} {}", count(limit, "field"));
                self.problems
                    .push(Problem::new(at.text(), message).found(entries.len().to_string()));
            }
        }
        for (key, item) in entries {
            let here = At::Key(at, key);
            let mut known = false;
            if let Some(schema) = own(properties, key) {
                known = true;
                if !self.sent && self.is_marked(schema, "writeOnly") {
                    self.problem(&here, "is write-only, so it mustn't be in a response");
                }
                self.visit(schema, item, &here);
            }
            for (pattern, schema) in schema.get("patternProperties").entries() {
                if self.matches(pattern, key) == Some(true) {
                    known = true;
                    self.visit(schema, item, &here);
                }
            }
            if !known && let Some(schema) = own(schema, "additionalProperties") {
                known = true;
                self.visit(schema, item, &here);
            }
            if known {
                seen.keys.insert(key.clone());
            }
            if let Some(names) = own(schema, "propertyNames") {
                let name = Value::String(key.clone());
                if !self.trial(names, &name, &here).0.is_empty() {
                    self.problem(&here, "has a name that isn't allowed");
                }
            }
        }
        for key in ["dependentRequired", "dependencies"] {
            for (name, others) in schema.get(key).entries().iter().filter(|(n, _)| has(n)) {
                let others = others.as_array().unwrap_or_default().iter();
                for other in others.filter_map(Value::as_str).filter(|o| !has(o)) {
                    let message = format!("is missing, and has to be there with {name}");
                    self.problem(&At::Key(at, other), message);
                }
            }
        }
        for key in ["dependentSchemas", "dependencies"] {
            for (_, schema) in schema.get(key).entries().iter().filter(|(n, _)| has(n)) {
                seen.add(self.look(schema, value, at));
            }
        }
        seen
    }

    fn is_marked(&self, schema: &'a Value, mark: &str) -> bool {
        let mut schema = schema;
        for _ in 0..32 {
            if schema.is_true(mark) {
                return true;
            }
            match schema.str("$ref").map(|target| resolve(self.root, target)) {
                Some(Ok(found)) => schema = found,
                _ => return false,
            }
        }
        false
    }

    fn combined(&mut self, schema: &'a Value, value: &Value, at: &At<'_>) -> Seen {
        let mut seen = Seen::default();
        for part in schema.array("allOf") {
            seen.add(self.look(part, value, at));
        }
        for (key, only_one) in [("anyOf", false), ("oneOf", true)] {
            let Some(shapes) = schema.get(key).as_array().filter(|s| !s.is_empty()) else {
                continue;
            };
            let mut fits = 0;
            let mut misfits = Vec::new();
            // Named by none of the shapes that fit.
            let mut unknown: Option<Vec<Problem>> = None;
            for shape in shapes {
                let known = std::mem::take(&mut self.unknown);
                let before = std::mem::take(&mut self.problems);
                let looked = self.look(shape, value, at);
                let problems = std::mem::replace(&mut self.problems, before);
                let found = std::mem::replace(&mut self.unknown, known);
                if problems.is_empty() {
                    fits += 1;
                    seen.add(looked);
                    unknown = Some(match unknown {
                        None => found,
                        Some(mut all) => {
                            all.retain(|one| found.contains(one));
                            all
                        }
                    });
                } else {
                    misfits.push((shape, problems));
                }
            }
            self.unknown.extend(unknown.unwrap_or_default());
            if fits == 0 {
                // Which fields it may have isn't known then.
                seen.all_keys |= self.sent;
                self.fits_none(schema, value, misfits, at);
            } else if only_one && fits > 1 {
                self.problem(
                    at,
                    format!("fits {fits} of the shapes, and only one of them may fit"),
                );
            }
        }
        if let Some(unwanted) = own(schema, "not")
            && self.trial(unwanted, value, at).0.is_empty()
        {
            self.wrong(at, "is a value the specification rules out", value);
        }
        if let Some(condition) = own(schema, "if") {
            let (problems, looked) = self.trial(condition, value, at);
            let branch = if problems.is_empty() {
                seen.add(looked);
                "then"
            } else {
                "else"
            };
            if let Some(branch) = own(schema, branch) {
                seen.add(self.look(branch, value, at));
            }
        }
        seen
    }

    /// Reports what is wrong with the shape the value comes closest to: the
    /// one its discriminator names, or the one with the fewest problems.
    fn fits_none(
        &mut self,
        schema: &'a Value,
        value: &Value,
        mut misfits: Vec<(&'a Value, Vec<Problem>)>,
        at: &At<'_>,
    ) {
        // Null is how a value is left out, not a shape it was meant to have.
        let is_null = |shape: &Value| shape.str("type") == Some("null");
        if !value.is_null() && misfits.iter().any(|(shape, _)| !is_null(shape)) {
            misfits.retain(|(shape, _)| !is_null(shape));
        }
        let count = misfits.len();
        let discriminator = schema.get("discriminator");
        // An object in 3.x, the property's name alone in 2.0.
        let property = discriminator
            .str("propertyName")
            .or(discriminator.as_str())
            .and_then(|name| value.str(name));
        let named = property.and_then(|name| {
            let target = discriminator.get("mapping").str(name).unwrap_or(name);
            misfits.iter().position(|(shape, _)| {
                shape
                    .str("$ref")
                    .is_some_and(|r| r == target || r.rsplit('/').next() == Some(target))
            })
        });
        // A shape of another type altogether is never the closest.
        let here = at.text();
        let distance = |problems: &[Problem]| {
            let elsewhere = problems.iter().any(|p| p.place == here);
            (elsewhere, problems.len())
        };
        let closest = named.or_else(|| (0..count).min_by_key(|&index| distance(&misfits[index].1)));
        let Some((shape, problems)) = closest.and_then(|index| misfits.into_iter().nth(index))
        else {
            return;
        };
        let all_here = problems.iter().all(|p| p.place == here);
        if count == 1 || named.is_some() || !all_here {
            if count > 1 && named.is_none() {
                let name = shape
                    .str("$ref")
                    .and_then(|r| r.rsplit('/').next())
                    .map_or_default(|name| format!(", {name},"));
                self.problem(
                    at,
                    format!("fits none of the {count} shapes allowed: the closest{name} has these problems"),
                );
            }
            self.problems.extend(problems);
        } else {
            self.wrong(
                at,
                format!("expected one of the {count} shapes allowed"),
                value,
            );
        }
    }

    fn unevaluated(&mut self, schema: &'a Value, value: &Value, at: &At<'_>, seen: &mut Seen) {
        if let (Some(rest), Value::Object(entries)) = (own(schema, "unevaluatedProperties"), value)
        {
            if !seen.all_keys {
                for (key, item) in entries.iter().filter(|(k, _)| !seen.keys.contains(k)) {
                    self.look(rest, item, &At::Key(at, key));
                }
            }
            seen.all_keys = true;
        }
        if let (Some(rest), Value::Array(items)) = (own(schema, "unevaluatedItems"), value) {
            if !seen.all_items {
                let left = items
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !seen.items.contains(i));
                for (index, item) in left {
                    self.look(rest, item, &At::Index(at, index));
                }
            }
            seen.all_items = true;
        }
    }
}

/// Problems of the same kind in several items of a list as one.
pub(super) fn grouped(problems: Vec<Problem>) -> Vec<Problem> {
    let mut out: Vec<(String, Problem)> = Vec::new();
    for problem in problems {
        let kind = without_indexes(&problem.place);
        match out
            .iter_mut()
            .find(|(k, p)| *k == kind && p.message == problem.message)
        {
            Some((_, first)) if first.place != problem.place => first.more += 1,
            Some(_) => {}
            None => out.push((kind, problem)),
        }
    }
    out.into_iter().map(|(_, problem)| problem).collect()
}

fn without_indexes(place: &str) -> String {
    let mut out = String::new();
    for (i, part) in place.split('[').enumerate() {
        if i > 0 {
            out.push('[');
        }
        match part.split_once(']') {
            Some((index, rest)) if index.bytes().all(|b| b.is_ascii_digit()) => {
                out.push(']');
                out.push_str(rest);
            }
            _ => out.push_str(part),
        }
    }
    out
}

/// The value at `key` when the key is there, even if it is null.
fn own<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    let mut entries = value.entries().iter();
    entries.find(|(k, _)| k == key).map(|(_, v)| v)
}

fn size(schema: &Value, key: &str) -> Option<usize> {
    match schema.get(key) {
        Value::Number(number) => Decimal::parse(number)?.whole()?.try_into().ok(),
        _ => None,
    }
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// A value in a message: small ones as JSON, others in words.
pub(super) fn shown(value: &Value) -> String {
    match value {
        Value::Array(items) => match items.len() {
            0 => "an empty list".to_owned(),
            n => format!("a list of {n}"),
        },
        Value::Object(_) => "an object".to_owned(),
        Value::String(text) if text.chars().count() > SHOWN => {
            let start: String = text.chars().take(SHOWN).collect();
            format!("{}…", serde_json::Value::from(start))
        }
        scalar => scalar.to_json(),
    }
}

/// Two items that are the same.
fn repeated(items: &[Value]) -> Option<(usize, usize)> {
    // Long lists by their text first, so that they don't take forever.
    let mut texts: HashMap<String, usize> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(first) = texts.insert(canonical(item), index) {
            return Some((first, index));
        }
    }
    None
}

/// JSON that is the same for values that are.
fn canonical(value: &Value) -> String {
    match value {
        Value::Number(number) => Decimal::parse(number).map_or_else(
            || number.clone(),
            |Decimal { digits, power }| format!("{digits}e{power}"),
        ),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(entries) => {
            let mut fields: Vec<String> = entries
                .iter()
                .map(|(k, v)| format!("{}:{}", serde_json::Value::from(k.as_str()), canonical(v)))
                .collect();
            fields.sort();
            format!("{{{}}}", fields.join(","))
        }
        scalar => scalar.to_json(),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => compare(a, b) == Ordering::Equal,
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
            canonical(a) == canonical(b)
        }
        _ => a == b,
    }
}

/// A number as written: `digits` × 10^`power`, with no zeros at the end of
/// `digits`. Exact, so that 0.1 steps add up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Decimal {
    digits: i128,
    power: i32,
}

impl Decimal {
    fn parse(text: &str) -> Option<Self> {
        let (number, power) = match text.split_once(['e', 'E']) {
            Some((number, power)) => (number, power.parse::<i32>().ok()?),
            None => (text, 0),
        };
        let (whole, part) = number.split_once('.').unwrap_or((number, ""));
        let mut digits: i128 = format!("{whole}{part}").parse().ok()?;
        let mut power = power.checked_sub(i32::try_from(part.len()).ok()?)?;
        if digits == 0 {
            return Some(Self {
                digits: 0,
                power: 0,
            });
        }
        while digits % 10 == 0 {
            digits /= 10;
            power += 1;
        }
        Some(Self { digits, power })
    }

    /// Its digits at a lower power.
    fn at(self, power: i32) -> Option<i128> {
        let shift = u32::try_from(self.power.checked_sub(power)?).ok()?;
        self.digits.checked_mul(10_i128.checked_pow(shift)?)
    }

    fn whole(self) -> Option<i128> {
        self.at(0)
    }
}

fn float(text: &str) -> f64 {
    text.parse().unwrap_or(f64::NAN)
}

fn is_integer(number: &str) -> bool {
    Decimal::parse(number).map_or_else(|| float(number).fract() == 0.0, |d| d.power >= 0)
}

fn compare(a: &str, b: &str) -> Ordering {
    let exact = || {
        let (a, b) = (Decimal::parse(a)?, Decimal::parse(b)?);
        let power = a.power.min(b.power);
        Some(a.at(power)?.cmp(&b.at(power)?))
    };
    exact().unwrap_or_else(|| float(a).partial_cmp(&float(b)).unwrap_or(Ordering::Equal))
}

fn is_multiple(number: &str, step: &str) -> bool {
    let exact = || {
        let (number, step) = (Decimal::parse(number)?, Decimal::parse(step)?);
        let power = number.power.min(step.power);
        number.at(power)?.checked_rem(step.at(power)?)
    };
    exact().map_or_else(
        || {
            let times = float(number) / float(step);
            !times.is_finite() || (times - times.round()).abs() < 1e-9
        },
        |rest| rest == 0,
    )
}

/// `\d` and `\w` as JavaScript has them, for ASCII only.
pub(crate) fn ascii_classes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('d') => out.push_str("[0-9]"),
            Some('D') => out.push_str("[^0-9]"),
            Some('w') => out.push_str("[A-Za-z0-9_]"),
            Some('W') => out.push_str("[^A-Za-z0-9_]"),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// What was expected, when `text` isn't of a format Butter knows.
fn misses_format(format: &str, text: &str) -> Option<&'static str> {
    let (fits, expected) = match format {
        "date" => (is_date(text), "a date such as 2026-01-31"),
        "date-time" => (
            text.split_once(['T', 't', ' '])
                .is_some_and(|(date, time)| is_date(date) && is_time(time)),
            "a date and time with its offset, such as 2026-01-31T09:30:00Z",
        ),
        "time" => (is_time(text), "a time with its offset, such as 09:30:00Z"),
        "uuid" => (is_uuid(text), "a UUID"),
        "email" => (
            text.rsplit_once('@').is_some_and(|(user, host)| {
                !user.is_empty() && !host.is_empty() && !host.contains(char::is_whitespace)
            }),
            "an email address",
        ),
        "ipv4" => (text.parse::<Ipv4Addr>().is_ok(), "an IPv4 address"),
        "ipv6" => (text.parse::<Ipv6Addr>().is_ok(), "an IPv6 address"),
        "uri" | "url" => (is_uri(text), "an address with its scheme"),
        _ => return None,
    };
    (!fits).then_some(expected)
}

fn is_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let sizes = (year.len(), month.len(), day.len()) == (4, 2, 2);
    let digits = parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()));
    if !sizes || !digits {
        return false;
    }
    let number = |text: &str| text.parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(year), number(month), number(day));
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
}

/// `09:30:00.123+02:00`.
fn is_time(text: &str) -> bool {
    let two = |text: &str, below: u32| {
        text.len() == 2
            && text.bytes().all(|b| b.is_ascii_digit())
            && text.parse::<u32>().is_ok_and(|n| n < below)
    };
    let Some(at) = text.find(['Z', 'z', '+', '-']) else {
        return false;
    };
    let (clock, offset) = text.split_at(at);
    let offset_fits = matches!(offset, "Z" | "z")
        || offset[1..]
            .split_once(':')
            .is_some_and(|(h, m)| two(h, 24) && two(m, 60));
    let (clock, part) = clock.split_once('.').unwrap_or((clock, "0"));
    let clock: Vec<&str> = clock.split(':').collect();
    let [hour, minute, second] = clock.as_slice() else {
        return false;
    };
    // A minute can have a 61st second.
    let clock_fits = two(hour, 24) && two(minute, 60) && two(second, 61);
    offset_fits && clock_fits && !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
}

/// A scheme, and none of the characters an address can't have.
fn is_uri(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    }) && !text
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "<>\"{}|\\^`".contains(c))
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Follows a `#…` reference of JSON Schema that isn't a pointer.
pub(super) fn anchor<'v>(root: &'v Value, name: &str) -> Option<&'v Value> {
    let mut left = vec![root];
    while let Some(value) = left.pop() {
        if ["$anchor", "$dynamicAnchor"]
            .iter()
            .any(|key| value.str(key) == Some(name))
        {
            return Some(value);
        }
        left.extend(value.entries().iter().map(|(_, v)| v));
        left.extend(value.as_array().unwrap_or_default());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::structured::parse;

    fn problems(rules: Rules, schema: &str, value: &str) -> Vec<String> {
        let schema = parse(schema).unwrap();
        let value: Value = serde_json::from_str(value).unwrap();
        let mut checker = Checker::new(&schema, rules);
        checker.check(&schema, &value, &At::Root("res.body"));
        grouped(checker.problems)
            .iter()
            .map(|p| format!("{} {}", p.place, p.text()))
            .collect()
    }

    const ORDER: &str = "
type: object
required: [id, items, status, password]
properties:
  id: {type: integer}
  status: {type: string, enum: [open, paid]}
  password: {type: string, writeOnly: true}
  created: {type: string, format: date-time}
  note: {type: string, nullable: true}
  items:
    type: array
    minItems: 1
    items:
      type: object
      additionalProperties: false
      properties:
        price: {type: number, minimum: 0, exclusiveMinimum: true}
        'odd name': {type: string, maxLength: 2}
";

    #[test]
    fn a_wrong_response_names_the_field() {
        let check = |value| problems(Rules::Old, ORDER, value);
        let none: [&str; 0] = [];
        assert_eq!(
            check(r#"{"id": 1.0, "status": "open", "note": null, "items": [{"price": 0.5}]}"#),
            none
        );
        assert_eq!(
            check(
                r#"{"id": "7", "status": "lost", "password": "x", "created": "2026-02-30T10:00:00Z",
                    "items": [{"price": 0}, {"price": "4"}, {"price": 0}, {"odd name": "abc", "extra": 1}]}"#
            ),
            [
                r#"res.body.id expected a whole number, got "7""#,
                r#"res.body.status expected one of "open", "paid", got "lost""#,
                "res.body.password is write-only, so it mustn't be in a response",
                r#"res.body.created expected a date and time with its offset, such as 2026-01-31T09:30:00Z (date-time), got "2026-02-30T10:00:00Z""#,
                "res.body.items[0].price expected more than 0, got 0 (and 1 more like it)",
                r#"res.body.items[1].price expected a number, got "4""#,
                r#"res.body.items[3]["odd name"] expected at most 2 characters, got "abc""#,
                "res.body.items[3].extra isn't in the specification",
            ]
        );
        assert_eq!(
            check("{}"),
            [
                "res.body.id is missing",
                "res.body.items is missing",
                "res.body.status is missing"
            ]
        );
        assert_eq!(
            check("[]"),
            ["res.body expected an object, got an empty list"]
        );
    }

    #[test]
    fn versions_differ() {
        let nullable = "type: string\nnullable: true";
        assert_eq!(problems(Rules::Old, nullable, "null"), [""; 0]);
        assert_eq!(problems(Rules::New, nullable, "null").len(), 1);
        assert_eq!(
            problems(Rules::New, "type: [string, 'null']", "3"),
            ["res.body expected text or null, got 3"]
        );
        assert_eq!(
            problems(Rules::New, "exclusiveMaximum: 3", "3"),
            ["res.body expected less than 3, got 3"]
        );
    }

    const PAYMENT: &str = "
components:
  schemas:
    Card: {type: object, required: [kind, last4], properties: {kind: {const: card}, last4: {type: string}}}
    Cash: {type: object, required: [kind], properties: {kind: {const: cash}}}
";

    #[test]
    fn the_closest_shape_is_explained() {
        let refs =
            "oneOf: [{$ref: '#/components/schemas/Card'}, {$ref: '#/components/schemas/Cash'}]";
        let plain = format!("{refs}{PAYMENT}");
        assert_eq!(
            problems(Rules::New, &plain, r#"{"kind": "card", "last4": 4242}"#),
            [
                "res.body fits none of the 2 shapes allowed: the closest, Card, has these problems",
                "res.body.last4 expected text, got 4242",
            ]
        );
        assert_eq!(
            problems(Rules::New, &plain, "7"),
            ["res.body expected one of the 2 shapes allowed, got 7"]
        );
        let told = format!(
            "{refs}\ndiscriminator: {{propertyName: kind, mapping: {{card: '#/components/schemas/Card'}}}}{PAYMENT}"
        );
        assert_eq!(
            problems(Rules::New, &told, r#"{"kind": "card"}"#),
            ["res.body.last4 is missing"]
        );
    }

    #[test]
    fn a_schema_that_leads_to_itself_ends() {
        let tree = "
$ref: '#/components/schemas/Node'
components:
  schemas:
    Node: {type: object, properties: {next: {$ref: '#/components/schemas/Node'}, size: {type: integer}}}
    Loop: {allOf: [{$ref: '#/components/schemas/Loop'}]}
";
        assert_eq!(
            problems(Rules::Old, tree, r#"{"next": {"next": {"size": "1"}}}"#),
            [r#"res.body.next.next.size expected a whole number, got "1""#]
        );
        let looped = tree.replacen("Node", "Loop", 1);
        assert_eq!(problems(Rules::New, &looped, "{}"), [""; 0]);
    }

    #[test]
    fn numbers_are_exact() {
        for (number, step, fits) in [
            ("0.3", "0.1", true),
            ("19.99", "0.01", true),
            ("0.35", "0.1", false),
            ("1e3", "250", true),
        ] {
            assert_eq!(is_multiple(number, step), fits, "{number} {step}");
        }
        assert_eq!(
            compare("9007199254740993", "9007199254740992"),
            Ordering::Greater
        );
        assert!(is_integer("29.0") && !is_integer("29.5"));
    }
}
