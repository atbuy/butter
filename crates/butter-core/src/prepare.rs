//! Turning a stored request into one ready to send.
//!
//! [`prepare`] fills in variables, applies headers from the collection and
//! folders, encodes the body, and adds authentication. It also collects the
//! secret values that ended up in the request, so they can be hidden in
//! anything shown or saved, including encoded forms such as Basic auth.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::auth::{aws, wsse};
use crate::collection::{Collection, Folder};
use crate::http::{ChallengeAuth, HttpRequest};
use crate::model::{
    ApiKeyPlacement, Auth, Body, Environment, FormPart, KeyValue, PartValue, Request,
};
use crate::vars::{Issue, Resolved, Variables};

/// A request ready to send, and what was noticed while preparing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub request: HttpRequest,
    /// Variables that were missing or unavailable, each listed once. The
    /// request can still be sent; their placeholders stay as written.
    pub issues: Vec<Issue>,
    /// Where each of `issues` was met, in the same order: "the URL",
    /// "header X-Team", "the body", "the auth from Orders".
    pub issue_places: Vec<Vec<String>>,
    /// Secret values in the request, in every form they appear in.
    pub secrets: Vec<String>,
    /// The dynamic values made for it, such as `$uuid`, with their values,
    /// in the order they were filled in.
    pub generated: Vec<(String, String)>,
}

/// Why a request can't be prepared.
#[derive(Debug)]
pub enum PrepareError {
    /// A file the body refers to can't be read. `path` is as the request
    /// wrote it, relative to the collection folder unless absolute.
    File { path: PathBuf, source: io::Error },
    /// The body refers to a file out of reach (see [`Reach`]).
    OutOfReach(PathBuf),
    /// The GraphQL variables are not valid JSON.
    GraphQlVariables(serde_json::Error),
    /// The auth method isn't supported yet.
    UnsupportedAuth(String),
    /// The auth can't be applied, such as an AWS profile that isn't there.
    Auth(String),
    /// The body type isn't supported.
    UnsupportedBody(String),
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrepareError::File { path, source } => {
                let reason = match source.kind() {
                    io::ErrorKind::NotFound => "it doesn't exist".to_owned(),
                    io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
                    io::ErrorKind::IsADirectory => "it is a folder".to_owned(),
                    _ => source.to_string(),
                };
                write!(f, "can't read the body file `{}`: {reason}", path.display())
            }
            PrepareError::OutOfReach(path) => write!(
                f,
                "agents can't send the file `{}`: only files inside the collection, and not hidden ones",
                path.display()
            ),
            PrepareError::GraphQlVariables(err) => {
                write!(f, "the GraphQL variables are not valid JSON: {err}")
            }
            PrepareError::UnsupportedAuth(mode) => {
                write!(f, "`{mode}` auth is not supported yet")
            }
            PrepareError::Auth(why) => f.write_str(why),
            PrepareError::UnsupportedBody(mode) => write!(f, "`{mode}` bodies are not supported"),
        }
    }
}

impl std::error::Error for PrepareError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PrepareError::File { source, .. } => Some(source),
            PrepareError::GraphQlVariables(err) => Some(err),
            _ => None,
        }
    }
}

/// Where a request lives: its collection and the folders around it, outermost first.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub collection: &'a Collection,
    pub folders: &'a [&'a Folder],
    pub reach: Reach,
}

/// What sending a request may use on this computer besides the collection,
/// its secrets and what the caller gives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Reach {
    /// Whatever the user could use: they chose the request.
    #[default]
    Everything,
    /// The collection's own files, for a request an AI agent chose. The
    /// shell's variables, files elsewhere or hidden, and AWS profiles are
    /// out of reach, no Python script runs, and scripts can't save to the
    /// environment's file.
    Collection {
        /// Whether `.env` can be used, its values hidden like secrets.
        dotenv: bool,
    },
}

impl Reach {
    pub fn is_confined(self) -> bool {
        self != Self::Everything
    }

    /// Takes the shell's variables away from `vars` when they are out of
    /// reach.
    pub(crate) fn confine(self, vars: &mut Variables, root: &Path) {
        if let Self::Collection { dotenv } = self {
            let values = if dotenv {
                crate::vars::dotenv(root).into_iter().collect()
            } else {
                std::collections::HashMap::new()
            };
            vars.set_secret_process_env(values);
        }
    }

