//! OpenAPI 3.0 and 3.1, and Swagger 2.0, in JSON or YAML.
//!
//! Each operation becomes a request, in a folder per tag (its first one),
//! or per first path segment when it has none. Paths go under
//! `{{baseUrl}}`, with `{id}` written as Butter's `:id`. Parameters get
//! their example, default or first allowed value; optional query and
//! header parameters are kept turned off. Bodies come from examples, or are
//! made from the schema. Each server becomes an environment with its
//! `baseUrl` and the server's variables; the security schemes become the
//! collection's auth (or a request's, where an operation says otherwise),
//! with credentials as secret variables of every environment.
//!
//! Only `$ref`s inside the file are followed. Others are reported, never
//! fetched.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::convert::{self, pair, place};
use super::structured::Value;
use super::{Import, ImportError, Item, Level, Report, Source};
use crate::body_fields::{self, Field};
use crate::model::{
    About, ApiKeyPlacement, Auth, Body, ContentKind, Defaults, Environment, Example,
    ExampleRequest, ExampleResponse, FormPart, KeyValue, Method, PartValue, Request, Variable,
};
use crate::specification::{self, Fitting};

mod believable;
pub(crate) mod outline;

use believable::Place;

/// How deep a schema is followed when making an example from it.
const MAX_DEPTH: usize = 8;
/// How many items a list in an answer has, unless it is in another one.
const ITEMS: usize = 2;
/// The most it has, whatever its schema asks for.
const MOST_ITEMS: usize = 20;
/// The longest text that is made up to be long enough.
const MOST_LETTERS: usize = 10_000;
/// How many `$ref`s in a row are followed before giving up on a loop.
const MAX_HOPS: usize = 32;

const METHODS: [(&str, Method); 8] = [
    ("get", Method::Get),
    ("put", Method::Put),
    ("post", Method::Post),
    ("delete", Method::Delete),
    ("options", Method::Options),
    ("head", Method::Head),
    ("patch", Method::Patch),
    ("trace", Method::Trace),
];

/// Which version `value` is, if it is an API description.
pub(super) fn classify(value: &Value) -> Option<Source> {
    let (text, swagger) = match (value.str("openapi"), value.get("swagger")) {
        (Some(v), _) => (v.to_owned(), false),
        (None, v) if !v.is_null() => (v.as_text(), true),
        _ => return None,
    };
    let mut parts = text.split('.').map(|p| p.parse::<u8>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let known = if swagger { major == 2 } else { major == 3 };
    (known && !(value.get("paths").is_null() && value.get("webhooks").is_null()))
        .then_some(Source::OpenApi { major, minor })
}

/// An API description that can't be read, by the version it names near
/// its start: `openapi: 3.1.0`, `"swagger": "2.0"`.
pub(super) fn sniff(text: &str) -> Option<Source> {
    let head: String = text.chars().take(4096).collect();
    for line in head.lines() {
        let line = line.trim().trim_start_matches('{').trim();
        for (key, swagger) in [("openapi", false), ("swagger", true)] {
            let Some(rest) = line
                .strip_prefix(key)
                .or_else(|| line.strip_prefix(&format!("\"{key}\"")))
            else {
                continue;
            };
            let Some(version) = rest.trim_start().strip_prefix(':') else {
                continue;
            };
            let version = version
                .trim()
                .trim_end_matches(',')
                .trim_matches(['"', '\'']);
            let mut parts = version.split('.').map(|p| p.parse::<u8>().ok());
            let (Some(Some(major)), Some(Some(minor))) = (parts.next(), parts.next()) else {
                continue;
            };
            if (swagger && major == 2) || (!swagger && major == 3) {
                return Some(Source::OpenApi { major, minor });
            }
        }
    }
    None
}

/// The key an operation is matched by when a description is imported again:
/// its method and the shape of its path, parameters left nameless, as in
/// `GET /users/{}`. Works on a request's URL too: a leading `{{baseUrl}}`
/// (or any one variable) and the query are left out.
pub fn operation_key(method: &str, url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let path = match path.strip_prefix("{{") {
        Some(rest) => rest.split_once("}}").map_or(path, |(_, p)| p),
        None => match path.find("://") {
            Some(i) => path[i + 3..].find('/').map_or("", |j| &path[i + 3 + j..]),
            None => path,
        },
    };
    let segments: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let param = s.starts_with(':')
                || (s.starts_with('{') && s.ends_with('}'))
                || (s.starts_with("{{") && s.ends_with("}}"));
            if param { "{}" } else { s }
        })
        .collect();
    format!("{} /{}", method.to_ascii_uppercase(), segments.join("/"))
}

pub(crate) fn read(root: &Value, source: Source) -> Result<Import, ImportError> {
    read_from(root, source, None)
}

/// As [`read`], for a description fetched from `address`.
pub(crate) fn read_from(
    root: &Value,
    source: Source,
    address: Option<&str>,
) -> Result<Import, ImportError> {
    let mut spec = Spec::new(root, source);
    spec.address = address.and_then(|address| url::Url::parse(address).ok());
    let info = root.get("info");
    let title = info
        .str("title")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let collection_place = title.clone().unwrap_or_else(|| "API".to_owned());
    let schemes = spec.schemes();
    let global = spec.requirement(root.get("security"), &schemes, &collection_place);
    let (auth, auth_header) = global.clone().unwrap_or((Auth::None, None));
    let items = spec.operations(&schemes, global.as_ref());
    if items.is_empty() {
        return Err(ImportError::Empty(source));
    }
    let mut docs = String::new();
    if let Some(version) = info.str("version").filter(|v| !v.trim().is_empty()) {
        let _ = write!(docs, "Version {}\n\n", version.trim());
    }
    docs.push_str(&info.text("description"));
    let defaults = Defaults {
        auth,
        headers: auth_header.into_iter().collect(),
        docs: convert::docs(&docs),
        ..Defaults::default()
    };
    let environments = spec.environments(title.as_deref());
    let mut import = Import::of_items(source, items, spec.report);
    import.name = title;
    import.defaults = Some(defaults);
    import.environments = environments;
    Ok(import)
}

/// What an operation answers, as the examples an import makes of it, each
/// with the code it is under: `200`, `4XX` or `default`.
pub(crate) fn answers(root: &Value, source: Source, operation: &Value) -> Vec<(String, Example)> {
    let mut spec = Spec::new(root, source);
    let (codes, examples) = spec.responses_by_code(operation, &Request::default(), "");
    codes.into_iter().zip(examples).collect()
}

/// Auth, and a header that carries what auth can't (an API key in a
/// cookie).
type Security = (Auth, Option<KeyValue>);

struct Spec<'a> {
    root: &'a Value,
    swagger: bool,
    fitting: Fitting<'a>,
    report: Report,
    /// Variables the auth fills in: secret, set per environment.
    credentials: Vec<String>,
    /// While responses are read: samples have what only the server sets.
    answering: bool,
    /// What is known of the value being made, while responses are read.
    place: Place,
    /// The fields of the body of the operation being read.
    fields: Vec<Field>,
    /// Where the description was fetched from.
    address: Option<url::Url>,
    /// For an outline that is compared: how much of a body to list.
    within: Option<outline::Within>,
    /// What each `$ref` followed so far points at.
    followed: HashMap<&'a str, &'a Value>,
}

impl<'a> Spec<'a> {
    fn new(root: &'a Value, source: Source) -> Self {
        Self {
            root,
            swagger: matches!(source, Source::OpenApi { major: 2, .. }),
            fitting: Fitting::new(root, source),
            report: Report::default(),
            credentials: Vec::new(),
            answering: false,
            place: Place::default(),
            fields: Vec::new(),
            address: None,
            within: None,
            followed: HashMap::new(),
        }
    }

