//! Assertions: checks on a response written as data, such as
//! `res.status: eq 200`, checked without running a script.
//!
//! An assertion is a target and an operator with a value. In a collection
//! file it is a pair: the target as the name and `operator value` as the
//! value, such as `res.body.items.length` and `gt 0`. A value with no known
//! operator in front is compared for equality.
//!
//! Targets:
//!
//! - `res.status`, and `res.responseTime` in milliseconds
//! - `res.body`, optionally followed by a path into JSON: `.name`, `[0]`,
//!   `["any key"]`; `.length` of a list or text gives its length
//! - `res.headers.name` or `res.headers["name"]`, ignoring case
//!
//! Values can use `{{variables}}`. They are read as JSON where they parse
//! (`200`, `true`, `null`, `"quoted text"`, `[1, 2]`), and as text
//! otherwise. Text and a number or `true`/`false` count as equal when they
//! read the same, as a header's `5` and the number 5 do.

use std::fmt;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::capture::{Step, parse_path};
use crate::http::Response;
use crate::model::KeyValue;
use crate::script::Location;
use crate::vars::Variables;

/// How an assertion compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operator {
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
    In,
    NotIn,
    Contains,
    NotContains,
    Length,
    Matches,
    NotMatches,
    StartsWith,
    EndsWith,
    Between,
    IsEmpty,
    IsNotEmpty,
    IsNull,
    IsUndefined,
    IsDefined,
    IsTruthy,
    IsFalsy,
    IsJson,
    IsNumber,
    IsString,
    IsBoolean,
    IsArray,
}

impl Operator {
    /// Every operator, in the order a list shows them.
    pub const ALL: [Operator; 28] = [
        Operator::Eq,
        Operator::Neq,
        Operator::Gt,
        Operator::Gte,
        Operator::Lt,
        Operator::Lte,
        Operator::In,
        Operator::NotIn,
        Operator::Contains,
        Operator::NotContains,
        Operator::Length,
        Operator::Matches,
        Operator::NotMatches,
        Operator::StartsWith,
        Operator::EndsWith,
        Operator::Between,
        Operator::IsEmpty,
        Operator::IsNotEmpty,
        Operator::IsNull,
        Operator::IsUndefined,
        Operator::IsDefined,
        Operator::IsTruthy,
        Operator::IsFalsy,
        Operator::IsJson,
        Operator::IsNumber,
        Operator::IsString,
        Operator::IsBoolean,
        Operator::IsArray,
    ];

    /// The operator as written in files.
    pub fn as_str(self) -> &'static str {
        match self {
            Operator::Eq => "eq",
            Operator::Neq => "neq",
            Operator::Gt => "gt",
            Operator::Gte => "gte",
            Operator::Lt => "lt",
            Operator::Lte => "lte",
            Operator::In => "in",
            Operator::NotIn => "notIn",
            Operator::Contains => "contains",
            Operator::NotContains => "notContains",
            Operator::Length => "length",
            Operator::Matches => "matches",
            Operator::NotMatches => "notMatches",
            Operator::StartsWith => "startsWith",
            Operator::EndsWith => "endsWith",
            Operator::Between => "between",
            Operator::IsEmpty => "isEmpty",
            Operator::IsNotEmpty => "isNotEmpty",
            Operator::IsNull => "isNull",
            Operator::IsUndefined => "isUndefined",
            Operator::IsDefined => "isDefined",
            Operator::IsTruthy => "isTruthy",
            Operator::IsFalsy => "isFalsy",
            Operator::IsJson => "isJson",
            Operator::IsNumber => "isNumber",
            Operator::IsString => "isString",
            Operator::IsBoolean => "isBoolean",
            Operator::IsArray => "isArray",
        }
    }

    /// The operator written as `name`.
    pub fn parse(name: &str) -> Option<Operator> {
        Operator::ALL.into_iter().find(|op| op.as_str() == name)
    }

    /// Whether the operator compares with a value; `isDefined` and the
    /// other `is…` checks don't.
    pub fn takes_value(self) -> bool {
        !self.as_str().starts_with("is")
    }

    /// What a failure says the target was expected to do, as in
    /// "expected 404 to equal 200".
    fn verb(self) -> &'static str {
        match self {
            Operator::Eq => "to equal",
            Operator::Neq => "not to equal",
            Operator::Gt => "to be greater than",
            Operator::Gte => "to be at least",
            Operator::Lt => "to be less than",
            Operator::Lte => "to be at most",
            Operator::In => "to be one of",
            Operator::NotIn => "not to be one of",
            Operator::Contains => "to contain",
            Operator::NotContains => "not to contain",
            Operator::Length => "to have length",
            Operator::Matches => "to match",
            Operator::NotMatches => "not to match",
            Operator::StartsWith => "to start with",
            Operator::EndsWith => "to end with",
            Operator::Between => "to be between",
            Operator::IsEmpty => "to be empty",
            Operator::IsNotEmpty => "not to be empty",
            Operator::IsNull => "to be null",
            Operator::IsUndefined => "to be undefined",
            Operator::IsDefined => "to be defined",
            Operator::IsTruthy => "to be truthy",
            Operator::IsFalsy => "to be falsy",
            Operator::IsJson => "to be JSON (an object or a list)",
            Operator::IsNumber => "to be a number",
            Operator::IsString => "to be text",
            Operator::IsBoolean => "to be true or false",
            Operator::IsArray => "to be a list",
        }
    }
}