    /// Whether the file at `full`, which exists, can be read. Links are
    /// followed: what counts is where the file really is.
    fn has(self, root: &Path, full: &Path) -> io::Result<bool> {
        if !self.is_confined() {
            return Ok(true);
        }
        let (root, full) = (root.canonicalize()?, full.canonicalize()?);
        Ok(full.strip_prefix(&root).is_ok_and(|inside| {
            // `.env`, `.butter`, `.git` and the like.
            !inside
                .components()
                .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        }))
    }
}

/// Prepares a request for sending.
///
/// # Errors
///
/// Returns an error when a body file can't be read, the GraphQL variables
/// aren't valid JSON, or the auth method isn't supported yet.
pub fn prepare(
    request: &Request,
    context: Context<'_>,
    vars: &Variables,
) -> Result<Prepared, PrepareError> {
    prepare_with(request, context, vars, true)
}

/// Prepares a request whose headers already hold the collection's and
/// folders' headers, as [`merged_headers`] gives them, such as one scripts
/// have changed: a header a script removed stays removed.
///
/// # Errors
///
/// As [`prepare`].
pub fn prepare_merged(
    request: &Request,
    context: Context<'_>,
    vars: &Variables,
) -> Result<Prepared, PrepareError> {
    prepare_with(request, context, vars, false)
}

/// The enabled headers of the collection, the folders from the outside in
/// and the request, as they will be sent but before variables are filled
/// in: a later header replaces an earlier one with the same name, ignoring
/// case.
pub fn merged_headers(request: &Request, context: Context<'_>) -> Vec<KeyValue> {
    let mut merged: Vec<KeyValue> = Vec::new();
    let layers = std::iter::once(&context.collection.defaults.headers)
        .chain(context.folders.iter().map(|f| &f.defaults.headers))
        .chain(std::iter::once(&request.headers));
    for pair in layers.flatten().filter(|p| p.enabled) {
        merged.retain(|h| !h.name.eq_ignore_ascii_case(&pair.name));
        merged.push(pair.clone());
    }
    merged
}

fn prepare_with(
    request: &Request,
    context: Context<'_>,
    vars: &Variables,
    inherit_headers: bool,
) -> Result<Prepared, PrepareError> {
    let mut out = Filler {
        vars,
        reach: context.reach,
        place: "the URL".to_owned(),
        issues: Vec::new(),
        secrets: Vec::new(),
        generated: Vec::new(),
    };

    let url = out.fill(&request.url);
    let url = fill_path_params(&url, &request.path_params, &mut |t| out.fill(t));

    let mut headers = Headers::default();
    let inherited = std::iter::once(&context.collection.defaults.headers)
        .chain(context.folders.iter().map(|f| &f.defaults.headers))
        .filter(|_| inherit_headers);
    for layer in inherited.chain(std::iter::once(&request.headers)) {
        for pair in layer.iter().filter(|p| p.enabled) {
            out.place = format!("header {}", pair.name);
            let name = out.fill(&pair.name);
            let value = out.fill(&pair.value);
            headers.set(&name, value);
        }
    }

    "the body".clone_into(&mut out.place);
    let (body, content_type) = encode_body(&request.body, &context.collection.root, &mut out)?;
    if let Some(content_type) = content_type {
        headers.set_default("Content-Type", content_type);
    }

    let mut url = url;
    out.place = auth_place(request, context);
    let finish = apply_auth(
        effective_auth(request, context),
        &mut headers,
        &mut url,
        &mut out,
    )?;

    let method = request.method.map_or("GET", |m| m.as_str());
    let mut http = HttpRequest {
        method: method.to_owned(),
        url,
        headers: headers.0,
        body,
        challenge: None,
    };
    match finish {
        Finish::Nothing => {}
        Finish::Challenge(auth) => http.challenge = Some(auth),
        Finish::Aws {
            credentials,
            region,
            service,
        } => aws::sign(
            &mut http,
            &credentials,
            &region,
            &service,
            std::time::SystemTime::now(),
        )
        .map_err(|why| PrepareError::Auth(format!("can't sign the request for AWS: {why}")))?,
    }
    let (issues, issue_places) = out.issues.into_iter().unzip();
    Ok(Prepared {
        request: http,
        issues,
        issue_places,
        secrets: with_encoded_forms(out.secrets),
        generated: out.generated,
    })
}

