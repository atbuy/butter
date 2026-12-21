//! A request written as code that sends it: a cURL or HTTPie command,
//! JavaScript `fetch`, or Python `requests`.
//!
//! The headers, auth and variables the request gets from its folders and
//! collection are part of it, as when it is sent. Variables are filled in,
//! or kept as `{{name}}` to fill in elsewhere; secrets stay as their
//! placeholders unless asked for. What a language can't say, such as an
//! auth it has no way to answer, is noted in a comment at the top rather
//! than left out without a word.

use std::fmt;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::auth::wsse;
use crate::model::{ApiKeyPlacement, Auth, Body, PartValue, Request};
use crate::prepare::{Context, PrepareError, effective_auth, fill_path_params};
use crate::vars::Variables;

/// The languages a request can be written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Curl,
    Httpie,
    Fetch,
    Python,
}

impl Language {
    pub const ALL: [Language; 4] = [
        Language::Curl,
        Language::Httpie,
        Language::Fetch,
        Language::Python,
    ];

    /// Its name in menus: "cURL", "HTTPie", "fetch (JavaScript)", "Python".
    pub fn label(self) -> &'static str {
        match self {
            Language::Curl => "cURL",
            Language::Httpie => "HTTPie",
            Language::Fetch => "fetch (JavaScript)",
            Language::Python => "Python requests",
        }
    }

    /// Its name on the command line.
    pub fn key(self) -> &'static str {
        match self {
            Language::Curl => "curl",
            Language::Httpie => "httpie",
            Language::Fetch => "fetch",
            Language::Python => "python",
        }
    }

    fn comment(self) -> &'static str {
        match self {
            Language::Fetch => "//",
            _ => "#",
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl FromStr for Language {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Language::ALL
            .into_iter()
            .find(|l| l.key().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| {
                format!(
                    "`{s}` isn't a language Butter writes: choose curl, httpie, fetch or python"
                )
            })
    }
}

/// How the code is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub language: Language,
    /// Fill in variables; otherwise they stay as `{{name}}`.
    pub fill_variables: bool,
    /// With `fill_variables`: fill in secrets too, rather than leaving
    /// their placeholders.
    pub show_secrets: bool,
}

/// Writes `request` as code in the language `options` asks for.
///
/// # Errors
///
/// Returns an error when the body type isn't one Butter can send.
pub fn write(
    request: &Request,
    context: Context<'_>,
    vars: &Variables,
    options: Options,
) -> Result<String, PrepareError> {
    let outline = Outline::of(request, context, vars, options)?;
    Ok(match options.language {
        Language::Curl => curl(&outline),
        Language::Httpie => httpie(&outline),
        Language::Fetch => fetch(&outline),
        Language::Python => python(&outline),
    })
}

/// What the code has to send, language aside.
#[derive(Debug)]
struct Outline {
    language: Language,
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    credentials: Credentials,
    body: Payload,
    /// What couldn't be written, as sentences for a comment.
    notes: Vec<String>,
}

#[derive(Debug)]
enum Credentials {
    None,
    Basic {
        username: String,
        password: String,
    },
    Digest {
        username: String,
        password: String,
    },
    Ntlm {
        username: String,
        password: String,
        domain: String,
    },
    Aws {
        access_key_id: String,
        secret_access_key: String,
        session_token: String,
        region: String,
        service: String,
        profile: String,
    },
}

#[derive(Debug)]
enum Payload {
    None,
    Text(String),
    Form(Vec<(String, String)>),
    Multipart(Vec<Part>),
    File(PathBuf),
}

#[derive(Debug)]
struct Part {
    name: String,
    value: PartData,
    content_type: Option<String>,
}

#[derive(Debug)]
enum PartData {
    Text(String),
    File(PathBuf),
}

