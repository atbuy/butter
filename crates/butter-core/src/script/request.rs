//! The request as scripts see it, and putting a script's changes back.

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::model::{Body, KeyValue, Method, PartValue, Request};

/// A request as a script sees and changes it, before variables are filled
/// in: `{{name}}` placeholders are still there.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptRequest {
    pub name: String,
    pub method: String,
    pub url: String,
    /// The enabled headers, in order.
    pub headers: Vec<(String, String)>,
    /// What the body is: `none`, `json`, `text`, `xml`, `sparql`, `form`,
    /// `multipart`, `graphql`, `file` or `unknown`.
    pub body_mode: &'static str,
    /// The body as stored: the text of a text or JSON body, `[name, value]`
    /// pairs for a form, `{ query, variables }` for GraphQL, and a
    /// description of the parts or file for the bodies scripts can't change.
    /// Scripts see a JSON body that parses as data.
    pub body: Value,
    /// The body a script set, when it changed it.
    pub new_body: Option<NewBody>,
    /// A timeout in milliseconds set by a script.
    pub timeout_ms: Option<u64>,
    /// A redirect limit set by a script.
    pub max_redirects: Option<u32>,
}

impl ScriptRequest {
    pub fn new(request: &Request) -> Self {
        let (body_mode, body) = body_value(&request.body);
        Self {
            name: request.name.clone(),
            method: request.method.unwrap_or(Method::Get).as_str().to_owned(),
            url: request.url.clone(),
            headers: request
                .headers
                .iter()
                .filter(|h| h.enabled)
                .map(|h| (h.name.clone(), h.value.clone()))
                .collect(),
            body_mode,
            body,
            new_body: None,
            timeout_ms: None,
            max_redirects: None,
        }
    }

    /// The request as the next script sees it: the body a script set
    /// taking the place of the stored one.
    pub(super) fn settled(&self) -> Self {
        let mut out = self.clone();
        if let Some(body) = out.new_body.take() {
            let (mode, value) = match body {
                NewBody::None => ("none", Value::Null),
                NewBody::Text(text) => (
                    if self.body_mode == "none" {
                        "text"
                    } else {
                        self.body_mode
                    },
                    Value::String(text),
                ),
                NewBody::Json(text) => (
                    if self.body_mode == "none" {
                        "json"
                    } else {
                        self.body_mode
                    },
                    Value::String(text),
                ),
                NewBody::Fields(fields) => (
                    "form",
                    fields
                        .into_iter()
                        .map(|(name, value)| Value::from(vec![name, value]))
                        .collect(),
                ),
                NewBody::GraphQl { query, variables } => {
                    let old = |key: &str| self.body.get(key).cloned().unwrap_or_default();
                    let mut object = Map::new();
                    object.insert(
                        "query".into(),
                        query.map_or_else(|| old("query"), Value::String),
                    );
                    object.insert(
                        "variables".into(),
                        variables.map_or_else(|| old("variables"), Value::String),
                    );
                    ("graphql", Value::Object(object))
                }
            };
            out.body_mode = mode;
            out.body = value;
        }
        out
    }

    /// Takes on what a later script left, `next`, which started from
    /// [`ScriptRequest::settled`]: a body it set wins over an earlier one.
    pub(super) fn carry_on(&mut self, next: Self) {
        let body = next.new_body.or_else(|| self.new_body.take());
        *self = Self {
            name: next.name,
            method: next.method,
            url: next.url,
            headers: next.headers,
            body_mode: self.body_mode,
            body: std::mem::take(&mut self.body),
            new_body: body,
            timeout_ms: next.timeout_ms,
            max_redirects: next.max_redirects,
        };
    }

    /// Puts the changes a script made into `request`, touching only what
    /// changed, so a script that changes nothing leaves the request as it
    /// was. The timeout and redirect limit aren't part of a request; the
    /// caller reads them from here.
    ///
    /// # Errors
    ///
    /// The method isn't one, or the body can't be stored in the request's
    /// kind of body.
    pub fn apply(&self, request: &mut Request) -> Result<(), String> {
        let before = Self::new(request);
        if self.method != before.method {
            request.method = Some(
                self.method
                    .parse()
                    .map_err(|e| format!("req.method: {e}"))?,
            );
        }
        request.url.clone_from(&self.url);
        apply_headers(&before.headers, &self.headers, &mut request.headers);
        if let Some(body) = &self.new_body {
            request.body = new_body(&request.body, body)?;
        }
        Ok(())
    }
}

/// A body a script set, already written out, so JSON keeps its key order
/// and a form its field order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewBody {
    None,
    /// Text, kept as it is.
    Text(String),
    /// JSON data a script set, written out as indented JSON.
    Json(String),
    /// Form fields, in order.
    Fields(Vec<(String, String)>),
    GraphQl {
        query: Option<String>,
        variables: Option<String>,
    },
}

