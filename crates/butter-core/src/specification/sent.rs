//! Comparing what was sent with what an operation takes: its parameters and
//! its body. Its auth isn't looked at.

use std::collections::BTreeSet;

use percent_encoding::percent_decode_str;
use url::form_urlencoded;

use super::schema::{At, Checker, Problem, UNKNOWN, grouped};
use super::{Operation, Specification, media_fit, media_type, scalar};
use crate::http::SentRequest;
use crate::import::operation_key;
use crate::import::structured::Value;

/// How deep a schema is followed to find the types it takes.
const DEEPEST: usize = 12;

/// How what was sent compares with the description.
#[derive(Debug, Default)]
pub(super) struct Asked {
    /// What wouldn't work.
    pub problems: Vec<Problem>,
    /// What was sent and isn't described, which most servers ignore.
    pub unknown: Vec<Problem>,
    pub notes: Vec<String>,
}

/// The names and values of a query or a form.
type Pairs = Vec<(String, String)>;

/// A parameter, and how its values are written.
struct Parameter<'a> {
    name: &'a str,
    value: &'a Value,
    schema: &'a Value,
    /// A list has its values in pairs of their own.
    apart: bool,
    /// What is between a list's values when they aren't.
    between: char,
}

impl Specification {
    /// The operation called `name`, such as `GET /orders/{id}`, whatever its
    /// parameters are called.
    pub(super) fn operation_like(&self, name: &str) -> Option<Operation<'_>> {
        let (method, path) = name.split_once(' ')?;
        let key = operation_key(method, path);
        self.operations()
            .into_iter()
            .find(|o| operation_key(o.method, o.path) == key)
    }

    /// Compares a request with what `operation` takes, showing none of
    /// `secrets`.
    pub(super) fn check_sent(
        &self,
        operation: &Operation<'_>,
        sent: &SentRequest,
        secrets: &[String],
    ) -> Asked {
        let mut checker = Checker::new(&self.root, self.rules())
            .hiding(secrets)
            .of_sent();
        self.check_path(operation, sent, &mut checker);
        self.check_query(operation, sent, &mut checker);
        self.check_sent_headers(operation, sent, &mut checker);
        if self.is_swagger() {
            self.check_old_body(operation, sent, &mut checker);
        } else {
            self.check_sent_body(operation, sent, &mut checker);
        }
        Asked {
            problems: grouped(checker.problems),
            unknown: grouped(checker.unknown),
            notes: checker.notes.into_iter().collect(),
        }
    }

    /// The parameters in `place`, the operation's own before those of its
    /// path.
    fn parameters<'a>(&'a self, operation: &Operation<'a>, place: &str) -> Vec<Parameter<'a>> {
        let own = operation.value.array("parameters").iter();
        let all = own.chain(operation.item.array("parameters"));
        let mut out: Vec<Parameter<'a>> = Vec::new();
        for value in all.map(|value| self.follow(value)) {
            let Some(name) = value.str("name") else {
                continue;
            };
            if value.str("in") != Some(place) || out.iter().any(|p| p.name == name) {
                continue;
            }
            let content = value.get("content").entries().first();
            let schema = match content {
                Some((_, content)) => content.get("schema"),
                None if self.is_swagger() => value,
                None => value.get("schema"),
            };
            let (apart, between) = if self.is_swagger() {
                match value.str("collectionFormat") {
                    Some("multi") => (true, ','),
                    Some("ssv") => (false, ' '),
                    Some("tsv") => (false, '\t'),
                    Some("pipes") => (false, '|'),
                    _ => (false, ','),
                }
            } else {
                let style = value.str("style").unwrap_or(match place {
                    "query" | "cookie" => "form",
                    _ => "simple",
                });
                let explode = value.get("explode").as_bool();
                let between = match style {
                    "spaceDelimited" => ' ',
                    "pipeDelimited" => '|',
                    _ => ',',
                };
                (explode.unwrap_or(style == "form"), between)
            };
            out.push(Parameter {
                name,
                value,
                schema,
                apart,
                between,
            });
        }
        out
    }

    fn check_path<'a>(
        &'a self,
        operation: &Operation<'a>,
        sent: &SentRequest,
        checker: &mut Checker<'a>,
    ) {
        let after = sent.url.split_once("://").map_or("", |(_, rest)| rest);
        let path = after.split(['?', '#']).next().unwrap_or_default();
        let given: Vec<&str> = path.split('/').skip(1).filter(|s| !s.is_empty()).collect();
        let own: Vec<&str> = operation
            .path
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        // The server's address may have a path of its own.
        let Some(start) = given.len().checked_sub(own.len()) else {
            return;
        };
        for parameter in self.parameters(operation, "path") {
            let mark = format!("{{{}}}", parameter.name);
            let found = own.iter().zip(&given[start..]).find_map(|(own, given)| {
                let (before, after) = own.split_once(&mark)?;
                // Several in one part can't be told apart.
                (!before.contains('{') && !after.contains('{')).then_some(())?;
                given.strip_prefix(before)?.strip_suffix(after)
            });
            let simple = matches!(parameter.value.str("style"), None | Some("simple"));
            if let Some(text) = found.filter(|_| simple) {
                let text = percent_decode_str(text).decode_utf8_lossy().into_owned();
                let at = At::Root("req.path");
                self.check_parameter(&parameter, parameter.name, &[text], &at, checker);
            }
        }
    }

    fn check_query<'a>(
        &'a self,
        operation: &Operation<'a>,
        sent: &SentRequest,
        checker: &mut Checker<'a>,
    ) {
        let url = sent.url.split('#').next().unwrap_or_default();
        let query = url.split_once('?').map_or("", |(_, query)| query);
        let pairs: Pairs = form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let parameters = self.parameters(operation, "query");
        self.check_pairs(&parameters, &pairs, &At::Root("req.query"), checker);
    }

    /// Checks parameters written as pairs, and tells which of the pairs are
    /// for none.
    fn check_pairs<'a>(
        &'a self,
        parameters: &[Parameter<'a>],
        pairs: &Pairs,
        at: &At<'_>,
        checker: &mut Checker<'a>,
    ) {
        // An object's fields may be pairs of their own, under any name.
        let mut any = false;
        let mut known: Vec<String> = Vec::new();
        for parameter in parameters {
            let values: Vec<String> = pairs
                .iter()
                .filter(|(name, _)| name == parameter.name)
                .map(|(_, value)| value.clone())
                .collect();
            known.push(parameter.name.to_owned());
            if values.is_empty() && self.kinds(parameter.schema).contains("object") {
                if parameter.value.str("style") == Some("deepObject") {
                    known.push(format!("{}[", parameter.name));
                } else {
                    any = true;
                }
                continue;
            }
            self.check_parameter(parameter, parameter.name, &values, at, checker);
        }
        if any {
            return;
        }
        let mut told = BTreeSet::new();
        for (name, _) in pairs {
            let is_known = known
                .iter()
                .any(|k| k == name || k.ends_with('[') && name.starts_with(k.as_str()));
            if !is_known && told.insert(name) {
                let place = At::Key(at, name).text();
                checker.unknown.push(Problem::new(place, UNKNOWN));
            }
        }
    }

    fn check_sent_headers<'a>(
        &'a self,
        operation: &Operation<'a>,
        sent: &SentRequest,
        checker: &mut Checker<'a>,
    ) {
        let given = |wanted: &str| {
            let headers = sent.headers.iter();
            let found = headers.filter(|(name, _)| name.eq_ignore_ascii_case(wanted));
            found.map(|(_, value)| value.clone()).collect::<Vec<_>>()
        };
        for parameter in self.parameters(operation, "header") {
            let name = parameter.name.to_ascii_lowercase();
            // Described elsewhere: by the content and the auth.
            if matches!(name.as_str(), "accept" | "content-type" | "authorization") {
                continue;
            }
            let values = given(&name);
            let at = At::Root("req.headers");
            self.check_parameter(&parameter, &name, &values, &at, checker);
        }
        let cookies: Pairs = given("cookie")
            .iter()
            .flat_map(|line| line.split(';'))
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
            .collect();
        for parameter in self.parameters(operation, "cookie") {
            let found = cookies.iter().filter(|(name, _)| name == parameter.name);
            let values: Vec<String> = found.map(|(_, value)| value.clone()).collect();
            let at = At::Root("req.cookies");
            self.check_parameter(&parameter, parameter.name, &values, &at, checker);
        }
    }

    fn check_parameter<'a>(
        &'a self,
        parameter: &Parameter<'a>,
        name: &str,
        values: &[String],
        at: &At<'_>,
        checker: &mut Checker<'a>,
    ) {
        let at = At::Key(at, name);
        let schema = parameter.schema;
        let [first, ..] = values else {
            if parameter.value.is_true("required") {
                checker.problems.push(Problem::new(at.text(), "is missing"));
            }
            return;
        };
        if first.is_empty() && parameter.value.is_true("allowEmptyValue") {
            return;
        }
        if let Some((media, _)) = parameter.value.get("content").entries().first() {
            if is_json(&media_type(media)) {
                match serde_json::from_str::<Value>(first) {
                    Ok(value) => checker.check(schema, &value, &at),
                    Err(_) => checker
                        .problems
                        .push(Problem::new(at.text(), "expected JSON")),
                }
            }
            return;
        }
        let kinds = self.kinds(schema);
        if kinds.contains("array") {
            let texts: Vec<&str> = if parameter.apart {
                values.iter().map(String::as_str).collect()
            } else {
                let lines = values.iter();
                lines.flat_map(|v| v.split(parameter.between)).collect()
            };
            checker.check(schema, &self.list(schema, &texts), &at);
        } else if !kinds.contains("object") {
            for text in values {
                let value = Self::single(schema, &kinds, text, &at, checker);
                checker.check(schema, &value, &at);
            }
        }
    }

    // ----- The body -----

    fn check_sent_body<'a>(
        &'a self,
        operation: &Operation<'a>,
        sent: &SentRequest,
        checker: &mut Checker<'a>,
    ) {
        let written = operation.value.get("requestBody");
        let described = self.follow(written);
        if described.is_null() {
            if written.is_null() && !sent.body.is_empty() {
                checker.unknown.push(Problem::new("req.body", UNKNOWN));
            }
            return;
        }
        let content: Vec<(String, &Value)> = described
            .get("content")
            .entries()
            .iter()
            .map(|(media, value)| (media.clone(), value.get("schema")))
            .collect();
        let required = described.is_true("required");
        let Some((given, schema)) = fitting(&content, required, sent, checker) else {
            return;
        };
        if schema.is_null() {
            return;
        }
        if let Some(pairs) = form(&given, sent) {
            let value = self.object(schema, &pairs, checker);
            checker.check(schema, &value, &At::Root("req.body"));
        } else {
            check_json(&given, schema, sent, checker);
        }
    }

    /// As Swagger 2.0 has it: a parameter in the body, or one for each
    /// field of a form.
    fn check_old_body<'a>(
        &'a self,
        operation: &Operation<'a>,
        sent: &SentRequest,
        checker: &mut Checker<'a>,
    ) {
        let whole = self.parameters(operation, "body");
        let fields = self.parameters(operation, "formData");
        if whole.is_empty() && fields.is_empty() {
            if !sent.body.is_empty() {
                checker.unknown.push(Problem::new("req.body", UNKNOWN));
            }
            return;
        }
        let own = operation.value.array("consumes");
        let consumes = if own.is_empty() {
            self.root.array("consumes")
        } else {
            own
        };
        let schema = whole
            .first()
            .map_or(&Value::Null, |body| body.value.get("schema"));
        let mut content: Vec<(String, &Value)> =
            consumes.iter().map(|m| (m.as_text(), schema)).collect();
        if content.is_empty() {
            content.push(("*/*".to_owned(), schema));
        }
        let mut parameters = whole.iter().chain(&fields);
        let required = parameters.any(|p| p.value.is_true("required"));
        let Some((given, schema)) = fitting(&content, required, sent, checker) else {
            return;
        };
        if whole.is_empty() {
            if let Some(pairs) = form(&given, sent) {
                self.check_pairs(&fields, &pairs, &At::Root("req.body"), checker);
            }
        } else if !schema.is_null() {
            check_json(&given, schema, sent, checker);
        }
    }

    /// The fields of a form as the object its schema describes.
    fn object<'a>(&'a self, schema: &'a Value, pairs: &Pairs, checker: &mut Checker<'a>) -> Value {
        let mut out: Vec<(String, Value)> = Vec::new();
        for (name, text) in pairs {
            if out.iter().any(|(known, _)| known == name) {
                continue;
            }
            let Some(field) = self.property(schema, name, DEEPEST) else {
                out.push((name.clone(), Value::String(text.clone())));
                continue;
            };
            let kinds = self.kinds(field);
            let value = if kinds.contains("array") {
                let texts = pairs.iter().filter(|(n, _)| n == name);
                let texts: Vec<&str> = texts.map(|(_, text)| text.as_str()).collect();
                self.list(field, &texts)
            } else if kinds.contains("object") {
                serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))
            } else {
                let body = At::Root("req.body");
                Self::single(field, &kinds, text, &At::Key(&body, name), checker)
            };
            out.push((name.clone(), value));
        }
        Value::Object(out)
    }

    // ----- Values written as text -----

    /// The types a schema takes, as far as it says: none when it doesn't.
    fn kinds<'a>(&'a self, schema: &'a Value) -> BTreeSet<&'a str> {
        let mut out = BTreeSet::new();
        self.add_kinds(schema, DEEPEST, &mut out);
        out
    }

    fn add_kinds<'a>(&'a self, schema: &'a Value, deeper: usize, out: &mut BTreeSet<&'a str>) {
        let schema = self.follow(schema);
        match schema.get("type") {
            Value::String(kind) => {
                out.insert(kind);
            }
            kinds => out.extend(
                kinds
                    .as_array()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Value::as_str),
            ),
        }
        if !schema.get("properties").is_null() {
            out.insert("object");
        }
        for value in schema.array("enum").iter().chain([schema.get("const")]) {
            match value {
                Value::Number(_) => out.insert("number"),
                Value::Bool(_) => out.insert("boolean"),
                Value::String(_) => out.insert("string"),
                _ => false,
            };
        }
        if deeper > 0 {
            for part in shapes(schema) {
                self.add_kinds(part, deeper - 1, out);
            }
        }
    }

    /// The schema of an object's field, wherever in its parts it is.
    fn property<'a>(&'a self, schema: &'a Value, name: &str, deeper: usize) -> Option<&'a Value> {
        let schema = self.follow(schema);
        let mut own = schema.get("properties").entries().iter();
        if let Some((_, found)) = own.find(|(key, _)| key == name) {
            return Some(found);
        }
        let deeper = deeper.checked_sub(1)?;
        shapes(schema).find_map(|part| self.property(part, name, deeper))
    }

    /// The schema of a list's items, wherever in its parts it is.
    fn items<'a>(&'a self, schema: &'a Value, deeper: usize) -> Option<&'a Value> {
        let schema = self.follow(schema);
        let items = schema.get("items");
        if items.is_object() {
            return Some(items);
        }
        let deeper = deeper.checked_sub(1)?;
        shapes(schema).find_map(|part| self.items(part, deeper))
    }

    fn list(&self, schema: &Value, texts: &[&str]) -> Value {
        let kinds = self
            .items(schema, DEEPEST)
            .map_or_else(BTreeSet::new, |items| self.kinds(items));
        let texts = texts.iter();
        Value::Array(
            texts
                .map(|text| {
                    if kinds.contains("string") {
                        Value::String((*text).to_owned())
                    } else {
                        typed(text, &kinds)
                    }
                })
                .collect(),
        )
    }

    /// Text as the value its schema takes. Where it could be of two types,
    /// the one that fits.
    fn single<'a>(
        schema: &'a Value,
        kinds: &BTreeSet<&str>,
        text: &str,
        at: &At<'_>,
        checker: &mut Checker<'a>,
    ) -> Value {
        let value = typed(text, kinds);
        let plain = Value::String(text.to_owned());
        if kinds.contains("string")
            && value != plain
            && !checker.fits(schema, &value, at)
            && checker.fits(schema, &plain, at)
        {
            return plain;
        }
        value
    }
}