impl fmt::Display for Operator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An assertion's value split into its operator and what it compares with:
/// `gt 0` is `(Gt, "0")`. Without a known operator in front it is `eq`.
pub fn split(value: &str) -> (Operator, &str) {
    let value = value.trim();
    let (first, rest) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    match Operator::parse(first) {
        Some(op) => (op, rest.trim()),
        None => (Operator::Eq, value),
    }
}

/// An assertion's value as written in files: the operator, then what it
/// compares with.
pub fn join(operator: Operator, value: &str) -> String {
    let value = value.trim();
    if value.is_empty() || !operator.takes_value() {
        operator.as_str().to_owned()
    } else {
        format!("{operator} {value}")
    }
}

/// How one assertion went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertionResult {
    pub target: String,
    pub operator: String,
    /// What it was compared with, variables filled in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expected: String,
    pub passed: bool,
    /// The target's value, as JSON; `None` when the response has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

impl AssertionResult {
    /// The assertion as written: `res.status eq 200`.
    pub fn label(&self) -> String {
        if self.expected.is_empty() {
            format!("{} {}", self.target, self.operator)
        } else {
            format!("{} {} {}", self.target, self.operator, self.expected)
        }
    }
}

/// Checks each enabled assertion against a response. `locations` gives the
/// line of each pair, in order, when known.
pub fn check_all(
    pairs: &[KeyValue],
    locations: &[Option<Location>],
    response: &Response,
    time: Duration,
    vars: &Variables,
) -> Vec<AssertionResult> {
    pairs
        .iter()
        .enumerate()
        .filter(|(_, p)| p.enabled && !p.name.trim().is_empty())
        .map(|(i, pair)| {
            let mut result = check(&pair.name, &pair.value, response, time, vars);
            result.location = locations.get(i).cloned().flatten();
            result
        })
        .collect()
}

/// Checks one assertion: `target` such as `res.status`, and `value` such as
/// `eq 200`.
pub fn check(
    target: &str,
    value: &str,
    response: &Response,
    time: Duration,
    vars: &Variables,
) -> AssertionResult {
    let target = target.trim();
    let (operator, raw) = split(value);
    let expected_text = vars.resolve(raw).text;
    let mut result = AssertionResult {
        target: target.to_owned(),
        operator: operator.as_str().to_owned(),
        expected: expected_text.clone(),
        passed: false,
        actual: None,
        message: None,
        location: None,
    };
    let actual = match evaluate(target, response, time) {
        Ok(actual) => actual,
        Err(why) => {
            result.message = Some(why);
            return result;
        }
    };
    result.actual = actual.as_ref().map(show);
    match compare(operator, actual.as_ref(), &expected_text) {
        Ok(true) => result.passed = true,
        Ok(false) => {
            let shown = result.actual.as_deref().unwrap_or("undefined");
            let mut message = format!("expected {shown} {}", operator.verb());
            if operator.takes_value() {
                message.push(' ');
                message.push_str(&show(&literal(&expected_text)));
            }
            result.message = Some(message);
        }
        Err(why) => result.message = Some(why),
    }
    result
}