    /// Follows `$ref`s to what they point at. A reference outside the file,
    /// or one that leads nowhere, is noted and reads as null.
    fn resolve(&mut self, mut value: &'a Value, at: &str) -> &'a Value {
        for _ in 0..MAX_HOPS {
            let Some(target) = value.str("$ref") else {
                return value;
            };
            if let Some(found) = self.followed.get(target) {
                value = found;
                continue;
            }
            let Some(pointer) = target.strip_prefix('#') else {
                self.report.add(
                    Level::Lost,
                    format!("{target} is in another file, which Butter doesn't fetch; what it describes is left out."),
                    at,
                );
                return &NULL;
            };
            let Some(found) = self.pointer(pointer) else {
                self.report.add(
                    Level::Lost,
                    format!(
                        "{target} points at nothing in the file; what it describes is left out."
                    ),
                    at,
                );
                return &NULL;
            };
            self.followed.insert(target, found);
            value = found;
        }
        &NULL
    }

    /// A JSON pointer such as `/components/schemas/User`.
    fn pointer(&self, pointer: &str) -> Option<&'a Value> {
        let mut value = self.root;
        for part in pointer.split('/').filter(|p| !p.is_empty()) {
            let part = part.replace("~1", "/").replace("~0", "~");
            let part = percent_decode(&part);
            value = match value {
                Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
                Value::Object(_) => {
                    let found = value.get(&part);
                    if found.is_null() && !value.entries().iter().any(|(k, _)| *k == part) {
                        return None;
                    }
                    found
                }
                _ => return None,
            };
        }
        Some(value)
    }

    /// The security schemes, by name.
    fn schemes(&mut self) -> Vec<(String, &'a Value)> {
        let defined = if self.swagger {
            self.root.get("securityDefinitions")
        } else {
            self.root.get("components").get("securitySchemes")
        };
        let mut out = Vec::new();
        for (name, scheme) in defined.entries() {
            let scheme = self.resolve(scheme, name);
            out.push((name.clone(), scheme));
        }
        out
    }

