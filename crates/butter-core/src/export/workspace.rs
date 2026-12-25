//! A workspace export, version 5 (YAML).
//!
//! Folders hold their children, with headers, auth, variables and scripts
//! of their own. The collection's variables become the base environment,
//! and its environments the ones to choose between; names with dots become
//! nested values, the way the format reaches them. Variables are written
//! `{{ _.name }}`. The format has no headers, auth or scripts on the
//! collection itself: when the collection has some, everything goes into a
//! folder that holds them.

use std::path::Path;

use super::build::{arr, b, obj, push, s};
use super::{Tree, after_response, note_captures_and_assertions, place, push_about, script_text};
use crate::import::structured::Value;
use crate::import::{Item, Level, Report};
use crate::model::{
    ApiKeyPlacement, Auth, Body, Defaults, Environment, FormPart, KeyValue, PartValue, Request,
};

/// The type line every version 5 export starts with, by which other apps
/// tell the format.
const TYPE: &str = "collection.insomnia.rest/5.0";

pub(super) fn write(tree: &mut Tree) -> String {
    let mut writer = Writer {
        root: tree.root.clone(),
        report: std::mem::take(&mut tree.report),
    };
    let defaults = &tree.defaults;
    let own = !defaults.headers.is_empty()
        || !matches!(defaults.auth, Auth::None | Auth::Inherit)
        || script_text(defaults.script_pre_request.as_ref()).is_some()
        || script_text(defaults.script_post_response.as_ref()).is_some()
        || script_text(defaults.tests.as_ref()).is_some();
    let collection = if own {
        writer.report.add(
            Level::Changed,
            "The collection's headers, auth and scripts go on a folder holding everything: the format has no place for them on the collection.",
            "",
        );
        let mut held = defaults.clone();
        held.vars_pre_request.clear();
        held.docs = None;
        vec![writer.folder(&tree.name, &held, &tree.items, &tree.name.clone(), 0)]
    } else {
        writer.items(&tree.items, "")
    };
    let mut meta = obj(vec![("id", s(id("wrk", &tree.name)))]);
    if let Some(docs) = defaults.docs.as_deref().filter(|d| !d.trim().is_empty()) {
        push(&mut meta, "description", s(docs.trim_end()));
    }
    let base = writer.data(&defaults.vars_pre_request, "");
    let environments: Vec<Value> = tree
        .environments
        .iter()
        .enumerate()
        .map(|(i, env)| writer.environment(env, i))
        .collect();
    let mut environments_value = obj(vec![
        ("name", s("Base Environment")),
        ("meta", obj(vec![("id", s(id("env", "")))])),
        ("data", base),
    ]);
    if !environments.is_empty() {
        push(
            &mut environments_value,
            "subEnvironments",
            arr(environments),
        );
    }
    let out = obj(vec![
        ("type", s(TYPE)),
        ("name", s(&tree.name)),
        ("meta", meta),
        ("collection", arr(collection)),
        ("environments", environments_value),
    ]);
    tree.report = writer.report;
    out.to_yaml()
}

struct Writer {
    root: std::path::PathBuf,
    report: Report,
}

impl Writer {
    fn items(&mut self, items: &[Item], parent: &str) -> Vec<Value> {
        items
            .iter()
            .enumerate()
            .map(|(i, item)| match item {
                Item::Request(request, examples) => {
                    let at = place(parent, &request.name);
                    if !examples.is_empty() {
                        self.report.add(
                            Level::Lost,
                            "Examples are left out: the format has no place for them.",
                            &at,
                        );
                    }
                    self.request(request, &at, i)
                }
                Item::Folder {
                    name,
                    defaults,
                    items,
                } => self.folder(name, defaults, items, &place(parent, name), i),
            })
            .collect()
    }

