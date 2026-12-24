//! Reads the model out of OpenCollection YAML files, and writes it back.
//!
//! The reading side is forgiving: a value of the wrong kind is reported with
//! its line and skipped, and keys Butter doesn't know are left alone, so a
//! file written by another program opens and keeps what Butter doesn't use.
//!
//! The writing side gives the [`Value`] a file holds for a request, folder,
//! collection or environment, in the key order and shapes the format's
//! reference writer uses. Saving compares the value for what was read with
//! the value for what should be there, and changes only the difference (see
//! [`crate::yaml::Document::update`]).

use std::path::PathBuf;

use crate::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, Defaults, Environment, FormPart, KeyValue,
    Method, PartValue, PythonScripts, Request, RequestKind, Variable,
};
use crate::yaml::{Document, Node, Value};

/// The version of the format Butter writes, and the newest it reads.
pub(crate) const VERSION: &str = "1.0.0";

/// Top-level keys that get a blank line before them, as the reference writer
/// does.
pub(crate) const SPACED_KEYS: &[&str] = &[
    "info",
    "http",
    "graphql",
    "grpc",
    "websocket",
    "runtime",
    "settings",
    "examples",
    "docs",
    "items",
    "request",
];

/// Request kinds the format has that Butter can't open yet.
const OTHER_KINDS: &[(&str, &str)] = &[
    ("grpc", "gRPC"),
    ("websocket", "WebSocket"),
    ("script", "script"),
    ("app", "app"),
];

/// Operators of assertions, as the format spells them. Those in
/// [`UNARY_OPERATORS`] take no value.
const OPERATORS: &[&str] = &[
    "eq",
    "neq",
    "gt",
    "gte",
    "lt",
    "lte",
    "in",
    "notIn",
    "contains",
    "notContains",
    "length",
    "matches",
    "notMatches",
    "startsWith",
    "endsWith",
    "between",
    "isEmpty",
    "isNotEmpty",
    "isNull",
    "isUndefined",
    "isDefined",
    "isTruthy",
    "isFalsy",
    "isJson",
    "isNumber",
    "isString",
    "isBoolean",
    "isArray",
];
const UNARY_OPERATORS: &[&str] = &[
    "isEmpty",
    "isNotEmpty",
    "isNull",
    "isUndefined",
    "isDefined",
    "isTruthy",
    "isFalsy",
    "isJson",
    "isNumber",
    "isString",
    "isBoolean",
    "isArray",
];

/// Reads values, collecting problems as `(line, message)`.
pub(super) struct Reader {
    pub problems: Vec<(Option<usize>, String)>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            problems: Vec::new(),
        }
    }

    pub(super) fn problem(&mut self, node: &Node, message: impl Into<String>) {
        let line = (node.line() > 0).then_some(node.line());
        self.problems.push((line, message.into()));
    }

    /// A text value. Numbers and booleans are read as their text.
    pub(super) fn text(&mut self, node: Option<&Node>, what: &str) -> Option<String> {
        let node = node?;
        if node.is_null() {
            return None;
        }
        if let Some(s) = node.as_str() {
            Some(s.to_owned())
        } else {
            self.problem(node, format!("`{what}` must be text"));
            None
        }
    }

    /// A value that may be typed, `{type, data}`, as the format writes
    /// numbers and objects in variables.
    pub(super) fn value_text(&mut self, node: Option<&Node>, what: &str) -> String {
        match node {
            Some(n) if n.is_map() && n.get("data").is_some() => {
                self.text(n.get("data"), what).unwrap_or_default()
            }
            other => self.text(other, what).unwrap_or_default(),
        }
    }

    pub(super) fn flag(&mut self, node: Option<&Node>, what: &str) -> Option<bool> {
        let node = node?;
        if node.is_null() {
            return None;
        }
        let flag = node.as_bool();
        if flag.is_none() {
            self.problem(node, format!("`{what}` must be true or false"));
        }
        flag
    }

    pub(super) fn seq(&mut self, node: Option<&Node>, what: &str) -> Vec<Node> {
        match node {
            None => Vec::new(),
            Some(n) if n.is_null() => Vec::new(),
            Some(n) if n.is_seq() => n.items().cloned().collect(),
            Some(n) => {
                self.problem(n, format!("`{what}` must be a list"));
                Vec::new()
            }
        }
    }

    fn position(&mut self, node: Option<&Node>) -> Option<u32> {
        let node = node.filter(|n| !n.is_null())?;
        let seq = node.as_i64().and_then(|n| u32::try_from(n).ok());
        if seq.is_none() {
            self.problem(node, "`seq` must be a whole number, 0 or more");
        }
        seq
    }

    /// `name`/`value`/`disabled` items, such as headers and variables.
    pub(super) fn pairs(&mut self, node: Option<&Node>, what: &str) -> Vec<KeyValue> {
        self.seq(node, what)
            .iter()
            .map(|item| KeyValue {
                name: self.text(item.get("name"), "name").unwrap_or_default(),
                value: self.value_text(item.get("value"), "value"),
                enabled: !self.flag(item.get("disabled"), "disabled").unwrap_or(false),
                about: self.about(item),
            })
            .collect()
    }

    fn tags(&mut self, node: Option<&Node>) -> Vec<String> {
        let mut tags = Vec::new();
        for item in self.seq(node, "tags") {
            if let Some(tag) = self.text(Some(&item), "tags") {
                super::push_tag(&mut tags, &tag);
            }
        }
        tags
    }

    fn about(&mut self, item: &Node) -> About {
        About::from_text(&self.docs(item.get("description")).unwrap_or_default())
    }

    /// Text that is either a string or `{content: …}`, as docs are.
    pub(super) fn docs(&mut self, node: Option<&Node>) -> Option<String> {
        match node {
            Some(n) if n.is_map() => self.text(n.get("content"), "docs"),
            other => self.text(other, "docs"),
        }
        .filter(|t| !t.is_empty())
    }
}

