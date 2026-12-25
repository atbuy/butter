//! Workspace exports: version 4 (JSON or YAML) and version 5 (YAML).
//!
//! Version 4 is a flat list of resources, each naming its parent; version 5
//! nests folders' children inside them. Both are made into one tree first,
//! then converted alike.
//!
//! Variables live in environments: a base environment shared by all, which
//! becomes the collection's variables, and sub-environments to choose
//! between, which become Butter's environments. Folders can have their own.
//! Templates are written `{{ _.name }}` or `{{ name }}`; both become
//! `{{name}}`. Nested environment values are reached with dots
//! (`{{ _.auth.token }}`), so they become variables named `auth.token`.

use std::path::PathBuf;

use super::convert::{self, pair, place};
use super::structured::Value;
use super::{Import, ImportError, Item, Level, Report, Source};
use crate::model::{
    ApiKeyPlacement, Auth, Body, BodyFile, Defaults, Environment, FormPart, KeyValue, PartValue,
    Request, Variable,
};

/// What a node of the tree is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    Request,
    /// Something else that holds requests of its own, named for the report.
    Other(&'static str),
}

struct Node<'a> {
    value: &'a Value,
    kind: Kind,
    children: Vec<Node<'a>>,
}

/// The parts of an export, whichever version.
struct Parts<'a> {
    name: Option<String>,
    description: String,
    items: Vec<Node<'a>>,
    base: Option<&'a Value>,
    environments: Vec<&'a Value>,
    /// Things left out, for the report: (what, how many).
    left_out: Vec<(&'static str, usize)>,
}

pub(super) fn read(value: &Value, source: Source) -> Result<Import, ImportError> {
    let parts = match source {
        Source::Workspace { version: 4 } => v4(value),
        Source::Workspace { version: 5 } => v5(value),
        Source::Workspace { version } => {
            return Err(ImportError::Invalid {
                source,
                message: format!(
                    "version {version} exports can't be imported; export again as version 4 or 5"
                ),
            });
        }
        _ => unreachable!("only workspace exports come here"),
    };
    let mut reader = Reader {
        report: Report::default(),
    };
    for (what, count) in &parts.left_out {
        if *count > 0 {
            reader
                .report
                .add(Level::Skipped, format!("{what} are left out."), "");
        }
    }
    let items = reader.items(&parts.items, "");
    let mut defaults = Defaults::default();
    if let Some(base) = parts.base {
        defaults.vars_pre_request = reader
            .variables(base.get("data"), false, "")
            .into_iter()
            .map(|v| pair(v.name, v.value, !v.enabled))
            .collect();
    }
    defaults.docs = convert::docs(&parts.description);
    let environments = parts
        .environments
        .iter()
        .map(|env| Environment {
            name: env.text("name").trim().to_owned(),
            color: env.str("color").and_then(Environment::color_from),
            variables: reader.variables(env.get("data"), env.is_true("isPrivate"), ""),
        })
        .filter(|env| !env.name.is_empty())
        .collect();
    if items.is_empty() {
        return Err(ImportError::Empty(source));
    }
    let mut import = Import::of_items(source, items, reader.report);
    import.name = parts.name;
    import.defaults = Some(defaults);
    import.environments = environments;
    Ok(import)
}

/// Version 4: resources point at their parent by id.
fn v4(value: &Value) -> Parts<'_> {
    let resources = value.array("resources");
    let id = |v: &Value| v.text("_id");
    let children_of = |parent: &str| -> Vec<&Value> {
        let mut found: Vec<&Value> = resources
            .iter()
            .filter(|r| r.text("parentId") == parent)
            .collect();
        found.sort_by(|a, b| sort_key(a).total_cmp(&sort_key(b)));
        found
    };
    let workspaces: Vec<&Value> = resources
        .iter()
        .filter(|r| r.str("_type") == Some("workspace"))
        .collect();
    let mut items = Vec::new();
    let mut base = None;
    let mut environments = Vec::new();
    for workspace in &workspaces {
        let nodes: Vec<Node<'_>> = children_of(&id(workspace))
            .into_iter()
            .filter_map(|c| v4_tree(c, &children_of))
            .collect();
        if workspaces.len() > 1 {
            // Several workspaces: a folder for each.
            items.push(Node {
                value: workspace,
                kind: Kind::Folder,
                children: nodes,
            });
        } else {
            items = nodes;
        }
        for env in children_of(&id(workspace)) {
            if env.str("_type") == Some("environment") {
                base.get_or_insert(env);
                environments.extend(
                    children_of(&id(env))
                        .into_iter()
                        .filter(|e| e.str("_type") == Some("environment")),
                );
            }
        }
    }
    let count = |kind: &str| {
        resources
            .iter()
            .filter(|r| r.str("_type") == Some(kind))
            .count()
    };
    let cookies = resources
        .iter()
        .filter(|r| r.str("_type") == Some("cookie_jar"))
        .map(|r| r.array("cookies").len())
        .sum();
    Parts {
        name: (workspaces.len() == 1)
            .then(|| workspaces[0].text("name").trim().to_owned())
            .filter(|n| !n.is_empty()),
        description: workspaces.first().map_or_default(|w| w.text("description")),
        items,
        base,
        environments,
        left_out: vec![
            ("Saved cookies", cookies),
            ("API design documents", count("api_spec")),
            ("Test suites", count("unit_test_suite")),
            ("Mock servers", count("mock_server")),
        ],
    }
}

