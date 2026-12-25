//! Collection files in format 2.0 and 2.1, and the environment files that go
//! with them.
//!
//! A collection holds folders and requests in order, with auth, variables
//! and scripts at each level; a request without auth inherits its folder's.
//! Variables are written `{{name}}`, as in Butter. Saved example responses
//! are left out. Format 2.0 writes auth settings as an object, 2.1 as a list
//! of `key`/`value` pairs; both are read.

use std::path::PathBuf;

use super::convert::{self, pair, place};
use super::structured::Value;
use super::{Import, ImportError, Item, Level, Report, Source};
use crate::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, ContentKind, Defaults, Environment, Example,
    ExampleRequest, ExampleResponse, FormPart, KeyValue, PartValue, Request, Variable,
};

pub(super) fn read(value: &Value, source: Source) -> Result<Import, ImportError> {
    match source {
        Source::Environment => environment(value),
        _ => collection(value, source),
    }
}

fn environment(value: &Value) -> Result<Import, ImportError> {
    let name = value.str("name").unwrap_or_default().trim();
    let variables: Vec<Variable> = value
        .array("values")
        .iter()
        .filter_map(|v| {
            let name = v.str("key")?.trim();
            (!name.is_empty()).then(|| Variable {
                name: name.to_owned(),
                value: v.text("value"),
                enabled: v.get("enabled").as_bool().unwrap_or(true),
                secret: v.str("type") == Some("secret"),
            })
        })
        .collect();
    if name.is_empty() {
        return Err(ImportError::Invalid {
            source: Source::Environment,
            message: "the environment has no name".to_owned(),
        });
    }
    let mut report = Report::default();
    if value
        .array("values")
        .iter()
        .any(|v| !description(v.get("description")).trim().is_empty())
    {
        report.add(
            Level::Skipped,
            "Descriptions of environment variables are left out.",
            name,
        );
    }
    let mut import = Import::of_items(Source::Environment, Vec::new(), report);
    import.environments.push(Environment {
        name: name.to_owned(),
        color: None,
        variables,
    });
    Ok(import)
}