/// Which of the format's request kinds a parsed file holds, if any.
pub(super) enum FileKind {
    Request,
    /// A kind Butter can't open yet, named for people.
    Other(&'static str),
    /// Not a request: no `info.type`, or an unknown one.
    None,
}

pub(super) fn file_kind(doc: &Document) -> FileKind {
    match doc.get(&["info", "type"]).and_then(Node::as_str) {
        Some("http" | "graphql") => FileKind::Request,
        Some(other) => OTHER_KINDS
            .iter()
            .find(|(k, _)| *k == other)
            .map_or(FileKind::None, |(_, name)| FileKind::Other(name)),
        None => FileKind::None,
    }
}

pub(super) fn request(doc: &Document, reader: &mut Reader, fallback_name: &str) -> Request {
    let root = doc.root();
    let info = root.get("info");
    let kind = match info.and_then(|i| i.get("type")).and_then(Node::as_str) {
        Some("graphql") => RequestKind::GraphQl,
        _ => RequestKind::Http,
    };
    let block_key = if kind == RequestKind::GraphQl {
        "graphql"
    } else {
        "http"
    };
    let block = root.get(block_key);
    let get = |key: &str| block.and_then(|b| b.get(key));

    let method = reader
        .text(get("method"), "method")
        .and_then(|m| match m.parse::<Method>() {
            Ok(method) => Some(method),
            Err(err) => {
                if let Some(node) = get("method") {
                    reader.problem(node, err.to_string());
                }
                None
            }
        });

    let (query, path_params) = params(reader, get("params"));

    let runtime = root.get("runtime");
    let rget = |key: &str| runtime.and_then(|r| r.get(key));
    let (script_pre_request, script_post_response, tests) = scripts(reader, rget("scripts"));
    // Older files kept auth under `runtime`.
    let auth_node = get("auth").or_else(|| rget("auth"));

    Request {
        name: reader
            .text(info.and_then(|i| i.get("name")), "name")
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| fallback_name.to_owned()),
        kind,
        seq: reader.position(info.and_then(|i| i.get("seq"))),
        tags: reader.tags(info.and_then(|i| i.get("tags"))),
        method,
        url: reader.text(get("url"), "url").unwrap_or_default(),
        query,
        path_params,
        headers: reader.pairs(get("headers"), "headers"),
        body: body(reader, get("body"), kind),
        auth: auth(reader, auth_node, Auth::None),
        vars_pre_request: reader.pairs(rget("variables"), "variables"),
        vars_post_response: actions(reader, rget("actions")),
        assertions: assertions(reader, rget("assertions")),
        script_pre_request,
        script_post_response,
        tests,
        python: PythonScripts::default(),
        docs: reader.docs(root.get("docs")),
        settings: settings(reader, root.get("settings")),
    }
}

/// The query parameters and the path parameters of a `params` list.
pub(super) fn params(reader: &mut Reader, node: Option<&Node>) -> (Vec<KeyValue>, Vec<KeyValue>) {
    let mut query = Vec::new();
    let mut path_params = Vec::new();
    for item in reader.seq(node, "params") {
        let pair = KeyValue {
            name: reader.text(item.get("name"), "name").unwrap_or_default(),
            value: reader.value_text(item.get("value"), "value"),
            enabled: !reader
                .flag(item.get("disabled"), "disabled")
                .unwrap_or(false),
            about: reader.about(&item),
        };
        match item.get("type").and_then(Node::as_str) {
            Some("path") => path_params.push(pair),
            _ => query.push(pair),
        }
    }
    (query, path_params)
}

/// `before-request`, `after-response` and `tests` scripts.
fn scripts(
    reader: &mut Reader,
    node: Option<&Node>,
) -> (Option<String>, Option<String>, Option<String>) {
    let (mut pre, mut post, mut tests) = (None, None, None);
    for item in reader.seq(node, "scripts") {
        let code = reader
            .text(item.get("code"), "code")
            .filter(|c| !c.trim().is_empty());
        match item.get("type").and_then(Node::as_str) {
            Some("before-request") => pre = code,
            Some("after-response") => post = code,
            Some("tests") => tests = code,
            _ => {}
        }
    }
    (pre, post, tests)
}

