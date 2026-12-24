//! An OpenAPI 3.1 description, in YAML or JSON.
//!
//! Each request becomes an operation, tagged with its top-level folder.
//! The variable most URLs start with, such as `{{baseUrl}}`, becomes the
//! servers: one for each environment that gives it a value. Path, query,
//! header and cookie parameters keep the request's values as examples;
//! bodies are given as examples too, and form fields as properties. Auth
//! becomes security schemes, without credentials. What a description can't
//! hold, such as scripts, is reported.

use std::collections::BTreeMap;

use super::build::{arr, obj, push, s};
use super::schema;
use super::{Tree, place, script_text};
use crate::body_fields;
use crate::import::structured::Value;
use crate::import::{Item, Level, Report};
use crate::model::{
    About, ApiKeyPlacement, Auth, Body, ContentKind, Defaults, Environment, Example, FormPart,
    KeyValue, Method, PartValue, Request,
};

pub(super) fn write(tree: &mut Tree, json: bool) -> String {
    let mut writer = Writer {
        report: std::mem::take(&mut tree.report),
        base: base_variable(&tree.items),
        schemes: Vec::new(),
        paths: Vec::new(),
        tags: Vec::new(),
        credentials: false,
        nested: false,
        accept: false,
    };
    let root_auth = tree.defaults.auth.clone();
    let root_security = writer.security(&root_auth, &tree.name);
    let lookup = Lookup {
        collection: &tree.defaults.vars_pre_request,
        environments: &tree.environments,
    };
    writer.note_settings(&tree.defaults, &tree.name, true);
    let scope = Scope {
        headers: tree.defaults.headers.clone(),
        auth: root_auth,
        tag: None,
    };
    writer.items(&tree.items, "", &scope, root_security.as_ref(), &lookup);
    let servers = writer.servers(&lookup);

    let mut info = obj(vec![("title", s(&tree.name)), ("version", s("1.0.0"))]);
    if let Some(docs) = tree
        .defaults
        .docs
        .as_deref()
        .filter(|d| !d.trim().is_empty())
    {
        push(&mut info, "description", s(docs.trim_end()));
    }
    let mut out = obj(vec![("openapi", s("3.1.0")), ("info", info)]);
    if !servers.is_empty() {
        push(&mut out, "servers", arr(servers));
    }
    if !writer.tags.is_empty() {
        let tags = writer
            .tags
            .iter()
            .map(|(name, docs)| {
                let mut tag = obj(vec![("name", s(name))]);
                if let Some(docs) = docs {
                    push(&mut tag, "description", s(docs));
                }
                tag
            })
            .collect();
        push(&mut out, "tags", arr(tags));
    }
    let paths = writer
        .paths
        .iter()
        .map(|(path, operations)| (path.clone(), Value::Object(operations.clone())))
        .collect();
    push(&mut out, "paths", Value::Object(paths));
    if !writer.schemes.is_empty() {
        push(
            &mut out,
            "components",
            obj(vec![(
                "securitySchemes",
                Value::Object(writer.schemes.clone()),
            )]),
        );
    }
    if let Some(security) = root_security {
        push(&mut out, "security", security);
    }
    if writer.credentials {
        writer.report.add(
            Level::Skipped,
            "Credentials are left out: a description gives the kind of auth, not its values.",
            "",
        );
    }
    if writer.accept {
        writer.report.add(
            Level::Skipped,
            "Accept headers are left out: a description says what comes back in its responses.",
            "",
        );
    }
    if writer.nested {
        writer.report.add(
            Level::Changed,
            "Folders inside folders are flattened: each request is tagged with its top-level folder.",
            "",
        );
    }
    tree.report = writer.report;
    if json {
        let mut text = out.to_pretty_json();
        text.push('\n');
        text
    } else {
        out.to_yaml()
    }
}

/// A server: the environment it comes from, its address, and the
/// address's variables with their values.
type Server = (Option<String>, String, Vec<(String, String)>);

/// What a request inherits from the folders it is in.
#[derive(Clone)]
struct Scope {
    headers: Vec<KeyValue>,
    auth: Auth,
    /// The top-level folder, which tags its requests.
    tag: Option<String>,
}