/// Whether an assertion can be checked at all, whatever the response.
///
/// # Errors
///
/// Returns what is wrong with its target, or its regular expression.
pub fn check_written(target: &str, value: &str) -> Result<(), String> {
    let response = Response {
        version: String::new(),
        status: 200,
        reason: String::new(),
        headers: Vec::new(),
        body: b"{}".to_vec(),
        encoded_size: 2,
        decode_error: None,
    };
    evaluate(target.trim(), &response, Duration::ZERO)?;
    let (operator, value) = split(value);
    if operator.takes_value() && value.is_empty() {
        return Err(format!("`{operator}` needs a value to compare with"));
    }
    if matches!(operator, Operator::Matches | Operator::NotMatches) && !value.contains("{{") {
        compare(operator, Some(&Json::from("x")), value)?;
    }
    Ok(())
}

/// The value at `target`, or `None` when the response has nothing there.
fn evaluate(target: &str, response: &Response, time: Duration) -> Result<Option<Json>, String> {
    let unsupported = || {
        format!(
            "`{target}` can't be checked: use res.status, res.responseTime, res.body with a path, or res.headers.name"
        )
    };
    match target {
        "res.status" => return Ok(Some(Json::from(response.status))),
        "res.responseTime" => {
            return Ok(Some(Json::from(
                u64::try_from(time.as_millis()).unwrap_or(u64::MAX),
            )));
        }
        _ => {}
    }
    if let Some(rest) = target.strip_prefix("res.headers") {
        let steps = parse_path(rest).ok_or_else(unsupported)?;
        return match steps.as_slice() {
            [] => {
                let mut map = serde_json::Map::new();
                for (name, value) in &response.headers {
                    map.insert(name.to_ascii_lowercase(), Json::from(value.as_str()));
                }
                Ok(Some(Json::Object(map)))
            }
            [Step::Key(name)] => Ok(response.header(name).map(Json::from)),
            _ => Err(unsupported()),
        };
    }
    let rest = target.strip_prefix("res.body").ok_or_else(unsupported)?;
    let steps = parse_path(rest).ok_or_else(unsupported)?;
    let body = match serde_json::from_slice::<Json>(&response.body) {
        Ok(json) => json,
        Err(_) if steps.is_empty() => {
            return Ok(Some(Json::from(
                String::from_utf8_lossy(&response.body).into_owned(),
            )));
        }
        Err(_) => return Err("the response body is not JSON".to_owned()),
    };
    let mut value = body;
    for step in &steps {
        let next = match (step, &value) {
            (Step::Key(key), Json::Object(map)) => map.get(key).cloned(),
            (Step::Key(key), Json::Array(items)) if key == "length" => {
                Some(Json::from(items.len()))
            }
            (Step::Key(key), Json::String(text)) if key == "length" => {
                Some(Json::from(text.chars().count()))
            }
            (Step::Index(i), Json::Array(items)) => items.get(*i).cloned(),
            _ => None,
        };
        match next {
            Some(next) => value = next,
            None => return Ok(None),
        }
    }
    Ok(Some(value))
}

/// A value as written in an assertion: JSON where it parses, quoted text
/// without its quotes, anything else as text.
fn literal(text: &str) -> Json {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        return Json::from(inner);
    }
    serde_json::from_str(text).unwrap_or_else(|_| Json::from(text))
}

/// A value as a failure shows it.
fn show(value: &Json) -> String {
    value.to_string()
}

/// Whether two values count as equal: the same JSON, numbers by value, and
/// text equal to a number or boolean that reads the same.
fn equal(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => x.as_f64() == y.as_f64(),
        (Json::String(s), other @ (Json::Number(_) | Json::Bool(_)))
        | (other @ (Json::Number(_) | Json::Bool(_)), Json::String(s)) => {
            let shown = other.to_string();
            s.trim() == shown
        }
        _ => a == b,
    }
}