/// A version 4 resource and what it holds, or `None` for resources that
/// aren't requests or folders.
fn v4_tree<'a>(value: &'a Value, children_of: &dyn Fn(&str) -> Vec<&'a Value>) -> Option<Node<'a>> {
    let kind = match value.str("_type")? {
        "request_group" => Kind::Folder,
        "request" => Kind::Request,
        "grpc_request" => Kind::Other("gRPC requests"),
        "websocket_request" => Kind::Other("WebSocket requests"),
        "socketio_request" => Kind::Other("Socket.IO requests"),
        _ => return None,
    };
    let children = if kind == Kind::Folder {
        children_of(&value.text("_id"))
            .into_iter()
            .filter_map(|c| v4_tree(c, children_of))
            .collect()
    } else {
        Vec::new()
    };
    Some(Node {
        value,
        kind,
        children,
    })
}

fn sort_key(value: &Value) -> f64 {
    let key = value.get("metaSortKey");
    let key = if key.is_null() {
        value.get("meta").get("sortKey")
    } else {
        key
    };
    key.as_text().parse().unwrap_or(0.0)
}

/// Version 5: folders hold their children.
fn v5(value: &Value) -> Parts<'_> {
    fn tree(value: &Value) -> Node<'_> {
        let id = value.get("meta").text("id");
        let kind = if id.starts_with("fld_") || value.get("children").as_array().is_some() {
            Kind::Folder
        } else if id.starts_with("ws-req_") {
            Kind::Other("WebSocket requests")
        } else if id.starts_with("greq_") || !value.get("protoMethodName").is_null() {
            Kind::Other("gRPC requests")
        } else if id.starts_with("sio-req_") {
            Kind::Other("Socket.IO requests")
        } else {
            Kind::Request
        };
        Node {
            value,
            kind,
            children: value.array("children").iter().map(tree).collect(),
        }
    }
    let base = value.get("environments");
    Parts {
        name: value
            .str("name")
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        description: value.get("meta").text("description"),
        items: value.array("collection").iter().map(tree).collect(),
        base: base.is_object().then_some(base),
        environments: base.array("subEnvironments").iter().collect(),
        left_out: vec![(
            "Saved cookies",
            value.get("cookieJar").array("cookies").len(),
        )],
    }
}

struct Reader {
    report: Report,
}