/// Where variable values come from: the collection, then environments.
struct Lookup<'a> {
    collection: &'a [KeyValue],
    environments: &'a [Environment],
}

impl Lookup<'_> {
    /// The first value given for `name`.
    fn value(&self, name: &str) -> Option<String> {
        self.environments
            .iter()
            .flat_map(|e| &e.variables)
            .filter(|v| v.enabled && v.name == name && !v.value.is_empty())
            .map(|v| v.value.clone())
            .chain(
                self.collection
                    .iter()
                    .filter(|v| v.enabled && v.name == name && !v.value.is_empty())
                    .map(|v| v.value.clone()),
            )
            .next()
    }
}

struct Writer {
    report: Report,
    /// The variable most URLs start with.
    base: Option<String>,
    schemes: Vec<(String, Value)>,
    /// Paths in order, each with its operations.
    paths: Vec<(String, Vec<(String, Value)>)>,
    /// Tags in order, with the folder's docs.
    tags: Vec<(String, Option<String>)>,
    /// Whether any auth had credentials, which are left out.
    credentials: bool,
    /// Whether folders were inside folders.
    nested: bool,
    /// Whether requests send an Accept header, which is left out.
    accept: bool,
}

impl Writer {
    fn items(
        &mut self,
        items: &[Item],
        parent: &str,
        scope: &Scope,
        root: Option<&Value>,
        lookup: &Lookup<'_>,
    ) {
        for item in items {
            match item {
                Item::Request(request, examples) => {
                    let at = place(parent, &request.name);
                    self.request(request, examples, &at, scope, root, lookup);
                }
                Item::Folder {
                    name,
                    defaults,
                    items,
                } => {
                    let at = place(parent, name);
                    let mut inner = scope.clone();
                    for header in &defaults.headers {
                        inner
                            .headers
                            .retain(|h| !h.name.eq_ignore_ascii_case(&header.name));
                        inner.headers.push(header.clone());
                    }
                    if defaults.auth != Auth::Inherit {
                        inner.auth = defaults.auth.clone();
                    }
                    if scope.tag.is_none() {
                        inner.tag = Some(name.clone());
                        let docs = defaults
                            .docs
                            .as_deref()
                            .map(str::trim)
                            .filter(|d| !d.is_empty())
                            .map(str::to_owned);
                        if !self.tags.iter().any(|(t, _)| t == name) {
                            self.tags.push((name.clone(), docs));
                        }
                    } else {
                        self.nested = true;
                    }
                    self.note_settings(defaults, &at, false);
                    self.items(items, &at, &inner, root, lookup);
                }
            }
        }
    }

    /// Notes the settings of a folder or the collection a description
    /// can't hold.
    fn note_settings(&mut self, defaults: &Defaults, at: &str, top: bool) {
        if [
            &defaults.script_pre_request,
            &defaults.script_post_response,
            &defaults.tests,
        ]
        .iter()
        .any(|s| script_text(s.as_ref()).is_some())
        {
            self.note_scripts(at);
        }
        if defaults.vars_pre_request.iter().any(|v| !v.name.is_empty()) {
            if top {
                self.report.add(
                    Level::Skipped,
                    "Collection variables are left out, except as values of server addresses.",
                    at,
                );
            } else {
                self.note_variables(at);
            }
        }
        if defaults
            .vars_post_response
            .iter()
            .any(|v| !v.name.is_empty())
        {
            self.report.add(
                Level::Lost,
                "Values captured from the response are left out: a description has no place for them.",
                at,
            );
        }
    }

    fn note_scripts(&mut self, at: &str) {
        self.report.add(
            Level::Lost,
            "Scripts and tests are left out: a description has no place for them.",
            at,
        );
    }

    fn note_variables(&mut self, at: &str) {
        self.report.add(
            Level::Lost,
            "Variables set on requests and folders are left out: a description has no place for them.",
            at,
        );
    }

