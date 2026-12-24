//! Making an [`Example`] from a response, without writing down secrets.
//!
//! An example is a file in the repository, so what it holds is looked at
//! first:
//!
//! - values of secret variables become `{{name}}` in the request and are
//!   masked in the response;
//! - `Authorization`, `Cookie` and `Set-Cookie` values are never kept;
//! - whatever else looks like a credential, by its shape or by the name it
//!   goes under, is listed in [`Draft::found`], to hide or to keep.

use base64::Engine as _;

use crate::history::MASK;
use crate::http::{Response, status_reason};
use crate::import::structured::Value;
use crate::model::{
    Body, ContentKind, Example, ExampleRequest, ExampleResponse, KeyValue, PartValue, Request,
};
use crate::secret_check::{self, Kind, Known, SHORTEST_VALUE};
use crate::vars::placeholders;

/// Headers whose values are never written down.
const PRIVATE_HEADERS: [&str; 4] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
];

/// Headers about how the response came, not what it says.
const TRANSPORT_HEADERS: [&str; 6] = [
    "connection",
    "content-encoding",
    "content-length",
    "keep-alive",
    "trailer",
    "transfer-encoding",
];

/// What names of fields that hold credentials end with, written together
/// in lower case.
const PRIVATE_NAMES: [&str; 11] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
    "credentials",
    "sessionid",
];

/// Names that end the same way but say where a list goes on.
const PAGE_NAMES: [&str; 4] = ["pagetoken", "nexttoken", "continuationtoken", "synctoken"];

/// A value that may be a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// What it is or the name it goes under, such as `access_token`.
    pub what: String,
    pub value: String,
    /// Whether it is hidden in the example. It is until told otherwise.
    pub hide: bool,
}

impl Found {
    /// The value with most of it hidden: enough to recognize it.
    pub fn masked(&self) -> String {
        secret_check::masked(&self.value)
    }
}

/// An example being made from a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// Holds what was found, until [`Draft::example`] hides it.
    whole: Example,
    /// Credentials it may hold, each once.
    pub found: Vec<Found>,
    /// Names of the headers left out, as written.
    pub not_saved: Vec<String>,
}

impl Draft {
    /// An example of `request`, as written, answered with `response`.
    ///
    /// `known` are the values of the collection's secret variables and
    /// `secrets` those the request was sent with, whatever they came from.
    pub fn new(
        request: &Request,
        response: &Response,
        known: &[Known],
        secrets: &[String],
    ) -> Self {
        let mut not_saved = Vec::new();
        let mut asked = ExampleRequest::of(request);
        asked
            .headers
            .retain(|h| keep(&h.name, &h.value, &mut not_saved));
        let mut hidden: Vec<(String, String)> = known
            .iter()
            .map(|k| (k.value.clone(), format!("{{{{{}}}}}", k.name)))
            .collect();
        hidden.extend(
            secrets
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| (s.clone(), MASK.to_owned())),
        );
        longest_first(&mut hidden);
        each_text(&mut asked, &mut |text| *text = hide(text, &hidden));

        let mut masks: Vec<(String, String)> = known
            .iter()
            .map(|k| &k.value)
            .chain(secrets)
            .filter(|s| !s.is_empty())
            .map(|s| (s.clone(), MASK.to_owned()))
            .collect();
        longest_first(&mut masks);
        let mut given = answer(response, &masks, &mut not_saved);
        hide_in_response(&mut given, &masks);

        let whole = Example {
            name: String::new(),
            description: None,
            request: asked,
            response: given,
        };
        Self {
            found: find(&whole),
            whole,
            not_saved,
        }
    }

    /// A name for it: the words for its status.
    pub fn name(&self) -> String {
        let response = &self.whole.response;
        match response.status {
            _ if !response.reason.is_empty() => response.reason.clone(),
            Some(status) => format!("Status {status}"),
            None => "Example".to_owned(),
        }
    }

    /// The example, with the values in [`Draft::found`] that are to be
    /// hidden masked.
    pub fn example(&self, name: &str, description: Option<&str>) -> Example {
        let mut example = self.whole.clone();
        name.trim().clone_into(&mut example.name);
        example.description = description
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_owned);
        let mut hidden: Vec<(String, String)> = self
            .found
            .iter()
            .filter(|f| f.hide)
            .map(|f| (f.value.clone(), MASK.to_owned()))
            .collect();
        if !hidden.is_empty() {
            longest_first(&mut hidden);
            each_text(&mut example.request, &mut |text| {
                *text = hide(text, &hidden);
            });
            hide_in_response(&mut example.response, &hidden);
        }
        example
    }
}