/// Each secret plus the forms it takes once encoded: in a URL or form
/// (`a b` as `a+b` or `a%20b`) and inside a JSON string.
fn with_encoded_forms(mut secrets: Vec<String>) -> Vec<String> {
    let originals = secrets.len();
    for i in 0..originals {
        let secret = secrets[i].clone();
        let form: String = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
        let percent = form.replace('+', "%20");
        let json = serde_json::to_string(&secret).expect("strings always serialize");
        let json = json[1..json.len() - 1].to_owned();
        for variant in [form, percent, json] {
            if !secrets.contains(&variant) {
                secrets.push(variant);
            }
        }
    }
    secrets
}

/// The auth that applies: the request's own, or the nearest folder's, or the collection's.
pub fn effective_auth<'a>(request: &'a Request, context: Context<'a>) -> &'a Auth {
    if !matches!(request.auth, Auth::Inherit) {
        return &request.auth;
    }
    context
        .folders
        .iter()
        .rev()
        .map(|f| &f.defaults.auth)
        .find(|a| !matches!(a, Auth::Inherit))
        .unwrap_or(&context.collection.defaults.auth)
}

/// Where the request's auth comes from, as a warning names it.
fn auth_place(request: &Request, context: Context<'_>) -> String {
    if !matches!(request.auth, Auth::Inherit) {
        return "the auth".to_owned();
    }
    context
        .folders
        .iter()
        .rev()
        .find(|f| !matches!(f.defaults.auth, Auth::Inherit))
        .map_or_else(
            || "the auth from the collection".to_owned(),
            |folder| format!("the auth from {}", folder.name),
        )
}

impl Prepared {
    /// One sentence for each issue: the variable, where it is used, and
    /// how to give it a value. `environment` is the one chosen.
    pub fn warnings(
        &self,
        collection: &Collection,
        environment: Option<&Environment>,
    ) -> Vec<String> {
        self.issues
            .iter()
            .zip(&self.issue_places)
            .map(|(issue, places)| {
                let setters = setters(issue, collection, environment);
                if setters.is_empty() {
                    describe(issue, places, collection)
                } else {
                    format!(
                        "{} has no value in {}, because no environment is chosen. It is set in {}.",
                        placeholder(issue),
                        join_places(places),
                        join_names(&setters)
                    )
                }
            })
            .collect()
    }

    /// Whether choosing an environment would give a missing variable a
    /// value: none is chosen, and there is one that sets it.
    pub fn needs_environment(
        &self,
        collection: &Collection,
        environment: Option<&Environment>,
    ) -> bool {
        self.issues
            .iter()
            .any(|issue| !setters(issue, collection, environment).is_empty())
    }
}

/// The environments that set a missing variable, when none is chosen.
fn setters<'a>(
    issue: &Issue,
    collection: &'a Collection,
    chosen: Option<&Environment>,
) -> Vec<&'a str> {
    let Issue::Missing(name) = issue else {
        return Vec::new();
    };
    if chosen.is_some() {
        return Vec::new();
    }
    collection
        .environments
        .iter()
        .filter(|e| e.get(name).is_some())
        .map(|e| e.name.as_str())
        .collect()
}

fn placeholder(issue: &Issue) -> String {
    let (Issue::Missing(name) | Issue::SecretUnavailable { name, .. } | Issue::Cycle(name)) = issue;
    format!("{{{{{name}}}}}")
}

/// "local", "local and Staging", "local, Staging, Test and 4 more".
fn join_names(names: &[&str]) -> String {
    const SHOWN: usize = 3;
    let mut shown: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    if names.len() > SHOWN + 1 {
        shown.truncate(SHOWN);
        shown.push(format!("{} more", names.len() - SHOWN));
    }
    join_places(&shown)
}

