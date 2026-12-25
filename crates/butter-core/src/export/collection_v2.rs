//! A collection file in format 2.1, with an environment file for each
//! environment.
//!
//! Folders and requests keep their order, with auth, variables and scripts
//! at each level; a request or folder that inherits auth has none of its
//! own. The format keeps one script before the request and one after, and
//! variables only on folders and the collection.

use std::path::Path;

use super::build::{arr, b, obj, push, s};
use super::{Tree, after_response, note_captures_and_assertions, place, push_about, script_text};
use crate::import::structured::Value;
use crate::import::{Item, Level, Report};
use crate::model::{
    ApiKeyPlacement, Auth, Body, ContentKind, Defaults, Environment, Example, ExampleRequest,
    FormPart, KeyValue, PartValue, Request,
};

/// The schema every format 2.1 collection names, by which other apps tell
/// the format.
const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";

/// The collection's text and the environment files.
pub(super) fn write(tree: &mut Tree) -> (String, Vec<(String, String)>) {
    let mut writer = Writer {
        root: tree.root.clone(),
        report: std::mem::take(&mut tree.report),
    };
    let mut info = obj(vec![("name", s(&tree.name))]);
    if let Some(docs) = tree
        .defaults
        .docs
        .as_deref()
        .filter(|d| !d.trim().is_empty())
    {
        push(&mut info, "description", s(docs.trim_end()));
    }
    push(&mut info, "schema", s(SCHEMA));
    let mut out = obj(vec![
        ("info", info),
        (
            "item",
            arr(writer.items(&tree.items, "", &tree.defaults.headers)),
        ),
    ]);
    writer.settings(&mut out, &tree.defaults, &tree.name, true);
    let environments = tree
        .environments
        .iter()
        .map(|e| (e.name.clone(), environment(e)))
        .collect();
    tree.report = writer.report;
    let mut text = out.to_pretty_json();
    text.push('\n');
    (text, environments)
}

fn environment(environment: &Environment) -> String {
    let values = environment
        .variables
        .iter()
        .map(|v| {
            obj(vec![
                ("key", s(&v.name)),
                ("value", s(&v.value)),
                ("type", s(if v.secret { "secret" } else { "default" })),
                ("enabled", b(v.enabled)),
            ])
        })
        .collect();
    let mut text = obj(vec![
        ("name", s(&environment.name)),
        ("values", arr(values)),
    ])
    .to_pretty_json();
    text.push('\n');
    text
}

struct Writer {
    root: std::path::PathBuf,
    report: Report,
}

impl Writer {
    /// The items, with `inherited` headers written into each request.
    fn items(&mut self, items: &[Item], parent: &str, inherited: &[KeyValue]) -> Vec<Value> {
        items
            .iter()
            .map(|item| match item {
                Item::Request(request, examples) => {
                    let at = place(parent, &request.name);
                    let mut out = self.request(request, &at, inherited);
                    let responses: Vec<Value> =
                        examples.iter().map(|e| self.example(e, &at)).collect();
                    if !responses.is_empty() {
                        push(&mut out, "response", arr(responses));
                    }
                    out
                }
                Item::Folder {
                    name,
                    defaults,
                    items,
                } => {
                    let at = place(parent, name);
                    let mut folder = obj(vec![("name", s(name))]);
                    if let Some(docs) = defaults.docs.as_deref().filter(|d| !d.trim().is_empty()) {
                        push(&mut folder, "description", s(docs.trim_end()));
                    }
                    let headers = with_headers(inherited, &defaults.headers);
                    push(&mut folder, "item", arr(self.items(items, &at, &headers)));
                    self.settings(&mut folder, defaults, &at, false);
                    folder
                }
            })
            .collect()
    }

    /// The auth, scripts and variables of a folder or the collection.
    fn settings(&mut self, out: &mut Value, defaults: &Defaults, at: &str, top: bool) {
        if !defaults.headers.is_empty() {
            self.report.add(
                Level::Changed,
                "Headers set on folders and the collection are written into each request, since the format can't hold them there.",
                at,
            );
        }
        if let Some(auth) = self.auth(&defaults.auth, at) {
            push(out, "auth", auth);
        } else if top {
            push(out, "auth", obj(vec![("type", s("noauth"))]));
        }
        let events = self.events(
            defaults.script_pre_request.as_ref(),
            defaults.script_post_response.as_ref(),
            defaults.tests.as_ref(),
            at,
        );
        if !events.is_empty() {
            push(out, "event", arr(events));
        }
        let variables: Vec<Value> = defaults
            .vars_pre_request
            .iter()
            .map(|v| {
                let mut var = obj(vec![("key", s(&v.name)), ("value", s(&v.value))]);
                if !v.enabled {
                    push(&mut var, "disabled", b(true));
                }
                push_about(&mut var, &v.about);
                var
            })
            .collect();
        if !variables.is_empty() {
            push(out, "variable", arr(variables));
        }
        if defaults
            .vars_post_response
            .iter()
            .any(|v| !v.name.is_empty())
        {
            self.report.add(
                Level::Lost,
                "Values captured from the response are left out: the format has no place for them.",
                at,
            );
        }
    }