/// An example to fill in by hand: `request` as written, without the headers
/// that hold credentials, answered with an empty body of the kind `content`.
pub fn by_hand(
    request: &Request,
    name: &str,
    (status, reason): (Option<u16>, &str),
    content: ContentKind,
) -> Example {
    let mut asked = ExampleRequest::of(request);
    let mut not_saved = Vec::new();
    asked
        .headers
        .retain(|h| keep(&h.name, &h.value, &mut not_saved));
    Example {
        name: name.trim().to_owned(),
        description: None,
        request: asked,
        response: ExampleResponse {
            status,
            reason: reason.to_owned(),
            headers: vec![KeyValue::new("Content-Type", content.media())],
            content,
            body: String::new(),
        },
    }
}

impl ExampleResponse {
    /// The bytes of the body; `None` when it says it is binary and isn't
    /// valid Base64.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        if self.content != ContentKind::Binary {
            return Some(self.body.clone().into_bytes());
        }
        let digits: String = self.body.split_whitespace().collect();
        base64::engine::general_purpose::STANDARD
            .decode(digits)
            .ok()
    }
}

fn longest_first(hidden: &mut Vec<(String, String)>) {
    // Named values stay before the same value without a name.
    hidden.sort_by_key(|(value, _)| std::cmp::Reverse(value.len()));
    hidden.dedup_by(|b, a| a.0 == b.0);
}

/// Whether a header is written down. One that only names variables, such as
/// `Bearer {{token}}`, holds no secret.
fn keep(name: &str, value: &str, not_saved: &mut Vec<String>) -> bool {
    if !PRIVATE_HEADERS.contains(&name.trim().to_ascii_lowercase().as_str()) {
        return true;
    }
    if only_variables(value) {
        return true;
    }
    if !not_saved.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        not_saved.push(name.to_owned());
    }
    false
}

/// Whether `value` is empty or made of variables, after a word such as
/// `Bearer`.
fn only_variables(value: &str) -> bool {
    let value = value.trim();
    let found = placeholders(value);
    let Some(first) = found.first() else {
        return value.is_empty();
    };
    let mut rest = value.to_owned();
    for placeholder in found.iter().rev() {
        rest.replace_range(placeholder.range.clone(), "");
    }
    let scheme = &value[..first.range.start];
    rest.trim() == scheme.trim()
        && ["", "basic", "bearer", "digest", "token"]
            .contains(&scheme.trim().to_ascii_lowercase().as_str())
}

/// The response as an example keeps it.
fn answer(
    response: &Response,
    masks: &[(String, String)],
    not_saved: &mut Vec<String>,
) -> ExampleResponse {
    let headers: Vec<KeyValue> = response
        .headers
        .iter()
        .filter(|(name, _)| !TRANSPORT_HEADERS.contains(&name.to_ascii_lowercase().as_str()))
        .filter(|(name, value)| keep(name, value, not_saved))
        .map(|(name, value)| KeyValue::new(name, value))
        .collect();
    let (content, body) = body(response, masks);
    ExampleResponse {
        status: Some(response.status),
        reason: if response.reason.trim().is_empty() {
            status_reason(response.status).to_owned()
        } else {
            response.reason.trim().to_owned()
        },
        headers,
        content,
        body,
    }
}