fn describe(issue: &Issue, places: &[String], collection: &Collection) -> String {
    let places = join_places(places);
    match issue {
        Issue::Missing(name) => {
            let setters: Vec<String> = collection
                .requests()
                .into_iter()
                .filter(|(_, entry)| {
                    entry
                        .request
                        .vars_post_response
                        .iter()
                        .any(|v| v.enabled && v.name == *name)
                })
                .map(|(_, entry)| entry.request.name.clone())
                .collect();
            let fix = match setters.as_slice() {
                [] => "Add it to an environment or the collection's variables.".to_owned(),
                [one] => format!("Send {one} to set it."),
                [first, ..] => format!("Send {first} or another request that sets it."),
            };
            format!("{{{{{name}}}}} has no value in {places}. {fix}")
        }
        Issue::SecretUnavailable { name, reason } => {
            format!("Secret {{{{{name}}}}} in {places} has no value: {reason}.")
        }
        Issue::Cycle(name) => format!("{{{{{name}}}}} in {places} refers to itself."),
    }
}

/// "the URL", "the URL and the body", "the URL, header A and the body".
fn join_places(places: &[String]) -> String {
    match places {
        [] => "the request".to_owned(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Fills placeholders, gathering issues and secrets across the whole request.
struct Filler<'a> {
    vars: &'a Variables,
    reach: Reach,
    /// The part being filled, for the issues met there.
    place: String,
    issues: Vec<(Issue, Vec<String>)>,
    secrets: Vec<String>,
    generated: Vec<(String, String)>,
}

impl Filler<'_> {
    fn fill(&mut self, text: &str) -> String {
        let Resolved {
            text,
            issues,
            secrets,
            generated,
        } = self.vars.resolve(text);
        self.generated.extend(generated);
        for issue in issues {
            match self.issues.iter_mut().find(|(known, _)| *known == issue) {
                Some((_, places)) => {
                    if !places.contains(&self.place) {
                        places.push(self.place.clone());
                    }
                }
                None => self.issues.push((issue, vec![self.place.clone()])),
            }
        }
        for secret in secrets {
            self.add_secret(secret);
        }
        text
    }

    fn add_secret(&mut self, secret: String) {
        if !secret.is_empty() && !self.secrets.contains(&secret) {
            self.secrets.push(secret);
        }
    }
}

/// Headers in order, where setting a name again replaces the earlier value.
#[derive(Default)]
struct Headers(Vec<(String, String)>);

impl Headers {
    fn set(&mut self, name: &str, value: String) {
        self.0.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        self.0.push((name.to_owned(), value));
    }

    fn set_default(&mut self, name: &str, value: String) {
        if !self.0.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
            self.0.push((name.to_owned(), value));
        }
    }
}

/// Replaces `:name` path segments with the request's path parameters.
pub(crate) fn fill_path_params(
    url: &str,
    params: &[KeyValue],
    fill: &mut dyn FnMut(&str) -> String,
) -> String {
    if params.iter().all(|p| !p.enabled) {
        return url.to_owned();
    }
    let (before_query, query) = match url.find(['?', '#']) {
        Some(i) => url.split_at(i),
        None => (url, ""),
    };
    let path_start = before_query
        .find("://")
        .and_then(|i| before_query[i + 3..].find('/').map(|j| i + 3 + j))
        .unwrap_or(before_query.len());
    let (origin, path) = before_query.split_at(path_start);
    let path: Vec<String> = path
        .split('/')
        .map(|segment| {
            let Some(name) = segment.strip_prefix(':') else {
                return segment.to_owned();
            };
            params
                .iter()
                .rev()
                .find(|p| p.enabled && p.name == name)
                .map_or_else(|| segment.to_owned(), |p| fill(&p.value))
        })
        .collect();
    format!("{origin}{}{query}", path.join("/"))
}

type Encoded = (Vec<u8>, Option<String>);