/// Values captured from the response: `set-variable` actions.
fn actions(reader: &mut Reader, node: Option<&Node>) -> Vec<KeyValue> {
    reader
        .seq(node, "actions")
        .iter()
        .filter(|a| {
            a.get("type")
                .and_then(Node::as_str)
                .is_none_or(|t| t == "set-variable")
        })
        .map(|a| {
            let variable = a.get("variable");
            let name = reader
                .text(variable.and_then(|v| v.get("name")), "variable name")
                .unwrap_or_default();
            let local =
                variable.and_then(|v| v.get("scope")).and_then(Node::as_str) == Some("request");
            KeyValue {
                name: if local { format!("@{name}") } else { name },
                value: reader
                    .text(
                        a.get("selector").and_then(|s| s.get("expression")),
                        "expression",
                    )
                    .unwrap_or_default(),
                enabled: !reader.flag(a.get("disabled"), "disabled").unwrap_or(false),
                about: reader.about(a),
            }
        })
        .collect()
}

/// Assertions, as `expression: operator value` pairs.
fn assertions(reader: &mut Reader, node: Option<&Node>) -> Vec<KeyValue> {
    reader
        .seq(node, "assertions")
        .iter()
        .map(|a| {
            let operator = reader
                .text(a.get("operator"), "operator")
                .unwrap_or_else(|| "eq".to_owned());
            let value = reader.text(a.get("value"), "value");
            KeyValue {
                name: reader
                    .text(a.get("expression"), "expression")
                    .unwrap_or_default(),
                value: match value {
                    Some(v) => format!("{operator} {v}"),
                    None => operator,
                },
                enabled: !reader.flag(a.get("disabled"), "disabled").unwrap_or(false),
                about: reader.about(a),
            }
        })
        .collect()
}

/// Request settings, such as `encodeUrl`, as text. Lists, such as headers
/// left out, aren't settings Butter has.
fn settings(reader: &mut Reader, node: Option<&Node>) -> Vec<KeyValue> {
    let Some(node) = node.filter(|n| !n.is_null()) else {
        return Vec::new();
    };
    if !node.is_map() {
        reader.problem(node, "`settings` must be a mapping");
        return Vec::new();
    }
    node.entries()
        .filter_map(|(key, value)| value.as_str().map(|v| KeyValue::new(key, v)))
        .collect()
}

pub(super) fn body(reader: &mut Reader, node: Option<&Node>, kind: RequestKind) -> Body {
    let Some(node) = node.filter(|n| !n.is_null()) else {
        return Body::None;
    };
    if kind == RequestKind::GraphQl {
        return Body::GraphQl {
            query: reader.text(node.get("query"), "query").unwrap_or_default(),
            variables: reader
                .text(node.get("variables"), "variables")
                .unwrap_or_default(),
        };
    }
    let data = node.get("data");
    let text = |reader: &mut Reader| reader.text(data, "data").unwrap_or_default();
    match node.get("type").and_then(Node::as_str).unwrap_or("none") {
        "none" => Body::None,
        "json" => Body::Json(text(reader)),
        "text" => Body::Text(text(reader)),
        "xml" => Body::Xml(text(reader)),
        "sparql" => Body::Sparql(text(reader)),
        "form-urlencoded" => Body::Form(reader.pairs(data, "data")),
        "multipart-form" => Body::Multipart(
            reader
                .seq(data, "data")
                .iter()
                .map(|part| {
                    let value = if part.get("type").and_then(Node::as_str) == Some("file") {
                        let paths = match part.get("value") {
                            Some(v) if v.is_seq() => v
                                .items()
                                .filter_map(Node::as_str)
                                .map(PathBuf::from)
                                .collect(),
                            Some(v) => v.as_str().map(PathBuf::from).into_iter().collect(),
                            None => Vec::new(),
                        };
                        PartValue::Files(paths)
                    } else {
                        PartValue::Text(reader.text(part.get("value"), "value").unwrap_or_default())
                    };
                    FormPart {
                        name: reader.text(part.get("name"), "name").unwrap_or_default(),
                        value,
                        content_type: reader
                            .text(part.get("contentType"), "contentType")
                            .filter(|c| !c.is_empty()),
                        enabled: !reader
                            .flag(part.get("disabled"), "disabled")
                            .unwrap_or(false),
                        about: reader.about(part),
                    }
                })
                .collect(),
        ),
        "graphql" => Body::GraphQl {
            query: reader
                .text(
                    data.and_then(|d| d.get("query")).or(node.get("query")),
                    "query",
                )
                .unwrap_or_default(),
            variables: reader
                .text(
                    data.and_then(|d| d.get("variables"))
                        .or(node.get("variables")),
                    "variables",
                )
                .unwrap_or_default(),
        },
        "file" => Body::File(
            reader
                .seq(data, "data")
                .iter()
                .filter_map(|f| {
                    Some(BodyFile {
                        path: PathBuf::from(f.get("filePath").and_then(Node::as_str)?),
                        content_type: f
                            .get("contentType")
                            .and_then(Node::as_str)
                            .filter(|c| !c.is_empty())
                            .map(str::to_owned),
                        enabled: f.get("selected").and_then(Node::as_bool).unwrap_or(true),
                    })
                })
                .collect(),
        ),
        other => Body::Unknown(other.to_owned()),
    }
}

