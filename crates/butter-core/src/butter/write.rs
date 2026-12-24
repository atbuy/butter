//! Writing new `.butter` files in their canonical layout.
//!
//! Existing files are edited in place instead (see [`super::TomlFile`]), so
//! these functions are for files Butter creates. Empty values are left out,
//! and keys always come in the same order, so new files diff cleanly.

use std::fmt::Write as _;
use std::path::Path;

use crate::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, ContentKind, Defaults, Environment, Example,
    ExampleRequest, ExampleResponse, FormPart, KeyValue, PartValue, Request,
};

use super::FORMAT_VERSION;

/// A request file.
pub fn request(request: &Request) -> String {
    let mut w = Writer::default();
    w.string("name", &request.name);
    if let Some(order) = request.seq {
        w.line(&format!("order = {order}"));
    }
    if !request.tags.is_empty() {
        let tags: Vec<String> = request.tags.iter().map(|t| basic(t)).collect();
        w.line(&format!("tags = [{}]", tags.join(", ")));
    }
    if let Some(method) = request.method {
        w.string("method", method.as_str());
    }
    w.string("url", &request.url);
    w.pairs("params", &request.query, "value");
    w.pairs("path_params", &request.path_params, "value");
    w.pairs("headers", &request.headers, "value");
    w.pairs("vars", &request.vars_pre_request, "value");
    w.captures(&request.vars_post_response);
    w.assertions(&request.assertions);
    w.pairs("settings", &request.settings, "value");
    w.docs(request.docs.as_deref());
    w.body(&request.body);
    if request.auth != Auth::Inherit {
        w.auth(&request.auth);
    }
    w.finish()
}

/// A folder's `folder.butter`.
pub fn folder(name: &str, order: Option<u32>, defaults: &Defaults) -> String {
    let mut w = Writer::default();
    w.string("name", name);
    if let Some(order) = order {
        w.line(&format!("order = {order}"));
    }
    w.defaults(defaults, &Auth::Inherit);
    w.finish()
}

/// The collection's `collection.butter`.
pub fn collection(name: &str, defaults: &Defaults) -> String {
    let mut w = Writer::default();
    w.line(&format!("format = {FORMAT_VERSION}"));
    w.string("name", name);
    w.defaults(defaults, &Auth::None);
    w.finish()
}

/// An environment's file. Secret values are never written, only their names.
pub fn environment(environment: &Environment) -> String {
    let mut w = Writer::default();
    let plain: Vec<KeyValue> = environment
        .variables
        .iter()
        .filter(|v| !v.secret)
        .map(|v| KeyValue {
            enabled: v.enabled,
            ..KeyValue::new(&v.name, &v.value)
        })
        .collect();
    w.pairs("vars", &plain, "value");
    let secrets: Vec<String> = environment
        .variables
        .iter()
        .filter(|v| v.secret)
        .map(|v| secret_entry(&v.name, v.enabled))
        .collect();
    if !secrets.is_empty() {
        w.gap();
        w.line(&format!("secrets = [{}]", secrets.join(", ")));
    }
    if let Some(color) = &environment.color {
        w.gap();
        w.string("color", color);
    }
    w.finish()
}

/// One entry of a request's `<stem>.examples.toml`, starting with its
/// `[[example]]` line.
pub fn example(example: &Example) -> String {
    let mut w = Writer::default();
    w.line("[[example]]");
    w.in_table = true;
    w.string("name", &example.name);
    if let Some(description) = example.description.as_deref().filter(|d| !d.is_empty()) {
        w.string("description", description);
    }
    let request = &example.request;
    if *request != ExampleRequest::default() {
        w.table("example.request");
        if let Some(method) = request.method {
            w.string("method", method.as_str());
        }
        w.string("url", &request.url);
        w.pairs("params", &request.query, "value");
        w.pairs("path_params", &request.path_params, "value");
        w.pairs("headers", &request.headers, "value");
        w.prefix = "example.request.";
        w.body(&request.body);
        w.prefix = "";
    }
    let response = &example.response;
    if *response != ExampleResponse::default() {
        w.table("example.response");
        if let Some(status) = response.status {
            w.line(&format!("status = {status}"));
        }
        let usual = response.status.map_or("", crate::http::status_reason);
        if response.reason != usual {
            w.string("reason", &response.reason);
        }
        w.pairs("headers", &response.headers, "value");
        if !response.body.is_empty() || response.content != ContentKind::default() {
            w.table("example.response.body");
            w.string("type", response.content.as_str());
            w.line(&format!("content = {}", multi(&response.body)));
        }
    }
    w.finish()
}