    fn folder(
        &mut self,
        name: &str,
        defaults: &Defaults,
        items: &[Item],
        at: &str,
        index: usize,
    ) -> Value {
        let mut meta = obj(vec![("id", s(id("fld", at))), ("sortKey", sort_key(index))]);
        if let Some(docs) = defaults.docs.as_deref().filter(|d| !d.trim().is_empty()) {
            push(&mut meta, "description", s(docs.trim_end()));
        }
        let mut out = obj(vec![
            ("name", s(name)),
            ("meta", meta),
            ("children", arr(self.items(items, at))),
        ]);
        if !defaults.vars_pre_request.is_empty() {
            push(
                &mut out,
                "environment",
                self.data(&defaults.vars_pre_request, at),
            );
        }
        if !defaults.headers.is_empty() {
            push(
                &mut out,
                "headers",
                arr(defaults.headers.iter().map(pair).collect()),
            );
        }
        if let Some(auth) = self.auth(&defaults.auth, at) {
            push(&mut out, "authentication", auth);
        }
        if let Some(scripts) = self.scripts(
            defaults.script_pre_request.as_ref(),
            defaults.script_post_response.as_ref(),
            defaults.tests.as_ref(),
            at,
        ) {
            push(&mut out, "scripts", scripts);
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
        out
    }

    fn request(&mut self, request: &Request, at: &str, index: usize) -> Value {
        let base = request
            .url
            .split_once('?')
            .map_or(request.url.as_str(), |(base, _)| base);
        let mut meta = obj(vec![("id", s(id("req", at))), ("sortKey", sort_key(index))]);
        if let Some(docs) = request.docs.as_deref().filter(|d| !d.trim().is_empty()) {
            push(&mut meta, "description", s(docs.trim_end()));
        }
        let mut out = obj(vec![
            ("url", s(template(base))),
            ("name", s(&request.name)),
            ("meta", meta),
            ("method", s(request.method.map_or("GET", |m| m.as_str()))),
        ]);
        let mut headers = request.headers.clone();
        if let Some(body) = self.body(&request.body, &mut headers, at) {
            push(&mut out, "body", body);
        }
        if !request.query.is_empty() {
            push(
                &mut out,
                "parameters",
                arr(request.query.iter().map(pair).collect()),
            );
        }
        if !request.path_params.is_empty() {
            push(
                &mut out,
                "pathParameters",
                arr(request.path_params.iter().map(pair).collect()),
            );
        }
        let auth = self.auth(&request.auth, at);
        if !headers.is_empty() {
            push(&mut out, "headers", arr(headers.iter().map(pair).collect()));
        }
        if let Some(auth) = auth {
            push(&mut out, "authentication", auth);
        }
        if let Some(scripts) = self.scripts(
            request.script_pre_request.as_ref(),
            request.script_post_response.as_ref(),
            request.tests.as_ref(),
            at,
        ) {
            push(&mut out, "scripts", scripts);
        }
        if request
            .settings
            .iter()
            .any(|s| s.name == "encodeUrl" && s.value == "false")
        {
            push(&mut out, "settings", obj(vec![("encodeUrl", b(false))]));
        }
        if request.vars_pre_request.iter().any(|v| !v.name.is_empty()) {
            self.report.add(
                Level::Lost,
                "Request variables are left out: the format keeps variables on folders and environments only.",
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

    fn scripts(
        &mut self,
        pre: Option<&String>,
        post: Option<&String>,
        tests: Option<&String>,
        at: &str,
    ) -> Option<Value> {
        let pre = script_text(pre).map(str::to_owned);
        let after = after_response(post, tests, &mut self.report, at);
        if pre.is_none() && after.is_none() {
            return None;
        }
        Some(obj(vec![
            ("preRequest", s(pre.unwrap_or_default())),
            ("afterResponse", s(after.unwrap_or_default())),
        ]))
    }

    /// The body, with its type also set as a header when none is.
    fn body(&mut self, body: &Body, headers: &mut Vec<KeyValue>, at: &str) -> Option<Value> {
        let text =
            |mime: &str, text: &str| obj(vec![("mimeType", s(mime)), ("text", s(template(text)))]);
        let (mime, value) = match body {
            Body::None => return None,
            Body::Json(t) => ("application/json".to_owned(), text("application/json", t)),
            Body::Xml(t) => ("application/xml".to_owned(), text("application/xml", t)),
            Body::Text(t) => ("text/plain".to_owned(), text("text/plain", t)),
            Body::Sparql(t) => (
                "application/sparql-query".to_owned(),
                text("application/sparql-query", t),
            ),
            Body::GraphQl { query, variables } => {
                let variables = crate::import::structured::parse(variables)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| s(variables));
                let json = obj(vec![("query", s(query)), ("variables", variables)]).to_json();
                (
                    "application/json".to_owned(),
                    text("application/graphql", &json),
                )
            }
            Body::Form(pairs) => (
                "application/x-www-form-urlencoded".to_owned(),
                obj(vec![
                    ("mimeType", s("application/x-www-form-urlencoded")),
                    ("params", arr(pairs.iter().map(pair).collect())),
                ]),
            ),
            Body::Multipart(parts) => {
                let params = parts.iter().flat_map(|p| self.part(p, at)).collect();
                (
                    "multipart/form-data".to_owned(),
                    obj(vec![
                        ("mimeType", s("multipart/form-data")),
                        ("params", arr(params)),
                    ]),
                )
            }
            Body::File(files) => {
                let chosen = files.iter().find(|f| f.enabled)?;
                self.note_paths(at);
                let mime = chosen
                    .content_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_owned());
                let value = obj(vec![
                    ("mimeType", s(&mime)),
                    ("fileName", s(self.path(&chosen.path))),
                ]);
                (mime, value)
            }
            Body::Unknown(mode) => {
                self.report.add(
                    Level::Lost,
                    format!("The {mode} body isn't one Butter knows, so it is left out."),
                    at,
                );
                return None;
            }
        };
        if !headers
            .iter()
            .any(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
        {
            headers.insert(0, KeyValue::new("Content-Type", mime));
        }
        Some(value)
    }

    fn part(&mut self, part: &FormPart, at: &str) -> Vec<Value> {
        if part.content_type.is_some() {
            self.report.add(
                Level::Lost,
                "The content types of form parts are left out: the format has no place for them.",
                at,
            );
        }
        let finish = |mut value: Value| {
            if !part.enabled {
                push(&mut value, "disabled", b(true));
            }
            push_about(&mut value, &part.about);
            value
        };
        match &part.value {
            PartValue::Text(value) => vec![finish(obj(vec![
                ("name", s(template(&part.name))),
                ("value", s(template(value))),
            ]))],
            PartValue::Files(paths) => {
                self.note_paths(at);
                paths
                    .iter()
                    .map(|p| {
                        finish(obj(vec![
                            ("name", s(template(&part.name))),
                            ("type", s("file")),
                            ("fileName", s(self.path(p))),
                        ]))
                    })
                    .collect()
            }
        }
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

    /// The auth, or `None` for auth inherited.
    fn auth(&mut self, auth: &Auth, at: &str) -> Option<Value> {
        let typed = |kind: &str, fields: Vec<(&str, &str)>| {
            let mut out = obj(vec![("type", s(kind))]);
            for (key, value) in fields {
                push(&mut out, key, s(template(value)));
            }
            out
        };
        Some(match auth {
            Auth::Inherit => return None,
            Auth::None => obj(vec![("type", s("none"))]),
            Auth::Basic { username, password } => typed(
                "basic",
                vec![("username", username), ("password", password)],
            ),
            Auth::Bearer { token } => typed("bearer", vec![("token", token), ("prefix", "")]),
            Auth::Digest { username, password } => typed(
                "digest",
                vec![("username", username), ("password", password)],
            ),
            Auth::Ntlm {
                username,
                password,
                domain,
            } => {
                let user = if domain.trim().is_empty() {
                    username.clone()
                } else {
                    self.report.add(
                        Level::Changed,
                        "The NTLM domain is written before the user name, as DOMAIN\\user.",
                        at,
                    );
                    format!("{domain}\\{username}")
                };
                typed("ntlm", vec![("username", &user), ("password", password)])
            }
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
                        "addTo",
                        match placement {
                            ApiKeyPlacement::Header => "header",
                            ApiKeyPlacement::Query => "queryParams",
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
                    "iam",
                    vec![
                        ("accessKeyId", access_key_id),
                        ("secretAccessKey", secret_access_key),
                        ("sessionToken", session_token),
                        ("region", region),
                        ("service", service),
                    ],
                )
            }
            Auth::Wsse { .. } => {
                self.report.add(
                    Level::Lost,
                    "WSSE auth is left out: the format has no such auth.",
                    at,
                );
                obj(vec![("type", s("none"))])
            }
            Auth::OAuth2 { fields } => oauth2(fields),
            Auth::Unknown { mode, fields } => typed(
                mode,
                fields
                    .iter()
                    .map(|f| (f.name.as_str(), f.value.as_str()))
                    .collect(),
            ),
        })
    }

    /// Variables as environment data: names with dots nested, as the format
    /// reaches them. Turned-off ones are left out.
    fn data(&mut self, variables: &[KeyValue], at: &str) -> Value {
        let mut data = Value::Object(Vec::new());
        for variable in variables {
            if !variable.enabled {
                self.report.add(
                    Level::Skipped,
                    "Turned-off variables are left out: the format can't turn variables off.",
                    at,
                );
                continue;
            }
            if !variable.about.is_empty() {
                self.report.add(
                    Level::Lost,
                    "Descriptions of variables are left out: the format has no place for them.",
                    at,
                );
            }
            insert(&mut data, &variable.name, s(template(&variable.value)));
        }
        data
    }

    fn environment(&mut self, environment: &Environment, index: usize) -> Value {
        let pairs: Vec<KeyValue> = environment
            .variables
            .iter()
            .map(|v| KeyValue {
                enabled: v.enabled,
                ..KeyValue::new(&v.name, &v.value)
            })
            .collect();
        let mut value = vec![
            ("name", s(&environment.name)),
            (
                "meta",
                obj(vec![
                    ("id", s(id("env", &environment.name))),
                    ("sortKey", sort_key(index)),
                ]),
            ),
            ("data", self.data(&pairs, &environment.name)),
        ];
        if let Some(color) = &environment.color {
            value.push(("color", s(color)));
        }
        obj(value)
    }
}

/// Puts `value` at the dotted `name` in `data`, nesting objects; flat when
/// a part of the path already holds a value.
fn insert(data: &mut Value, name: &str, value: Value) {
    fn at<'a>(data: &'a mut Value, key: &str) -> Option<&'a mut Value> {
        match data {
            Value::Object(entries) => {
                if !entries.iter().any(|(k, _)| k == key) {
                    entries.push((key.to_owned(), Value::Object(Vec::new())));
                }
                entries
                    .iter_mut()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v)
                    .filter(|v| v.is_object())
            }
            _ => None,
        }
    }
    let parts: Vec<&str> = name.split('.').collect();
    let nested = parts.len() > 1 && parts.iter().all(|p| !p.is_empty()) && {
        // Only when every step is free or already an object.
        let mut probe = &*data;
        parts[..parts.len() - 1].iter().all(|p| {
            let next = probe.get(p);
            let ok = next.is_null() || next.is_object();
            probe = next;
            ok
        }) && probe.get(parts[parts.len() - 1]).is_null()
    };
    if nested {
        let mut target = data;
        for part in &parts[..parts.len() - 1] {
            target = at(target, part).expect("checked above");
        }
        if let Value::Object(entries) = target {
            entries.push((parts[parts.len() - 1].to_owned(), value));
        }
    } else if let Value::Object(entries) = data {
        entries.retain(|(k, _)| k != name);
        entries.push((name.to_owned(), value));
    }
}