    fn events(
        &mut self,
        pre: Option<&String>,
        post: Option<&String>,
        tests: Option<&String>,
        at: &str,
    ) -> Vec<Value> {
        let mut events = Vec::new();
        let mut event = |listen: &str, text: &str| {
            let lines = text
                .strip_suffix('\n')
                .unwrap_or(text)
                .split('\n')
                .map(s)
                .collect();
            events.push(obj(vec![
                ("listen", s(listen)),
                (
                    "script",
                    obj(vec![("type", s("text/javascript")), ("exec", arr(lines))]),
                ),
            ]));
        };
        if let Some(pre) = script_text(pre) {
            event("prerequest", pre);
        }
        if let Some(after) = after_response(post, tests, &mut self.report, at) {
            event("test", &after);
        }
        events
    }

    fn request(&mut self, request: &Request, at: &str, inherited: &[KeyValue]) -> Value {
        let mut out = obj(vec![("name", s(&request.name))]);
        let events = self.events(
            request.script_pre_request.as_ref(),
            request.script_post_response.as_ref(),
            request.tests.as_ref(),
            at,
        );
        if !events.is_empty() {
            push(&mut out, "event", arr(events));
        }
        if request
            .settings
            .iter()
            .any(|s| s.name == "encodeUrl" && s.value == "false")
        {
            push(
                &mut out,
                "protocolProfileBehavior",
                obj(vec![("disableUrlEncoding", b(true))]),
            );
        }
        let mut headers = with_headers(inherited, &request.headers);
        let body = self.body(&request.body, &mut headers, at);
        let mut inner = obj(vec![
            ("method", s(request.method.map_or("GET", |m| m.as_str()))),
            ("header", arr(headers.iter().map(pair).collect())),
        ]);
        if let Some(body) = body {
            push(&mut inner, "body", body);
        }
        push(&mut inner, "url", url(request));
        if let Some(auth) = self.auth(&request.auth, at) {
            push(&mut inner, "auth", auth);
        }
        if let Some(docs) = request.docs.as_deref().filter(|d| !d.trim().is_empty()) {
            push(&mut inner, "description", s(docs.trim_end()));
        }
        push(&mut out, "request", inner);
        if request.vars_pre_request.iter().any(|v| !v.name.is_empty()) {
            self.report.add(
                Level::Lost,
                "Request variables are left out: the format keeps variables on folders and the collection only.",
                at,
            );
        }
        note_captures_and_assertions(request, &mut self.report, at);
        let others: Vec<&str> = request
            .settings
            .iter()
            .filter(|s| s.name != "encodeUrl")
            .map(|s| s.name.as_str())
            .collect();
        if !others.is_empty() {
            self.report.add(
                Level::Skipped,
                format!("Request settings are left out ({}).", others.join(", ")),
                at,
            );
        }
        out
    }

    /// An example as a saved response, with the request that gave it.
    fn example(&mut self, example: &Example, at: &str) -> Value {
        let (asked, given) = (&example.request, &example.response);
        let mut out = obj(vec![("name", s(&example.name))]);
        if *asked != ExampleRequest::default() {
            let mut headers = asked.headers.clone();
            let body = self.body(&asked.body, &mut headers, at);
            let mut request = obj(vec![
                ("method", s(asked.method.map_or("GET", |m| m.as_str()))),
                ("header", arr(headers.iter().map(pair).collect())),
            ]);
            if let Some(body) = body {
                push(&mut request, "body", body);
            }
            let whole = Request {
                url: asked.url.clone(),
                query: asked.query.clone(),
                path_params: asked.path_params.clone(),
                ..Request::default()
            };
            push(&mut request, "url", url(&whole));
            push(&mut out, "originalRequest", request);
        }
        if let Some(status) = given.status {
            push(&mut out, "status", s(&given.reason));
            push(&mut out, "code", Value::Number(status.to_string()));
        }
        // The body's type is known by this header alone.
        let mut headers = given.headers.clone();
        if !given.body.is_empty() {
            set_content_type(&mut headers, given.media());
        }
        push(
            &mut out,
            "header",
            arr(headers.iter().filter(|h| h.enabled).map(pair).collect()),
        );
        push(&mut out, "cookie", arr(Vec::new()));
        if given.content == ContentKind::Binary && !given.body.is_empty() {
            self.report.add(
                Level::Lost,
                "Example responses that aren't text are exported without their body.",
                at,
            );
            push(&mut out, "body", s(""));
        } else {
            push(&mut out, "body", s(&given.body));
        }
        if example.description.is_some() {
            self.report.add(
                Level::Skipped,
                "Descriptions of examples are left out: the format has no place for them.",
                at,
            );
        }
        out
    }