/// OAuth 2.0 settings: the format's key, then Butter's. Butter keeps OAuth
/// 2.0 settings under the names `.bru` files use, so they read the same from
/// any format.
const OAUTH2_FIELDS: &[(&[&str], &str)] = &[
    (&["authorizationUrl"], "authorization_url"),
    (&["accessTokenUrl"], "access_token_url"),
    (&["refreshTokenUrl"], "refresh_token_url"),
    (&["callbackUrl"], "callback_url"),
    (&["credentials", "clientId"], "client_id"),
    (&["credentials", "clientSecret"], "client_secret"),
    (&["credentials", "placement"], "credentials_placement"),
    (&["resourceOwner", "username"], "username"),
    (&["resourceOwner", "password"], "password"),
    (&["scope"], "scope"),
    (&["state"], "state"),
    (&["tokenConfig", "id"], "credentials_id"),
    (&["tokenConfig", "source"], "token_source"),
    (&["settings", "autoFetchToken"], "auto_fetch_token"),
    (&["settings", "autoRefreshToken"], "auto_refresh_token"),
];

/// OAuth 2.0 flows: the format's name, then the grant type.
const OAUTH2_FLOWS: &[(&str, &str)] = &[
    ("authorization_code", "authorization_code"),
    ("client_credentials", "client_credentials"),
    ("resource_owner_password_credentials", "password"),
    ("implicit", "implicit"),
];