/// The body as text, JSON on several lines, or as Base64 when it isn't
/// text. Bytes that hold a secret can't be masked, so they are left out.
fn body(response: &Response, masks: &[(String, String)]) -> (ContentKind, String) {
    let bytes = &response.body;
    let given = response.header("content-type").map(ContentKind::of_media);
    let text = std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'));
    match (given, text) {
        _ if bytes.is_empty() => (
            given_or_text(response.header("content-type")),
            String::new(),
        ),
        (Some(ContentKind::Binary), _) | (_, None) => {
            let holds = |secret: &str| {
                secret.len() >= SHORTEST_VALUE
                    && bytes
                        .windows(secret.len())
                        .any(|part| part == secret.as_bytes())
            };
            let encoded = if masks.iter().any(|(secret, _)| holds(secret)) {
                String::new()
            } else {
                base64::engine::general_purpose::STANDARD.encode(bytes)
            };
            (ContentKind::Binary, encoded)
        }
        (given, Some(text)) => {
            let is_json = || serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok();
            let kind = match given {
                Some(kind) => kind,
                None if is_json() => ContentKind::Json,
                None => ContentKind::Text,
            };
            let on_one_line = !text.trim().contains('\n');
            let text = if kind == ContentKind::Json && on_one_line && is_json() {
                crate::json_format::format(text).unwrap_or_else(|_| text.to_owned())
            } else {
                text.to_owned()
            };
            (kind, text)
        }
    }
}

fn given_or_text(media: Option<&str>) -> ContentKind {
    media.map_or_default(ContentKind::of_media)
}

/// Calls `change` with every text of the request that is sent.
fn each_text(request: &mut ExampleRequest, change: &mut dyn FnMut(&mut String)) {
    change(&mut request.url);
    let lists = [
        &mut request.query,
        &mut request.path_params,
        &mut request.headers,
    ];
    for pair in lists.into_iter().flatten() {
        change(&mut pair.value);
    }
    match &mut request.body {
        Body::Json(text) | Body::Text(text) | Body::Xml(text) | Body::Sparql(text) => change(text),
        Body::GraphQl { query, variables } => {
            change(query);
            change(variables);
        }
        Body::Form(pairs) => pairs.iter_mut().for_each(|p| change(&mut p.value)),
        Body::Multipart(parts) => {
            for part in parts {
                if let PartValue::Text(text) = &mut part.value {
                    change(text);
                }
            }
        }
        Body::None | Body::File(_) | Body::Unknown(_) => {}
    }
}

/// `text` with each value replaced, also as a URL or a JSON string has it.
fn replace(text: &str, hidden: &[(String, String)]) -> String {
    let mut out = text.to_owned();
    for (value, with) in hidden {
        out = out.replace(value.as_str(), with);
        let quoted = Value::String(value.clone()).to_json();
        let in_json = quoted.trim_matches('"');
        let in_url: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
        let in_path = in_url.replace('+', "%20");
        for form in [in_json, &in_url, &in_path] {
            if form != value && !form.is_empty() {
                out = out.replace(form, with);
            }
        }
    }
    out
}

/// `text` with the values in `hidden` replaced. Short ones, which turn up
/// everywhere by chance, are only replaced where they are a whole value.
/// JSON stays JSON: a number becomes a string.
fn hide(text: &str, hidden: &[(String, String)]) -> String {
    if let Some((_, with)) = hidden.iter().find(|(value, _)| value == text.trim()) {
        return with.clone();
    }
    let (long, short): (Vec<_>, Vec<_>) = hidden
        .iter()
        .cloned()
        .partition(|(value, _)| value.chars().count() >= SHORTEST_VALUE);
    let mut out = replace(text, &long);
    for (value, with) in &short {
        out = replace_whole(&out, value, with);
    }
    if !text.trim_start().starts_with(['{', '[']) {
        return out;
    }
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return out;
    };
    if !hide_in_json(&mut value, hidden, &long) {
        return text.to_owned();
    }
    // As it was written, if that gives the same.
    if serde_json::from_str::<Value>(&out).is_ok_and(|same| same == value) {
        out
    } else {
        value.to_pretty_json()
    }
}

/// Replaces `value` where it stands as a whole: between quotes, or after
/// `=` in a query or a form.
fn replace_whole(text: &str, value: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (at, _) in text.match_indices(value) {
        let end = at + value.len();
        let quoted = text[..at].ends_with('"') && text[end..].starts_with('"');
        let assigned = text[..at].ends_with('=')
            && (end == text.len() || text[end..].starts_with(['&', '#', ' ', '\r', '\n']));
        if at >= from && (quoted || assigned) {
            out.push_str(&text[from..at]);
            out.push_str(with);
            from = end;
        }
    }
    out.push_str(&text[from..]);
    out
}

fn hide_in_response(response: &mut ExampleResponse, hidden: &[(String, String)]) {
    for header in &mut response.headers {
        header.value = hide(&header.value, hidden);
    }
    if response.content != ContentKind::Binary {
        response.body = hide(&response.body, hidden);
    }
}