#[derive(Default)]
struct Writer {
    out: String,
    /// What table names start with: where a body goes in an example.
    prefix: &'static str,
    /// Inside a `[table]`, where lists follow the keys without a blank line.
    in_table: bool,
}

impl Writer {
    fn line(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
    }

    /// A blank line between groups, never at the start.
    fn gap(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }

    fn string(&mut self, key: &str, value: &str) {
        self.line(&format!(
            "{} = {}",
            bare_or_quoted(key),
            single_or_multi(value)
        ));
    }

    fn table(&mut self, name: &str) {
        self.gap();
        self.in_table = true;
        self.line(&format!("[{}{name}]", self.prefix));
    }

    /// `key = [ { name = "…", <value_key> = "…" }, … ]`, one entry per line.
    fn pairs(&mut self, key: &str, pairs: &[KeyValue], value_key: &str) {
        let entries: Vec<Vec<(&str, String)>> = pairs
            .iter()
            .map(|p| {
                let mut fields = vec![("name", basic(&p.name)), (value_key, basic(&p.value))];
                about(&mut fields, &p.about);
                entry(&fields, p.enabled)
            })
            .collect();
        self.list(key, &entries);
    }

    fn list(&mut self, key: &str, entries: &[Vec<(&str, String)>]) {
        if entries.is_empty() {
            return;
        }
        if !self.in_table {
            self.gap();
        }
        self.line(&format!("{key} = ["));
        for fields in entries {
            let inner: Vec<String> = fields.iter().map(|(k, v)| format!("{k} = {v}")).collect();
            self.line(&format!("  {{ {} }},", inner.join(", ")));
        }
        self.line("]");
    }

    fn captures(&mut self, pairs: &[KeyValue]) {
        self.pairs("captures", pairs, "from");
    }

    fn assertions(&mut self, pairs: &[KeyValue]) {
        let entries: Vec<Vec<(&str, String)>> = pairs
            .iter()
            .map(|p| {
                let mut fields = vec![("check", basic(&p.name)), ("expect", basic(&p.value))];
                about(&mut fields, &p.about);
                entry(&fields, p.enabled)
            })
            .collect();
        self.list("assertions", &entries);
    }

    fn docs(&mut self, docs: Option<&str>) {
        if let Some(docs) = docs.filter(|d| !d.is_empty()) {
            self.gap();
            self.line(&format!("docs = {}", multi(docs)));
        }
    }

    fn defaults(&mut self, defaults: &Defaults, default_auth: &Auth) {
        self.pairs("headers", &defaults.headers, "value");
        self.pairs("vars", &defaults.vars_pre_request, "value");
        self.captures(&defaults.vars_post_response);
        self.docs(defaults.docs.as_deref());
        if &defaults.auth != default_auth {
            self.auth(&defaults.auth);
        }
    }

    fn body(&mut self, body: &Body) {
        let text = |w: &mut Self, kind: &str, content: &str| {
            w.table("body");
            w.string("type", kind);
            w.line(&format!("content = {}", multi(content)));
        };
        match body {
            Body::None => {}
            Body::Json(c) => text(self, "json", c),
            Body::Text(c) => text(self, "text", c),
            Body::Xml(c) => text(self, "xml", c),
            Body::Sparql(c) => text(self, "sparql", c),
            Body::Form(fields) => {
                self.table("body");
                self.string("type", "form");
                self.pairs("fields", fields, "value");
            }
            Body::Multipart(parts) => {
                self.table("body");
                self.string("type", "multipart");
                let entries: Vec<_> = parts.iter().map(part_entry).collect();
                self.list("parts", &entries);
            }
            Body::GraphQl { query, variables } => {
                self.table("body");
                self.string("type", "graphql");
                self.line(&format!("query = {}", multi(query)));
                if !variables.is_empty() {
                    self.line(&format!("variables = {}", multi(variables)));
                }
            }
            Body::File(files) => {
                self.table("body");
                self.string("type", "file");
                let entries: Vec<_> = files.iter().map(file_entry).collect();
                self.list("files", &entries);
            }
            Body::Unknown(kind) => {
                self.table("body");
                self.string("type", kind);
            }
        }
    }