/// OAuth 2.0 settings under the format's names.
fn oauth2(fields: &[KeyValue]) -> Value {
    const NAMES: [(&str, &str); 11] = [
        ("grant_type", "grantType"),
        ("access_token_url", "accessTokenUrl"),
        ("authorization_url", "authorizationUrl"),
        ("callback_url", "redirectUrl"),
        ("client_id", "clientId"),
        ("client_secret", "clientSecret"),
        ("scope", "scope"),
        ("state", "state"),
        ("username", "username"),
        ("password", "password"),
        ("token_header_prefix", "tokenPrefix"),
    ];
    let get = |name: &str| {
        fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_str())
    };
    let mut out = obj(vec![("type", s("oauth2"))]);
    for (ours, theirs) in NAMES {
        if let Some(value) = get(ours) {
            push(&mut out, theirs, s(template(value)));
        }
    }
    if get("pkce") == Some("true") {
        push(&mut out, "usePkce", b(true));
    }
    if let Some(placement) = get("credentials_placement") {
        push(&mut out, "credentialsInBody", b(placement == "body"));
    }
    out
}

fn pair(pair: &KeyValue) -> Value {
    let mut out = obj(vec![
        ("name", s(template(&pair.name))),
        ("value", s(template(&pair.value))),
    ]);
    if !pair.enabled {
        push(&mut out, "disabled", b(true));
    }
    push_about(&mut out, &pair.about);
    out
}