    fn request(
        &mut self,
        request: &Request,
        examples: &[Example],
        at: &str,
        scope: &Scope,
        root: Option<&Value>,
        lookup: &Lookup<'_>,
    ) {
        let method = request.method.unwrap_or(Method::Get);
        if method == Method::Connect {
            self.report.add(
                Level::Lost,
                "CONNECT requests are left out: a description has no such operation.",
                at,
            );
            return;
        }
        let (server, path, templated) = self.split_url(&request.url, lookup);
        let key = method.as_str().to_ascii_lowercase();
        if self
            .paths
            .iter()
            .any(|(p, ops)| *p == path && ops.iter().any(|(m, _)| *m == key))
        {
            self.report.add(
                Level::Lost,
                format!(
                    "Another request is {} {path} too, and a description holds one operation for each: this one is left out.",
                    method.as_str()
                ),
                at,
            );
            return;
        }
        let mut op = obj(Vec::new());
        if let Some(tag) = &scope.tag {
            push(&mut op, "tags", arr(vec![s(tag)]));
        }
        push(&mut op, "summary", s(&request.name));
        let (docs, body_schema) = docs_and_fields(request);
        if !docs.is_empty() {
            push(&mut op, "description", s(docs));
        }
        if let Some(server) = server {
            push(&mut op, "servers", arr(vec![server]));
        }
        let mut headers = scope.headers.clone();
        for header in &request.headers {
            headers.retain(|h| !h.name.eq_ignore_ascii_case(&header.name));
            headers.push(header.clone());
        }
        let parameters = self.parameters(request, &templated, &headers, at);
        if !parameters.is_empty() {
            push(&mut op, "parameters", arr(parameters));
        }
        if let Some(body) = self.body(&request.body, body_schema, &headers, at) {
            push(&mut op, "requestBody", body);
        }
        if !examples.is_empty() {
            let responses = self.responses(examples, at);
            push(&mut op, "responses", responses);
        }
        let auth = if request.auth == Auth::Inherit {
            scope.auth.clone()
        } else {
            request.auth.clone()
        };
        let security = self.security(&auth, at);
        if security.as_ref() != root {
            push(
                &mut op,
                "security",
                security.unwrap_or_else(|| arr(Vec::new())),
            );
        }
        if [
            &request.script_pre_request,
            &request.script_post_response,
            &request.tests,
        ]
        .iter()
        .any(|s| script_text(s.as_ref()).is_some())
        {
            self.note_scripts(at);
        }
        if request.vars_pre_request.iter().any(|v| !v.name.is_empty()) {
            self.note_variables(at);
        }
        super::note_captures_and_assertions(request, &mut self.report, at);
        if !request.settings.is_empty() {
            let names: Vec<&str> = request.settings.iter().map(|s| s.name.as_str()).collect();
            self.report.add(
                Level::Skipped,
                format!("Request settings are left out ({}).", names.join(", ")),
                at,
            );
        }
        match self.paths.iter_mut().find(|(p, _)| *p == path) {
            Some((_, ops)) => ops.push((key, op)),
            None => self.paths.push((path, vec![(key, op)])),
        }
    }