impl Outline {
    fn of(
        request: &Request,
        context: Context<'_>,
        vars: &Variables,
        options: Options,
    ) -> Result<Self, PrepareError> {
        let scoped = if options.show_secrets {
            vars.clone()
        } else {
            vars.clone().keeping_secrets()
        };
        let fill = |text: &str| -> String {
            if options.fill_variables {
                scoped.resolve(text).text
            } else {
                text.to_owned()
            }
        };

        let url = fill(&request.url);
        let url = fill_path_params(&url, &request.path_params, &mut |t| fill(t));

        let mut headers: Vec<(String, String)> = Vec::new();
        let layers = std::iter::once(&context.collection.defaults.headers)
            .chain(context.folders.iter().map(|f| &f.defaults.headers))
            .chain(std::iter::once(&request.headers));
        for layer in layers {
            for pair in layer.iter().filter(|p| p.enabled) {
                set_header(&mut headers, fill(&pair.name), fill(&pair.value));
            }
        }

        let (body, content_type) =
            payload(&request.body, &context.collection.root, &fill, &mut headers)?;
        if let Some(content_type) = content_type {
            if !has(&headers, "content-type") {
                headers.push(("Content-Type".to_owned(), content_type.to_owned()));
            }
        }

        let mut outline = Self {
            language: options.language,
            method: request.method.map_or("GET", |m| m.as_str()).to_owned(),
            url,
            headers,
            credentials: Credentials::None,
            body,
            notes: Vec::new(),
        };
        outline.auth(effective_auth(request, context), &fill);
        outline.note_unsupported();
        Ok(outline)
    }

    /// Puts the auth in: as credentials the language sends its own way, or
    /// as a header or query parameter.
    fn auth(&mut self, auth: &Auth, fill: &dyn Fn(&str) -> String) {
        match auth {
            Auth::None | Auth::Inherit => {}
            Auth::Basic { username, password } => {
                self.credentials = Credentials::Basic {
                    username: fill(username),
                    password: fill(password),
                };
            }
            Auth::Digest { username, password } => {
                self.credentials = Credentials::Digest {
                    username: fill(username),
                    password: fill(password),
                };
            }
            Auth::Ntlm {
                username,
                password,
                domain,
            } => {
                self.credentials = Credentials::Ntlm {
                    username: fill(username),
                    password: fill(password),
                    domain: fill(domain),
                };
            }
            Auth::Bearer { token } => set_header(
                &mut self.headers,
                "Authorization".to_owned(),
                format!("Bearer {}", fill(token)),
            ),
            Auth::ApiKey {
                key,
                value,
                placement,
            } => {
                let key = fill(key);
                let value = fill(value);
                if !key.is_empty() {
                    match placement {
                        ApiKeyPlacement::Header => set_header(&mut self.headers, key, value),
                        ApiKeyPlacement::Query => self.url = with_query(&self.url, &key, &value),
                    }
                }
            }
            Auth::Wsse { username, password } => {
                let username = fill(username);
                let password = fill(password);
                if username.contains("{{") || password.contains("{{") {
                    self.notes.push(
                        "The WSSE header is made from the password at the time of sending, so it is left out here: fill in the variables to get it."
                            .to_owned(),
                    );
                } else {
                    set_header(
                        &mut self.headers,
                        "X-WSSE".to_owned(),
                        wsse::header(&username, &password),
                    );
                    self.notes.push(
                        "The X-WSSE header holds a one-time nonce and the time it was made: copy the request again for a fresh one."
                            .to_owned(),
                    );
                }
            }
            Auth::AwsV4 {
                access_key_id,
                secret_access_key,
                session_token,
                service,
                region,
                profile_name,
            } => {
                self.credentials = Credentials::Aws {
                    access_key_id: fill(access_key_id),
                    secret_access_key: fill(secret_access_key),
                    session_token: fill(session_token),
                    region: fill(region),
                    service: fill(service),
                    profile: fill(profile_name).trim().to_owned(),
                };
            }
            Auth::OAuth2 { .. } => self.notes.push(
                "OAuth 2.0 tokens aren't fetched yet, so the request has no token: add an Authorization header."
                    .to_owned(),
            ),
            Auth::Unknown { mode, .. } => self.notes.push(format!(
                "The `{mode}` auth isn't one Butter can send, so it is left out."
            )),
        }
    }