/// The body's bytes and its default `Content-Type`.
fn encode_body(body: &Body, root: &Path, out: &mut Filler<'_>) -> Result<Encoded, PrepareError> {
    let text = |out: &mut Filler<'_>, value: &str, content_type: &str| {
        (out.fill(value).into_bytes(), Some(content_type.to_owned()))
    };
    Ok(match body {
        Body::None => (Vec::new(), None),
        Body::Json(value) => text(out, value, "application/json"),
        Body::Text(value) => text(out, value, "text/plain"),
        Body::Xml(value) => text(out, value, "application/xml"),
        Body::Sparql(value) => text(out, value, "application/sparql-query"),
        Body::Form(pairs) => {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for pair in pairs.iter().filter(|p| p.enabled) {
                form.append_pair(&out.fill(&pair.name), &out.fill(&pair.value));
            }
            (
                form.finish().into_bytes(),
                Some("application/x-www-form-urlencoded".to_owned()),
            )
        }
        Body::Multipart(parts) => multipart(parts, root, out)?,
        Body::GraphQl { query, variables } => {
            let query = out.fill(query);
            let variables = out.fill(variables);
            let variables = if variables.trim().is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_str(&variables).map_err(PrepareError::GraphQlVariables)?
            };
            let body = serde_json::json!({ "query": query, "variables": variables });
            (
                serde_json::to_vec(&body).expect("JSON values always serialize"),
                Some("application/json".to_owned()),
            )
        }
        Body::File(files) => match files.iter().find(|f| f.enabled) {
            None => (Vec::new(), None),
            Some(file) => {
                let (_, bytes) = read_body_file(root, &file.path, out)?;
                let content_type = file
                    .content_type
                    .as_ref()
                    .map_or_else(|| "application/octet-stream".to_owned(), |t| out.fill(t));
                (bytes, Some(content_type))
            }
        },
        Body::Unknown(mode) => return Err(PrepareError::UnsupportedBody(mode.clone())),
    })
}

fn multipart(
    parts: &[FormPart],
    root: &Path,
    out: &mut Filler<'_>,
) -> Result<Encoded, PrepareError> {
    let boundary = boundary();
    let mut body = Vec::new();
    for part in parts.iter().filter(|p| p.enabled) {
        let name = quote(&out.fill(&part.name));
        let content_type = part.content_type.as_ref().map(|t| out.fill(t));
        match &part.value {
            PartValue::Text(value) => {
                let value = out.fill(value);
                body.extend(
                    format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n")
                        .bytes(),
                );
                if let Some(t) = &content_type {
                    body.extend(format!("Content-Type: {t}\r\n").bytes());
                }
                body.extend(b"\r\n");
                body.extend(value.bytes());
                body.extend(b"\r\n");
            }
            PartValue::Files(paths) => {
                for path in paths {
                    let (path, bytes) = read_body_file(root, path, out)?;
                    let file_name = quote(
                        &path
                            .file_name()
                            .map_or_default(|n| n.to_string_lossy().into_owned()),
                    );
                    let t = content_type
                        .clone()
                        .unwrap_or_else(|| "application/octet-stream".to_owned());
                    body.extend(
                        format!(
                            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\nContent-Type: {t}\r\n\r\n"
                        )
                        .bytes(),
                    );
                    body.extend(bytes);
                    body.extend(b"\r\n");
                }
            }
        }
    }
    body.extend(format!("--{boundary}--\r\n").bytes());
    Ok((
        body,
        Some(format!("multipart/form-data; boundary={boundary}")),
    ))
}

/// A boundary that won't appear in the parts by chance.
fn boundary() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!("----ButterBoundary{random:016x}")
}

/// Escapes a value for a quoted `Content-Disposition` parameter.
fn quote(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
}

/// Reads a body file. Placeholders in its path are filled in, and relative
/// paths are taken from the collection folder. Returns the full path too.
fn read_body_file(
    root: &Path,
    path: &Path,
    out: &mut Filler<'_>,
) -> Result<(PathBuf, Vec<u8>), PrepareError> {
    let written = PathBuf::from(out.fill(&path.to_string_lossy()));
    let full = if written.is_absolute() {
        written.clone()
    } else {
        root.join(&written)
    };
    let read = match out.reach.has(root, &full) {
        Ok(true) => fs::read(&full),
        Ok(false) => return Err(PrepareError::OutOfReach(written)),
        Err(err) => Err(err),
    };
    match read {
        Ok(bytes) => Ok((full, bytes)),
        Err(source) => Err(PrepareError::File {
            path: written,
            source,
        }),
    }
}