    /// The examples as the operation's responses, together by status.
    fn responses(&mut self, examples: &[Example], at: &str) -> Value {
        let mut out: Vec<(String, Value)> = Vec::new();
        let mut codes: Vec<Option<u16>> = examples.iter().map(|e| e.response.status).collect();
        // `default` goes last.
        codes.sort_by_key(|code| code.unwrap_or(u16::MAX));
        codes.dedup();
        for code in codes {
            let group: Vec<&Example> = examples
                .iter()
                .filter(|e| e.response.status == code)
                .collect();
            let first = group[0];
            let description = match group.as_slice() {
                [_, _, ..] if !first.response.reason.is_empty() => &first.response.reason,
                // Without a body there is no example to describe.
                [only] if only.response.body.is_empty() => {
                    only.description.as_ref().unwrap_or(&only.name)
                }
                _ => &first.name,
            };
            let mut response = obj(vec![("description", s(description))]);
            let mut headers: Vec<(String, Value)> = Vec::new();
            let mut content: Vec<(String, Vec<(String, Value)>)> = Vec::new();
            for example in group {
                let given = &example.response;
                for header in given.headers.iter().filter(|h| h.enabled) {
                    let named = |name: &str| name.eq_ignore_ascii_case(&header.name);
                    if !named("content-type") && !headers.iter().any(|(n, _)| named(n)) {
                        let value = obj(vec![
                            ("schema", obj(vec![("type", s("string"))])),
                            ("example", s(&header.value)),
                        ]);
                        headers.push((header.name.clone(), value));
                    }
                }
                if given.body.is_empty() {
                    continue;
                }
                if given.content == ContentKind::Binary {
                    self.report.add(
                        Level::Lost,
                        "Example responses that aren't text are exported without their body.",
                        at,
                    );
                    continue;
                }
                let value = if given.content == ContentKind::Json {
                    self.json_example(&given.body, at)
                } else {
                    s(&given.body)
                };
                let mut entry = Vec::new();
                if let Some(description) = &example.description {
                    entry.push(("description", s(description)));
                }
                entry.push(("value", value));
                let entry = (example.name.clone(), obj(entry));
                match content.iter_mut().find(|(m, _)| m == given.media()) {
                    Some((_, entries)) => entries.push(entry),
                    None => content.push((given.media().to_owned(), vec![entry])),
                }
            }
            if !headers.is_empty() {
                push(&mut response, "headers", Value::Object(headers));
            }
            if !content.is_empty() {
                let content = content
                    .into_iter()
                    .map(|(media, entries)| {
                        (media, obj(vec![("examples", Value::Object(entries))]))
                    })
                    .collect();
                push(&mut response, "content", Value::Object(content));
            }
            let code = code.map_or_else(|| "default".to_owned(), |c| c.to_string());
            out.push((code, response));
        }
        Value::Object(out)
    }

    /// The URL's server, when it isn't one of the description's, its path
    /// with parameters as `{name}`, and the names that were variables.
    fn split_url(
        &mut self,
        url: &str,
        lookup: &Lookup<'_>,
    ) -> (Option<Value>, String, Vec<String>) {
        let url = url.split(['?', '#']).next().unwrap_or_default().trim();
        let (server, rest) = if let Some(after) = url.strip_prefix("{{") {
            match after.split_once("}}") {
                Some((name, rest)) => {
                    let name = name.trim();
                    if self.base.as_deref() == Some(name) {
                        (None, rest)
                    } else {
                        let default = lookup.value(name).unwrap_or_default();
                        (
                            Some(obj(vec![
                                ("url", s(format!("{{{name}}}"))),
                                (
                                    "variables",
                                    Value::Object(vec![(
                                        name.to_owned(),
                                        obj(vec![("default", s(default))]),
                                    )]),
                                ),
                            ])),
                            rest,
                        )
                    }
                }
                None => (None, url),
            }
        } else if let Some(i) = url.find("://") {
            let end = url[i + 3..].find('/').map_or(url.len(), |j| i + 3 + j);
            (Some(obj(vec![("url", s(&url[..end]))])), &url[end..])
        } else {
            (None, url)
        };
        let mut templated = Vec::new();
        let segments: Vec<String> = rest
            .split('/')
            .filter(|seg| !seg.is_empty())
            .map(|seg| {
                if let Some(name) = seg.strip_prefix(':') {
                    format!("{{{name}}}")
                } else if let Some(name) = seg
                    .strip_prefix("{{")
                    .and_then(|r| r.strip_suffix("}}"))
                    .map(str::trim)
                {
                    templated.push(name.to_owned());
                    format!("{{{name}}}")
                } else {
                    seg.to_owned()
                }
            })
            .collect();
        (server, format!("/{}", segments.join("/")), templated)
    }