    fn body(&mut self, body: &Body, headers: &mut Vec<KeyValue>, at: &str) -> Option<Value> {
        let raw = |text: &str, language: &str| {
            obj(vec![
                ("mode", s("raw")),
                ("raw", s(text)),
                (
                    "options",
                    obj(vec![("raw", obj(vec![("language", s(language))]))]),
                ),
            ])
        };
        Some(match body {
            Body::None => return None,
            Body::Json(text) => raw(text, "json"),
            Body::Xml(text) => raw(text, "xml"),
            Body::Text(text) => raw(text, "text"),
            Body::Sparql(text) => {
                set_content_type(headers, "application/sparql-query");
                raw(text, "text")
            }
            Body::GraphQl { query, variables } => obj(vec![
                ("mode", s("graphql")),
                (
                    "graphql",
                    obj(vec![("query", s(query)), ("variables", s(variables))]),
                ),
            ]),
            Body::Form(pairs) => obj(vec![
                ("mode", s("urlencoded")),
                (
                    "urlencoded",
                    arr(pairs
                        .iter()
                        .map(|p| {
                            let mut field = pair(p);
                            push(&mut field, "type", s("text"));
                            field
                        })
                        .collect()),
                ),
            ]),
            Body::Multipart(parts) => obj(vec![
                ("mode", s("formdata")),
                (
                    "formdata",
                    arr(parts.iter().map(|p| self.part(p, at)).collect()),
                ),
            ]),
            Body::File(files) => {
                let chosen = files.iter().find(|f| f.enabled)?;
                if let Some(content_type) = &chosen.content_type {
                    set_content_type(headers, content_type);
                }
                self.note_paths(at);
                obj(vec![
                    ("mode", s("file")),
                    ("file", obj(vec![("src", s(self.path(&chosen.path)))])),
                ])
            }
            Body::Unknown(mode) => {
                self.report.add(
                    Level::Lost,
                    format!("The {mode} body isn't one Butter knows, so it is left out."),
                    at,
                );
                return None;
            }
        })
    }

    fn part(&mut self, part: &FormPart, at: &str) -> Value {
        let mut out = obj(vec![("key", s(&part.name))]);
        match &part.value {
            PartValue::Text(value) => {
                push(&mut out, "value", s(value));
                push(&mut out, "type", s("text"));
            }
            PartValue::Files(paths) => {
                self.note_paths(at);
                push(&mut out, "type", s("file"));
                let paths: Vec<String> = paths.iter().map(|p| self.path(p)).collect();
                let src = match paths.as_slice() {
                    [one] => s(one),
                    _ => arr(paths.into_iter().map(s).collect()),
                };
                push(&mut out, "src", src);
            }
        }
        if let Some(content_type) = &part.content_type {
            push(&mut out, "contentType", s(content_type));
        }
        if !part.enabled {
            push(&mut out, "disabled", b(true));
        }
        push_about(&mut out, &part.about);
        out
    }

    fn path(&self, path: &Path) -> String {
        Tree::file_path_in(&self.root, path)
    }

    fn note_paths(&mut self, at: &str) {
        self.report.add(
            Level::Changed,
            "File paths are written in full, as they are on this computer.",
            at,
        );
    }