/// The schemas a schema is put together from.
fn shapes(schema: &Value) -> impl Iterator<Item = &Value> {
    ["allOf", "anyOf", "oneOf"]
        .into_iter()
        .flat_map(|key| schema.array(key))
}

/// Text as a number, or true or false, when its schema takes those.
fn typed(text: &str, kinds: &BTreeSet<&str>) -> Value {
    if kinds.contains("boolean")
        && let value @ Value::Bool(_) = scalar(text, "boolean")
    {
        return value;
    }
    if kinds.contains("integer") || kinds.contains("number") {
        return scalar(text, "number");
    }
    Value::String(text.to_owned())
}

fn is_json(media: &str) -> bool {
    media == "application/json" || media == "text/json" || media.ends_with("+json")
}

/// The media type sent, and the schema of the documented one it fits.
/// `None` when there is nothing more to check.
fn fitting<'a>(
    content: &[(String, &'a Value)],
    required: bool,
    sent: &SentRequest,
    checker: &mut Checker<'a>,
) -> Option<(String, &'a Value)> {
    if sent.body.is_empty() {
        if required {
            checker
                .problems
                .push(Problem::new("req.body", "is missing"));
        }
        return None;
    }
    if content.is_empty() {
        return None;
    }
    let given = header(sent, "content-type").map(media_type);
    let best = given.as_ref().and_then(|given| {
        let fitting = content
            .iter()
            .filter_map(|(media, schema)| Some((media_fit(&media_type(media), given)?, *schema)));
        fitting.max_by_key(|(fit, _)| *fit)
    });
    let Some((_, schema)) = best else {
        let names: Vec<&str> = content.iter().map(|(media, _)| media.as_str()).collect();
        let message = format!("expected {}", names.join(" or "));
        checker.problems.push(
            Problem::new("req.headers.content-type", message)
                .found(given.unwrap_or_else(|| "none".to_owned())),
        );
        return None;
    };
    Some((given?, schema))
}

fn check_json<'a>(given: &str, schema: &'a Value, sent: &SentRequest, checker: &mut Checker<'a>) {
    if !is_json(given) {
        checker.notes.insert(format!(
            "the body sent isn't checked: it is {given}, not JSON"
        ));
        return;
    }
    match serde_json::from_slice::<Value>(&sent.body) {
        Ok(value) => checker.check(schema, &value, &At::Root("req.body")),
        Err(err) => checker.problems.push(Problem::new(
            "req.body",
            format!("expected JSON, but it can't be read: {err}"),
        )),
    }
}

