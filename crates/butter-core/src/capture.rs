//! Reading values out of a response, for post-response variables such as
//! `token: res.body.token`.
//!
//! Supported expressions:
//!
//! - `res.status`
//! - `res.body`, optionally followed by a path into JSON: `.name`, `[0]`,
//!   `["any key"]`, such as `res.body.items[0].id`
//! - `res.headers.name` or `res.headers["name"]`, ignoring case
//!
//! Strings come out as they are; other JSON values come out as compact JSON.
//!
//! ```
//! use butter_core::capture::evaluate;
//! # use butter_core::http::Response;
//! # let response = Response { version: "HTTP/1.1".into(), status: 200, reason: "OK".into(),
//! #     headers: vec![], body: br#"{"items":[{"id":7}]}"#.to_vec(), encoded_size: 0, decode_error: None };
//! assert_eq!(evaluate("res.body.items[0].id", &response).unwrap(), "7");
//! assert_eq!(evaluate("res.status", &response).unwrap(), "200");
//! ```

use std::fmt;

use serde_json::Value;

use crate::collection::{Collection, Folder};
use crate::http::Response;
use crate::model::{KeyValue, Request};

/// Why an expression has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    /// The expression isn't one Butter can evaluate yet.
    Unsupported(String),
    /// The expression is fine, but the response has nothing there.
    NotFound(String),
    /// The body isn't JSON, so no path can be followed into it.
    NotJson,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::Unsupported(expr) => write!(
                f,
                "`{expr}` can't be evaluated yet: only res.status, res.body paths and res.headers are supported"
            ),
            CaptureError::NotFound(expr) => write!(f, "the response has no value at `{expr}`"),
            CaptureError::NotJson => f.write_str("the response body is not JSON"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// One step of a path into JSON.
pub(crate) enum Step {
    Key(String),
    Index(usize),
}

/// Evaluates an expression against a response.
///
/// # Errors
///
/// Returns an error when the expression isn't supported or the response has
/// no value at its path.
pub fn evaluate(expression: &str, response: &Response) -> Result<String, CaptureError> {
    let expr = expression.trim();
    let unsupported = || CaptureError::Unsupported(expr.to_owned());
    if expr == "res.status" {
        return Ok(response.status.to_string());
    }
    if let Some(rest) = expr.strip_prefix("res.headers") {
        let steps = parse_path(rest).ok_or_else(unsupported)?;
        let [Step::Key(name)] = steps.as_slice() else {
            return Err(unsupported());
        };
        return response
            .header(name)
            .map(str::to_owned)
            .ok_or_else(|| CaptureError::NotFound(expr.to_owned()));
    }
    let Some(rest) = expr.strip_prefix("res.body") else {
        return Err(unsupported());
    };
    let steps = parse_path(rest).ok_or_else(unsupported)?;
    if steps.is_empty() {
        // The whole body, as text.
        return Ok(String::from_utf8_lossy(&response.body).into_owned());
    }
    let body: Value = serde_json::from_slice(&response.body).map_err(|_| CaptureError::NotJson)?;
    let mut value = &body;
    for step in &steps {
        value = match step {
            Step::Key(key) => value.get(key),
            Step::Index(i) => value.get(i),
        }
        .ok_or_else(|| CaptureError::NotFound(expr.to_owned()))?;
    }
    Ok(match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

/// What a response's post-response variables came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Captured {
    /// Each variable that got a value, in the order set: the collection's,
    /// then each folder's from the outside in, then the request's. A later
    /// one with the same name wins.
    pub values: Vec<(String, String)>,
    /// One line for each variable that got no value.
    pub warnings: Vec<String>,
}

/// Evaluates the enabled post-response variables of the collection, the
/// request's folders (outer first) and the request against a response.
pub fn post_response(
    collection: &Collection,
    folders: &[&Folder],
    request: &Request,
    response: &Response,
) -> Captured {
    let pairs = std::iter::once(&collection.defaults.vars_post_response)
        .chain(folders.iter().map(|f| &f.defaults.vars_post_response))
        .chain(std::iter::once(&request.vars_post_response))
        .flatten()
        .filter(|p| p.enabled && !p.name.is_empty());
    let mut captured = Captured::default();
    for KeyValue { name, value, .. } in pairs {
        match evaluate(value, response) {
            Ok(found) => captured.values.push((name.clone(), found)),
            Err(err) => captured
                .warnings
                .push(format!("`{name}` was not set: {err}")),
        }
    }
    captured
}

/// Parses `.a[0]["b c"]`. `None` when it isn't a plain path.
pub(crate) fn parse_path(mut rest: &str) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(['.', '[']).unwrap_or(after.len());
            let key = &after[..end];
            if key.is_empty()
                || !key
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '$'))
            {
                return None;
            }
            steps.push(Step::Key(key.to_owned()));
            rest = &after[end..];
        } else {
            let after = rest.strip_prefix('[')?;
            let end = after.find(']')?;
            let inner = after[..end].trim();
            let quoted = inner
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')));
            steps.push(match quoted {
                Some(key) => Step::Key(key.to_owned()),
                None => Step::Index(inner.parse().ok()?),
            });
            rest = &after[end + 1..];
        }
    }
    Some(steps)
}