fn auth(reader: &mut Reader, node: Option<&Node>, default: Auth) -> Auth {
    let Some(node) = node.filter(|n| !n.is_null()) else {
        return default;
    };
    if let Some(mode) = node.as_str() {
        return match mode {
            "inherit" => Auth::Inherit,
            "none" => Auth::None,
            other => Auth::Unknown {
                mode: other.to_owned(),
                fields: Vec::new(),
            },
        };
    }
    if !node.is_map() {
        reader.problem(
            node,
            "`auth` must be a mode such as `inherit`, or a mapping with a `type`",
        );
        return default;
    }
    let field = |key: &str| {
        node.get(key)
            .and_then(Node::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match node.get("type").and_then(Node::as_str).unwrap_or("none") {
        "none" => Auth::None,
        "inherit" => Auth::Inherit,
        "basic" => Auth::Basic {
            username: field("username"),
            password: field("password"),
        },
        "bearer" => Auth::Bearer {
            token: field("token"),
        },
        "digest" => Auth::Digest {
            username: field("username"),
            password: field("password"),
        },
        "ntlm" => Auth::Ntlm {
            username: field("username"),
            password: field("password"),
            domain: field("domain"),
        },
        "wsse" => Auth::Wsse {
            username: field("username"),
            password: field("password"),
        },
        "apikey" => Auth::ApiKey {
            key: field("key"),
            value: field("value"),
            placement: if field("placement") == "query" {
                ApiKeyPlacement::Query
            } else {
                ApiKeyPlacement::Header
            },
        },
        "awsv4" => Auth::AwsV4 {
            access_key_id: field("accessKeyId"),
            secret_access_key: field("secretAccessKey"),
            session_token: field("sessionToken"),
            service: field("service"),
            region: field("region"),
            profile_name: field("profileName"),
        },
        "oauth2" => Auth::OAuth2 {
            fields: oauth2_fields(node),
        },
        other => Auth::Unknown {
            mode: other.to_owned(),
            fields: node
                .entries()
                .filter(|(k, _)| *k != "type")
                .filter_map(|(k, v)| v.as_str().map(|v| KeyValue::new(k, v)))
                .collect(),
        },
    }
}

fn oauth2_fields(node: &Node) -> Vec<KeyValue> {
    let mut fields = Vec::new();
    if let Some(flow) = node.get("flow").and_then(Node::as_str) {
        let grant = OAUTH2_FLOWS
            .iter()
            .find(|(f, _)| *f == flow)
            .map_or(flow, |(_, g)| g);
        fields.push(KeyValue::new("grant_type", grant));
    }
    for (path, ours) in OAUTH2_FIELDS {
        let segs: Vec<crate::yaml::Seg<'_>> =
            path.iter().map(|k| crate::yaml::Seg::Key(k)).collect();
        if let Some(value) = node.at(&segs).and_then(Node::as_str) {
            fields.push(KeyValue::new(*ours, value));
        }
    }
    match node.get("pkce") {
        Some(p) if p.is_map() => {
            let off = p.get("disabled").and_then(Node::as_bool) == Some(true);
            fields.push(KeyValue::new("pkce", if off { "false" } else { "true" }));
        }
        Some(p) => {
            if let Some(b) = p.as_bool() {
                fields.push(KeyValue::new("pkce", b.to_string()));
            }
        }
        None => {}
    }
    if let Some(placement) = node.at(&[
        crate::yaml::Seg::Key("tokenConfig"),
        crate::yaml::Seg::Key("placement"),
    ]) {
        if let Some(prefix) = placement.get("header") {
            fields.push(KeyValue::new("token_placement", "header"));
            fields.push(KeyValue::new(
                "token_header_prefix",
                prefix.as_str().unwrap_or_default(),
            ));
        } else if let Some(key) = placement.get("query") {
            fields.push(KeyValue::new("token_placement", "url"));
            fields.push(KeyValue::new(
                "token_query_key",
                key.as_str().unwrap_or_default(),
            ));
        }
    }
    fields
}

/// Settings of `opencollection.yml` or a `folder.yml`, from their `request`
/// mapping; `default_auth` applies when there is no auth.
pub(super) fn defaults(doc: &Document, reader: &mut Reader, default_auth: Auth) -> Defaults {
    let root = doc.root();
    let request = root.get("request");
    let get = |key: &str| request.and_then(|r| r.get(key));
    let (script_pre_request, script_post_response, tests) = scripts(reader, get("scripts"));
    Defaults {
        headers: reader.pairs(get("headers"), "headers"),
        auth: auth(reader, get("auth"), default_auth),
        vars_pre_request: reader.pairs(get("variables"), "variables"),
        vars_post_response: actions(reader, get("actions")),
        script_pre_request,
        script_post_response,
        tests,
        python: PythonScripts::default(),
        docs: reader.docs(root.get("docs")),
    }
}

/// The `name` and `seq` of a folder.
pub(super) fn folder_meta(doc: &Document, reader: &mut Reader) -> (Option<String>, Option<u32>) {
    let info = doc.root().get("info");
    (
        reader.text(info.and_then(|i| i.get("name")), "name"),
        reader.position(info.and_then(|i| i.get("seq"))),
    )
}

/// The collection's name, ignore list and format version.
pub(super) fn config(
    doc: &Document,
    reader: &mut Reader,
) -> (Option<String>, Option<Vec<String>>, Option<String>) {
    let root = doc.root();
    let name = reader.text(
        root.at(&[crate::yaml::Seg::Key("info"), crate::yaml::Seg::Key("name")]),
        "name",
    );
    let version = reader.text(root.get("opencollection"), "opencollection");
    // Programs keep their own settings under `extensions`; an ignore list
    // there says which folders aren't part of the collection.
    let ignore = root.get("extensions").and_then(|ext| {
        ext.entries().find_map(|(_, settings)| {
            settings.get("ignore").filter(|i| i.is_seq()).map(|i| {
                i.items()
                    .filter_map(Node::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        })
    });
    (name, ignore, version)
}

/// Whether a format version is newer than Butter reads: a higher major
/// version.
pub(super) fn too_new(version: &str) -> bool {
    let major = |v: &str| {
        v.trim()
            .split('.')
            .next()
            .and_then(|m| m.parse::<u32>().ok())
    };
    matches!((major(version), major(VERSION)), (Some(theirs), Some(ours)) if theirs > ours)
}

pub(super) fn environment(doc: &Document, reader: &mut Reader, name: &str) -> Environment {
    let color = reader
        .text(doc.root().get("color"), "color")
        .and_then(|c| Environment::color_from(&c));
    let variables = reader
        .seq(doc.root().get("variables"), "variables")
        .iter()
        .map(|v| {
            let secret = v.get("secret").and_then(Node::as_bool) == Some(true);
            Variable {
                name: reader.text(v.get("name"), "name").unwrap_or_default(),
                // A secret's value is usually not in the file; one that is
                // is read, so saving can take it out.
                value: reader.value_text(v.get("value"), "value"),
                enabled: !reader.flag(v.get("disabled"), "disabled").unwrap_or(false),
                secret,
            }
        })
        .collect();
    Environment {
        name: name.to_owned(),
        color,
        variables,
    }
}

// ----- Writing -----

pub(super) fn s(text: &str) -> Value {
    Value::str(text)
}

pub(super) fn push(entries: &mut Vec<(String, Value)>, key: &str, value: Value) {
    entries.push((key.to_owned(), value));
}

fn push_about(entries: &mut Vec<(String, Value)>, about: &About) {
    let text = about.as_text();
    if !text.is_empty() {
        push(entries, "description", s(&text));
    }
}

/// `name`/`value` items, with `disabled: true` on those switched off.
pub(super) fn pairs_value(pairs: &[KeyValue]) -> Value {
    Value::Seq(
        pairs
            .iter()
            .map(|p| {
                let mut e = vec![
                    ("name".to_owned(), s(&p.name)),
                    ("value".to_owned(), s(&p.value)),
                ];
                push_about(&mut e, &p.about);
                if !p.enabled {
                    push(&mut e, "disabled", Value::Bool(true));
                }
                Value::Map(e)
            })
            .collect(),
    )
}

fn scripts_value(
    pre: Option<&String>,
    post: Option<&String>,
    tests: Option<&String>,
) -> Option<Value> {
    let items: Vec<Value> = [
        ("before-request", pre),
        ("after-response", post),
        ("tests", tests),
    ]
    .into_iter()
    .filter_map(|(kind, code)| {
        let code = code.filter(|c| !c.trim().is_empty())?;
        Some(Value::map([("type", s(kind)), ("code", s(code))]))
    })
    .collect();
    (!items.is_empty()).then_some(Value::Seq(items))
}

fn actions_value(captures: &[KeyValue]) -> Value {
    Value::Seq(
        captures
            .iter()
            .map(|c| {
                let (name, scope) = match c.name.strip_prefix('@') {
                    Some(local) => (local, "request"),
                    None => (c.name.as_str(), "runtime"),
                };
                let mut e = vec![
                    ("type".to_owned(), s("set-variable")),
                    ("phase".to_owned(), s("after-response")),
                    (
                        "selector".to_owned(),
                        Value::map([("expression", s(&c.value)), ("method", s("jsonq"))]),
                    ),
                    (
                        "variable".to_owned(),
                        Value::map([("name", s(name)), ("scope", s(scope))]),
                    ),
                ];
                push_about(&mut e, &c.about);
                if !c.enabled {
                    push(&mut e, "disabled", Value::Bool(true));
                }
                Value::Map(e)
            })
            .collect(),
    )
}

fn assertions_value(assertions: &[KeyValue]) -> Value {
    Value::Seq(
        assertions
            .iter()
            .map(|a| {
                let text = a.value.trim();
                let (first, rest) = text.split_once(' ').unwrap_or((text, ""));
                let (operator, value) = if OPERATORS.contains(&first) {
                    (first, rest.trim())
                } else {
                    ("eq", text)
                };
                let mut e = vec![
                    ("expression".to_owned(), s(&a.name)),
                    ("operator".to_owned(), s(operator)),
                ];
                if !UNARY_OPERATORS.contains(&operator) {
                    push(&mut e, "value", s(value));
                }
                push_about(&mut e, &a.about);
                if !a.enabled {
                    push(&mut e, "disabled", Value::Bool(true));
                }
                Value::Map(e)
            })
            .collect(),
    )
}

/// A setting's value with its type back: `true` is a boolean, `30` a number.
fn setting_value(value: &str) -> Value {
    match value {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        v => v
            .parse::<i64>()
            .ok()
            .filter(|n| n.to_string() == v)
            .map_or_else(|| s(v), Value::Int),
    }
}

pub(super) fn body_value(body: &Body) -> Option<Value> {
    let typed = |kind: &str, data: Value| Value::map([("type", s(kind)), ("data", data)]);
    Some(match body {
        Body::None => return None,
        Body::Json(t) => typed("json", s(t)),
        Body::Text(t) => typed("text", s(t)),
        Body::Xml(t) => typed("xml", s(t)),
        Body::Sparql(t) => typed("sparql", s(t)),
        Body::Form(fields) if fields.is_empty() => Value::map([("type", s("form-urlencoded"))]),
        Body::Form(fields) => typed("form-urlencoded", pairs_value(fields)),
        Body::Multipart(parts) if parts.is_empty() => Value::map([("type", s("multipart-form"))]),
        Body::Multipart(parts) => typed(
            "multipart-form",
            Value::Seq(
                parts
                    .iter()
                    .map(|p| {
                        let (kind, value) = match &p.value {
                            PartValue::Text(t) => ("text", s(t)),
                            PartValue::Files(paths) => (
                                "file",
                                Value::Seq(paths.iter().map(|p| s(&p.to_string_lossy())).collect()),
                            ),
                        };
                        let mut e = vec![
                            ("name".to_owned(), s(&p.name)),
                            ("type".to_owned(), s(kind)),
                            ("value".to_owned(), value),
                        ];
                        push_about(&mut e, &p.about);
                        if let Some(ct) = &p.content_type {
                            push(&mut e, "contentType", s(ct));
                        }
                        if !p.enabled {
                            push(&mut e, "disabled", Value::Bool(true));
                        }
                        Value::Map(e)
                    })
                    .collect(),
            ),
        ),
        Body::GraphQl { query, variables } => {
            let mut e = Vec::new();
            if !query.is_empty() {
                push(&mut e, "query", s(query));
            }
            if !variables.is_empty() {
                push(&mut e, "variables", s(variables));
            }
            if e.is_empty() {
                return None;
            }
            Value::Map(e)
        }
        Body::File(files) if files.is_empty() => Value::map([("type", s("file"))]),
        Body::File(files) => typed(
            "file",
            Value::Seq(
                files
                    .iter()
                    .map(|f| {
                        let mut e = vec![("filePath".to_owned(), s(&f.path.to_string_lossy()))];
                        if let Some(ct) = &f.content_type {
                            push(&mut e, "contentType", s(ct));
                        }
                        push(&mut e, "selected", Value::Bool(f.enabled));
                        Value::Map(e)
                    })
                    .collect(),
            ),
        ),
        Body::Unknown(kind) => Value::map([("type", s(kind))]),
    })
}

/// The auth as the format writes it, or `None` when there is none to write.
pub(super) fn auth_value(auth: &Auth) -> Option<Value> {
    let typed = |kind: &str, fields: &[(&str, &str)]| {
        let mut e = vec![("type".to_owned(), s(kind))];
        for (k, v) in fields {
            push(&mut e, k, s(v));
        }
        Value::Map(e)
    };
    Some(match auth {
        Auth::None => return None,
        Auth::Inherit => s("inherit"),
        Auth::Basic { username, password } => {
            typed("basic", &[("username", username), ("password", password)])
        }
        Auth::Bearer { token } => typed("bearer", &[("token", token)]),
        Auth::Digest { username, password } => {
            typed("digest", &[("username", username), ("password", password)])
        }
        Auth::Ntlm {
            username,
            password,
            domain,
        } => typed(
            "ntlm",
            &[
                ("username", username),
                ("password", password),
                ("domain", domain),
            ],
        ),
        Auth::Wsse { username, password } => {
            typed("wsse", &[("username", username), ("password", password)])
        }
        Auth::ApiKey {
            key,
            value,
            placement,
        } => typed(
            "apikey",
            &[
                ("key", key),
                ("value", value),
                (
                    "placement",
                    match placement {
                        ApiKeyPlacement::Header => "header",
                        ApiKeyPlacement::Query => "query",
                    },
                ),
            ],
        ),
        Auth::AwsV4 {
            access_key_id,
            secret_access_key,
            session_token,
            service,
            region,
            profile_name,
        } => typed(
            "awsv4",
            &[
                ("accessKeyId", access_key_id),
                ("secretAccessKey", secret_access_key),
                ("sessionToken", session_token),
                ("service", service),
                ("region", region),
                ("profileName", profile_name),
            ],
        ),
        Auth::OAuth2 { fields } => oauth2_value(fields),
        Auth::Unknown { mode, fields } => {
            let mut e = vec![("type".to_owned(), s(mode))];
            for f in fields {
                push(&mut e, &f.name, s(&f.value));
            }
            Value::Map(e)
        }
    })
}

fn oauth2_value(fields: &[KeyValue]) -> Value {
    let get = |name: &str| {
        fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_str())
    };
    let mut root: Vec<(String, Value)> = vec![("type".to_owned(), s("oauth2"))];
    if let Some(grant) = get("grant_type") {
        let flow = OAUTH2_FLOWS
            .iter()
            .find(|(_, g)| *g == grant)
            .map_or(grant, |(f, _)| f);
        push(&mut root, "flow", s(flow));
    }
    // Put each field at its place, creating the mappings that hold it.
    let mut set = |path: &[&str], value: Value| {
        let mut entries = &mut root;
        for (i, key) in path.iter().enumerate() {
            let pos = if let Some(p) = entries.iter().position(|(k, _)| k == key) {
                p
            } else {
                let child = if i + 1 == path.len() {
                    Value::Null
                } else {
                    Value::Map(Vec::new())
                };
                entries.push(((*key).to_owned(), child));
                entries.len() - 1
            };
            if i + 1 == path.len() {
                entries[pos].1 = value;
                return;
            }
            let Value::Map(next) = &mut entries[pos].1 else {
                return;
            };
            entries = next;
        }
    };
    for (path, ours) in OAUTH2_FIELDS {
        if let Some(v) = get(ours).filter(|v| !v.is_empty()) {
            let value = if path.first() == Some(&"settings") {
                setting_value(v)
            } else {
                s(v)
            };
            set(path, value);
        }
    }
    match get("pkce") {
        Some("true") => set(&["pkce"], Value::Map(Vec::new())),
        Some("false") => set(&["pkce"], Value::map([("disabled", Value::Bool(true))])),
        _ => {}
    }
    match get("token_placement") {
        Some("header") => set(
            &["tokenConfig", "placement", "header"],
            s(get("token_header_prefix").unwrap_or_default()),
        ),
        Some("url") => set(
            &["tokenConfig", "placement", "query"],
            s(get("token_query_key").unwrap_or_default()),
        ),
        _ => {}
    }
    Value::Map(root)
}

/// The `http` (or `graphql`) block of a request file.
fn http_value(request: &Request, graphql: bool) -> Vec<(String, Value)> {
    let mut http = Vec::new();
    let method = request
        .method
        .map_or(if graphql { "POST" } else { "GET" }, Method::as_str);
    push(&mut http, "method", s(method));
    push(&mut http, "url", s(&request.url));
    if !request.headers.is_empty() {
        push(&mut http, "headers", pairs_value(&request.headers));
    }
    let params = params_value(&request.query, &request.path_params);
    if let Some(params) = params {
        push(&mut http, "params", params);
    }
    if let Some(body) = body_value(&request.body) {
        push(&mut http, "body", body);
    }
    if let Some(auth) = auth_value(&request.auth) {
        push(&mut http, "auth", auth);
    }
    http
}

/// Query and path parameters in one list, as the format keeps them.
pub(super) fn params_value(query: &[KeyValue], path: &[KeyValue]) -> Option<Value> {
    let params: Vec<Value> = [(query, "query"), (path, "path")]
        .into_iter()
        .flat_map(|(pairs, kind)| {
            pairs.iter().map(move |p| {
                let mut e = vec![
                    ("name".to_owned(), s(&p.name)),
                    ("value".to_owned(), s(&p.value)),
                    ("type".to_owned(), s(kind)),
                ];
                push_about(&mut e, &p.about);
                if !p.enabled {
                    push(&mut e, "disabled", Value::Bool(true));
                }
                Value::Map(e)
            })
        })
        .collect();
    (!params.is_empty()).then_some(Value::Seq(params))
}

/// The `runtime` block of a request file: variables, scripts, assertions
/// and captured values. Empty when the request has none.
fn runtime_value(request: &Request) -> Vec<(String, Value)> {
    let mut runtime = Vec::new();
    if !request.vars_pre_request.is_empty() {
        push(
            &mut runtime,
            "variables",
            pairs_value(&request.vars_pre_request),
        );
    }
    if let Some(scripts) = scripts_value(
        request.script_pre_request.as_ref(),
        request.script_post_response.as_ref(),
        request.tests.as_ref(),
    ) {
        push(&mut runtime, "scripts", scripts);
    }
    if !request.assertions.is_empty() {
        push(
            &mut runtime,
            "assertions",
            assertions_value(&request.assertions),
        );
    }
    if !request.vars_post_response.is_empty() {
        push(
            &mut runtime,
            "actions",
            actions_value(&request.vars_post_response),
        );
    }
    runtime
}

/// What a request file holds for `request`.
pub(crate) fn request_value(request: &Request) -> Value {
    let mut info = vec![("name".to_owned(), s(&request.name))];
    let graphql = request.kind == RequestKind::GraphQl;
    push(
        &mut info,
        "type",
        s(if graphql { "graphql" } else { "http" }),
    );
    if let Some(seq) = request.seq {
        push(&mut info, "seq", Value::from(seq));
    }
    if !request.tags.is_empty() {
        push(
            &mut info,
            "tags",
            Value::Seq(request.tags.iter().map(|t| s(t)).collect()),
        );
    }
    let http = http_value(request, graphql);
    let runtime = runtime_value(request);

    let mut root = vec![("info".to_owned(), Value::Map(info))];
    push(
        &mut root,
        if graphql { "graphql" } else { "http" },
        Value::Map(http),
    );
    if !runtime.is_empty() {
        push(&mut root, "runtime", Value::Map(runtime));
    }
    if !request.settings.is_empty() {
        push(
            &mut root,
            "settings",
            Value::Map(
                request
                    .settings
                    .iter()
                    .map(|kv| (kv.name.clone(), setting_value(&kv.value)))
                    .collect(),
            ),
        );
    }
    if let Some(docs) = request.docs.as_ref().filter(|d| !d.is_empty()) {
        push(&mut root, "docs", s(docs));
    }
    Value::Map(root)
}

/// The `request` mapping of a folder or the collection, if it has anything.
fn defaults_value(defaults: &Defaults, default_auth: &Auth) -> Option<Value> {
    let mut e = Vec::new();
    if !defaults.headers.is_empty() {
        push(&mut e, "headers", pairs_value(&defaults.headers));
    }
    if defaults.auth != *default_auth
        && let Some(auth) = auth_value(&defaults.auth)
    {
        push(&mut e, "auth", auth);
    }
    if !defaults.vars_pre_request.is_empty() {
        push(&mut e, "variables", pairs_value(&defaults.vars_pre_request));
    }
    if !defaults.vars_post_response.is_empty() {
        push(
            &mut e,
            "actions",
            actions_value(&defaults.vars_post_response),
        );
    }
    if let Some(scripts) = scripts_value(
        defaults.script_pre_request.as_ref(),
        defaults.script_post_response.as_ref(),
        defaults.tests.as_ref(),
    ) {
        push(&mut e, "scripts", scripts);
    }
    (!e.is_empty()).then_some(Value::Map(e))
}

fn docs_value(docs: Option<&String>) -> Option<Value> {
    docs.filter(|d| !d.is_empty())
        .map(|d| Value::map([("content", s(d)), ("type", s("text/markdown"))]))
}

/// What a `folder.yml` holds.
pub(crate) fn folder_value(name: &str, seq: Option<u32>, defaults: &Defaults) -> Value {
    let mut info = vec![
        ("name".to_owned(), s(name)),
        ("type".to_owned(), s("folder")),
    ];
    if let Some(seq) = seq {
        push(&mut info, "seq", Value::from(seq));
    }
    let mut root = vec![("info".to_owned(), Value::Map(info))];
    if let Some(request) = defaults_value(defaults, &Auth::Inherit) {
        push(&mut root, "request", request);
    }
    if let Some(docs) = docs_value(defaults.docs.as_ref()) {
        push(&mut root, "docs", docs);
    }
    Value::Map(root)
}

/// What an `opencollection.yml` holds for its name and settings.
pub(crate) fn collection_value(name: &str, defaults: &Defaults) -> Value {
    let mut root = vec![
        ("opencollection".to_owned(), s(VERSION)),
        ("info".to_owned(), Value::map([("name", s(name))])),
    ];
    if let Some(request) = defaults_value(defaults, &Auth::None) {
        push(&mut root, "request", request);
    }
    if let Some(docs) = docs_value(defaults.docs.as_ref()) {
        push(&mut root, "docs", docs);
    }
    Value::Map(root)
}

/// What an environment file holds. Secret values stay out of it.
pub(crate) fn environment_value(environment: &Environment) -> Value {
    let mut root = vec![("name".to_owned(), s(&environment.name))];
    if let Some(color) = &environment.color {
        push(&mut root, "color", s(color));
    }
    if !environment.variables.is_empty() {
        let vars = environment
            .variables
            .iter()
            .map(|v| {
                let mut e = Vec::new();
                if v.secret {
                    push(&mut e, "secret", Value::Bool(true));
                    push(&mut e, "name", s(&v.name));
                } else {
                    push(&mut e, "name", s(&v.name));
                    push(&mut e, "value", s(&v.value));
                }
                if !v.enabled {
                    push(&mut e, "disabled", Value::Bool(true));
                }
                Value::Map(e)
            })
            .collect();
        push(&mut root, "variables", Value::Seq(vars));
    }
    Value::Map(root)
}

/// `value` as the text of a new file.
pub(crate) fn text(value: &Value) -> String {
    crate::yaml::to_text(value, SPACED_KEYS)
}

/// Parses a file of the format, with its blank-line style.
pub(crate) fn parse(text: &str) -> Result<Document, crate::yaml::ParseError> {
    Document::parse(text).map(|d| d.with_spaced_keys(SPACED_KEYS))
}