    /// Notes the auth a language has no way to send.
    fn note_unsupported(&mut self) {
        let language = self.language;
        let note = match (&self.credentials, language) {
            (Credentials::Digest { .. }, Language::Fetch) => {
                Some("Digest auth is left out: fetch can't answer the server's challenge.")
            }
            (Credentials::Ntlm { .. }, Language::Fetch) => {
                Some("NTLM auth is left out: fetch can't answer the server's challenge.")
            }
            (Credentials::Ntlm { .. }, Language::Httpie) => {
                Some("NTLM auth needs the httpie-ntlm plugin.")
            }
            (Credentials::Ntlm { .. }, Language::Python) => {
                Some("NTLM auth needs the requests-ntlm package.")
            }
            (Credentials::Aws { .. }, Language::Fetch | Language::Httpie) => Some(
                "AWS Signature v4 is left out: it signs each request when it is sent, which this code can't do.",
            ),
            (Credentials::Aws { .. }, Language::Python) => {
                Some("AWS Signature v4 needs the requests-aws4auth package.")
            }
            _ => None,
        };
        if let Some(note) = note {
            self.notes.push(note.to_owned());
        }
        if let Credentials::Aws { profile, .. } = &self.credentials {
            if !profile.is_empty() && matches!(language, Language::Curl | Language::Python) {
                self.notes.push(format!(
                    "The keys come from the AWS profile {profile}: put them in place of the empty ones."
                ));
            }
        }
    }

    fn has_header(&self, name: &str) -> bool {
        has(&self.headers, name)
    }

    /// The comment lines for the notes, then a blank line.
    fn note_lines(&self) -> String {
        let mut out = String::new();
        for note in &self.notes {
            let _ = writeln!(out, "{} {note}", self.language.comment());
        }
        out
    }
}

/// Sets a header, replacing one of the same name.
fn set_header(headers: &mut Vec<(String, String)>, name: String, value: String) {
    headers.retain(|(n, _)| !n.eq_ignore_ascii_case(&name));
    headers.push((name, value));
}