/// `{{name}}` as the format writes it: `{{ _.name }}`. Anything else in
/// braces is left as it is.
fn template(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let inner = &rest[start + 2..];
        let Some(end) = inner.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = inner[..end].trim();
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            out.push_str("{{ _.");
            out.push_str(name);
            out.push_str(" }}");
        } else {
            out.push_str(&rest[start..start + 2 + end + 2]);
        }
        rest = &inner[end + 2..];
    }
    out.push_str(rest);
    out
}

/// An id that stays the same from one export to the next: the kind and a
/// hash of where the thing is.
fn id(kind: &str, seed: &str) -> String {
    let hash = |offset: u64| {
        seed.bytes().fold(offset, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    format!(
        "{kind}_{:016x}{:016x}",
        hash(0xcbf2_9ce4_8422_2325),
        hash(0x8422_2325_cbf2_9ce4)
    )
}

fn sort_key(index: usize) -> Value {
    Value::Number(((index + 1) * 100).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_are_written_the_formats_way() {
        assert_eq!(
            template("{{baseUrl}}/a/{{ id }}?x={{$guid}}"),
            "{{ _.baseUrl }}/a/{{ _.id }}?x={{$guid}}"
        );
        assert_eq!(template("{{unclosed"), "{{unclosed");
    }

    #[test]
    fn dotted_names_nest() {
        let mut data = Value::Object(Vec::new());
        insert(&mut data, "auth.token", s("t"));
        insert(&mut data, "auth.user", s("u"));
        insert(&mut data, "plain", s("p"));
        insert(&mut data, "plain.inner", s("x"));
        assert_eq!(
            data.to_json(),
            r#"{"auth":{"token":"t","user":"u"},"plain":"p","plain.inner":"x"}"#
        );
    }

    #[test]
    fn ids_are_stable() {
        assert_eq!(id("req", "a / b"), id("req", "a / b"));
        assert_ne!(id("req", "a / b"), id("req", "a / c"));
        assert_eq!(id("fld", "x").len(), 4 + 32);
    }
}