/// A value as a number, when it is one or is text that reads as one.
fn number(value: &Json) -> Option<f64> {
    match value {
        Json::Number(n) => n.as_f64(),
        Json::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A value as text, for text comparisons.
fn text(value: &Json) -> String {
    match value {
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A comma-separated list, as `in` and `between` take it; a JSON list too.
fn list(expected: &str) -> Vec<Json> {
    match literal(expected) {
        Json::Array(items) => items,
        _ => expected.split(',').map(literal).collect(),
    }
}

fn is_empty(value: &Json) -> bool {
    match value {
        Json::String(s) => s.is_empty(),
        Json::Array(items) => items.is_empty(),
        Json::Object(map) => map.is_empty(),
        Json::Null => true,
        _ => false,
    }
}

fn truthy(value: &Json) -> bool {
    match value {
        Json::Null => false,
        Json::Bool(b) => *b,
        Json::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Json::String(s) => !s.is_empty(),
        Json::Array(_) | Json::Object(_) => true,
    }
}

fn length(value: &Json) -> Option<usize> {
    match value {
        Json::String(s) => Some(s.chars().count()),
        Json::Array(items) => Some(items.len()),
        Json::Object(map) => Some(map.len()),
        _ => None,
    }
}

/// Whether `actual` passes. An error says why it can't be checked, such as
/// a pattern that isn't valid.
fn compare(operator: Operator, actual: Option<&Json>, expected: &str) -> Result<bool, String> {
    use Operator as O;
    match operator {
        O::IsUndefined => return Ok(actual.is_none()),
        O::IsDefined => return Ok(actual.is_some()),
        _ => {}
    }
    let Some(actual) = actual else {
        return Ok(matches!(
            operator,
            O::Neq | O::NotIn | O::NotContains | O::NotMatches | O::IsFalsy | O::IsEmpty
        ));
    };
    let want = literal(expected);
    let numbers = || -> Result<(f64, f64), String> {
        let a = number(actual).ok_or_else(|| format!("{} is not a number", show(actual)))?;
        let b = number(&want).ok_or_else(|| format!("`{expected}` is not a number"))?;
        Ok((a, b))
    };
    let pattern = || {
        let source = match &want {
            Json::String(s) => s
                .strip_prefix('/')
                .and_then(|s| s.strip_suffix('/'))
                .unwrap_or(s),
            _ => expected,
        };
        Regex::new(source).map_err(|e| format!("`{expected}` is not a valid pattern: {e}"))
    };
    let contains = || match actual {
        Json::Array(items) => items.iter().any(|item| equal(item, &want)),
        Json::Object(map) => map.contains_key(&text(&want)),
        other => text(other).contains(&text(&want)),
    };
    Ok(match operator {
        O::Eq => equal(actual, &want),
        O::Neq => !equal(actual, &want),
        O::Gt => numbers().map(|(a, b)| a > b)?,
        O::Gte => numbers().map(|(a, b)| a >= b)?,
        O::Lt => numbers().map(|(a, b)| a < b)?,
        O::Lte => numbers().map(|(a, b)| a <= b)?,
        O::In => list(expected).iter().any(|item| equal(actual, item)),
        O::NotIn => !list(expected).iter().any(|item| equal(actual, item)),
        O::Contains => contains(),
        O::NotContains => !contains(),
        O::Length => {
            let want: usize = text(&want)
                .trim()
                .parse()
                .map_err(|_| format!("`{expected}` is not a length"))?;
            let have = length(actual).ok_or_else(|| format!("{} has no length", show(actual)))?;
            have == want
        }
        O::Matches => pattern()?.is_match(&text(actual)),
        O::NotMatches => !pattern()?.is_match(&text(actual)),
        O::StartsWith => text(actual).starts_with(&text(&want)),
        O::EndsWith => text(actual).ends_with(&text(&want)),
        O::Between => {
            let bounds: Vec<f64> = list(expected).iter().filter_map(number).collect();
            let [low, high] = bounds[..] else {
                return Err(format!("`{expected}` isn't two numbers, such as `1, 10`"));
            };
            let a = number(actual).ok_or_else(|| format!("{} is not a number", show(actual)))?;
            (low..=high).contains(&a)
        }
        O::IsEmpty => is_empty(actual),
        O::IsNotEmpty => !is_empty(actual),
        O::IsNull => actual.is_null(),
        O::IsTruthy => truthy(actual),
        O::IsFalsy => !truthy(actual),
        O::IsJson => matches!(actual, Json::Object(_) | Json::Array(_)),
        O::IsNumber => actual.is_number(),
        O::IsString => actual.is_string(),
        O::IsBoolean => actual.is_boolean(),
        O::IsArray => actual.is_array(),
        O::IsUndefined | O::IsDefined => unreachable!("handled above"),
    })
}

#[cfg(test)]
mod reference;