/// Whether anything was hidden.
fn hide_in_json(value: &mut Value, all: &[(String, String)], long: &[(String, String)]) -> bool {
    let whole = |text: &str| all.iter().find(|(value, _)| value == text);
    match value {
        Value::Null | Value::Bool(_) => false,
        Value::Number(text) => match whole(text) {
            Some((_, with)) => {
                *value = Value::String(with.clone());
                true
            }
            None => false,
        },
        Value::String(text) => {
            let hidden = match whole(text) {
                Some((_, with)) => with.clone(),
                None => replace(text, long),
            };
            let changed = hidden != *text;
            *text = hidden;
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |any, item| hide_in_json(item, all, long) | any),
        Value::Object(entries) => entries.iter_mut().fold(false, |any, (key, item)| {
            let hidden = replace(key, long);
            let changed = hidden != *key;
            *key = hidden;
            hide_in_json(item, all, long) | changed | any
        }),
    }
}

/// Whether a field with this name holds a credential.
fn is_private_name(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    PRIVATE_NAMES.iter().any(|end| name.ends_with(end))
        && !PAGE_NAMES.iter().any(|end| name.ends_with(end))
}

/// What may be a credential in the example, each value once.
fn find(example: &Example) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    let mut add = |what: &str, value: &str| {
        let value = value.trim();
        let open = value.is_empty() || value.contains(MASK) || !placeholders(value).is_empty();
        if !open && !found.iter().any(|f| f.value == value) {
            found.push(Found {
                what: what.to_owned(),
                value: value.to_owned(),
                hide: true,
            });
        }
    };
    let (request, response) = (&example.request, &example.response);
    named(&request.query, &mut add);
    named(&request.path_params, &mut add);
    named(&request.headers, &mut add);
    match &request.body {
        Body::Form(pairs) => named(pairs, &mut add),
        Body::Multipart(parts) => {
            for part in parts.iter().filter(|p| is_private_name(&p.name)) {
                if let PartValue::Text(text) = &part.value {
                    add(&part.name, text);
                }
            }
        }
        _ => {}
    }
    named(&response.headers, &mut add);
    let bodies = [
        match &request.body {
            Body::Json(text) => text.as_str(),
            Body::GraphQl { variables, .. } => variables,
            _ => "",
        },
        if response.content == ContentKind::Json {
            &response.body
        } else {
            ""
        },
    ];
    for text in bodies {
        if let Ok(value) = serde_json::from_str::<Value>(text) {
            private_fields(&value, &mut add);
        }
    }
    // Then what looks like one, wherever it is.
    let mut look = |text: &str| {
        for finding in secret_check::check_text("", text, &[]) {
            if let Kind::Credential(shape) = finding.kind {
                add(shape.label(), &finding.value);
            }
        }
    };
    each_text(&mut request.clone(), &mut |text| look(text));
    for header in &response.headers {
        look(&header.value);
    }
    if response.content != ContentKind::Binary {
        look(&response.body);
    }
    found
}

fn named(pairs: &[KeyValue], add: &mut dyn FnMut(&str, &str)) {
    for pair in pairs.iter().filter(|p| is_private_name(&p.name)) {
        add(&pair.name, &pair.value);
    }
}