    /// The auth object, or `None` for auth inherited.
    fn auth(&mut self, auth: &Auth, at: &str) -> Option<Value> {
        let typed = |kind: &str, fields: Vec<(&str, &str)>| {
            let list = fields
                .into_iter()
                .map(|(k, v)| obj(vec![("key", s(k)), ("value", s(v)), ("type", s("string"))]))
                .collect();
            obj(vec![("type", s(kind)), (kind, arr(list))])
        };
        Some(match auth {
            Auth::Inherit => return None,
            Auth::None => obj(vec![("type", s("noauth"))]),
            Auth::Basic { username, password } => typed(
                "basic",
                vec![("username", username), ("password", password)],
            ),
            Auth::Bearer { token } => typed("bearer", vec![("token", token)]),
            Auth::Digest { username, password } => typed(
                "digest",
                vec![("username", username), ("password", password)],
            ),
            Auth::Ntlm {
                username,
                password,
                domain,
            } => typed(
                "ntlm",
                vec![
                    ("username", username),
                    ("password", password),
                    ("domain", domain),
                ],
            ),
            Auth::ApiKey {
                key,
                value,
                placement,
            } => typed(
                "apikey",
                vec![
                    ("key", key),
                    ("value", value),
                    (
                        "in",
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
            } => {
                if !profile_name.trim().is_empty() {
                    self.report.add(
                        Level::Lost,
                        "The AWS profile is left out: the format takes keys only.",
                        at,
                    );
                }
                typed(
                    "awsv4",
                    vec![
                        ("accessKey", access_key_id),
                        ("secretKey", secret_access_key),
                        ("sessionToken", session_token),
                        ("service", service),
                        ("region", region),
                    ],
                )
            }
            Auth::Wsse { .. } => {
                self.report.add(
                    Level::Lost,
                    "WSSE auth is left out: the format has no such auth.",
                    at,
                );
                obj(vec![("type", s("noauth"))])
            }
            Auth::OAuth2 { fields } => typed("oauth2", oauth2(fields)),
            Auth::Unknown { mode, fields } => typed(
                mode,
                fields
                    .iter()
                    .map(|f| (f.name.as_str(), f.value.as_str()))
                    .collect(),
            ),
        })
    }
}

impl Tree {
    /// A file path whole, against `root`.
    pub(super) fn file_path_in(root: &Path, path: &Path) -> String {
        if path.is_absolute() || path.to_string_lossy().contains("{{") {
            path.to_string_lossy().into_owned()
        } else {
            root.join(path).to_string_lossy().into_owned()
        }
    }
}

/// OAuth 2.0 settings under the format's names.
fn oauth2(fields: &[KeyValue]) -> Vec<(&'static str, &str)> {
    const NAMES: [(&str, &str); 12] = [
        ("grant_type", "grant_type"),
        ("access_token_url", "accessTokenUrl"),
        ("authorization_url", "authUrl"),
        ("callback_url", "redirect_uri"),
        ("client_id", "clientId"),
        ("client_secret", "clientSecret"),
        ("scope", "scope"),
        ("state", "state"),
        ("username", "username"),
        ("password", "password"),
        ("credentials_placement", "client_authentication"),
        ("token_header_prefix", "headerPrefix"),
    ];
    let get = |name: &str| {
        fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_str())
    };
    let pkce = get("pkce") == Some("true");
    let mut out = Vec::new();
    for (ours, theirs) in NAMES {
        let Some(value) = get(ours) else { continue };
        let value = match (ours, value) {
            ("grant_type", "authorization_code") if pkce => "authorization_code_with_pkce",
            ("grant_type", "password") => "password_credentials",
            ("credentials_placement", "basic_auth_header") => "header",
            _ => value,
        };
        out.push((theirs, value));
    }
    out
}

/// `outer` headers with `inner` ones added, an inner one replacing an
/// outer one of the same name.
fn with_headers(outer: &[KeyValue], inner: &[KeyValue]) -> Vec<KeyValue> {
    let mut out: Vec<KeyValue> = outer
        .iter()
        .filter(|o| !inner.iter().any(|i| i.name.eq_ignore_ascii_case(&o.name)))
        .cloned()
        .collect();
    out.extend(inner.iter().cloned());
    out
}

fn pair(pair: &KeyValue) -> Value {
    let mut out = obj(vec![("key", s(&pair.name)), ("value", s(&pair.value))]);
    if !pair.enabled {
        push(&mut out, "disabled", b(true));
    }
    push_about(&mut out, &pair.about);
    out
}

fn set_content_type(headers: &mut Vec<KeyValue>, value: &str) {
    if !headers
        .iter()
        .any(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
    {
        headers.push(KeyValue::new("Content-Type", value));
    }
}

/// The URL as an object: the text as written, its parts, the query list
/// and the path's variables.
fn url(request: &Request) -> Value {
    let raw = &request.url;
    let base = raw.split(['?', '#']).next().unwrap_or_default();
    let mut out = obj(vec![("raw", s(raw))]);
    let (protocol, rest) = match base.split_once("://") {
        Some((protocol, rest)) => (Some(protocol), rest),
        None => (None, base),
    };
    if let Some(protocol) = protocol {
        push(&mut out, "protocol", s(protocol));
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !authority.is_empty() {
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
                (host, Some(port))
            }
            _ => (authority, None),
        };
        let host: Vec<Value> = if protocol.is_some() {
            host.split('.').map(s).collect()
        } else {
            vec![s(host)]
        };
        push(&mut out, "host", arr(host));
        if let Some(port) = port {
            push(&mut out, "port", s(port));
        }
    }
    if !path.is_empty() {
        push(&mut out, "path", arr(path.split('/').map(s).collect()));
    }
    if !request.query.is_empty() {
        push(
            &mut out,
            "query",
            arr(request.query.iter().map(pair).collect()),
        );
    }
    if !request.path_params.is_empty() {
        push(
            &mut out,
            "variable",
            arr(request.path_params.iter().map(pair).collect()),
        );
    }
    out
}