/// Auth left to do once the request is complete.
enum Finish {
    Nothing,
    /// Answer the server's challenge when it asks.
    Challenge(ChallengeAuth),
    /// Sign the whole request.
    Aws {
        credentials: aws::Credentials,
        region: String,
        service: String,
    },
}

fn apply_auth(
    auth: &Auth,
    headers: &mut Headers,
    url: &mut String,
    out: &mut Filler<'_>,
) -> Result<Finish, PrepareError> {
    match auth {
        Auth::None | Auth::Inherit => {}
        Auth::Basic { username, password } => {
            let before = out.secrets.len();
            let credentials = format!("{}:{}", out.fill(username), out.fill(password));
            let encoded = BASE64.encode(credentials);
            if out.secrets.len() > before {
                // The secret is hidden inside the encoded value; hide that too.
                out.add_secret(encoded.clone());
            }
            headers.set("Authorization", format!("Basic {encoded}"));
        }
        Auth::Bearer { token } => {
            let token = out.fill(token);
            headers.set("Authorization", format!("Bearer {token}"));
        }
        Auth::ApiKey {
            key,
            value,
            placement,
        } => {
            let key = out.fill(key);
            let value = out.fill(value);
            if key.is_empty() {
                return Ok(Finish::Nothing);
            }
            match placement {
                ApiKeyPlacement::Header => headers.set(&key, value),
                ApiKeyPlacement::Query => {
                    let pair: String = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair(&key, &value)
                        .finish();
                    let (base, fragment) = match url.find('#') {
                        Some(i) => url.split_at(i),
                        None => (url.as_str(), ""),
                    };
                    let separator = if base.contains('?') { "&" } else { "?" };
                    *url = format!("{base}{separator}{pair}{fragment}");
                }
            }
        }
        Auth::Digest { username, password } => {
            return Ok(Finish::Challenge(ChallengeAuth::Digest {
                username: out.fill(username),
                password: out.fill(password),
            }));
        }
        Auth::Wsse { username, password } => {
            let username = out.fill(username);
            let password = out.fill(password);
            headers.set("X-WSSE", wsse::header(&username, &password));
        }
        Auth::AwsV4 {
            access_key_id,
            secret_access_key,
            session_token,
            service,
            region,
            profile_name,
        } => {
            let profile_name = out.fill(profile_name);
            let credentials = if profile_name.trim().is_empty() {
                aws::Credentials {
                    access_key_id: out.fill(access_key_id),
                    secret_access_key: out.fill(secret_access_key),
                    session_token: out.fill(session_token),
                }
            } else if out.reach.is_confined() {
                return Err(PrepareError::Auth(
                    "agents can't use the AWS profiles on this computer".to_owned(),
                ));
            } else {
                let credentials = aws::profile(profile_name.trim()).map_err(PrepareError::Auth)?;
                // Values read from a file are secret wherever they show.
                out.add_secret(credentials.secret_access_key.clone());
                out.add_secret(credentials.session_token.clone());
                credentials
            };
            return Ok(Finish::Aws {
                credentials,
                region: out.fill(region),
                service: out.fill(service),
            });
        }
        Auth::Ntlm {
            username,
            password,
            domain,
        } => {
            return Ok(Finish::Challenge(ChallengeAuth::Ntlm {
                username: out.fill(username),
                password: out.fill(password),
                domain: out.fill(domain),
            }));
        }
        Auth::OAuth2 { .. } => return Err(PrepareError::UnsupportedAuth("oauth2".into())),
        Auth::Unknown { mode, .. } => return Err(PrepareError::UnsupportedAuth(mode.clone())),
    }
    Ok(Finish::Nothing)
}

#[cfg(test)]
mod tests {
    use super::join_places;

    #[test]
    fn places_read_as_a_list() {
        let places =
            |list: &[&str]| join_places(&list.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>());
        assert_eq!(places(&["the URL"]), "the URL");
        assert_eq!(places(&["the URL", "the body"]), "the URL and the body");
        assert_eq!(
            places(&["the URL", "header X-Team", "the body"]),
            "the URL, header X-Team and the body"
        );
    }
}