fn private_fields(value: &Value, add: &mut dyn FnMut(&str, &str)) {
    match value {
        Value::Object(entries) => {
            for (name, field) in entries {
                match field {
                    Value::String(text) | Value::Number(text) if is_private_name(name) => {
                        add(name, text);
                    }
                    field => private_fields(field, add),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| private_fields(item, add)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Method;

    fn known(name: &str, value: &str) -> Known {
        Known {
            environment: "Staging".to_owned(),
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Response {
        Response {
            version: "HTTP/1.1".to_owned(),
            status,
            reason: String::new(),
            headers: headers
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect(),
            body: body.to_vec(),
            encoded_size: body.len(),
            decode_error: None,
        }
    }

    const JSON: (&str, &str) = ("Content-Type", "application/json; charset=utf-8");

    #[test]
    fn one_written_by_hand_starts_from_the_request() {
        let request = Request {
            url: "{{host}}/orders".to_owned(),
            headers: vec![
                KeyValue::new("Authorization", "Bearer abc"),
                KeyValue::new("X-Trace", "1"),
            ],
            ..Request::default()
        };
        let not_found = (Some(404), "Not Found");
        let example = by_hand(&request, " Missing ", not_found, ContentKind::Json);
        assert_eq!(example.name, "Missing");
        assert_eq!(example.request.url, request.url);
        assert_eq!(example.request.headers, [KeyValue::new("X-Trace", "1")]);
        assert_eq!(example.response.status, Some(404));
        assert_eq!(example.response.media(), "application/json");
        assert_eq!(example.response.body, "");
    }

    #[test]
    fn keeps_what_the_response_says() {
        let request = Request {
            method: Some(Method::Get),
            url: "{{host}}/orders/:id".to_owned(),
            path_params: vec![KeyValue::new("id", "7")],
            ..Request::default()
        };
        let response = response(
            404,
            &[JSON, ("Content-Length", "21"), ("X-Request-Id", "9")],
            br#"{"b":1.50,"a":"no 7"}"#,
        );
        let draft = Draft::new(&request, &response, &[], &[]);
        assert_eq!(draft.name(), "Not Found");
        assert_eq!(draft.found, []);
        assert_eq!(draft.not_saved, Vec::<String>::new());
        let example = draft.example(" Missing ", Some("  "));
        assert_eq!(example.name, "Missing");
        assert_eq!(example.description, None);
        assert_eq!(example.request, ExampleRequest::of(&request));
        assert_eq!(example.response.status, Some(404));
        assert_eq!(
            example.response.body,
            "{\n  \"b\": 1.50,\n  \"a\": \"no 7\"\n}"
        );
        assert_eq!(
            example.response.headers,
            [
                KeyValue::new(JSON.0, JSON.1),
                KeyValue::new("X-Request-Id", "9")
            ]
        );
    }

    #[test]
    fn values_of_secret_variables_never_get_in() {
        let request = Request {
            url: "{{host}}/login?key=pa%26ss+word1".to_owned(),
            query: vec![KeyValue::new("key", "pa&ss word1")],
            headers: vec![
                KeyValue::new("X-Raw", "is hunter22 here"),
                KeyValue::new("X-Signed", "from-a-script"),
            ],
            body: Body::Json("{ \"p\": \"hunter22\", \"q\": {{q}} }".to_owned()),
            ..Request::default()
        };
        let response = response(
            200,
            &[JSON, ("X-Echo", "hunter22")],
            br#"{"echo":"was hunter22","hunter22":[4711, 47110],"signed":"from-a-script","pin":"4711"}"#,
        );
        let known = [known("password", "hunter22"), known("key", "pa&ss word1")];
        let secrets = [
            "4711".to_owned(),
            "from-a-script".to_owned(),
            "hunter22".to_owned(),
        ];
        let example = Draft::new(&request, &response, &known, &secrets).example("A", None);
        assert_eq!(example.request.url, "{{host}}/login?key={{key}}");
        assert_eq!(example.request.query[0].value, "{{key}}");
        assert_eq!(example.request.headers[0].value, "is {{password}} here");
        assert_eq!(example.request.headers[1].value, MASK);
        assert_eq!(
            example.request.body,
            Body::Json("{ \"p\": \"{{password}}\", \"q\": {{q}} }".to_owned())
        );
        assert_eq!(example.response.headers[1].value, MASK);
        let body: serde_json::Value = serde_json::from_str(&example.response.body).unwrap();
        assert_eq!(body["echo"], format!("was {MASK}"));
        assert_eq!(body[MASK], serde_json::json!([MASK, 47110]));
        assert_eq!(body["signed"], MASK);
        assert_eq!(body["pin"], MASK);
    }

    #[test]
    fn short_values_are_only_hidden_whole() {
        let hidden = [("12".to_owned(), MASK.to_owned())];
        let is = |text: &str, wanted: &str| {
            assert_eq!(hide(text, &hidden), wanted.replace('*', MASK), "{text}");
        };
        is("12", "*");
        is("x/12/y?a=12&b=112&c=12", "x/12/y?a=*&b=112&c=*");
        is(
            "{ \"a\": \"12\", \"b\": 112 }",
            "{ \"a\": \"*\", \"b\": 112 }",
        );
        is(
            "{\"a\":12,\"b\":\"at 12\"}",
            "{\n  \"a\": \"*\",\n  \"b\": \"at 12\"\n}",
        );
        is("<a b=\"12\">12 12</a>", "<a b=\"*\">12 12</a>");
        is("[1, 2]", "[1, 2]");
    }

    #[test]
    fn credentials_in_headers_are_left_out() {
        let request = Request {
            headers: vec![
                KeyValue::new("Authorization", "Bearer abc"),
                KeyValue::new("Cookie", "{{session}}"),
                KeyValue::new("cookie", "a=1; b={{b}}"),
            ],
            ..Request::default()
        };
        let response = response(200, &[("Set-Cookie", "a=1"), ("Set-Cookie", "b=2")], b"ok");
        let draft = Draft::new(&request, &response, &[], &[]);
        assert_eq!(draft.not_saved, ["Authorization", "cookie", "Set-Cookie"]);
        let example = draft.example("A", None);
        assert_eq!(
            example.request.headers,
            [KeyValue::new("Cookie", "{{session}}")]
        );
        assert_eq!(example.response.headers, []);
        assert!(only_variables("Bearer {{token}}"));
        assert!(only_variables("Basic {{user}}{{password}}"));
        assert!(!only_variables("Bearer abc{{token}}"));
        assert!(!only_variables("abc {{token}}"));
    }

    #[test]
    fn other_credentials_are_asked_about() {
        let request = Request {
            query: vec![KeyValue::new("api_key", "k-1")],
            body: Body::Form(vec![
                KeyValue::new("password", "letmein"),
                KeyValue::new("client-secret", "{{secret}}"),
            ]),
            ..Request::default()
        };
        let response = response(
            200,
            &[JSON],
            br#"{"access_token":"opaque-1","token_type":"bearer","nextPageToken":"p2","list":[{"refreshToken":"opaque-2"}],"note":"ghp_0123456789abcdefghijABCDEFGHIJ012345"}"#,
        );
        let mut draft = Draft::new(&request, &response, &[], &[]);
        let found: Vec<(&str, &str)> = draft
            .found
            .iter()
            .map(|f| (f.what.as_str(), f.value.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("api_key", "k-1"),
                ("password", "letmein"),
                ("access_token", "opaque-1"),
                ("refreshToken", "opaque-2"),
                ("GitHub token", "ghp_0123456789abcdefghijABCDEFGHIJ012345"),
            ]
        );
        draft.found[3].hide = false;
        let example = draft.example("A", None);
        assert_eq!(example.request.query[0].value, MASK);
        let Body::Form(form) = &example.request.body else {
            panic!()
        };
        assert_eq!(form[0].value, MASK);
        assert_eq!(form[1].value, "{{secret}}");
        let body: serde_json::Value = serde_json::from_str(&example.response.body).unwrap();
        assert_eq!(body["access_token"], MASK);
        assert_eq!(body["token_type"], "bearer");
        assert_eq!(body["nextPageToken"], "p2");
        assert_eq!(body["list"][0]["refreshToken"], "opaque-2");
        assert_eq!(body["note"], MASK);
    }

    #[test]
    fn bodies_that_arent_text_are_kept_as_base64() {
        let request = Request::default();
        let png = [0x89, b'P', b'N', b'G', 0, 1];
        let given = response(200, &[("Content-Type", "image/png")], &png);
        let example = Draft::new(&request, &given, &[], &[]).example("A", None);
        assert_eq!(example.response.content, ContentKind::Binary);
        assert_eq!(example.response.body, "iVBORwAB");
        // Text that isn't UTF-8 stays as it is too.
        let latin = response(
            200,
            &[("Content-Type", "text/plain; charset=latin1")],
            b"caf\xe9",
        );
        let example = Draft::new(&request, &latin, &[], &[]).example("A", None);
        assert_eq!(example.response.content, ContentKind::Binary);
        // A secret in them can't be masked.
        let holds = response(200, &[("Content-Type", "image/png")], b"\x00hunter22\x00");
        let example =
            Draft::new(&request, &holds, &[known("p", "hunter22")], &[]).example("A", None);
        assert_eq!(example.response.body, "");
        let untyped = response(200, &[], b"[1]");
        let example = Draft::new(&request, &untyped, &[], &[]).example("A", None);
        assert_eq!(example.response.content, ContentKind::Json);
    }
}