fn has(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

/// The body to send, and the `Content-Type` it goes with when the request
/// gives none. A file body's type goes straight into `headers`.
fn payload(
    body: &Body,
    root: &Path,
    fill: &dyn Fn(&str) -> String,
    headers: &mut Vec<(String, String)>,
) -> Result<(Payload, Option<&'static str>), PrepareError> {
    let path_of = |written: &Path| -> PathBuf {
        let path = PathBuf::from(fill(&written.to_string_lossy()));
        if path.is_absolute() {
            path
        } else {
            root.join(path)
        }
    };
    Ok(match body {
        Body::None => (Payload::None, None),
        Body::Json(t) => (Payload::Text(fill(t)), Some("application/json")),
        Body::Text(t) => (Payload::Text(fill(t)), Some("text/plain")),
        Body::Xml(t) => (Payload::Text(fill(t)), Some("application/xml")),
        Body::Sparql(t) => (Payload::Text(fill(t)), Some("application/sparql-query")),
        Body::GraphQl { query, variables } => {
            let query = serde_json::to_string(&fill(query)).expect("strings serialize");
            let variables = fill(variables);
            let variables = if variables.trim().is_empty() {
                "null"
            } else {
                variables.trim()
            };
            (
                Payload::Text(format!(
                    "{{\"query\": {query}, \"variables\": {variables}}}"
                )),
                Some("application/json"),
            )
        }
        Body::Form(pairs) => (
            Payload::Form(
                pairs
                    .iter()
                    .filter(|p| p.enabled)
                    .map(|p| (fill(&p.name), fill(&p.value)))
                    .collect(),
            ),
            None,
        ),
        Body::Multipart(parts) => {
            let mut out = Vec::new();
            for part in parts.iter().filter(|p| p.enabled) {
                let name = fill(&part.name);
                let content_type = part.content_type.as_deref().map(fill);
                match &part.value {
                    PartValue::Text(value) => out.push(Part {
                        name,
                        value: PartData::Text(fill(value)),
                        content_type,
                    }),
                    PartValue::Files(paths) => {
                        for path in paths {
                            out.push(Part {
                                name: name.clone(),
                                value: PartData::File(path_of(path)),
                                content_type: content_type.clone(),
                            });
                        }
                    }
                }
            }
            (Payload::Multipart(out), None)
        }
        Body::File(files) => match files.iter().find(|f| f.enabled) {
            None => (Payload::None, None),
            Some(chosen) => {
                let content_type = chosen
                    .content_type
                    .as_deref()
                    .map_or_else(|| "application/octet-stream".to_owned(), fill);
                if !has(headers, "content-type") {
                    headers.push(("Content-Type".to_owned(), content_type));
                }
                (Payload::File(path_of(&chosen.path)), None)
            }
        },
        Body::Unknown(mode) => return Err(PrepareError::UnsupportedBody(mode.clone())),
    })
}

/// `url` with `key=value` added to its query.
fn with_query(url: &str, key: &str, value: &str) -> String {
    let pair: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(key, value)
        .finish();
    let (base, fragment) = match url.find('#') {
        Some(i) => url.split_at(i),
        None => (url, ""),
    };
    let separator = if base.contains('?') { "&" } else { "?" };
    format!("{base}{separator}{pair}{fragment}")
}

// ----- Shell -----

/// A word for a POSIX shell: as it is when nothing in it is special,
/// otherwise in single quotes.
fn sh(word: &str) -> String {
    let plain = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '+' | '%' | '=' | '@')
        });
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Lines joined as one shell command, each after the first indented.
fn shell_command(lines: &[String]) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push_str(" \\\n  ");
        }
        out.push_str(line);
    }
    out.push('\n');
    out
}

fn curl(o: &Outline) -> String {
    let mut lines = vec![format!("curl {}", sh(&o.url))];
    let has_body = !matches!(o.body, Payload::None);
    match o.method.as_str() {
        "GET" if !has_body => {}
        "POST" if has_body => {}
        "HEAD" if !has_body => lines.push("--head".to_owned()),
        method => lines.push(format!("--request {}", sh(method))),
    }
    for (name, value) in &o.headers {
        lines.push(format!("--header {}", sh(&format!("{name}: {value}"))));
    }
    match &o.credentials {
        Credentials::None => {}
        Credentials::Basic { username, password } => {
            lines.push(format!("--user {}", sh(&format!("{username}:{password}"))));
        }
        Credentials::Digest { username, password } => {
            lines.push("--digest".to_owned());
            lines.push(format!("--user {}", sh(&format!("{username}:{password}"))));
        }
        Credentials::Ntlm {
            username,
            password,
            domain,
        } => {
            let user = if domain.is_empty() {
                username.clone()
            } else {
                format!("{domain}\\{username}")
            };
            lines.push("--ntlm".to_owned());
            lines.push(format!("--user {}", sh(&format!("{user}:{password}"))));
        }
        Credentials::Aws {
            access_key_id,
            secret_access_key,
            session_token,
            region,
            service,
            ..
        } => {
            lines.push(format!(
                "--aws-sigv4 {}",
                sh(&format!("aws:amz:{region}:{service}"))
            ));
            lines.push(format!(
                "--user {}",
                sh(&format!("{access_key_id}:{secret_access_key}"))
            ));
            if !session_token.is_empty() {
                lines.push(format!(
                    "--header {}",
                    sh(&format!("X-Amz-Security-Token: {session_token}"))
                ));
            }
        }
    }
    match &o.body {
        Payload::None => {}
        Payload::Text(text) => lines.push(format!("--data-raw {}", sh(text))),
        Payload::Form(pairs) => {
            for (name, value) in pairs {
                lines.push(format!(
                    "--data-urlencode {}",
                    sh(&format!("{name}={value}"))
                ));
            }
        }
        Payload::Multipart(parts) => {
            for part in parts {
                let kind = part
                    .content_type
                    .as_ref()
                    .map(|t| format!(";type={t}"))
                    .unwrap_or_default();
                lines.push(match &part.value {
                    // Taken as it is: no `@file` or `<file` reading.
                    PartData::Text(value) if kind.is_empty() => {
                        format!("--form-string {}", sh(&format!("{}={value}", part.name)))
                    }
                    PartData::Text(value) => {
                        format!("--form {}", sh(&format!("{}={value}{kind}", part.name)))
                    }
                    PartData::File(path) => format!(
                        "--form {}",
                        sh(&format!("{}=@{}{kind}", part.name, path_text(path)))
                    ),
                });
            }
        }
        Payload::File(path) => {
            lines.push(format!(
                "--data-binary {}",
                sh(&format!("@{}", path_text(path)))
            ));
        }
    }
    format!("{}{}", o.note_lines(), shell_command(&lines))
}