    /// The auth a `security` list asks for: its first alternative. `None`
    /// when there is no such list; `Auth::None` when it is empty.
    fn requirement(
        &mut self,
        security: &'a Value,
        schemes: &[(String, &'a Value)],
        at: &str,
    ) -> Option<Security> {
        let alternatives = security.as_array()?;
        let Some(first) = alternatives.first() else {
            return Some((Auth::None, None));
        };
        let entries = first.entries();
        let Some((name, scopes)) = entries.first() else {
            // `{}`: no auth is one of the choices.
            return Some((Auth::None, None));
        };
        if entries.len() > 1 {
            let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
            self.report.add(
                Level::Lost,
                format!(
                    "Several security schemes are needed together ({}); only {name} is used.",
                    names.join(", ")
                ),
                at,
            );
        }
        let Some((_, scheme)) = schemes.iter().find(|(n, _)| n == name) else {
            self.report.add(
                Level::Lost,
                format!("The security scheme {name} isn't defined, so no auth is set."),
                at,
            );
            return Some((Auth::None, None));
        };
        let scopes: Vec<String> = scopes
            .as_array()
            .unwrap_or_default()
            .iter()
            .map(Value::as_text)
            .collect();
        Some(self.scheme(name, scheme, &scopes, at))
    }

    fn credential(&mut self, name: &str) -> String {
        if !self.credentials.iter().any(|c| c == name) {
            self.credentials.push(name.to_owned());
        }
        format!("{{{{{name}}}}}")
    }

    fn scheme(&mut self, name: &str, scheme: &Value, scopes: &[String], at: &str) -> Security {
        let kind = scheme.text("type");
        let http = |s: &str| scheme.text("scheme").eq_ignore_ascii_case(s);
        match kind.as_str() {
            "basic" => self.basic(),
            "http" if http("basic") => self.basic(),
            "http" if http("bearer") => (
                Auth::Bearer {
                    token: self.credential("token"),
                },
                None,
            ),
            "http" if http("digest") => (
                Auth::Digest {
                    username: self.credential("username"),
                    password: self.credential("password"),
                },
                None,
            ),
            "apiKey" => {
                let key = scheme.text("name");
                let value = self.credential(&variable_name(name));
                match scheme.text("in").as_str() {
                    "query" => (
                        Auth::ApiKey {
                            key,
                            value,
                            placement: ApiKeyPlacement::Query,
                        },
                        None,
                    ),
                    "cookie" => {
                        self.report.add(
                            Level::Changed,
                            "An API key sent as a cookie is sent with a Cookie header.",
                            at,
                        );
                        (
                            Auth::None,
                            Some(pair("Cookie", format!("{key}={value}"), false)),
                        )
                    }
                    _ => (
                        Auth::ApiKey {
                            key,
                            value,
                            placement: ApiKeyPlacement::Header,
                        },
                        None,
                    ),
                }
            }
            "oauth2" => (self.oauth2(scheme, scopes, at), None),
            other => {
                let label = match other {
                    "openIdConnect" => "OpenID Connect".to_owned(),
                    "mutualTLS" => "Mutual TLS".to_owned(),
                    "http" => format!("HTTP {}", scheme.text("scheme")),
                    other => other.to_owned(),
                };
                let fields = scheme
                    .entries()
                    .iter()
                    .filter(|(k, v)| k != "type" && !v.is_object())
                    .map(|(k, v)| pair(k.clone(), v.as_text(), false))
                    .collect();
                let mode = if other.is_empty() { "unknown" } else { other };
                (
                    convert::unsupported_auth(mode, &label, fields, &mut self.report, at),
                    None,
                )
            }
        }
    }

    fn basic(&mut self) -> Security {
        (
            Auth::Basic {
                username: self.credential("username"),
                password: self.credential("password"),
            },
            None,
        )
    }

    fn oauth2(&mut self, scheme: &Value, scopes: &[String], at: &str) -> Auth {
        // 3.x: `flows` by grant; 2.0: one `flow` with its URLs beside it.
        let (grant, flow) = if self.swagger {
            let grant = match scheme.text("flow").as_str() {
                "application" => "client_credentials",
                "accessCode" => "authorization_code",
                "password" => "password",
                _ => "implicit",
            };
            (grant, scheme)
        } else {
            let flows = scheme.get("flows");
            let found = [
                ("authorizationCode", "authorization_code"),
                ("clientCredentials", "client_credentials"),
                ("password", "password"),
                ("implicit", "implicit"),
            ]
            .into_iter()
            .find(|(key, _)| flows.get(key).is_object());
            match found {
                Some((key, grant)) => (grant, flows.get(key)),
                None => ("authorization_code", &NULL),
            }
        };
        let mut fields = vec![pair("grant_type", grant, false)];
        for (theirs, ours) in [
            ("authorizationUrl", "authorization_url"),
            ("tokenUrl", "access_token_url"),
            ("refreshUrl", "refresh_token_url"),
        ] {
            let url = flow.text(theirs);
            if !url.is_empty() {
                fields.push(pair(ours, url, false));
            }
        }
        fields.push(pair("client_id", self.credential("clientId"), false));
        if grant != "implicit" {
            fields.push(pair(
                "client_secret",
                self.credential("clientSecret"),
                false,
            ));
        }
        if grant == "password" {
            fields.push(pair("username", self.credential("username"), false));
            fields.push(pair("password", self.credential("password"), false));
        }
        if !scopes.is_empty() {
            fields.push(pair("scope", scopes.join(" "), false));
        }
        convert::oauth2(fields, &mut self.report, at)
    }

    /// Every operation, in folders.
    fn operations(
        &mut self,
        schemes: &[(String, &'a Value)],
        global: Option<&Security>,
    ) -> Vec<Item> {
        // Folders in the order the description lists its tags, then as met.
        let mut folders: Vec<(String, String, Vec<Item>)> = self
            .root
            .array("tags")
            .iter()
            .filter_map(|t| {
                let name = t.str("name")?.trim().to_owned();
                (!name.is_empty()).then(|| (name, t.text("description"), Vec::new()))
            })
            .collect();
        let mut top = Vec::new();
        let mut noted_servers = false;
        for (path, item) in self.root.get("paths").entries() {
            let item = self.resolve(item, path);
            let shared = item.array("parameters");
            for (key, method) in METHODS {
                let op = item.get(key);
                if !op.is_object() {
                    continue;
                }
                let folder = folder_of(op, path);
                let name = op_name(op, method, path);
                let at = folder
                    .as_deref()
                    .map_or_else(|| name.clone(), |f| place(f, &name));
                if !noted_servers
                    && (!op.get("servers").is_null() || !item.get("servers").is_null())
                {
                    noted_servers = true;
                    self.report.add(
                        Level::Changed,
                        "Servers given for single paths or operations are left out: every request uses {{baseUrl}}.",
                        "",
                    );
                }
                let request = self.request(op, shared, path, method, name, schemes, global, &at);
                let examples = self.responses(op, &request, &at);
                let request = Item::Request(Box::new(request), examples);
                match folder {
                    Some(folder) => match folders.iter_mut().find(|(n, _, _)| *n == folder) {
                        Some((_, _, items)) => items.push(request),
                        None => folders.push((folder, String::new(), vec![request])),
                    },
                    None => top.push(request),
                }
            }
        }
        let mut items: Vec<Item> = folders
            .into_iter()
            .filter(|(_, _, items)| !items.is_empty())
            .map(|(name, description, items)| Item::Folder {
                name,
                defaults: Box::new(Defaults {
                    docs: convert::docs(&description),
                    ..convert::folder_defaults()
                }),
                items,
            })
            .collect();
        items.extend(top);
        items
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the parts of one operation, read together"
    )]
    fn request(
        &mut self,
        op: &'a Value,
        shared: &'a [Value],
        path: &str,
        method: Method,
        name: String,
        schemes: &[(String, &'a Value)],
        global: Option<&Security>,
        at: &str,
    ) -> Request {
        let params = self.parameters(shared, op.array("parameters"), at);
        let (url, mut path_params) = self.url(path, at);
        let mut query = Vec::new();
        let mut headers = Vec::new();
        let mut cookies = Vec::new();
        let mut cookies_about = Vec::new();
        let mut form = Vec::new();
        let mut body_param = None;
        for param in &params {
            let name = param.text("name");
            let required = param.is_true("required");
            match param.text("in").as_str() {
                "path" => {
                    let value = self.param_value(param, at);
                    let about = self.param_about(param, at);
                    if let Some(p) = path_params.iter_mut().find(|p| p.name == name) {
                        p.value = value;
                        p.about = about;
                    }
                }
                "query" => query.push(KeyValue {
                    about: self.param_about(param, at),
                    ..pair(&name, self.param_value(param, at), !required)
                }),
                "header" => {
                    // Set by Butter, from the body and the auth.
                    let set_by_butter = ["accept", "content-type", "authorization"]
                        .contains(&name.to_ascii_lowercase().as_str());
                    if !set_by_butter {
                        headers.push(KeyValue {
                            about: self.param_about(param, at),
                            ..pair(&name, self.param_value(param, at), !required)
                        });
                    }
                }
                "cookie" => {
                    cookies.push(format!("{name}={}", self.param_value(param, at)));
                    let about = self.param_about(param, at).as_text();
                    if !about.is_empty() {
                        cookies_about.push(format!("{name}: {about}"));
                    }
                }
                "body" => body_param = Some(*param),
                "formData" => form.push(*param),
                _ => {}
            }
        }
        if !cookies.is_empty() {
            headers.push(KeyValue {
                about: About {
                    description: cookies_about.join("\n"),
                    ..About::default()
                },
                ..pair("Cookie", cookies.join("; "), false)
            });
            self.report.add(
                Level::Changed,
                "Cookie parameters are sent in a Cookie header.",
                at,
            );
        }
        self.fields.clear();
        let body = if self.swagger {
            self.swagger_body(op, body_param, &form, &mut headers, at)
        } else {
            let body = self.resolve(op.get("requestBody"), at);
            self.body(body, &mut headers, at)
        };
        let (auth, auth_header) = match self.requirement(op.get("security"), schemes, at) {
            None => (Auth::Inherit, None),
            Some(own) if Some(&own) == global => (Auth::Inherit, None),
            Some(own) => own,
        };
        headers.extend(auth_header);
        let (url, query) = convert::url_and_query(&url, query);
        path_params = convert::path_params(&url, &path_params);
        let mut docs = op.text("description");
        let summary = op.text("summary");
        if docs.trim().is_empty() && summary.trim().trim_end_matches('.') != name {
            docs = summary;
        }
        if op.is_true("deprecated") {
            docs = format!("Deprecated.\n\n{docs}");
        }
        docs = body_fields::add(docs.trim(), &self.fields);
        let mut request = Request {
            name,
            method: Some(method),
            url,
            query,
            path_params,
            headers,
            body,
            auth,
            docs: convert::docs(&docs),
            ..Request::default()
        };
        convert::finish(&mut request, &mut self.report, at);
        request
    }

    /// The path's and the operation's parameters; the operation's replace
    /// the path's of the same name and place.
    fn parameters(&mut self, shared: &'a [Value], own: &'a [Value], at: &str) -> Vec<&'a Value> {
        let mut out: Vec<&'a Value> = Vec::new();
        for param in shared.iter().chain(own) {
            let param = self.resolve(param, at);
            if param.is_null() {
                continue;
            }
            let (name, place) = (param.text("name"), param.text("in"));
            out.retain(|p| !(p.text("name") == name && p.text("in") == place));
            out.push(param);
        }
        out
    }

    /// `{{baseUrl}}` and the path with `{id}` as `:id`. A parameter inside a
    /// segment, as in `{name}.json`, becomes the variable `{{name}}`.
    fn url(&mut self, path: &str, at: &str) -> (String, Vec<KeyValue>) {
        let mut params = Vec::new();
        let segments: Vec<String> = path
            .split('/')
            .map(|segment| {
                let whole = segment.starts_with('{')
                    && segment.ends_with('}')
                    && segment.matches('{').count() == 1;
                if whole {
                    let name = &segment[1..segment.len() - 1];
                    params.push(pair(name, "", false));
                    format!(":{name}")
                } else if segment.contains('{') {
                    self.report.add(
                        Level::Changed,
                        "A path parameter that is only part of a segment is written as a variable, such as {{name}}: give it a value in the environment.",
                        at,
                    );
                    segment.replace('{', "{{").replace('}', "}}")
                } else {
                    segment.to_owned()
                }
            })
            .collect();
        (format!("{{{{baseUrl}}}}{}", segments.join("/")), params)
    }

    fn param_about(&mut self, param: &'a Value, at: &str) -> About {
        let schema = if self.swagger {
            param
        } else {
            match param.get("content").entries().first() {
                Some((_, media)) => media.get("schema"),
                None => param.get("schema"),
            }
        };
        let mut about = self.about(schema, param.is_true("required"), at);
        let own = param.text("description");
        // A Swagger parameter is its own schema.
        if !self.swagger && !own.trim().is_empty() {
            let values = self.allowed(schema, 0, at);
            about.description = described(&own, &values);
        }
        worth_saying(about)
    }

    /// What a schema says a value is for.
    fn about(&mut self, schema: &'a Value, required: bool, at: &str) -> About {
        let mut text = schema.text("description");
        if text.trim().is_empty() {
            text = self.resolve(schema, at).text("description");
        }
        let values = self.allowed(schema, 0, at);
        About {
            description: described(&text, &values),
            kind: self.kind(schema, 0, at),
            required,
        }
    }

    /// The type of a schema's values in words, as [`About::kind`] has them.
    /// Empty when it doesn't say.
    fn kind(&mut self, schema: &'a Value, depth: usize, at: &str) -> String {
        let schema = self.resolve(schema, at);
        if depth > MAX_DEPTH || schema.is_null() {
            return String::new();
        }
        if is_binary(schema) {
            return "file".to_owned();
        }
        let mut kinds: Vec<String> = Vec::new();
        let mut add = |kind: String| {
            if !kind.is_empty() && kind != "null" && !kinds.contains(&kind) {
                kinds.push(kind);
            }
        };
        let given = match schema.get("type") {
            Value::Array(given) => given.iter().map(Value::as_text).collect(),
            Value::Null => Vec::new(),
            one => vec![one.as_text()],
        };
        for kind in given {
            add(match kind.as_str() {
                "array" => match self.kind(schema.get("items"), depth + 1, at) {
                    // "array of a or b" would read as "(array of a) or b".
                    item if item.is_empty() || item.contains(" or ") => kind,
                    item => format!("array of {item}"),
                },
                "string" => match schema.text("format") {
                    format
                        if !format.is_empty()
                            && format
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) =>
                    {
                        format!("string ({format})")
                    }
                    _ => kind,
                },
                "object" | "integer" | "number" | "boolean" | "null" => kind,
                _ => String::new(),
            });
        }
        if schema.get("type").is_null() {
            for choice in ["oneOf", "anyOf"] {
                for one in schema.array(choice) {
                    let kind = self.kind(one, depth + 1, at);
                    kind.split(" or ").for_each(|k| add(k.to_owned()));
                }
            }
            if !schema.get("properties").is_null() {
                add("object".to_owned());
            }
            for part in schema.array("allOf") {
                if let Some(kind) = Some(self.kind(part, depth + 1, at)).filter(|k| !k.is_empty()) {
                    add(kind);
                    break;
                }
            }
            if let Some(first) = schema.array("enum").iter().find(|v| !v.is_null()) {
                add(match first {
                    Value::String(_) => "string".to_owned(),
                    Value::Bool(_) => "boolean".to_owned(),
                    _ => String::new(),
                });
            }
        }
        kinds.join(" or ")
    }

    /// The only values a schema allows, or its list's items; empty when it
    /// allows any.
    fn allowed(&mut self, schema: &'a Value, depth: usize, at: &str) -> Vec<String> {
        let schema = self.resolve(schema, at);
        if depth > MAX_DEPTH || schema.is_null() {
            return Vec::new();
        }
        if !schema.get("const").is_null() {
            return vec![schema.text("const")];
        }
        let values = schema.array("enum");
        if !values.is_empty() {
            let values = values.iter().filter(|v| !v.is_null());
            return values.map(Value::as_text).collect();
        }
        for choice in ["oneOf", "anyOf", "allOf"] {
            let mut real = schema
                .array(choice)
                .iter()
                .filter(|s| s.str("type") != Some("null"));
            if let (Some(only), None) = (real.next(), real.next()) {
                return self.allowed(only, depth + 1, at);
            }
        }
        self.allowed(schema.get("items"), depth + 1, at)
    }

    /// The names of the properties an object schema requires.
    fn required(&mut self, schema: &'a Value, depth: usize, at: &str) -> Vec<String> {
        let schema = self.resolve(schema, at);
        let names = schema.array("required").iter().map(Value::as_text);
        let mut names: Vec<String> = names.collect();
        if depth < MAX_DEPTH {
            for part in schema.array("allOf") {
                names.extend(self.required(part, depth + 1, at));
            }
        }
        names
    }

    /// The fields of a form: those its schema has, then any others the
    /// example gives. One the example leaves out is turned off, except a
    /// file, which an example has no way to give.
    fn form_values(&mut self, schema: &'a Value, example: &Value, at: &str) -> Vec<FormField> {
        let required = self.required(schema, 0, at);
        let mut out = Vec::new();
        for (name, property) in self.properties_in(schema, &mut Vec::new(), at) {
            let about = self.about(property, required.contains(&name), at);
            let resolved = self.resolve(property, at);
            if resolved.is_true("readOnly") {
                continue;
            }
            let is_file = is_binary(resolved) || is_binary(self.resolve(resolved.get("items"), at));
            let value = example.entries().iter().find(|(n, _)| *n == name);
            out.push(FormField {
                enabled: is_file || value.is_some(),
                value: value.map_or_default(|(_, v)| form_text(v)),
                about: worth_saying(about),
                is_file,
                name,
            });
        }
        for (name, value) in example.entries() {
            if !out.iter().any(|f| f.name == *name) {
                out.push(FormField {
                    name: name.clone(),
                    value: form_text(value),
                    enabled: true,
                    about: About::default(),
                    is_file: false,
                });
            }
        }
        out
    }

    /// Notes the fields of a body for the request's docs, nested ones after
    /// the field they are in. A schema that holds itself stops at its first
    /// repeat.
    fn body_fields(
        &mut self,
        schema: &'a Value,
        place: &str,
        depth: usize,
        stack: &mut Vec<&'a str>,
        at: &str,
    ) {
        if let Some(target) = schema.str("$ref") {
            if !stack.contains(&target) {
                stack.push(target);
                let resolved = self.resolve(schema, at);
                self.body_fields(resolved, place, depth, stack, at);
                stack.pop();
            }
            return;
        }
        if depth > MAX_DEPTH || schema.is_null() {
            return;
        }
        for choice in ["oneOf", "anyOf"] {
            let real = |s: &&Value| s.str("type") != Some("null");
            if let Some(first) = schema.array(choice).iter().find(real) {
                return self.body_fields(first, place, depth + 1, stack, at);
            }
        }
        let items = schema.get("items");
        if !items.is_null() {
            return self.body_fields(items, &format!("{place}[]"), depth + 1, stack, at);
        }
        let required = self.required(schema, 0, at);
        for (name, property) in self.properties_in(schema, stack, at) {
            if self.resolve(property, at).is_true("readOnly") {
                continue;
            }
            let path = if place.is_empty() {
                name.clone()
            } else {
                format!("{place}.{name}")
            };
            let about = self.about(property, required.contains(&name), at);
            self.fields.push(Field {
                path: path.clone(),
                about,
            });
            self.body_fields(property, &path, depth + 1, stack, at);
        }
    }

    /// Notes the fields of a body of this media type, when they have no
    /// place of their own in the request.
    fn note_fields(&mut self, media: &str, schema: &'a Value, at: &str) {
        if !matches!(rank(media), 2 | 3) {
            self.body_fields(schema, "", 0, &mut Vec::new(), at);
        }
    }

    /// A parameter's example, default or first allowed value, as text.
    fn param_value(&mut self, param: &'a Value, at: &str) -> String {
        let schema = if self.swagger {
            param
        } else {
            self.resolve(param.get("schema"), at)
        };
        let mut candidates = vec![param.get("example"), param.get("x-example")];
        if let Some((_, first)) = param.get("examples").entries().first() {
            candidates.push(self.resolve(first, at).get("value"));
        }
        candidates.extend([
            schema.get("example"),
            schema.get("default"),
            schema.array("enum").first().unwrap_or(&NULL),
            schema.array("examples").first().unwrap_or(&NULL),
        ]);
        let value = candidates.into_iter().find(|v| !v.is_null());
        match value {
            Some(Value::Array(items)) => items
                .iter()
                .map(Value::as_text)
                .collect::<Vec<_>>()
                .join(","),
            Some(v) => v.as_text(),
            None => String::new(),
        }
    }

    /// An example for each response the operation describes, or for each
    /// example a response gives when it has several.
    fn responses(&mut self, op: &'a Value, request: &Request, at: &str) -> Vec<Example> {
        self.responses_by_code(op, request, at).1
    }

    /// [`Spec::responses`], and the code each is under, such as `4XX`.
    fn responses_by_code(
        &mut self,
        op: &'a Value,
        request: &Request,
        at: &str,
    ) -> (Vec<String>, Vec<Example>) {
        self.answering = true;
        let mut codes = Vec::new();
        let mut out = Vec::new();
        for (code, response) in op.get("responses").entries() {
            let response = self.resolve(response, at);
            if !response.is_object() {
                continue;
            }
            self.place.status = status_of(code);
            let (status, reason) = self.place.status.clone().unzip();
            let reason = reason.unwrap_or_default();
            let described = response.text("description");
            let mut headers = self.response_headers(response, at);
            let (media, bodies) = self.response_bodies(op, response, at);
            let content = media.as_deref().map_or_default(ContentKind::of_media);
            if let Some(media) = media {
                headers.retain(|h| !h.name.eq_ignore_ascii_case("content-type"));
                headers.insert(0, pair("Content-Type", media, false));
            }
            for (given, body, from_schema) in bodies {
                let (name, mut notes) = match given {
                    Some((name, notes)) => (name, notes),
                    None => response_name(&described, &reason, code),
                };
                if from_schema {
                    if !notes.is_empty() {
                        notes.push_str("\n\n");
                    }
                    notes.push_str("Made from the schema.");
                }
                codes.push(code.clone());
                out.push(Example {
                    name: super::free_name(&out, name),
                    description: Some(notes).filter(|n| !n.is_empty()),
                    request: ExampleRequest::of(request),
                    response: ExampleResponse {
                        status,
                        reason: reason.clone(),
                        headers: headers.clone(),
                        content: content.clone(),
                        body,
                    },
                });
            }
        }
        self.answering = false;
        (codes, out)
    }

    /// The headers a response describes, those it gives a value for.
    fn response_headers(&mut self, response: &'a Value, at: &str) -> Vec<KeyValue> {
        let mut out = Vec::new();
        for (name, header) in response.get("headers").entries() {
            let header = self.resolve(header, at);
            let value = self.param_value(header, at);
            if !value.is_empty() && !value.contains(['\r', '\n']) {
                out.push(pair(name, value, false));
            }
        }
        out
    }

    /// The preferred media type of a response and the bodies it gives.
    fn response_bodies(
        &mut self,
        op: &'a Value,
        response: &'a Value,
        at: &str,
    ) -> (Option<String>, Vec<GivenBody>) {
        let none = || vec![(None, String::new(), false)];
        if self.swagger {
            let schema = response.get("schema");
            let examples = response.get("examples").entries();
            let produces = op
                .get("produces")
                .as_array()
                .or_else(|| self.root.get("produces").as_array())
                .unwrap_or_default();
            if schema.is_null() && examples.is_empty() {
                return (None, none());
            }
            if let Some((media, value)) = examples.iter().min_by_key(|(m, _)| rank(m)) {
                return (Some(media.clone()), vec![(None, body_text(value), false)]);
            }
            let media = produces
                .iter()
                .map(Value::as_text)
                .min_by_key(|m| rank(m))
                .unwrap_or_else(|| "application/json".to_owned());
            let body = self.schema_body(&media, schema, at);
            return (Some(media), vec![(None, body.0, body.1)]);
        }
        let content = response.get("content").entries();
        let Some((media, spec)) = content.iter().min_by_key(|(m, _)| rank(m)) else {
            return (None, none());
        };
        let spec = self.resolve(spec, at);
        if !spec.get("example").is_null() {
            let body = body_text(spec.get("example"));
            return (Some(media.clone()), vec![(None, body, false)]);
        }
        let mut named = Vec::new();
        for (key, example) in spec.get("examples").entries() {
            let example = self.resolve(example, at);
            if example.get("value").is_null() {
                continue;
            }
            let given = |field: &str| one_line(&example.text(field));
            let name = Some(given("summary"))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| one_line(key));
            let notes = example.text("description").trim().to_owned();
            named.push((Some((name, notes)), body_text(example.get("value")), false));
        }
        if named.is_empty() {
            let (body, made) = self.schema_body(media, spec.get("schema"), at);
            named.push((None, body, made));
        }
        (Some(media.clone()), named)
    }

    /// A body made from a schema, when it is of a kind that can be, and
    /// whether it was.
    fn schema_body(&mut self, media: &str, schema: &'a Value, at: &str) -> (String, bool) {
        let whole = self.resolve(schema, at);
        if whole.is_null() || is_binary(whole) {
            return (String::new(), false);
        }
        let given = ["example", "default", "const"]
            .iter()
            .any(|key| !whole.get(key).is_null())
            || !whole.array("examples").is_empty();
        let json = ContentKind::of_media(media) == ContentKind::Json;
        if !json && !given {
            return (String::new(), false);
        }
        let sample = self.sample(schema, 0, at);
        if sample.is_null() {
            // The schema says nothing about it.
            return (String::new(), false);
        }
        let text = if json {
            sample.to_pretty_json()
        } else {
            body_text(&sample)
        };
        (text, !given)
    }

    /// An OpenAPI 3 request body: its preferred media type.
    fn body(&mut self, body: &'a Value, headers: &mut Vec<KeyValue>, at: &str) -> Body {
        let content = body.get("content").entries();
        if content.is_empty() {
            return Body::None;
        }
        let (media, spec) = content
            .iter()
            .min_by_key(|(m, _)| rank(m))
            .expect("content isn't empty");
        if content.len() > 1 {
            let others: Vec<&str> = content
                .iter()
                .map(|(m, _)| m.as_str())
                .filter(|m| m != media)
                .collect();
            self.report.add(
                Level::Skipped,
                format!(
                    "Other body types the operation takes are left out: {}.",
                    others.join(", ")
                ),
                at,
            );
        }
        let spec = self.resolve(spec, at);
        let raw = spec.get("schema");
        let schema = self.resolve(raw, at);
        let example = self.example_of(spec, raw, at);
        self.note_fields(media, raw, at);
        self.body_of(media, schema, &example, headers, at)
    }

    /// A media type's example, or one made from its schema.
    fn example_of(&mut self, spec: &'a Value, schema: &'a Value, at: &str) -> Value {
        if !spec.get("example").is_null() {
            return spec.get("example").clone();
        }
        if let Some((_, first)) = spec.get("examples").entries().first() {
            let first = self.resolve(first, at);
            if !first.get("value").is_null() {
                return first.get("value").clone();
            }
            if let Some(external) = first.str("externalValue") {
                self.report.add(
                    Level::Changed,
                    format!("The example at {external} isn't fetched; the body is made from the schema instead."),
                    at,
                );
            }
        }
        self.sample(schema, 0, at)
    }

    fn body_of(
        &mut self,
        media: &str,
        schema: &'a Value,
        example: &Value,
        headers: &mut Vec<KeyValue>,
        at: &str,
    ) -> Body {
        let lower = media.to_ascii_lowercase();
        let own_type = |headers: &mut Vec<KeyValue>| {
            if !headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("content-type"))
            {
                headers.push(pair("Content-Type", media, false));
            }
        };
        if lower == "application/json" || lower.ends_with("+json") || lower.contains("/json") {
            if lower != "application/json" {
                own_type(headers);
            }
            return Body::Json(example.to_pretty_json());
        }
        if lower == "application/x-www-form-urlencoded" {
            let given = self.form_values(schema, example, at);
            return Body::Form(
                given
                    .into_iter()
                    .map(|field| KeyValue {
                        about: field.about,
                        ..pair(field.name, field.value, !field.enabled)
                    })
                    .collect(),
            );
        }
        if lower == "multipart/form-data" {
            let given = self.form_values(schema, example, at);
            if given.iter().any(|field| field.is_file) {
                self.note_files(at);
            }
            let parts = given.into_iter().map(|field| FormPart {
                name: field.name,
                value: if field.is_file {
                    PartValue::Files(Vec::new())
                } else {
                    PartValue::Text(field.value)
                },
                content_type: None,
                enabled: field.enabled,
                about: field.about,
            });
            return Body::Multipart(parts.collect());
        }
        let text = match example {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_pretty_json(),
        };
        if lower.ends_with("/xml") || lower.ends_with("+xml") {
            if lower != "application/xml" {
                own_type(headers);
            }
            if text.is_empty() || !text.trim_start().starts_with('<') {
                self.report.add(
                    Level::Changed,
                    "The description has no XML example, so the XML body is left for you to write.",
                    at,
                );
                return Body::Xml(String::new());
            }
            return Body::Xml(text);
        }
        if is_binary(schema) || lower == "application/octet-stream" || lower.starts_with("image/") {
            self.report.add(
                Level::Changed,
                format!("The body is a file ({media}): choose it in the request's Body."),
                at,
            );
            own_type(headers);
            return Body::None;
        }
        if lower != "text/plain" {
            own_type(headers);
        }
        Body::Text(text)
    }

    fn note_files(&mut self, at: &str) {
        self.report.add(
            Level::Changed,
            "The form has file parts: choose the files to send.",
            at,
        );
    }

    /// A Swagger 2.0 body: the `body` parameter, or the form parameters.
    fn swagger_body(
        &mut self,
        op: &'a Value,
        body: Option<&'a Value>,
        form: &[&'a Value],
        headers: &mut Vec<KeyValue>,
        at: &str,
    ) -> Body {
        let consumes: Vec<String> = op
            .get("consumes")
            .as_array()
            .or_else(|| self.root.get("consumes").as_array())
            .unwrap_or_default()
            .iter()
            .map(|v| v.as_text().to_ascii_lowercase())
            .collect();
        if let Some(param) = body {
            let schema = self.resolve(param.get("schema"), at);
            let example = if param.get("x-example").is_null() {
                self.sample(param.get("schema"), 0, at)
            } else {
                param.get("x-example").clone()
            };
            let media = consumes
                .iter()
                .find(|m| m.contains("json"))
                .or_else(|| consumes.first())
                .cloned()
                .unwrap_or_else(|| "application/json".to_owned());
            self.note_fields(&media, param.get("schema"), at);
            return self.body_of(&media, schema, &example, headers, at);
        }
        if form.is_empty() {
            return Body::None;
        }
        let multipart = form.iter().any(|p| p.str("type") == Some("file"))
            || consumes.iter().any(|m| m == "multipart/form-data");
        if multipart {
            let parts = form
                .iter()
                .map(|p| {
                    let file = p.str("type") == Some("file");
                    FormPart {
                        name: p.text("name"),
                        value: if file {
                            PartValue::Files(Vec::new())
                        } else {
                            PartValue::Text(self.param_value(p, at))
                        },
                        content_type: None,
                        enabled: true,
                        about: self.param_about(p, at),
                    }
                })
                .collect();
            if form.iter().any(|p| p.str("type") == Some("file")) {
                self.note_files(at);
            }
            Body::Multipart(parts)
        } else {
            Body::Form(
                form.iter()
                    .map(|p| KeyValue {
                        about: self.param_about(p, at),
                        ..pair(
                            p.text("name"),
                            self.param_value(p, at),
                            !p.is_true("required"),
                        )
                    })
                    .collect(),
            )
        }
    }

    /// The properties of an object schema, `allOf` parts included, as
    /// written: their `$ref`s are kept for [`Spec::sample_in`].
    fn properties_in(
        &mut self,
        schema: &'a Value,
        stack: &mut Vec<&'a str>,
        at: &str,
    ) -> Vec<(String, &'a Value)> {
        let schema = self.resolve(schema, at);
        let mut out: Vec<(String, &'a Value)> = Vec::new();
        for (name, property) in schema.get("properties").entries() {
            out.retain(|(n, _)| n != name);
            out.push((name.clone(), property));
        }
        for part in schema.array("allOf") {
            if let Some(target) = part.str("$ref") {
                if stack.contains(&target) {
                    continue;
                }
                stack.push(target);
            }
            for (name, property) in self.properties_in(part, stack, at) {
                out.retain(|(n, _)| *n != name);
                out.push((name, property));
            }
            if part.str("$ref").is_some() {
                stack.pop();
            }
        }
        out
    }

    /// An example value made from a schema: its own example, default or
    /// first allowed value when it has one, otherwise a value of its type.
    /// Properties only the server sets (`readOnly`) are left out.
    fn sample(&mut self, schema: &'a Value, depth: usize, at: &str) -> Value {
        let mut stack = Vec::new();
        self.sample_in(schema, depth, &mut stack, at)
    }

    /// [`Spec::sample`], with the `$ref`s being followed in `stack`: a
    /// schema that holds itself stops at its first repeat, as null.
    fn sample_in(
        &mut self,
        schema: &'a Value,
        depth: usize,
        stack: &mut Vec<&'a str>,
        at: &str,
    ) -> Value {
        if let Some(target) = schema.str("$ref") {
            if stack.contains(&target) {
                return Value::Null;
            }
            stack.push(target);
            let resolved = self.resolve(schema, at);
            let name = target.rsplit('/').next().unwrap_or_default().to_owned();
            let before = std::mem::replace(&mut self.place.schema, name);
            let value = self.sample_in(resolved, depth, stack, at);
            self.place.schema = before;
            stack.pop();
            return value;
        }
        if depth > MAX_DEPTH || schema.is_null() {
            return Value::Null;
        }
        for given in ["example", "default", "const"] {
            if !schema.get(given).is_null() {
                return schema.get(given).clone();
            }
        }
        for given in ["examples", "enum"] {
            let given = schema.array(given);
            if !given.is_empty() {
                // The items of a list aren't all the same.
                return given[self.place.nth % given.len()].clone();
            }
        }
        for choice in ["oneOf", "anyOf"] {
            let choices = schema.array(choice);
            let first = choices.iter().find(|c| c.str("type") != Some("null"));
            if let Some(first) = first.or(choices.first()) {
                return self.sample_in(first, depth + 1, stack, at);
            }
        }
        let kind = match schema.get("type") {
            Value::Array(kinds) => kinds
                .iter()
                .map(Value::as_text)
                .find(|k| k != "null")
                .unwrap_or_default(),
            other => other.as_text(),
        };
        let has_properties = !schema.get("properties").is_null() || !schema.get("allOf").is_null();
        match kind.as_str() {
            "object" | "" if has_properties => self.sample_object(schema, depth, stack, at),
            "object" => Value::Object(Vec::new()),
            "array" => self.sample_list(schema, depth, stack, at),
            "integer" | "number" if self.answering => {
                let numbers = believable::numbers(&self.place, kind == "integer");
                self.number(schema, numbers)
            }
            "integer" | "number" => Value::Number("0".to_owned()),
            "boolean" => Value::Bool(self.answering && believable::is_true(&self.place)),
            "string" if self.answering => {
                let texts = believable::texts(&self.place, &schema.text("format"));
                self.text(schema, texts)
            }
            "string" => Value::String(
                match schema.text("format").as_str() {
                    "date-time" => "2026-01-01T00:00:00Z",
                    "date" => "2026-01-01",
                    "time" => "00:00:00",
                    "email" => "user@example.com",
                    "uuid" => "00000000-0000-0000-0000-000000000000",
                    "uri" | "url" => "https://example.com",
                    "hostname" => "example.com",
                    "ipv4" => "192.0.2.1",
                    "ipv6" => "2001:db8::1",
                    "binary" | "byte" | "base64" | "password" => "",
                    _ => "string",
                }
                .to_owned(),
            ),
            _ => Value::Null,
        }
    }

    fn sample_object(
        &mut self,
        schema: &'a Value,
        depth: usize,
        stack: &mut Vec<&'a str>,
        at: &str,
    ) -> Value {
        let properties = self.properties_in(schema, stack, at);
        if properties.is_empty() {
            // Such as a `$ref` to an enum, with a description beside it.
            for part in schema.array("allOf") {
                let value = self.sample_in(part, depth + 1, stack, at);
                if !value.is_null() {
                    return value;
                }
            }
        }
        let inside = Place {
            owner: self.place.own_words(),
            name: String::new(),
            schema: String::new(),
            ..self.place.clone()
        };
        let outside = std::mem::replace(&mut self.place, inside);
        let mut entries = Vec::new();
        for (name, property) in &properties {
            // Set by the server, or only ever sent to it.
            let hidden = if self.answering {
                "writeOnly"
            } else {
                "readOnly"
            };
            if property.is_true(hidden) {
                continue;
            }
            self.place.name.clone_from(name);
            let value = self.sample_in(property, depth + 1, stack, at);
            // Left out: a schema holding itself, or one too deep.
            if !value.is_null() || is_nullable(property) {
                entries.push((name.clone(), value));
            }
        }
        self.place = outside;
        if self.answering {
            self.count_items(&properties, &mut entries, at);
        }
        Value::Object(entries)
    }

    /// Makes a total beside a list the number of its items.
    fn count_items(
        &mut self,
        properties: &[(String, &'a Value)],
        entries: &mut [(String, Value)],
        at: &str,
    ) {
        let lists: Vec<(String, usize)> = entries
            .iter()
            .filter_map(|(name, value)| Some((name.clone(), value.as_array()?.len())))
            .collect();
        for (name, value) in entries {
            let mut counted = lists
                .iter()
                .filter(|(list, _)| believable::counts(name, list));
            let (Some((_, count)), None) = (counted.next(), counted.next()) else {
                continue;
            };
            let property = properties.iter().find(|(n, _)| n == name);
            let schema = property.map_or(&Value::Null, |(_, p)| self.resolve(p, at));
            let given = ["example", "examples", "default", "const", "enum"];
            let count = Value::Number(count.to_string());
            if schema.str("type") == Some("integer")
                && given.iter().all(|key| schema.get(key).is_null())
                && self.fitting.fits(schema, &count)
            {
                *value = count;
            }
        }
    }

    fn sample_list(
        &mut self,
        schema: &'a Value,
        depth: usize,
        stack: &mut Vec<&'a str>,
        at: &str,
    ) -> Value {
        let items = schema.get("items");
        let size = |key: &str| schema.text(key).parse::<usize>().ok();
        let least = size("minItems").unwrap_or(0).min(MOST_ITEMS);
        let count = if self.answering {
            let usual = if self.place.listed { 1 } else { ITEMS };
            usual.max(least).min(size("maxItems").unwrap_or(usize::MAX))
        } else {
            1
        };
        let outside = self.place.clone();
        self.place.listed = true;
        let mut out: Vec<Value> = Vec::new();
        for i in 0..count {
            self.place.nth = outside.nth + i;
            let item = self.sample_in(items, depth + 1, stack, at);
            if item.is_null() {
                break;
            }
            // Its schema has only one to give.
            if out.len() < least || !out.contains(&item) {
                out.push(item);
            }
        }
        self.place = outside;
        Value::Array(out)
    }

    /// The first of `numbers` that the schema allows, or one near its
    /// limits.
    fn number(&mut self, schema: &'a Value, mut numbers: Vec<String>) -> Value {
        let limit = |key: &str| schema.text(key).parse::<f64>().ok();
        let step = limit("multipleOf").filter(|step| *step > 0.0);
        let low = limit("minimum").or(limit("exclusiveMinimum"));
        let high = limit("maximum").or(limit("exclusiveMaximum"));
        if step.is_some() || low.is_some() || high.is_some() {
            let by = step.unwrap_or(1.0);
            let nth = f64::from(u32::try_from(self.place.nth).unwrap_or(0));
            let from = low.map(|low| (low / by).ceil() * by);
            let to = high.map(|high| (high / by).floor() * by);
            let near = [
                from.map(|n| n + by * (nth + 1.0)),
                from.map(|n| n + by),
                from,
                to.map(|n| n - by * (nth + 1.0)),
                to.map(|n| n - by),
                to,
                low.zip(high).map(|(low, high)| f64::midpoint(low, high)),
                Some(by * (nth + 1.0)),
            ];
            numbers.extend(near.into_iter().flatten().map(|n| {
                let text = format!("{n:.6}");
                text.trim_end_matches('0').trim_end_matches('.').to_owned()
            }));
        }
        self.first_fitting(schema, numbers.into_iter().map(Value::Number))
    }

    /// The first of `texts` that the schema allows, or one made for its
    /// pattern or length.
    fn text(&mut self, schema: &'a Value, mut texts: Vec<String>) -> Value {
        let size = |key: &str| schema.text(key).parse::<usize>().ok();
        let (least, most) = (size("minLength"), size("maxLength"));
        if let Some(pattern) = schema.str("pattern") {
            let pattern = specification::ascii_classes(pattern);
            let least = least.unwrap_or(0);
            texts.extend(believable::matching(&pattern, least, self.place.nth));
        }
        let first = texts[0].clone();
        if let Some(most) = most {
            let cut: String = first.chars().take(most).collect();
            texts.extend([cut.trim_end().to_owned(), cut]);
        }
        if let Some(least) = least.filter(|least| (1..=MOST_LETTERS).contains(least)) {
            let filled = if first.is_empty() { "a" } else { &first };
            texts.push(filled.chars().cycle().take(least).collect());
        }
        self.first_fitting(schema, texts.into_iter().map(Value::String))
    }

    /// The first value the schema has nothing against, or the first of all.
    fn first_fitting(&mut self, schema: &'a Value, values: impl Iterator<Item = Value>) -> Value {
        const LIMITS: [&str; 9] = [
            "pattern",
            "minLength",
            "maxLength",
            "minimum",
            "maximum",
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
            "not",
        ];
        let limited = LIMITS.iter().any(|key| !schema.get(key).is_null());
        let mut values = values.peekable();
        let first = values.peek().cloned().unwrap_or_default();
        if !limited {
            return first;
        }
        values
            .find(|value| self.fitting.fits(schema, value))
            .unwrap_or(first)
    }

    /// The addresses a Swagger description gives, one per scheme.
    fn swagger_servers(&mut self) -> Vec<String> {
        let mut servers = Vec::new();
        let host = self.root.text("host");
        let base = self.root.text("basePath");
        let schemes: Vec<String> = self
            .root
            .array("schemes")
            .iter()
            .map(Value::as_text)
            .collect();
        if host.is_empty() {
            if let Some(url) = self.published(&base) {
                servers.push(url);
            } else if !base.is_empty() {
                self.note_relative(&base);
                servers.push(base);
            }
        } else if schemes.is_empty() {
            servers.push(format!("https://{host}{base}"));
        } else {
            for scheme in schemes {
                servers.push(format!("{scheme}://{host}{base}"));
            }
        }
        servers
    }

    /// One environment per server, with `baseUrl`, the server's variables
    /// and the credentials the auth needs (secret, to fill in). One named
    /// after the API when there are no servers.
    fn environments(&mut self, title: Option<&str>) -> Vec<Environment> {
        let mut servers: Vec<(String, Vec<Variable>)> = Vec::new();
        if self.swagger {
            let urls = self.swagger_servers();
            let several = urls.len() > 1;
            for url in urls {
                let mut name = server_name(&url, title);
                if several {
                    let scheme = url.split_once("://").map_or("", |(s, _)| s);
                    name = format!("{name} ({scheme})");
                }
                servers.push((name, vec![variable("baseUrl", url, false)]));
            }
        } else {
            for server in self.root.array("servers") {
                let mut url = server.text("url");
                if url.is_empty() {
                    continue;
                }
                if !url.contains("://")
                    && !url.contains('{')
                    && let Some(whole) = self.published(&url)
                {
                    url = whole;
                }
                if !url.contains("://") && !url.starts_with('{') {
                    self.note_relative(&url);
                }
                let mut vars = Vec::new();
                for (name, var) in server.get("variables").entries() {
                    let value = if var.get("default").is_null() {
                        var.array("enum").first().map_or_default(Value::as_text)
                    } else {
                        var.text("default")
                    };
                    vars.push(variable(name, value, false));
                }
                let base = url.replace('{', "{{").replace('}', "}}");
                let name = server
                    .str("description")
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && d.chars().count() <= 40)
                    .map_or_else(|| server_name(&url, title), str::to_owned);
                servers.push((name, {
                    let mut all = vec![variable("baseUrl", base, false)];
                    all.extend(vars);
                    all
                }));
            }
        }
        if servers.is_empty()
            && let Some(url) = self.published("/")
        {
            // Without servers it is for where it is.
            let name = server_name(&url, title);
            servers.push((name, vec![variable("baseUrl", url, false)]));
        }
        if servers.is_empty() {
            self.report.add(
                Level::Changed,
                "The description names no server: set baseUrl in the environment to the API's address.",
                "",
            );
            let name = title.map_or_else(|| "Default".to_owned(), file_safe);
            servers.push((name, vec![variable("baseUrl", "", false)]));
        }
        let mut environments: Vec<Environment> = Vec::new();
        for (name, mut variables) in servers {
            variables.extend(self.credentials.iter().map(|c| variable(c, "", true)));
            let mut name = file_safe(&name);
            let mut n = 2;
            while environments
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case(&name))
            {
                name = format!("{} {n}", file_safe(&server_name_base(&name)));
                n += 1;
            }
            environments.push(Environment {
                name,
                color: None,
                variables,
            });
        }
        environments
    }

    /// `path` as a whole URL, for a description that was fetched.
    fn published(&self, path: &str) -> Option<String> {
        let whole = self.address.as_ref()?.join(path).ok()?;
        Some(whole.as_str().trim_end_matches('/').to_owned())
    }

    fn note_relative(&mut self, url: &str) {
        self.report.add(
            Level::Changed,
            format!("The server address {url} is relative to where the description is published: add the host to baseUrl."),
            "",
        );
    }
}

static NULL: Value = Value::Null;

fn variable(name: &str, value: impl Into<String>, secret: bool) -> Variable {
    Variable {
        name: name.to_owned(),
        value: value.into(),
        enabled: true,
        secret,
    }
}

/// The folder of an operation: its first tag, or else the first fixed part
/// of its path.
pub(crate) fn folder_of(op: &Value, path: &str) -> Option<String> {
    op.array("tags")
        .first()
        .map(|t| t.as_text().trim().to_owned())
        .filter(|t| !t.is_empty())
        .or_else(|| {
            path.split('/')
                .find(|s| !s.is_empty() && !s.starts_with('{'))
                .map(str::to_owned)
        })
}

/// An operation's name: its summary, its id, or its method and path.
pub(crate) fn op_name(op: &Value, method: Method, path: &str) -> String {
    let summary = op.text("summary");
    let summary = summary.trim().trim_end_matches('.');
    if !summary.is_empty() && summary.chars().count() <= 80 && !summary.contains('\n') {
        return summary.to_owned();
    }
    let id = op.text("operationId");
    if !id.trim().is_empty() {
        return id.trim().to_owned();
    }
    format!("{} {path}", method.as_str())
}

/// An environment name from a server URL: its host. A relative URL has
/// none: the API's title stands in.
fn server_name(url: &str, title: Option<&str>) -> String {
    let host = url
        .split_once("://")
        .map_or("", |(_, rest)| rest.split('/').next().unwrap_or_default());
    if host.is_empty() {
        title.unwrap_or("Default").to_owned()
    } else {
        host.to_owned()
    }
}

/// Whether a schema allows null, so a null example of it is kept.
/// The status a response is for, and its words. `2XX` stands for any such
/// status, and `default` for all others.
fn status_of(code: &str) -> Option<(u16, String)> {
    let status = code.to_ascii_uppercase().replace("XX", "00").parse().ok();
    let status = status.filter(|s| (100..1000).contains(s))?;
    Some((status, crate::http::status_reason(status).to_owned()))
}

fn is_nullable(schema: &Value) -> bool {
    schema.is_true("nullable")
        || schema
            .array("type")
            .iter()
            .any(|t| t.as_str() == Some("null"))
}

/// A name that was numbered, without its number.
fn server_name_base(name: &str) -> String {
    match name.rsplit_once(' ') {
        Some((base, n)) if n.parse::<u32>().is_ok() => base.to_owned(),
        _ => name.to_owned(),
    }
}

/// A name a file can have: characters some systems can't hold become `-`.
fn file_safe(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim().trim_start_matches('.').to_owned();
    if safe.is_empty() {
        "Default".to_owned()
    } else {
        safe
    }
}

/// A scheme name as a variable name.
fn variable_name(scheme: &str) -> String {
    let name: String = scheme
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() {
        "apiKey".to_owned()
    } else {
        name
    }
}

fn is_binary(schema: &Value) -> bool {
    matches!(schema.text("format").as_str(), "binary" | "base64")
        || schema.str("contentEncoding").is_some()
        || schema.str("type") == Some("file")
        || schema.str("contentMediaType") == Some("application/octet-stream")
}

/// A description, with the values allowed after it.
fn described(text: &str, values: &[String]) -> String {
    let list: Vec<String> = values.iter().map(|v| format!("`{v}`")).collect();
    let values = match list.as_slice() {
        [] => String::new(),
        [only] => format!("Always {only}."),
        list => format!("One of {}.", list.join(", ")),
    };
    let text = text.trim();
    match (text.is_empty(), values.is_empty()) {
        (true, _) => values,
        (_, true) => text.to_owned(),
        _ if text.ends_with(['.', '!', '?', ':']) => format!("{text} {values}"),
        _ => format!("{text}. {values}"),
    }
}

/// Nothing, for a value known only to be text: all of them are sent as text.
fn worth_saying(about: About) -> About {
    if about.kind == "string" && !about.required && about.description.is_empty() {
        About::default()
    } else {
        about
    }
}

struct FormField {
    name: String,
    value: String,
    enabled: bool,
    about: About,
    is_file: bool,
}

/// A form field's value as text: scalars as they are, lists joined.
fn form_text(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .map(Value::as_text)
            .collect::<Vec<_>>()
            .join(","),
        other => other.as_text(),
    }
}

fn percent_decode(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
            && let Ok(b) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A body a response gives: its example's name and description when it has
/// them, the text, and whether it was made from a schema.
type GivenBody = (Option<(String, String)>, String, bool);

/// Which of several media types to take, the lowest first.
fn rank(media: &str) -> u8 {
    let media = media.to_ascii_lowercase();
    if media == "application/json" {
        0
    } else if media.ends_with("+json") || media.contains("/json") {
        1
    } else if media == "application/x-www-form-urlencoded" {
        2
    } else if media == "multipart/form-data" {
        3
    } else if media.ends_with("/xml") || media.ends_with("+xml") {
        4
    } else if media.starts_with("text/") {
        5
    } else {
        6
    }
}

/// An example body as text: text as it is, anything else as JSON.
fn body_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_pretty_json(),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A name for a response without one: its description when that is short,
/// otherwise the words for its status, and the description to keep.
fn response_name(described: &str, reason: &str, code: &str) -> (String, String) {
    const LONGEST: usize = 60;
    let described = described.trim();
    let line = one_line(described);
    let line = line.trim_end_matches('.');
    if !line.is_empty() && line.chars().count() <= LONGEST {
        return (line.to_owned(), String::new());
    }
    let name = match (reason, code) {
        ("", "default") => "Default response".to_owned(),
        ("", code) => format!("Status {code}"),
        (reason, _) => reason.to_owned(),
    };
    (name, described.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_are_matched_by_method_and_path_shape() {
        assert_eq!(operation_key("get", "/users/{id}"), "GET /users/{}");
        assert_eq!(
            operation_key("GET", "{{baseUrl}}/users/:userId?x=1"),
            "GET /users/{}"
        );
        assert_eq!(
            operation_key("post", "https://api.test/v1/orders"),
            "POST /v1/orders"
        );
        assert_eq!(operation_key("get", "{{baseUrl}}"), "GET /");
    }

    #[test]
    fn pointers_decode_escapes() {
        assert_eq!(percent_decode("a%7Bb%7D"), "a{b}");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(file_safe(" a/b: c "), "a-b- c");
        assert_eq!(
            server_name("https://api.example.test/v1/", None),
            "api.example.test"
        );
        assert_eq!(server_name("/v1", Some("Pets")), "Pets");
    }
}