/// The body's mode and value for scripts.
fn body_value(body: &Body) -> (&'static str, Value) {
    match body {
        Body::None => ("none", Value::Null),
        Body::Json(text) => ("json", Value::String(text.clone())),
        Body::Text(text) => ("text", Value::String(text.clone())),
        Body::Xml(text) => ("xml", Value::String(text.clone())),
        Body::Sparql(text) => ("sparql", Value::String(text.clone())),
        Body::Form(fields) => (
            "form",
            fields
                .iter()
                .filter(|f| f.enabled)
                .map(|f| Value::from(vec![f.name.clone(), f.value.clone()]))
                .collect(),
        ),
        Body::GraphQl { query, variables } => {
            let mut object = Map::new();
            object.insert("query".into(), Value::String(query.clone()));
            object.insert("variables".into(), Value::String(variables.clone()));
            ("graphql", Value::Object(object))
        }
        Body::Multipart(parts) => (
            "multipart",
            parts
                .iter()
                .filter(|p| p.enabled)
                .map(|p| {
                    let mut object = Map::new();
                    object.insert("name".into(), Value::String(p.name.clone()));
                    match &p.value {
                        PartValue::Text(text) => {
                            object.insert("value".into(), Value::String(text.clone()));
                        }
                        PartValue::Files(files) => {
                            let files =
                                files.iter().map(|f| Value::String(f.display().to_string()));
                            object.insert("files".into(), Value::Array(files.collect()));
                        }
                    }
                    Value::Object(object)
                })
                .collect(),
        ),
        Body::File(files) => (
            "file",
            files
                .iter()
                .find(|f| f.enabled)
                .map_or(Value::Null, |f| Value::String(f.path.display().to_string())),
        ),
        Body::Unknown(_) => ("unknown", Value::Null),
    }
}

/// The request body a script's new body makes, in the request's kind of
/// body.
fn new_body(old: &Body, new: &NewBody) -> Result<Body, String> {
    let mismatch = |kind: &str| Err(format!("req.body: a {kind} body can't be set to that"));
    Ok(match (old, new) {
        (Body::None, NewBody::None) => Body::None,
        (Body::None, NewBody::Text(text))
        | (Body::Text(_), NewBody::Text(text) | NewBody::Json(text)) => Body::Text(text.clone()),
        (Body::None | Body::Json(_), NewBody::Json(text) | NewBody::Text(text)) => {
            Body::Json(text.clone())
        }
        (Body::Xml(_), NewBody::Text(text) | NewBody::Json(text)) => Body::Xml(text.clone()),
        (Body::Sparql(_), NewBody::Text(text) | NewBody::Json(text)) => Body::Sparql(text.clone()),
        (Body::Form(fields), NewBody::Fields(new)) => Body::Form(apply_fields(fields, new)),
        (
            Body::GraphQl { query, variables },
            NewBody::GraphQl {
                query: q,
                variables: v,
            },
        ) => Body::GraphQl {
            query: q.clone().unwrap_or_else(|| query.clone()),
            variables: v.clone().unwrap_or_else(|| variables.clone()),
        },
        (Body::Json(_), _) => return mismatch("JSON"),
        (Body::Text(_) | Body::Xml(_) | Body::Sparql(_), _) => return mismatch("text"),
        (Body::Form(_), _) => {
            return Err("req.body: a form body must be an object of fields".into());
        }
        (Body::GraphQl { .. }, _) => {
            return Err("req.body: a GraphQL body must be { query, variables }".into());
        }
        (Body::None, _) => return mismatch("new"),
        (Body::Multipart(_) | Body::File(_) | Body::Unknown(_), _) => {
            return Err("req.body: this kind of body can't be changed from a script".into());
        }
    })
}

/// Form fields with the new values: changed fields updated in place,
/// missing ones removed, new ones added at the end. Disabled fields stay.
fn apply_fields(fields: &[KeyValue], new: &[(String, String)]) -> Vec<KeyValue> {
    let before = |name: &str| {
        fields
            .iter()
            .rfind(|f| f.enabled && f.name == name)
            .map(|f| &f.value)
    };
    let mut out: Vec<KeyValue> = fields
        .iter()
        .filter(|f| !f.enabled || new.iter().any(|(name, _)| name == &f.name))
        .cloned()
        .collect();
    for (name, value) in new {
        if before(name) == Some(value) {
            continue;
        }
        match out.iter_mut().rfind(|f| f.enabled && &f.name == name) {
            Some(field) => field.value.clone_from(value),
            None => out.push(KeyValue::new(name.clone(), value.clone())),
        }
    }
    out
}

/// Header changes: a header the script removed is removed, one it changed
/// gets the new value, a new one is added. Names match ignoring case; the
/// ones the script didn't touch stay exactly as they were, disabled ones too.
fn apply_headers(
    before: &[(String, String)],
    after: &[(String, String)],
    headers: &mut Vec<KeyValue>,
) {
    let last = |list: &[(String, String)], name: &str| {
        list.iter()
            .rfind(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    for (name, _) in before {
        if last(after, name).is_none() {
            headers.retain(|h| !(h.enabled && h.name.eq_ignore_ascii_case(name)));
        }
    }
    for (name, value) in after {
        if last(before, name).as_ref() == Some(value) {
            continue;
        }
        let mut found = false;
        headers.retain_mut(|h| {
            if !h.enabled || !h.name.eq_ignore_ascii_case(name) {
                return true;
            }
            if found {
                return false;
            }
            found = true;
            h.value.clone_from(value);
            true
        });
        if !found {
            headers.push(KeyValue::new(name.clone(), value.clone()));
        }
    }
}