/// Escapes the characters HTTPie reads as separators in a request item's
/// name.
fn httpie_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '\\' | ':' | '=' | '@') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn httpie(o: &Outline) -> String {
    let mut lines = vec![format!("http {} {}", sh(&o.method), sh(&o.url))];
    match &o.body {
        Payload::Form(_) => lines.push("--form".to_owned()),
        Payload::Multipart(_) => lines.push("--multipart".to_owned()),
        _ => {}
    }
    match &o.credentials {
        Credentials::Basic { username, password } => {
            lines.push(format!("--auth {}", sh(&format!("{username}:{password}"))));
        }
        Credentials::Digest { username, password } => {
            lines.push("--auth-type digest".to_owned());
            lines.push(format!("--auth {}", sh(&format!("{username}:{password}"))));
        }
        Credentials::Ntlm {
            username,
            password,
            domain,
        } => {
            let user = if domain.is_empty() {
                username.clone()
            } else {
                format!("{domain}\\{username}")
            };
            lines.push("--auth-type ntlm".to_owned());
            lines.push(format!("--auth {}", sh(&format!("{user}:{password}"))));
        }
        Credentials::None | Credentials::Aws { .. } => {}
    }
    if let Payload::Text(text) = &o.body {
        lines.push(format!("--raw {}", sh(text)));
    }
    for (name, value) in &o.headers {
        lines.push(sh(&format!("{}:{value}", httpie_name(name))));
    }
    match &o.body {
        Payload::Form(pairs) => {
            for (name, value) in pairs {
                lines.push(sh(&format!("{}={value}", httpie_name(name))));
            }
        }
        Payload::Multipart(parts) => {
            for part in parts {
                let kind = part
                    .content_type
                    .as_ref()
                    .map(|t| format!(";type={t}"))
                    .unwrap_or_default();
                lines.push(match &part.value {
                    PartData::Text(value) => sh(&format!("{}={value}", httpie_name(&part.name))),
                    PartData::File(path) => sh(&format!(
                        "{}@{}{kind}",
                        httpie_name(&part.name),
                        path_text(path)
                    )),
                });
            }
        }
        Payload::File(path) => lines.push(format!("< {}", sh(&path_text(path)))),
        Payload::None | Payload::Text(_) => {}
    }
    format!("{}{}", o.note_lines(), shell_command(&lines))
}

// ----- JavaScript -----

/// A JavaScript string: in double quotes, or a template literal when it
/// spans lines.
fn js(text: &str) -> String {
    if text.contains('\n') {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('`', "\\`")
            .replace("${", "\\${");
        format!("`{escaped}`")
    } else {
        serde_json::to_string(text).expect("strings serialize")
    }
}