fn collection(value: &Value, source: Source) -> Result<Import, ImportError> {
    let info = value.get("info");
    let mut reader = Reader {
        report: Report::default(),
    };
    let items = reader.items(value.array("item"), "");
    let name = info
        .str("name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    // Notes about the collection's own settings name the collection.
    let mut defaults = reader.defaults(value, Auth::None, name.as_deref().unwrap_or("Collection"));
    defaults.docs = convert::docs(&description(info.get("description")));
    if items.is_empty() {
        return Err(ImportError::Empty(source));
    }
    let mut import = Import::of_items(source, items, reader.report);
    import.name = name;
    import.defaults = Some(defaults);
    Ok(import)
}

struct Reader {
    report: Report,
}

impl Reader {
    fn items(&mut self, list: &[Value], parent: &str) -> Vec<Item> {
        list.iter()
            .filter_map(|item| {
                let name = item.text("name");
                let at = place(parent, name.trim());
                if let Some(children) = item.get("item").as_array() {
                    let defaults = self.defaults(item, Auth::Inherit, &at);
                    Some(Item::Folder {
                        name: name.trim().to_owned(),
                        defaults: Box::new(defaults),
                        items: self.items(children, &at),
                    })
                } else if item.get("request").is_null() {
                    None
                } else {
                    let request = self.request(item, &name, &at);
                    let examples = self.examples(item.array("response"), &at);
                    Some(Item::Request(Box::new(request), examples))
                }
            })
            .collect()
    }

    /// Auth, variables, scripts and description of the collection or a
    /// folder.
    fn defaults(&mut self, value: &Value, missing_auth: Auth, at: &str) -> Defaults {
        let (pre, test) = events(value);
        convert::note_scripts([pre.as_ref(), test.as_ref(), None], &mut self.report, at);
        let mut vars = Vec::new();
        for var in value.array("variable") {
            let Some(name) = var.str("key").map(str::trim).filter(|n| !n.is_empty()) else {
                continue;
            };
            if var.str("type") == Some("secret") {
                self.report.add(
                    Level::Lost,
                    format!("The secret variable {name} is kept without its value: values marked secret are only kept in environments, where they go to the secret store."),
                    at,
                );
                vars.push(pair(name, "", var.is_true("disabled")));
            } else {
                vars.push(pair(name, var.text("value"), var.is_true("disabled")));
            }
            if let Some(added) = vars.last_mut() {
                added.about = about(var);
            }
        }
        Defaults {
            auth: self.auth(value.get("auth"), missing_auth, at),
            vars_pre_request: vars,
            script_pre_request: pre,
            tests: test,
            docs: convert::docs(&description(value.get("description"))),
            ..convert::folder_defaults()
        }
    }

    fn request(&mut self, item: &Value, name: &str, at: &str) -> Request {
        let raw = item.get("request");
        // A request can be just its URL.
        let request = if raw.as_str().is_some() {
            &Value::Object(vec![("url".to_owned(), raw.clone())])
        } else {
            raw
        };
        let (url, query, given_params) = url(request.get("url"));
        let (url, query) = convert::url_and_query(&url, query);
        let method = convert::method(request.str("method").unwrap_or("GET"), &mut self.report, at);
        let mut headers = headers(request.get("header"));
        let body = self.body(request.get("body"), &headers, at);
        let (pre, test) = events(item);
        convert::note_scripts([pre.as_ref(), test.as_ref(), None], &mut self.report, at);
        let options: Vec<&str> = item
            .get("protocolProfileBehavior")
            .entries()
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        if !options.is_empty() {
            self.report.add(
                Level::Skipped,
                format!("Request options ({}) are left out.", options.join(", ")),
                at,
            );
        }
        let name = if name.trim().is_empty() {
            super::request_name(method.as_str(), &url)
        } else {
            name.trim().to_owned()
        };
        // A file body carries its type itself.
        if matches!(&body, Body::File(files) if files.iter().any(|f| f.content_type.is_some())) {
            super::curl::remove_header(&mut headers, "content-type");
        }
        let mut out = Request {
            name,
            method: Some(method),
            path_params: convert::path_params(&url, &given_params),
            url,
            query,
            headers,
            body,
            auth: self.auth(request.get("auth"), Auth::Inherit, at),
            script_pre_request: pre,
            tests: test,
            docs: convert::docs(&description(request.get("description"))),
            ..Request::default()
        };
        convert::finish(&mut out, &mut self.report, at);
        out
    }

    /// The saved responses of a request.
    fn examples(&mut self, responses: &[Value], at: &str) -> Vec<Example> {
        let mut out: Vec<Example> = Vec::new();
        for response in responses.iter().filter(|r| r.is_object()) {
            let asked = response.get("originalRequest");
            let request = if asked.is_null() {
                ExampleRequest::default()
            } else {
                let (url, query, given_params) = url(asked.get("url"));
                let (url, query) = convert::url_and_query(&url, query);
                let mut headers = headers(asked.get("header"));
                let body = self.body(asked.get("body"), &headers, at);
                convert::tidy_content_type(&body, &mut headers, &mut self.report, at);
                // Without descriptions, which the request itself has.
                ExampleRequest::of(&Request {
                    method: Some(convert::method(
                        asked.str("method").unwrap_or("GET"),
                        &mut self.report,
                        at,
                    )),
                    path_params: convert::path_params(&url, &given_params),
                    url,
                    query,
                    headers,
                    body,
                    ..Request::default()
                })
            };
            let status = response.text("code").trim().parse::<u16>().ok();
            let body = response.text("body");
            let mut headers = headers(response.get("header"));
            for header in &mut headers {
                header.about = About::default();
            }
            let content = match super::curl::content_type(&headers) {
                Some((media, _)) => ContentKind::of_media(&media),
                None if serde_json::from_str::<serde_json::Value>(&body).is_ok() => {
                    ContentKind::Json
                }
                None => ContentKind::Text,
            };
            // What is there is text, whatever its type.
            let content = match content {
                ContentKind::Binary => ContentKind::Text,
                other => other,
            };
            let reason = match response.text("status").trim() {
                "" => status.map_or("", crate::http::status_reason).to_owned(),
                given => given.to_owned(),
            };
            let name = match response.text("name").trim() {
                "" if reason.is_empty() => "Example".to_owned(),
                "" => reason.clone(),
                name => name.split_whitespace().collect::<Vec<_>>().join(" "),
            };
            out.push(Example {
                name: super::free_name(&out, name),
                description: None,
                request,
                response: ExampleResponse {
                    status,
                    reason,
                    headers,
                    content,
                    body,
                },
            });
        }
        out
    }

    fn body(&mut self, body: &Value, headers: &[KeyValue], at: &str) -> Body {
        if body.is_null() {
            return Body::None;
        }
        if body.is_true("disabled") {
            self.report.add(
                Level::Skipped,
                "A body that was turned off is left out.",
                at,
            );
            return Body::None;
        }
        match body.str("mode").unwrap_or_default() {
            "raw" => raw_body(body, headers),
            "urlencoded" => Body::Form(pairs(body.array("urlencoded"))),
            "formdata" => Body::Multipart(self.form_parts(body.array("formdata"), at)),
            "file" => {
                let src = body.get("file").text("src");
                if src.trim().is_empty() {
                    self.report
                        .add(Level::Lost, "The body is a file, but none was chosen.", at);
                    return Body::None;
                }
                self.note_file_paths(at);
                let content_type = headers
                    .iter()
                    .rev()
                    .find(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
                    .map(|h| h.value.clone());
                Body::File(vec![BodyFile {
                    path: PathBuf::from(src),
                    content_type,
                    enabled: true,
                }])
            }
            "graphql" => {
                let graphql = body.get("graphql");
                let variables = graphql.get("variables");
                let variables = match variables {
                    Value::String(text) => text.clone(),
                    Value::Null => String::new(),
                    other => other.to_pretty_json(),
                };
                Body::GraphQl {
                    query: graphql.text("query"),
                    variables,
                }
            }
            "" => Body::None,
            other => {
                self.report.add(
                    Level::Lost,
                    format!("The body type {other} isn't supported, so the body was left out."),
                    at,
                );
                Body::None
            }
        }
    }

    fn form_parts(&mut self, list: &[Value], at: &str) -> Vec<FormPart> {
        let mut parts = Vec::new();
        for part in list {
            let name = part.text("key");
            let content_type = part
                .str("contentType")
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            let value = if part.str("type") == Some("file") {
                let files: Vec<PathBuf> = match part.get("src") {
                    Value::Array(items) => {
                        items.iter().map(|v| PathBuf::from(v.as_text())).collect()
                    }
                    Value::String(s) if !s.trim().is_empty() => vec![PathBuf::from(s)],
                    _ => Vec::new(),
                };
                if files.is_empty() {
                    self.report.add(
                        Level::Lost,
                        format!("The file part {name} has no file chosen, so it sends nothing."),
                        at,
                    );
                } else {
                    self.note_file_paths(at);
                }
                PartValue::Files(files)
            } else {
                PartValue::Text(part.text("value"))
            };
            parts.push(FormPart {
                name,
                value,
                content_type,
                enabled: !part.is_true("disabled"),
                about: about(part),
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

    fn auth(&mut self, auth: &Value, missing: Auth, at: &str) -> Auth {
        let Some(kind) = auth.str("type") else {
            return missing;
        };
        let params = auth_params(auth.get(kind));
        let field = |name: &str| {
            params
                .iter()
                .find(|(k, _)| k == name)
                .map_or_default(|(_, v)| v.clone())
        };
        match kind {
            "noauth" => Auth::None,
            "inherit" => Auth::Inherit,
            "basic" => Auth::Basic {
                username: field("username"),
                password: field("password"),
            },
            "bearer" => Auth::Bearer {
                token: field("token"),
            },
            "digest" => {
                self.note_extra(&params, &["username", "password"], "Digest", at);
                Auth::Digest {
                    username: field("username"),
                    password: field("password"),
                }
            }
            "ntlm" => {
                self.note_extra(&params, &["username", "password", "domain"], "NTLM", at);
                Auth::Ntlm {
                    username: field("username"),
                    password: field("password"),
                    domain: field("domain"),
                }
            }
            "apikey" => Auth::ApiKey {
                key: field("key"),
                value: field("value"),
                placement: if field("in") == "query" {
                    ApiKeyPlacement::Query
                } else {
                    ApiKeyPlacement::Header
                },
            },
            "awsv4" => Auth::AwsV4 {
                access_key_id: field("accessKey"),
                secret_access_key: field("secretKey"),
                session_token: field("sessionToken"),
                service: field("service"),
                region: field("region"),
                profile_name: String::new(),
            },
            "oauth2" => self.oauth2(&params, at),
            other => {
                let label = match other {
                    "oauth1" => "OAuth 1.0",
                    "hawk" => "Hawk",
                    "edgegrid" => "EdgeGrid",
                    "jwt" => "JWT",
                    "asap" => "ASAP",
                    other => other,
                };
                let fields = params.into_iter().map(|(k, v)| pair(k, v, false)).collect();
                convert::unsupported_auth(other, label, fields, &mut self.report, at)
            }
        }
    }

    /// Notes settings an auth type has here but not in Butter.
    fn note_extra(&mut self, params: &[(String, String)], known: &[&str], label: &str, at: &str) {
        let extra: Vec<&str> = params
            .iter()
            .filter(|(k, v)| !known.contains(&k.as_str()) && !v.is_empty())
            .map(|(k, _)| k.as_str())
            .collect();
        if !extra.is_empty() {
            self.report.add(
                Level::Skipped,
                format!(
                    "{label} settings Butter works out from the server's challenge are left out: {}.",
                    extra.join(", ")
                ),
                at,
            );
        }
    }

    fn oauth2(&mut self, params: &[(String, String)], at: &str) -> Auth {
        const NAMES: [(&str, &str); 13] = [
            ("grant_type", "grant_type"),
            ("accessTokenUrl", "access_token_url"),
            ("authUrl", "authorization_url"),
            ("redirect_uri", "callback_url"),
            ("clientId", "client_id"),
            ("clientSecret", "client_secret"),
            ("scope", "scope"),
            ("state", "state"),
            ("username", "username"),
            ("password", "password"),
            ("client_authentication", "credentials_placement"),
            ("headerPrefix", "token_header_prefix"),
            ("refreshTokenUrl", "refresh_token_url"),
        ];
        let mut fields = Vec::new();
        let mut left_out = Vec::new();
        for (key, value) in params {
            if let Some((_, ours)) = NAMES.iter().find(|(theirs, _)| theirs == key) {
                let value = match (*ours, value.as_str()) {
                    ("grant_type", "authorization_code_with_pkce") => {
                        fields.push(pair("pkce", "true", false));
                        "authorization_code"
                    }
                    ("grant_type", "password_credentials") => "password",
                    ("credentials_placement", "header") => "basic_auth_header",
                    _ => value,
                };
                fields.push(pair(*ours, value, false));
            } else if !value.is_empty() && !is_oauth_noise(key) {
                left_out.push(key.as_str());
            }
        }
        if params
            .iter()
            .any(|(k, v)| k == "accessToken" && !v.is_empty())
        {
            self.report.add(
                Level::Skipped,
                "Saved OAuth 2.0 access tokens are left out; a new one is fetched when needed.",
                at,
            );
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
}

/// Settings that say how the token was shown or stored, not how to get it.
fn is_oauth_noise(key: &str) -> bool {
    matches!(
        key,
        "accessToken"
            | "tokenType"
            | "addTokenTo"
            | "tokenName"
            | "useBrowser"
            | "challengeAlgorithm"
            | "code_verifier"
            | "authRequestParams"
            | "tokenRequestParams"
            | "refreshRequestParams"
    )
}

/// An auth type's settings: a list of `key`/`value` pairs (2.1) or an
/// object (2.0).
fn auth_params(value: &Value) -> Vec<(String, String)> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(|p| Some((p.str("key")?.to_owned(), p.text("value"))))
            .collect(),
        Value::Object(entries) => entries
            .iter()
            .map(|(k, v)| (k.clone(), v.as_text()))
            .collect(),
        _ => Vec::new(),
    }
}

/// The URL as written, its query list, and its path variables. The URL is
/// a string or an object with the text in `raw` and the parts beside it.
fn url(value: &Value) -> (String, Vec<KeyValue>, Vec<KeyValue>) {
    if let Some(text) = value.as_str() {
        return (text.to_owned(), Vec::new(), Vec::new());
    }
    let raw = value
        .str("raw")
        .map_or_else(|| rebuild_url(value), str::to_owned);
    let query = value
        .array("query")
        .iter()
        .filter_map(|q| {
            let key = q.get("key");
            (!key.is_null()).then(|| described(q))
        })
        .collect();
    let variables = value
        .array("variable")
        .iter()
        .filter(|v| v.str("key").is_some())
        .map(described)
        .collect();
    (raw, query, variables)
}

/// A URL from its parts, for files that leave `raw` out.
fn rebuild_url(value: &Value) -> String {
    let join = |v: &Value, sep: &str| match v {
        Value::Array(parts) => parts
            .iter()
            .map(Value::as_text)
            .collect::<Vec<_>>()
            .join(sep),
        other => other.as_text(),
    };
    let mut url = String::new();
    if let Some(protocol) = value.str("protocol") {
        url.push_str(protocol);
        url.push_str("://");
    }
    url.push_str(&join(value.get("host"), "."));
    if let Some(port) = Some(value.text("port")).filter(|p| !p.is_empty()) {
        url.push(':');
        url.push_str(&port);
    }
    let path = join(value.get("path"), "/");
    if !path.is_empty() {
        if !path.starts_with('/') {
            url.push('/');
        }
        url.push_str(&path);
    }
    url
}

/// Headers: a list of pairs, or (in older files) text, one per line.
fn headers(value: &Value) -> Vec<KeyValue> {
    if let Some(text) = value.as_str() {
        return text
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some(pair(name.trim(), value.trim(), false))
            })
            .collect();
    }
    pairs(value.as_array().unwrap_or_default())
}

fn pairs(list: &[Value]) -> Vec<KeyValue> {
    list.iter()
        .filter_map(|p| {
            let key = p.get("key");
            (!key.is_null()).then(|| described(p))
        })
        .collect()
}

/// A pair with what it is for.
fn described(value: &Value) -> KeyValue {
    KeyValue {
        about: about(value),
        ..pair(
            value.text("key"),
            value.text("value"),
            value.is_true("disabled"),
        )
    }
}

fn about(value: &Value) -> About {
    convert::about(&description(value.get("description")))
}

/// A raw body, by the language it was written in, then by its header.
fn raw_body(body: &Value, headers: &[KeyValue]) -> Body {
    let text = body.text("raw");
    if text.is_empty() {
        return Body::None;
    }
    let language = body.get("options").get("raw").str("language");
    let media = super::curl::content_type(headers).map(|(m, _)| m);
    let media = media.as_deref().unwrap_or_default();
    match language {
        Some("json") => Body::Json(text),
        Some("xml") => Body::Xml(text),
        None if media == "application/json" || media.ends_with("+json") => Body::Json(text),
        None if media.ends_with("/xml") || media.ends_with("+xml") => Body::Xml(text),
        _ => Body::Text(text),
    }
}

/// The pre-request script and the script run after the response.
fn events(value: &Value) -> (Option<String>, Option<String>) {
    let mut pre = None;
    let mut after = None;
    for event in value.array("event") {
        if event.is_true("disabled") {
            continue;
        }
        let script = event.get("script");
        let text = match script.get("exec") {
            Value::Array(lines) => lines
                .iter()
                .map(Value::as_text)
                .collect::<Vec<_>>()
                .join("\n"),
            other => other.as_text(),
        };
        match event.str("listen") {
            Some("prerequest") => pre = convert::script(text),
            Some("test") => after = convert::script(text),
            _ => {}
        }
    }
    (pre, after)
}

/// A description: text, or an object with the text in `content`.
fn description(value: &Value) -> String {
    match value {
        Value::Object(_) => value.text("content"),
        other => other.as_text(),
    }
}