    fn parameters(
        &mut self,
        request: &Request,
        templated: &[String],
        headers: &[KeyValue],
        at: &str,
    ) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        let mut seen: Vec<(String, &str)> = Vec::new();
        let mut param = |name: &str, place: &'static str, value: &str, about: &About| {
            let key = if place == "header" {
                name.to_ascii_lowercase()
            } else {
                name.to_owned()
            };
            if name.is_empty() || seen.contains(&(key.clone(), place)) {
                return;
            }
            seen.push((key, place));
            let mut p = obj(vec![("name", s(name)), ("in", s(place))]);
            if !about.description.is_empty() {
                push(&mut p, "description", s(&about.description));
            }
            if about.required || place == "path" {
                push(&mut p, "required", Value::Bool(true));
            }
            push(&mut p, "schema", schema::of_value(&about.kind));
            if !value.is_empty() {
                push(&mut p, "example", schema::example(value, &about.kind));
            }
            out.push(p);
        };
        let url = request.url.split(['?', '#']).next().unwrap_or_default();
        for segment in url.split('/') {
            if let Some(name) = segment.strip_prefix(':') {
                match request.path_params.iter().find(|p| p.name == name) {
                    Some(p) => param(name, "path", &p.value, &p.about),
                    None => param(name, "path", "", &About::default()),
                }
            }
        }
        for name in templated {
            param(name, "path", "", &About::default());
        }
        for pair in &request.query {
            param(&pair.name, "query", &pair.value, &pair.about);
        }
        let mut authorization = false;
        // One turned off is there when the API is known to take it.
        for header in headers.iter().filter(|h| h.enabled || !h.about.is_empty()) {
            let name = header.name.to_ascii_lowercase();
            match name.as_str() {
                "content-type" => {}
                "accept" | "authorization" | "cookie" if !header.enabled => {}
                "accept" => self.accept = true,
                "authorization" => authorization = true,
                "cookie" => {
                    for cookie in header.value.split(';') {
                        let (name, value) = cookie.split_once('=').unwrap_or((cookie, ""));
                        param(name.trim(), "cookie", value.trim(), &About::default());
                    }
                }
                _ => param(&header.name, "header", &header.value, &header.about),
            }
        }
        if authorization {
            self.report.add(
                Level::Lost,
                "An Authorization header written by hand is left out: a description gives auth as a security scheme.",
                at,
            );
        }
        out
    }

    fn body(
        &mut self,
        body: &Body,
        schema: Option<Value>,
        headers: &[KeyValue],
        at: &str,
    ) -> Option<Value> {
        let given = headers
            .iter()
            .rev()
            .find(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
            .map(|h| {
                h.value
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            })
            .filter(|t| !t.is_empty());
        let media = |default: &str| given.clone().unwrap_or_else(|| default.to_owned());
        let string = || obj(vec![("type", s("string"))]);
        let content = |media: String, schema: Option<Value>, example: Option<Value>| {
            let mut entry = obj(Vec::new());
            if let Some(schema) = schema {
                push(&mut entry, "schema", schema);
            }
            if let Some(example) = example {
                push(&mut entry, "example", example);
            }
            obj(vec![("content", Value::Object(vec![(media, entry)]))])
        };
        Some(match body {
            Body::None => return None,
            Body::Json(text) => {
                let example = self.json_example(text, at);
                content(media("application/json"), schema, Some(example))
            }
            Body::Text(text) => content(media("text/plain"), Some(string()), Some(s(text))),
            Body::Xml(text) => content(
                media("application/xml"),
                schema.or_else(|| Some(string())),
                Some(s(text)),
            ),
            Body::Sparql(text) => content(
                media("application/sparql-query"),
                Some(string()),
                Some(s(text)),
            ),
            Body::GraphQl { query, variables } => {
                let variables = if variables.trim().is_empty() {
                    Value::Null
                } else {
                    self.json_example(variables, at)
                };
                content(
                    media("application/json"),
                    None,
                    Some(obj(vec![("query", s(query)), ("variables", variables)])),
                )
            }
            Body::Form(pairs) => {
                let (schema, example) = form(pairs);
                content(
                    media("application/x-www-form-urlencoded"),
                    Some(schema),
                    Some(example),
                )
            }
            Body::Multipart(parts) => {
                let (body, encoding) = multipart(parts);
                let mut entry = body;
                if !encoding.is_empty() {
                    push(&mut entry, "encoding", Value::Object(encoding));
                }
                obj(vec![(
                    "content",
                    Value::Object(vec![(media("multipart/form-data"), entry)]),
                )])
            }
            Body::File(files) => {
                let chosen = files.iter().find(|f| f.enabled)?;
                self.report.add(
                    Level::Skipped,
                    "The file sent as the body is left out: the body is described as data of its type.",
                    at,
                );
                let given = chosen.content_type.clone();
                let media = given.unwrap_or_else(|| media("application/octet-stream"));
                content(media, Some(schema::of_value("file")), None)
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

    /// JSON text as an example value; as text, noted, when it isn't JSON.
    fn json_example(&mut self, text: &str, at: &str) -> Value {
        if let Ok(value) = serde_json::from_str::<Value>(text) {
            return value;
        }
        self.report.add(
            Level::Changed,
            "A JSON body that isn't valid JSON as written, such as one with variables outside strings, is given as text.",
            at,
        );
        s(text)
    }

    /// The security requirement for `auth`, adding its scheme; `None` for
    /// no auth, or auth a description can't hold (noted).
    fn security(&mut self, auth: &Auth, at: &str) -> Option<Value> {
        let has = |values: &[&String]| values.iter().any(|v| !v.trim().is_empty());
        let (name, scheme, scopes) = match auth {
            Auth::None | Auth::Inherit => return None,
            Auth::Basic { username, password } => {
                self.credentials |= has(&[username, password]);
                ("basicAuth", http("basic"), Vec::new())
            }
            Auth::Bearer { token } => {
                self.credentials |= has(&[token]);
                ("bearerAuth", http("bearer"), Vec::new())
            }
            Auth::Digest { username, password } => {
                self.credentials |= has(&[username, password]);
                ("digestAuth", http("digest"), Vec::new())
            }
            Auth::ApiKey {
                key,
                value,
                placement,
            } => {
                self.credentials |= has(&[value]);
                (
                    "apiKey",
                    obj(vec![
                        ("type", s("apiKey")),
                        (
                            "in",
                            s(match placement {
                                ApiKeyPlacement::Header => "header",
                                ApiKeyPlacement::Query => "query",
                            }),
                        ),
                        ("name", s(key)),
                    ]),
                    Vec::new(),
                )
            }
            Auth::OAuth2 { fields } => {
                let get = |name: &str| {
                    fields
                        .iter()
                        .find(|f| f.name == name)
                        .map_or(String::new(), |f| f.value.clone())
                };
                self.credentials |= has(&[&get("client_secret"), &get("password")]);
                let scopes: Vec<String> =
                    get("scope").split_whitespace().map(str::to_owned).collect();
                let scope_map =
                    Value::Object(scopes.iter().map(|sc| (sc.clone(), s(""))).collect());
                let (flow, mut fields_out) = match get("grant_type").as_str() {
                    "client_credentials" => ("clientCredentials", Vec::new()),
                    "password" => ("password", Vec::new()),
                    "implicit" => (
                        "implicit",
                        vec![("authorizationUrl", s(get("authorization_url")))],
                    ),
                    _ => (
                        "authorizationCode",
                        vec![("authorizationUrl", s(get("authorization_url")))],
                    ),
                };
                if flow != "implicit" {
                    fields_out.push(("tokenUrl", s(get("access_token_url"))));
                }
                fields_out.push(("scopes", scope_map));
                (
                    "oauth2",
                    obj(vec![
                        ("type", s("oauth2")),
                        ("flows", obj(vec![(flow, obj(fields_out))])),
                    ]),
                    scopes,
                )
            }
            Auth::Ntlm { .. } | Auth::Wsse { .. } | Auth::AwsV4 { .. } | Auth::Unknown { .. } => {
                let kind = match auth {
                    Auth::Ntlm { .. } => "NTLM".to_owned(),
                    Auth::Wsse { .. } => "WSSE".to_owned(),
                    Auth::AwsV4 { .. } => "AWS Signature".to_owned(),
                    Auth::Unknown { mode, .. } => format!("The {mode}"),
                    _ => unreachable!(),
                };
                self.report.add(
                    Level::Lost,
                    format!("{kind} auth is left out: a description has no such security scheme."),
                    at,
                );
                return None;
            }
        };
        let name = self.scheme_name(name, scheme);
        Some(arr(vec![Value::Object(vec![(
            name,
            arr(scopes.into_iter().map(s).collect()),
        )])]))
    }

    /// The name `scheme` goes by: `wanted`, or a numbered one when another
    /// scheme has that name.
    fn scheme_name(&mut self, wanted: &str, scheme: Value) -> String {
        let mut n = 1;
        loop {
            let name = if n == 1 {
                wanted.to_owned()
            } else {
                format!("{wanted}{n}")
            };
            match self.schemes.iter().find(|(k, _)| *k == name) {
                Some((_, existing)) if *existing == scheme => return name,
                Some(_) => n += 1,
                None => {
                    self.schemes.push((name.clone(), scheme));
                    return name;
                }
            }
        }
    }

    /// One server for each environment that gives the base variable a
    /// value, or the collection's value.
    fn servers(&mut self, lookup: &Lookup<'_>) -> Vec<Value> {
        let Some(base) = self.base.clone() else {
            return Vec::new();
        };
        let mut found: Vec<Server> = Vec::new();
        let collection = |name: &str| {
            lookup
                .collection
                .iter()
                .find(|v| v.enabled && v.name == name)
                .map(|v| v.value.clone())
        };
        for env in lookup.environments {
            let get = |name: &str| {
                env.variables
                    .iter()
                    .find(|v| v.enabled && v.name == name)
                    .map(|v| v.value.clone())
                    .or_else(|| collection(name))
            };
            if let Some(url) = get(&base).filter(|u| !u.trim().is_empty()) {
                let (url, vars) = server_url(&url, &get);
                if !found.iter().any(|(_, u, _)| *u == url) {
                    found.push((Some(env.name.clone()), url, vars));
                }
            }
        }
        if found.is_empty()
            && let Some(url) = collection(&base).filter(|u| !u.trim().is_empty())
        {
            let (url, vars) = server_url(&url, &collection);
            found.push((None, url, vars));
        }
        if found.is_empty() {
            self.report.add(
                Level::Changed,
                format!("No environment gives {{{{{base}}}}} a value, so the description names no server: paths are relative to wherever the API is."),
                "",
            );
        }
        found
            .into_iter()
            .map(|(name, url, vars)| {
                let mut server = obj(vec![("url", s(url))]);
                if let Some(name) = name {
                    push(&mut server, "description", s(name));
                }
                if !vars.is_empty() {
                    let vars = vars
                        .into_iter()
                        .map(|(n, d)| (n, obj(vec![("default", s(d))])))
                        .collect();
                    push(&mut server, "variables", Value::Object(vars));
                }
                server
            })
            .collect()
    }
}

/// A server URL with `{{name}}` as `{name}`, and the defaults of the names.
fn server_url(url: &str, get: &dyn Fn(&str) -> Option<String>) -> (String, Vec<(String, String)>) {
    let mut out = String::new();
    let mut vars = Vec::new();
    let mut rest = url.trim();
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let inner = &rest[start + 2..];
        let Some(end) = inner.find("}}") else {
            break;
        };
        let name = inner[..end].trim().to_owned();
        out.push('{');
        out.push_str(&name);
        out.push('}');
        if !vars.iter().any(|(n, _)| *n == name) {
            let value = get(&name).unwrap_or_default();
            vars.push((name, value));
        }
        rest = &inner[end + 2..];
    }
    out.push_str(rest);
    (out.trim_end_matches('/').to_owned(), vars)
}

fn http(scheme: &str) -> Value {
    obj(vec![("type", s("http")), ("scheme", s(scheme))])
}

/// A request's docs, and the schema of its body when they have a table of
/// its fields: the table goes back into the schema it came from.
fn docs_and_fields(request: &Request) -> (String, Option<Value>) {
    let docs = request.docs.as_deref().unwrap_or_default().trim();
    if matches!(request.body, Body::Json(_) | Body::Xml(_))
        && let Some((left, fields)) = body_fields::take(docs)
        && let Some(schema) = schema::of_fields(&fields)
    {
        return (left, Some(schema));
    }
    (docs.to_owned(), None)
}

/// A form's schema and example: every field a string, files binary. Only
/// turned-on fields are in the example.
fn form(fields: &[KeyValue]) -> (Value, Value) {
    let mut properties: Vec<(String, Value)> = Vec::new();
    let mut example: Vec<(String, Value)> = Vec::new();
    for field in fields {
        if field.name.is_empty() || properties.iter().any(|(n, _)| *n == field.name) {
            continue;
        }
        properties.push((
            field.name.clone(),
            schema::described(schema::of_value(&field.about.kind), &field.about),
        ));
        if field.enabled {
            example.push((
                field.name.clone(),
                schema::example(&field.value, &field.about.kind),
            ));
        }
    }
    let required = fields.iter().filter(|f| f.about.required).map(|f| &f.name);
    (schema::object(properties, required), Value::Object(example))
}

/// A multipart form's media entry (schema and example) and its encodings.
fn multipart(parts: &[FormPart]) -> (Value, Vec<(String, Value)>) {
    let binary = || schema::of_value("file");
    let mut properties: Vec<(String, Value)> = Vec::new();
    let mut example: Vec<(String, Value)> = Vec::new();
    let mut encoding: Vec<(String, Value)> = Vec::new();
    for part in parts {
        if part.name.is_empty() || properties.iter().any(|(n, _)| *n == part.name) {
            continue;
        }
        let schema = match &part.value {
            PartValue::Text(value) => {
                if part.enabled {
                    let value = schema::example(value, &part.about.kind);
                    example.push((part.name.clone(), value));
                }
                match part.about.kind.as_str() {
                    // It is text here, whatever the API takes.
                    "file" => schema::of_value(""),
                    kind => schema::of_value(kind),
                }
            }
            PartValue::Files(files) if files.len() > 1 => {
                obj(vec![("type", s("array")), ("items", binary())])
            }
            PartValue::Files(_) => binary(),
        };
        properties.push((part.name.clone(), schema::described(schema, &part.about)));
        if let Some(content_type) = &part.content_type {
            encoding.push((
                part.name.clone(),
                obj(vec![("contentType", s(content_type))]),
            ));
        }
    }
    let required = parts.iter().filter(|p| p.about.required).map(|p| &p.name);
    let mut entry = obj(vec![("schema", schema::object(properties, required))]);
    if !example.is_empty() {
        push(&mut entry, "example", Value::Object(example));
    }
    (entry, encoding)
}

/// The variable most request URLs start with, such as `baseUrl`.
fn base_variable(items: &[Item]) -> Option<String> {
    fn walk(items: &[Item], counts: &mut BTreeMap<String, (usize, usize)>, order: &mut usize) {
        for item in items {
            match item {
                Item::Request(request, _) => {
                    let Some(after) = request.url.trim().strip_prefix("{{") else {
                        continue;
                    };
                    let Some((name, _)) = after.split_once("}}") else {
                        continue;
                    };
                    *order += 1;
                    let entry = counts.entry(name.trim().to_owned()).or_insert((0, *order));
                    entry.0 += 1;
                }
                Item::Folder { items, .. } => walk(items, counts, order),
            }
        }
    }
    let mut counts = BTreeMap::new();
    walk(items, &mut counts, &mut 0);
    counts
        .into_iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then(b.1.1.cmp(&a.1.1)))
        .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_urls_take_variables() {
        let get = |name: &str| (name == "region").then(|| "eu".to_owned());
        assert_eq!(
            server_url("https://{{region}}.api.test/v1/", &get),
            (
                "https://{region}.api.test/v1".to_owned(),
                vec![("region".to_owned(), "eu".to_owned())]
            )
        );
    }

    #[test]
    fn the_most_used_leading_variable_is_the_base() {
        let request = |url: &str| {
            Item::Request(
                Box::new(Request {
                    url: url.into(),
                    ..Request::default()
                }),
                Vec::new(),
            )
        };
        let items = vec![
            request("{{auth}}/token"),
            Item::Folder {
                name: "F".into(),
                defaults: Box::default(),
                items: vec![request("{{baseUrl}}/a"), request("{{ baseUrl }}/b")],
            },
            request("https://x.test/c"),
        ];
        assert_eq!(base_variable(&items).as_deref(), Some("baseUrl"));
        assert_eq!(base_variable(&[]), None);
    }
}