fn fetch(o: &Outline) -> String {
    let mut out = o.note_lines();
    let files = match &o.body {
        Payload::File(_) => true,
        Payload::Multipart(parts) => parts.iter().any(|p| matches!(p.value, PartData::File(_))),
        _ => false,
    };
    if files {
        out.push_str("import { openAsBlob } from \"node:fs\";\n\n");
    }
    let mut body = None;
    match &o.body {
        Payload::None => {}
        Payload::Text(text) => body = Some(js(text)),
        Payload::Form(pairs) => {
            let entries: Vec<String> = pairs
                .iter()
                .map(|(n, v)| format!("    [{}, {}],", js(n), js(v)))
                .collect();
            body = Some(format!(
                "new URLSearchParams([\n{}\n  ])",
                entries.join("\n")
            ));
        }
        Payload::Multipart(parts) => {
            out.push_str("const form = new FormData();\n");
            for part in parts {
                match &part.value {
                    PartData::Text(value) => {
                        let _ = writeln!(out, "form.append({}, {});", js(&part.name), js(value));
                    }
                    PartData::File(path) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let kind = part
                            .content_type
                            .as_ref()
                            .map(|t| format!(", {{ type: {} }}", js(t)))
                            .unwrap_or_default();
                        let _ = writeln!(
                            out,
                            "form.append({}, await openAsBlob({}{kind}), {});",
                            js(&part.name),
                            js(&path_text(path)),
                            js(&name)
                        );
                    }
                }
            }
            out.push('\n');
            body = Some("form".to_owned());
        }
        Payload::File(path) => body = Some(format!("await openAsBlob({})", js(&path_text(path)))),
    }
    let mut headers: Vec<String> = o
        .headers
        .iter()
        .map(|(n, v)| format!("    {}: {},", js(n), js(v)))
        .collect();
    if let Credentials::Basic { username, password } = &o.credentials {
        if !o.has_header("authorization") {
            headers.push(format!(
                "    \"Authorization\": \"Basic \" + btoa({}),",
                js(&format!("{username}:{password}"))
            ));
        }
    }
    let _ = writeln!(out, "const response = await fetch({}, {{", js(&o.url));
    if o.method != "GET" {
        let _ = writeln!(out, "  method: {},", js(&o.method));
    }
    if !headers.is_empty() {
        let _ = writeln!(out, "  headers: {{\n{}\n  }},", headers.join("\n"));
    }
    if let Some(body) = body {
        let _ = writeln!(out, "  body: {body},");
    }
    out.push_str("});\n\nconsole.log(response.status);\nconsole.log(await response.text());\n");
    out
}

// ----- Python -----