impl Reader {
    fn items(&mut self, nodes: &[Node<'_>], parent: &str) -> Vec<Item> {
        let mut items = Vec::new();
        for node in nodes {
            let name = node.value.text("name").trim().to_owned();
            let at = place(parent, &name);
            match node.kind {
                Kind::Folder => {
                    let defaults = self.folder(node.value, &at);
                    items.push(Item::Folder {
                        name,
                        defaults: Box::new(defaults),
                        items: self.items(&node.children, &at),
                    });
                }
                Kind::Request => {
                    let request = self.request(node.value, name, &at);
                    items.push(Item::Request(Box::new(request), Vec::new()));
                }
                Kind::Other(what) => {
                    self.report.add(
                        Level::Lost,
                        format!("{what} are left out: Butter sends HTTP and GraphQL requests."),
                        &at,
                    );
                }
            }
        }
        items
    }

    fn folder(&mut self, value: &Value, at: &str) -> Defaults {
        let (pre, post) = scripts(value);
        convert::note_scripts([pre.as_ref(), post.as_ref(), None], &mut self.report, at);
        let mut headers = self.pairs(value.array("headers"), at);
        let auth = self.auth(value.get("authentication"), &mut headers, at);
        Defaults {
            headers,
            auth,
            vars_pre_request: self
                .variables(value.get("environment"), false, at)
                .into_iter()
                .map(|v| pair(v.name, v.value, !v.enabled))
                .collect(),
            script_pre_request: pre,
            script_post_response: post,
            docs: convert::docs(&description(value)),
            ..convert::folder_defaults()
        }
    }

    fn request(&mut self, value: &Value, name: String, at: &str) -> Request {
        let url = self.template(&value.text("url"), at);
        let mut query = convert::url_and_query(&url, Vec::new()).1;
        query.extend(self.pairs(value.array("parameters"), at));
        let (url, query) = convert::url_and_query(&url, query);
        let given = self.pairs(value.array("pathParameters"), at);
        let method = convert::method(&value.text("method"), &mut self.report, at);
        let mut headers = self.pairs(value.array("headers"), at);
        let body = self.body(value.get("body"), &mut headers, at);
        let auth = self.auth(value.get("authentication"), &mut headers, at);
        let (pre, post) = scripts(value);
        convert::note_scripts([pre.as_ref(), post.as_ref(), None], &mut self.report, at);
        let settings = self.settings(value, at);
        let name = if name.is_empty() {
            super::request_name(method.as_str(), &url)
        } else {
            name
        };
        let mut out = Request {
            name,
            method: Some(method),
            path_params: convert::path_params(&url, &given),
            url,
            query,
            headers,
            body,
            auth,
            script_pre_request: pre,
            script_post_response: post,
            docs: convert::docs(&description(value)),
            settings,
            ..Request::default()
        };
        convert::finish(&mut out, &mut self.report, at);
        out
    }

    /// Request settings that differ from the defaults: URL encoding is kept,
    /// the rest noted.
    fn settings(&mut self, value: &Value, at: &str) -> Vec<KeyValue> {
        let nested = value.get("settings");
        let flag = |old: &str, new: &str| {
            let v = value.get(old);
            if v.is_null() { nested.get(new) } else { v }.as_bool()
        };
        let mut settings = Vec::new();
        if flag("settingEncodeUrl", "encodeUrl") == Some(false) {
            settings.push(pair("encodeUrl", "false", false));
        }
        let mut left_out = Vec::new();
        let redirects = {
            let v = value.get("settingFollowRedirects");
            if v.is_null() {
                nested.get("followRedirects")
            } else {
                v
            }
            .as_text()
        };
        if redirects == "off" || redirects == "on" {
            left_out.push(format!("follow redirects: {redirects}"));
        }
        let cookies = nested.get("cookies");
        let send = flag("settingSendCookies", "").or(cookies.get("send").as_bool());
        let store = flag("settingStoreCookies", "").or(cookies.get("store").as_bool());
        if send == Some(false) {
            left_out.push("send cookies: off".to_owned());
        }
        if store == Some(false) {
            left_out.push("store cookies: off".to_owned());
        }
        if flag("settingDisableRenderRequestBody", "") == Some(true)
            || nested.get("renderRequestBody").as_bool() == Some(false)
        {
            left_out.push("fill in variables in the body: off".to_owned());
        }
        if !left_out.is_empty() {
            self.report.add(
                Level::Skipped,
                format!("Request settings are left out ({}).", left_out.join(", ")),
                at,
            );
        }
        settings
    }

    fn pairs(&mut self, list: &[Value], at: &str) -> Vec<KeyValue> {
        list.iter()
            .filter(|p| !p.text("name").is_empty() || !p.text("value").is_empty())
            .map(|p| KeyValue {
                about: convert::about(&p.text("description")),
                ..pair(
                    self.template(&p.text("name"), at),
                    self.template(&p.text("value"), at),
                    p.is_true("disabled"),
                )
            })
            .collect()
    }

    fn body(&mut self, body: &Value, headers: &mut Vec<KeyValue>, at: &str) -> Body {
        let mime = body.text("mimeType").to_ascii_lowercase();
        let mime = mime.split(';').next().unwrap_or_default().trim().to_owned();
        let text = self.template(&body.text("text"), at);
        let file = body.text("fileName");
        match mime.as_str() {
            "application/x-www-form-urlencoded" => Body::Form(self.pairs(body.array("params"), at)),
            "multipart/form-data" => Body::Multipart(self.parts(body.array("params"), at)),
            "application/graphql" => graphql(&text),
            _ if !file.is_empty() => {
                self.note_file_paths(at);
                let content_type =
                    (!mime.is_empty() && mime != "application/octet-stream").then(|| mime.clone());
                if content_type.is_some() {
                    super::curl::remove_header(headers, "content-type");
                }
                Body::File(vec![BodyFile {
                    path: PathBuf::from(file),
                    content_type,
                    enabled: true,
                }])
            }
            _ if text.is_empty() => Body::None,
            "application/json" => Body::Json(text),
            m if m.ends_with("+json") => Body::Json(text),
            m if m.ends_with("/xml") || m.ends_with("+xml") => Body::Xml(text),
            "" | "text/plain" => Body::Text(text),
            other => {
                // Sent with its own type: the header says so.
                if super::curl::content_type(headers).is_none() {
                    headers.push(pair("Content-Type", other, false));
                }
                Body::Text(text)
            }
        }
    }

    fn parts(&mut self, list: &[Value], at: &str) -> Vec<FormPart> {
        let mut parts = Vec::new();
        for part in list {
            let name = self.template(&part.text("name"), at);
            let value = if part.str("type") == Some("file") {
                let file = part.text("fileName");
                if file.is_empty() {
                    self.report.add(
                        Level::Lost,
                        format!("The file part {name} has no file chosen, so it sends nothing."),
                        at,
                    );
                    PartValue::Files(Vec::new())
                } else {
                    self.note_file_paths(at);
                    PartValue::Files(vec![PathBuf::from(file)])
                }
            } else {
                PartValue::Text(self.template(&part.text("value"), at))
            };
            parts.push(FormPart {
                name,
                value,
                content_type: None,
                enabled: !part.is_true("disabled"),
                about: convert::about(&part.text("description")),
            });
        }
        parts
    }

    fn note_file_paths(&mut self, at: &str) {
        self.report.add(
            Level::Changed,
            "File paths are kept as written: check the files are there on this computer.",
            at,
        );
    }

    /// Auth. Some settings Butter writes as a header instead, which is
    /// added to `headers`.
    fn auth(&mut self, auth: &Value, headers: &mut Vec<KeyValue>, at: &str) -> Auth {
        let kind = auth.text("type");
        if kind.is_empty() {
            return Auth::Inherit;
        }
        if auth.is_true("disabled") {
            return Auth::None;
        }
        let mut field = |name: &str| self.template(&auth.text(name), at);
        match kind.as_str() {
            "none" => Auth::None,
            "basic" => Auth::Basic {
                username: field("username"),
                password: field("password"),
            },
            "bearer" => {
                let token = field("token");
                let prefix = field("prefix");
                if prefix.is_empty() || prefix.eq_ignore_ascii_case("bearer") {
                    Auth::Bearer { token }
                } else {
                    headers.push(pair("Authorization", format!("{prefix} {token}"), false));
                    self.report.add(
                        Level::Changed,
                        format!("A bearer token with the prefix {prefix} is sent as an Authorization header."),
                        at,
                    );
                    Auth::None
                }
            }
            "digest" => Auth::Digest {
                username: field("username"),
                password: field("password"),
            },
            "ntlm" => Auth::Ntlm {
                username: field("username"),
                password: field("password"),
                domain: String::new(),
            },
            "apikey" => {
                let key = field("key");
                let value = field("value");
                match auth.text("addTo").as_str() {
                    "queryParams" => Auth::ApiKey {
                        key,
                        value,
                        placement: ApiKeyPlacement::Query,
                    },
                    "cookie" => {
                        headers.push(pair("Cookie", format!("{key}={value}"), false));
                        self.report.add(
                            Level::Changed,
                            "An API key sent as a cookie is sent with a Cookie header.",
                            at,
                        );
                        Auth::None
                    }
                    _ => Auth::ApiKey {
                        key,
                        value,
                        placement: ApiKeyPlacement::Header,
                    },
                }
            }
            "iam" => Auth::AwsV4 {
                access_key_id: field("accessKeyId"),
                secret_access_key: field("secretAccessKey"),
                session_token: field("sessionToken"),
                service: field("service"),
                region: field("region"),
                profile_name: String::new(),
            },
            "oauth2" => self.oauth2(auth, at),
            other => {
                let label = match other {
                    "oauth1" => "OAuth 1.0",
                    "hawk" => "Hawk",
                    "asap" => "ASAP",
                    "netrc" => "Netrc",
                    other => other,
                };
                let fields = auth
                    .entries()
                    .iter()
                    .filter(|(k, _)| k != "type" && k != "disabled")
                    .map(|(k, v)| pair(k.clone(), v.as_text(), false))
                    .collect();
                convert::unsupported_auth(other, label, fields, &mut self.report, at)
            }
        }
    }

    fn oauth2(&mut self, auth: &Value, at: &str) -> Auth {
        const NAMES: [(&str, &str); 11] = [
            ("grantType", "grant_type"),
            ("accessTokenUrl", "access_token_url"),
            ("authorizationUrl", "authorization_url"),
            ("redirectUrl", "callback_url"),
            ("clientId", "client_id"),
            ("clientSecret", "client_secret"),
            ("scope", "scope"),
            ("state", "state"),
            ("username", "username"),
            ("password", "password"),
            ("tokenPrefix", "token_header_prefix"),
        ];
        let mut fields = Vec::new();
        let mut left_out = Vec::new();
        for (key, value) in auth.entries() {
            let text = self.template(&value.as_text(), at);
            if let Some((_, ours)) = NAMES.iter().find(|(theirs, _)| theirs == key) {
                if !text.is_empty() {
                    fields.push(pair(*ours, text, false));
                }
            } else if key == "usePkce" {
                if value.as_bool() == Some(true) {
                    fields.push(pair("pkce", "true", false));
                }
            } else if key == "credentialsInBody" {
                let placement = if value.as_bool() == Some(true) {
                    "body"
                } else {
                    "basic_auth_header"
                };
                fields.push(pair("credentials_placement", placement, false));
            } else if !matches!(
                key.as_str(),
                "type" | "disabled" | "accessToken" | "refreshToken"
            ) && !text.is_empty()
            {
                left_out.push(key.as_str());
            }
        }
        if !left_out.is_empty() {
            self.report.add(
                Level::Skipped,
                format!(
                    "OAuth 2.0 settings Butter doesn't have are left out: {}.",
                    left_out.join(", ")
                ),
                at,
            );
        }
        convert::oauth2(fields, &mut self.report, at)
    }

    /// An environment's data as variables; nested values are reached with
    /// dots, lists are kept as JSON. A private environment's values are
    /// secret: they go to the secret store.
    fn variables(&mut self, data: &Value, private: bool, at: &str) -> Vec<Variable> {
        fn flatten(prefix: &str, value: &Value, out: &mut Vec<(String, String)>) {
            for (key, value) in value.entries() {
                let name = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                if value.is_object() && !value.entries().is_empty() {
                    flatten(&name, value, out);
                } else {
                    out.push((name, value.as_text()));
                }
            }
        }
        let mut pairs = Vec::new();
        flatten("", data, &mut pairs);
        pairs
            .into_iter()
            .map(|(name, value)| Variable {
                name,
                value: self.template(&value, at),
                enabled: true,
                secret: private,
            })
            .collect()
    }

    /// `{{ _.name }}` and `{{ name }}` as `{{name}}`. Template tags
    /// (`{% … %}`) and expressions with filters are kept as written, noted.
    fn template(&mut self, text: &str, at: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let from = &rest[start..];
            if let Some(inner) = from.strip_prefix("{{") {
                if let Some(end) = inner.find("}}") {
                    let expr = inner[..end].trim();
                    let name = expr.strip_prefix("_.").unwrap_or(expr);
                    if !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$'))
                    {
                        out.push_str("{{");
                        out.push_str(name);
                        out.push_str("}}");
                    } else {
                        out.push_str(&from[..end + 4]);
                        self.report.add(
                            Level::Lost,
                            format!("The template {{{{ {expr} }}}} can't be worked out by Butter; it is kept as written."),
                            at,
                        );
                    }
                    rest = &inner[end + 2..];
                    continue;
                }
            } else if let Some(inner) = from.strip_prefix("{%")
                && let Some(end) = inner.find("%}")
            {
                let tag = inner[..end].split_whitespace().next().unwrap_or_default();
                out.push_str(&from[..end + 4]);
                self.report.add(
                    Level::Lost,
                    format!("The template tag {tag} isn't run by Butter; it is kept as written."),
                    at,
                );
                rest = &inner[end + 2..];
                continue;
            }
            out.push('{');
            rest = &from[1..];
        }
        out.push_str(rest);
        out
    }
}

/// A description, where either version keeps it.
fn description(value: &Value) -> String {
    let text = value.text("description");
    if text.is_empty() {
        value.get("meta").text("description")
    } else {
        text
    }
}

/// The pre-request script and the script run after the response.
fn scripts(value: &Value) -> (Option<String>, Option<String>) {
    let nested = value.get("scripts");
    let pick = |old: &str, new: &str| {
        let text = value.text(old);
        convert::script(if text.is_empty() {
            nested.text(new)
        } else {
            text
        })
    };
    (
        pick("preRequestScript", "preRequest"),
        pick("afterResponseScript", "afterResponse"),
    )
}

/// A GraphQL body: JSON with the query and its variables.
fn graphql(text: &str) -> Body {
    let parsed = super::structured::parse(text).unwrap_or_default();
    let variables = match parsed.get("variables") {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_pretty_json(),
    };
    Body::GraphQl {
        query: parsed.text("query"),
        variables,
    }
}