    fn auth(&mut self, auth: &Auth) {
        self.table("auth");
        let (kind, fields): (&str, Vec<(&str, &str)>) = match auth {
            Auth::None => ("none", vec![]),
            Auth::Inherit => ("inherit", vec![]),
            Auth::Basic { username, password } => (
                "basic",
                vec![("username", username), ("password", password)],
            ),
            Auth::Bearer { token } => ("bearer", vec![("token", token)]),
            Auth::Digest { username, password } => (
                "digest",
                vec![("username", username), ("password", password)],
            ),
            Auth::Ntlm {
                username,
                password,
                domain,
            } => (
                "ntlm",
                vec![
                    ("username", username),
                    ("password", password),
                    ("domain", domain),
                ],
            ),
            Auth::Wsse { username, password } => {
                ("wsse", vec![("username", username), ("password", password)])
            }
            Auth::ApiKey {
                key,
                value,
                placement,
            } => {
                let placement = match placement {
                    ApiKeyPlacement::Header => "header",
                    ApiKeyPlacement::Query => "query",
                };
                (
                    "api_key",
                    vec![("key", key), ("value", value), ("placement", placement)],
                )
            }
            Auth::AwsV4 {
                access_key_id,
                secret_access_key,
                session_token,
                service,
                region,
                profile_name,
            } => (
                "aws_v4",
                vec![
                    ("access_key_id", access_key_id),
                    ("secret_access_key", secret_access_key),
                    ("session_token", session_token),
                    ("service", service),
                    ("region", region),
                    ("profile_name", profile_name),
                ],
            ),
            Auth::OAuth2 { fields } => {
                self.string("type", "oauth2");
                for field in fields {
                    self.string(&field.name, &field.value);
                }
                return;
            }
            Auth::Unknown { mode, fields } => {
                self.string("type", mode);
                for field in fields {
                    self.string(&field.name, &field.value);
                }
                return;
            }
        };
        self.string("type", kind);
        for (key, value) in fields {
            if !value.is_empty() {
                self.string(key, value);
            }
        }
    }

    fn finish(self) -> String {
        self.out
    }
}

fn entry<'a>(fields: &[(&'a str, String)], enabled: bool) -> Vec<(&'a str, String)> {
    let mut fields = fields.to_vec();
    if !enabled {
        fields.push(("enabled", "false".to_owned()));
    }
    fields
}

/// What a pair is for, after its name and value.
fn about(fields: &mut Vec<(&str, String)>, about: &About) {
    if !about.kind.is_empty() {
        fields.push(("type", basic(&about.kind)));
    }
    if about.required {
        fields.push(("required", "true".to_owned()));
    }
    if !about.description.is_empty() {
        fields.push(("description", basic(&about.description)));
    }
}

/// One entry of an environment's `secrets` list: the bare name, or
/// `{ name = "…", enabled = false }` for a secret that is switched off.
fn secret_entry(name: &str, enabled: bool) -> String {
    if enabled {
        basic(name)
    } else {
        format!("{{ name = {}, enabled = false }}", basic(name))
    }
}

fn part_entry(part: &FormPart) -> Vec<(&'static str, String)> {
    let mut fields = vec![("name", basic(&part.name))];
    match &part.value {
        PartValue::Text(value) => fields.push(("value", basic(value))),
        PartValue::Files(paths) => {
            let paths: Vec<String> = paths.iter().map(|p| basic(&path_text(p))).collect();
            fields.push(("files", format!("[{}]", paths.join(", "))));
        }
    }
    if let Some(content_type) = &part.content_type {
        fields.push(("content_type", basic(content_type)));
    }
    about(&mut fields, &part.about);
    entry(&fields, part.enabled)
}

fn file_entry(file: &BodyFile) -> Vec<(&'static str, String)> {
    let mut fields = vec![("path", basic(&path_text(&file.path)))];
    if let Some(content_type) = &file.content_type {
        fields.push(("content_type", basic(content_type)));
    }
    entry(&fields, file.enabled)
}

/// A path with `/` separators, so files are the same on every system.
fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn bare_or_quoted(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if bare { key.to_owned() } else { basic(key) }
}

/// A one-line value as a basic string; text with line breaks as a multi-line string.
fn single_or_multi(value: &str) -> String {
    if value.contains('\n') {
        multi(value)
    } else {
        basic(value)
    }
}

/// A basic string: `"…"` with escapes.
pub(crate) fn basic(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A multi-line string, starting and ending on lines of its own. Reading
/// removes the line break added before the closing quotes, so the value
/// comes back exactly.
pub(crate) fn multi(value: &str) -> String {
    let literal_ok = !value.contains("'''")
        && !value
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t');
    if literal_ok {
        return format!("'''\n{value}\n'''");
    }
    let mut out = String::from("\"\"\"\n");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push('\n'),
            '\t' => out.push('\t'),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push_str("\n\"\"\"");
    out
}