/// A Python string: in double quotes, or triple single quotes when it
/// spans lines.
fn py(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    let multi = text.contains('\n');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' if multi => out.push('\n'),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\'' if multi => out.push_str("\\'"),
            '"' if !multi => out.push_str("\\\""),
            c if c.is_control() => {
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    if multi {
        format!("'''{out}'''")
    } else {
        format!("\"{out}\"")
    }
}

fn python(o: &Outline) -> String {
    let mut out = o.note_lines();
    let mut imports = vec!["import requests".to_owned()];
    let mut args = Vec::new();
    let method = o.method.to_ascii_lowercase();
    let call = if matches!(
        method.as_str(),
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
    ) {
        format!("requests.{method}(")
    } else {
        args.push(py(&o.method));
        "requests.request(".to_owned()
    };
    args.push(py(&o.url));
    if !o.headers.is_empty() {
        let lines: Vec<String> = o
            .headers
            .iter()
            .map(|(n, v)| format!("        {}: {},", py(n), py(v)))
            .collect();
        args.push(format!("headers={{\n{}\n    }}", lines.join("\n")));
    }
    args.extend(python_body(&o.body));
    if let Some((import, auth)) = python_auth(&o.credentials) {
        imports.extend(import);
        args.push(auth);
    }
    out.push_str(&imports.join("\n"));
    out.push_str("\n\nresponse = ");
    out.push_str(&call);
    out.push('\n');
    for arg in &args {
        let _ = writeln!(out, "    {arg},");
    }
    out.push_str(")\n\nprint(response.status_code)\nprint(response.text)\n");
    out
}

/// The body's argument to a `requests` call.
fn python_body(body: &Payload) -> Option<String> {
    Some(match body {
        Payload::None => return None,
        Payload::Text(text) => format!("data={}.encode()", py(text)),
        Payload::Form(pairs) => {
            let lines: Vec<String> = pairs
                .iter()
                .map(|(n, v)| format!("        ({}, {}),", py(n), py(v)))
                .collect();
            format!("data=[\n{}\n    ]", lines.join("\n"))
        }
        Payload::Multipart(parts) => {
            let lines: Vec<String> = parts
                .iter()
                .map(|part| {
                    let kind = part
                        .content_type
                        .as_ref()
                        .map(|t| format!(", {}", py(t)))
                        .unwrap_or_default();
                    let value = match &part.value {
                        PartData::Text(value) => format!("(None, {}{kind})", py(value)),
                        PartData::File(path) => {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            format!(
                                "({}, open({}, \"rb\"){kind})",
                                py(&name),
                                py(&path_text(path))
                            )
                        }
                    };
                    format!("        ({}, {value}),", py(&part.name))
                })
                .collect();
            format!("files=[\n{}\n    ]", lines.join("\n"))
        }
        Payload::File(path) => format!("data=open({}, \"rb\")", py(&path_text(path))),
    })
}

/// The `auth=` argument to a `requests` call, with the import it needs.
fn python_auth(credentials: &Credentials) -> Option<(Option<String>, String)> {
    Some(match credentials {
        Credentials::None => return None,
        Credentials::Basic { username, password } => {
            (None, format!("auth=({}, {})", py(username), py(password)))
        }
        Credentials::Digest { username, password } => (
            Some("from requests.auth import HTTPDigestAuth".to_owned()),
            format!("auth=HTTPDigestAuth({}, {})", py(username), py(password)),
        ),
        Credentials::Ntlm {
            username,
            password,
            domain,
        } => {
            let user = if domain.is_empty() {
                username.clone()
            } else {
                format!("{domain}\\{username}")
            };
            (
                Some("from requests_ntlm import HttpNtlmAuth".to_owned()),
                format!("auth=HttpNtlmAuth({}, {})", py(&user), py(password)),
            )
        }
        Credentials::Aws {
            access_key_id,
            secret_access_key,
            session_token,
            region,
            service,
            ..
        } => {
            let token = if session_token.is_empty() {
                String::new()
            } else {
                format!(", session_token={}", py(session_token))
            };
            (
                Some("from requests_aws4auth import AWS4Auth".to_owned()),
                format!(
                    "auth=AWS4Auth({}, {}, {}, {}{token})",
                    py(access_key_id),
                    py(secret_access_key),
                    py(region),
                    py(service)
                ),
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words() {
        assert_eq!(sh("https://x.test/a"), "https://x.test/a");
        assert_eq!(sh("https://x.test/?a=1&b"), "'https://x.test/?a=1&b'");
        assert_eq!(sh("it's"), r"'it'\''s'");
        assert_eq!(sh(""), "''");
    }

    #[test]
    fn python_strings() {
        assert_eq!(py("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(py("{\n  'x': 1\n}"), "'''{\n  \\'x\\': 1\n}'''");
        assert_eq!(py("\u{1}"), r#""\x01""#);
    }

    #[test]
    fn javascript_strings() {
        assert_eq!(js("a\"b"), r#""a\"b""#);
        assert_eq!(js("a\n`${x}`\\"), "`a\n\\`\\${x}\\`\\\\`");
    }

    #[test]
    fn httpie_item_names() {
        assert_eq!(httpie_name("a:b=c@d\\e"), r"a\:b\=c\@d\\e");
    }

    #[test]
    fn languages_by_name() {
        assert_eq!("cURL".parse::<Language>(), Ok(Language::Curl));
        assert!("ruby".parse::<Language>().is_err());
    }
}