fn header<'s>(sent: &'s SentRequest, wanted: &str) -> Option<&'s str> {
    let mut headers = sent.headers.iter();
    let found = headers.find(|(name, _)| name.eq_ignore_ascii_case(wanted));
    found.map(|(_, value)| value.as_str())
}

/// The fields of a form, when what was sent is one.
fn form(media: &str, sent: &SentRequest) -> Option<Pairs> {
    match media {
        "application/x-www-form-urlencoded" => {
            Some(form_urlencoded::parse(&sent.body).into_owned().collect())
        }
        "multipart/form-data" => {
            let parameters = header(sent, "content-type")?.split(';').skip(1);
            let boundary = parameters
                .filter_map(|p| p.split_once('='))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case("boundary"))?
                .1
                .trim()
                .trim_matches('"');
            Some(parts(&sent.body, boundary))
        }
        _ => None,
    }
}

/// The parts of a multipart form. A file is only there: what is in it isn't
/// text to compare.
fn parts(body: &[u8], boundary: &str) -> Pairs {
    let mark = format!("--{boundary}").into_bytes();
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(start) = position(rest, &mark) {
        rest = &rest[start + mark.len()..];
        let end = position(rest, &mark).unwrap_or(rest.len());
        let Some(gap) = position(&rest[..end], b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&rest[..gap]);
        let content = &rest[gap + 4..end];
        let content = content.strip_suffix(b"\r\n").unwrap_or(content);
        let disposition = head.lines().find(|line| {
            let name = line.split(':').next().unwrap_or_default();
            name.eq_ignore_ascii_case("content-disposition")
        });
        let Some(disposition) = disposition else {
            continue;
        };
        let said = |wanted: &str| {
            let start = disposition.find(&format!("; {wanted}=\""))? + wanted.len() + 4;
            let rest = &disposition[start..];
            Some(rest[..rest.find('"')?].to_owned())
        };
        let Some(name) = said("name") else {
            continue;
        };
        let text = if said("filename").is_some() {
            "a file".to_owned()
        } else {
            String::from_utf8_lossy(content).into_owned()
        };
        out.push((name, text));
    }
    out
}

fn position(text: &[u8], wanted: &[u8]) -> Option<usize> {
    text.windows(wanted.len()).position(|part| part == wanted)
}
