//! HAR files: the HTTP archives browsers' developer tools save.
//!
//! Each entry becomes a request, in the order the browser sent them, in a
//! folder per host when there is more than one host. Browser archives are
//! mostly pictures, scripts and style sheets, so entries can be filtered by
//! host and by [`Kind`]; [`overview`] counts both for a preview. Responses
//! and timings aren't imported.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use super::curl::{auth_from_header, content_type, remove_header, text_body};
use super::{Import, ImportError, Item, Level, Options, Report, Source, request_name};
use crate::model::{Auth, Body, Defaults, FormPart, KeyValue, Method, PartValue, Request};
use crate::url_params;

/// What a browser fetched an entry for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Requests made by the page's code: fetch and `XMLHttpRequest`.
    Fetch,
    /// Pages and frames.
    Document,
    Script,
    Stylesheet,
    Image,
    Font,
    Media,
    WebSocket,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Fetch,
        Kind::Document,
        Kind::Script,
        Kind::Stylesheet,
        Kind::Image,
        Kind::Font,
        Kind::Media,
        Kind::WebSocket,
        Kind::Other,
    ];

    /// The kind's name in options and reports, such as `fetch`.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Fetch => "fetch",
            Kind::Document => "document",
            Kind::Script => "script",
            Kind::Stylesheet => "stylesheet",
            Kind::Image => "image",
            Kind::Font => "font",
            Kind::Media => "media",
            Kind::WebSocket => "websocket",
            Kind::Other => "other",
        }
    }

    /// A label for lists, such as `Fetch/XHR`.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Fetch => "Fetch/XHR",
            Kind::Document => "Documents",
            Kind::Script => "Scripts",
            Kind::Stylesheet => "Style sheets",
            Kind::Image => "Images",
            Kind::Font => "Fonts",
            Kind::Media => "Media",
            Kind::WebSocket => "WebSockets",
            Kind::Other => "Other",
        }
    }

    /// The kinds an API client usually wants: what the page's code asked
    /// for, the pages themselves, and anything unclassified.
    pub fn is_api(self) -> bool {
        matches!(self, Kind::Fetch | Kind::Document | Kind::Other)
    }

    /// From the `_resourceType` browsers add to each entry.
    fn from_resource_type(value: &str) -> Option<Self> {
        Some(match value.to_ascii_lowercase().as_str() {
            "xhr" | "fetch" | "eventsource" | "preflight" | "ping" | "beacon" => Kind::Fetch,
            "document" | "subdocument" | "iframe" => Kind::Document,
            "script" => Kind::Script,
            "stylesheet" => Kind::Stylesheet,
            "image" | "img" | "imageset" => Kind::Image,
            "font" => Kind::Font,
            "media" => Kind::Media,
            "websocket" => Kind::WebSocket,
            "other" | "manifest" | "texttrack" | "signedexchange" | "csp_report" => Kind::Other,
            _ => return None,
        })
    }

    /// From the `Sec-Fetch-Dest` request header.
    fn from_fetch_dest(value: &str) -> Option<Self> {
        Some(match value.to_ascii_lowercase().as_str() {
            "empty" => Kind::Fetch,
            "document" | "iframe" | "frame" => Kind::Document,
            "script" | "worker" | "sharedworker" | "serviceworker" => Kind::Script,
            "style" => Kind::Stylesheet,
            "image" => Kind::Image,
            "font" => Kind::Font,
            "audio" | "video" | "track" => Kind::Media,
            _ => return None,
        })
    }

    /// From the response's media type, for archives without the above.
    fn from_mime(mime: &str) -> Self {
        let mime = mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if mime == "text/html" || mime == "application/xhtml+xml" {
            Kind::Document
        } else if mime.contains("javascript") || mime == "application/wasm" {
            Kind::Script
        } else if mime == "text/css" {
            Kind::Stylesheet
        } else if mime.starts_with("image/") {
            Kind::Image
        } else if mime.starts_with("font/") || mime.contains("font") {
            Kind::Font
        } else if mime.starts_with("audio/") || mime.starts_with("video/") {
            Kind::Media
        } else if mime.contains("json") || mime.contains("xml") || mime.starts_with("text/") {
            Kind::Fetch
        } else {
            Kind::Other
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Kind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim().to_ascii_lowercase();
        let s = match s.as_str() {
            "xhr" => "fetch",
            "css" | "style" => "stylesheet",
            "img" => "image",
            "js" => "script",
            "ws" => "websocket",
            other => other,
        };
        Kind::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| {
                let names: Vec<&str> = Kind::ALL.iter().map(|k| k.as_str()).collect();
                format!("`{s}` is not a kind of request: use {}", names.join(", "))
            })
    }
}

#[derive(Deserialize)]
struct Har {
    log: Log,
}

#[derive(Deserialize)]
struct Log {
    #[serde(default)]
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    request: HarRequest,
    #[serde(default)]
    response: Option<HarResponse>,
    #[serde(rename = "_resourceType", default)]
    resource_type: Option<String>,
}

#[derive(Deserialize)]
struct HarRequest {
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<NameValue>,
    #[serde(rename = "postData", default)]
    post_data: Option<PostData>,
}

#[derive(Deserialize)]
struct NameValue {
    name: String,
    #[serde(default)]
    value: String,
}

#[derive(Deserialize)]
struct PostData {
    #[serde(rename = "mimeType", default)]
    mime_type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    params: Vec<Param>,
    /// Not in the HAR specification, but some tools write it for binary
    /// bodies.
    #[serde(default)]
    encoding: Option<String>,
}

#[derive(Deserialize)]
struct Param {
    name: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(rename = "fileName", default)]
    file_name: Option<String>,
    #[serde(rename = "contentType", default)]
    content_type: Option<String>,
}

#[derive(Deserialize)]
struct HarResponse {
    #[serde(default)]
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(rename = "mimeType", default)]
    mime_type: String,
}

fn parse(text: &str) -> Result<Har, ImportError> {
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str(text).map_err(|e| ImportError::Invalid {
        source: Source::Har,
        message: format!(
            "line {}, column {}: {}",
            e.line(),
            e.column(),
            plain_serde(&e)
        ),
    })
}

/// serde's message without its own " at line … column …" ending.
fn plain_serde(err: &serde_json::Error) -> String {
    let text = err.to_string();
    match text.rfind(" at line ") {
        Some(i) => text[..i].to_owned(),
        None => text,
    }
}

impl Entry {
    fn kind(&self) -> Kind {
        if let Some(kind) = self
            .resource_type
            .as_deref()
            .and_then(Kind::from_resource_type)
        {
            return kind;
        }
        if self.request.url.starts_with("ws://") || self.request.url.starts_with("wss://") {
            return Kind::WebSocket;
        }
        let dest = self
            .request
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case("sec-fetch-dest"))
            .and_then(|h| Kind::from_fetch_dest(&h.value));
        if let Some(kind) = dest {
            return kind;
        }
        let mime = self
            .response
            .as_ref()
            .and_then(|r| r.content.as_ref())
            .map(|c| c.mime_type.as_str())
            .unwrap_or_default();
        Kind::from_mime(mime)
    }

    /// The host as written in the URL, with its port when it has one.
    fn host(&self) -> String {
        host_of(&self.request.url)
    }
}

fn host_of(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => match (parsed.host_str(), parsed.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => String::new(),
        },
        Err(_) => String::new(),
    }
}

/// How many entries there are, by host and by kind, for choosing filters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    pub total: usize,
    /// Hosts, most requests first.
    pub hosts: Vec<(String, usize)>,
    /// Kinds, in [`Kind::ALL`] order, only those present.
    pub kinds: Vec<(Kind, usize)>,
}

/// Counts the entries of a HAR file by host and kind.
///
/// # Errors
///
/// Returns an error when the text isn't a valid HAR file.
pub fn overview(text: &str) -> Result<Overview, ImportError> {
    let har = parse(text)?;
    let mut hosts: BTreeMap<String, usize> = BTreeMap::new();
    let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
    for entry in &har.log.entries {
        *hosts.entry(entry.host()).or_default() += 1;
        *kinds.entry(entry.kind()).or_default() += 1;
    }
    let mut hosts: Vec<(String, usize)> =
        hosts.into_iter().filter(|(h, _)| !h.is_empty()).collect();
    hosts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(Overview {
        total: har.log.entries.len(),
        hosts,
        kinds: kinds.into_iter().collect(),
    })
}

/// Headers the connection itself sets, which Butter sends on its own.
const CONNECTION_HEADERS: [&str; 8] = [
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "upgrade",
    "proxy-connection",
    "te",
];

/// Reads a HAR file, keeping the entries `options` let through.
///
/// # Errors
///
/// Returns an error when the text isn't a valid HAR file, or no entry is
/// left after filtering.
pub fn read(text: &str, options: &Options) -> Result<Import, ImportError> {
    let har = parse(text)?;
    let mut report = Report::default();
    let mut filtered: BTreeMap<Kind, usize> = BTreeMap::new();
    let mut other_hosts = 0;
    let mut kept: Vec<(String, Request)> = Vec::new();
    let mut seen: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    let mut repeated = 0;

    for entry in &har.log.entries {
        let kind = entry.kind();
        let host = entry.host();
        if !options.kinds.is_empty() && !options.kinds.contains(&kind) {
            *filtered.entry(kind).or_default() += 1;
            continue;
        }
        if !options.hosts.is_empty() && !options.hosts.iter().any(|h| h.eq_ignore_ascii_case(&host))
        {
            other_hosts += 1;
            continue;
        }
        let url = &entry.request.url;
        let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
        match scheme.as_deref() {
            Some("http" | "https") => {}
            Some("ws" | "wss") => {
                report.add(
                    Level::Skipped,
                    "WebSocket connections were left out: Butter sends HTTP requests.",
                    url,
                );
                continue;
            }
            _ => {
                report.add(
                    Level::Skipped,
                    "Entries the browser didn't fetch over HTTP (data:, blob: and extension URLs) were left out.",
                    "",
                );
                continue;
            }
        }
        let request = convert(entry, &mut report);
        let body_key = format!("{:?}", request.body);
        let key = (
            entry.request.method.to_ascii_uppercase(),
            url.clone(),
            body_key,
        );
        if let Some(&count) = seen.get(&key) {
            seen.insert(key, count + 1);
            repeated += 1;
            continue;
        }
        seen.insert(key, 1);
        kept.push((host, request));
    }

    note_left_out(&mut report, repeated, &filtered, other_hosts);
    if kept.is_empty() {
        return Err(ImportError::Empty(Source::Har));
    }

    let items = by_host(kept);
    Ok(Import {
        source: Source::Har,
        items,
        report,
    })
}

/// Notes for what the archive held but wasn't imported.
fn note_left_out(
    report: &mut Report,
    repeated: usize,
    filtered: &BTreeMap<Kind, usize>,
    other_hosts: usize,
) {
    report.add(Level::Skipped, "Responses and timings aren't imported.", "");
    if repeated > 0 {
        report.add(
            Level::Skipped,
            format!(
                "Requests repeated with the same method, URL and body were imported once ({repeated} repeat{} left out).",
                if repeated == 1 { "" } else { "s" }
            ),
            "",
        );
    }
    if !filtered.is_empty() {
        let total: usize = filtered.values().sum();
        let by_kind: Vec<String> = filtered
            .iter()
            .map(|(k, n)| format!("{} {n}", k.as_str()))
            .collect();
        report.add(
            Level::Skipped,
            format!(
                "{total} request{} of other kinds left out by the filter ({}).",
                if total == 1 { "" } else { "s" },
                by_kind.join(", ")
            ),
            "",
        );
    }
    if other_hosts > 0 {
        report.add(
            Level::Skipped,
            format!(
                "{other_hosts} request{} to other hosts left out by the filter.",
                if other_hosts == 1 { "" } else { "s" }
            ),
            "",
        );
    }
}

/// The requests in a folder per host, in the order hosts first appear; at
/// the top level when there is only one.
fn by_host(kept: Vec<(String, Request)>) -> Vec<Item> {
    let hosts: Vec<&str> = {
        let mut hosts: Vec<&str> = Vec::new();
        for (host, _) in &kept {
            if !hosts.contains(&host.as_str()) {
                hosts.push(host);
            }
        }
        hosts
    };
    if hosts.len() > 1 {
        hosts
            .iter()
            .map(|host| Item::Folder {
                name: (*host).to_owned(),
                defaults: Box::new(Defaults {
                    auth: Auth::Inherit,
                    ..Defaults::default()
                }),
                items: kept
                    .iter()
                    .filter(|(h, _)| h == host)
                    .map(|(_, r)| Item::Request(Box::new(r.clone())))
                    .collect(),
            })
            .collect()
    } else {
        kept.into_iter()
            .map(|(_, r)| Item::Request(Box::new(r)))
            .collect()
    }
}

fn convert(entry: &Entry, report: &mut Report) -> Request {
    let har = &entry.request;
    let name = request_name(&har.method.to_ascii_uppercase(), &har.url);
    let method = har.method.parse::<Method>().unwrap_or_else(|_| {
        report.add(
            Level::Lost,
            format!(
                "Butter can't send the method {}; GET is used instead.",
                har.method
            ),
            &name,
        );
        Method::Get
    });

    let mut headers = Vec::new();
    let mut dropped = false;
    for h in &har.headers {
        let lower = h.name.to_ascii_lowercase();
        if lower.starts_with(':') || CONNECTION_HEADERS.contains(&lower.as_str()) {
            dropped = true;
            continue;
        }
        if lower == "accept-encoding" {
            let kept: Vec<&str> = h
                .value
                .split(',')
                .map(str::trim)
                .filter(|e| {
                    let coding = e
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    matches!(
                        coding.as_str(),
                        "gzip" | "x-gzip" | "deflate" | "br" | "identity" | "*"
                    )
                })
                .collect();
            if kept.len() != h.value.split(',').count() {
                report.add(
                    Level::Changed,
                    "Encodings Butter can't decode (such as zstd) were taken out of Accept-Encoding, so responses stay readable.",
                    &name,
                );
            }
            if !kept.is_empty() {
                headers.push(KeyValue::new(&h.name, kept.join(", ")));
            }
            continue;
        }
        headers.push(KeyValue::new(&h.name, &h.value));
    }
    if dropped {
        report.add(
            Level::Skipped,
            "Headers the connection sets itself (Host, Content-Length, Connection and HTTP/2's :method, :path…) were left out; Butter sends them.",
            "",
        );
    }

    let body = match &har.post_data {
        None => Body::None,
        Some(post) => body(post, &mut headers, &name, report),
    };
    let auth = auth_from_header(&mut headers);
    Request {
        name,
        method: Some(method),
        url: har.url.clone(),
        query: url_params::query_from_url(&[], &har.url),
        headers,
        body,
        auth,
        ..Request::default()
    }
}

fn body(post: &PostData, headers: &mut Vec<KeyValue>, name: &str, report: &mut Report) -> Body {
    if post
        .encoding
        .as_deref()
        .is_some_and(|e| e.eq_ignore_ascii_case("base64"))
    {
        report.add(
            Level::Lost,
            "Binary bodies aren't imported; choose the file to send in the Body tab.",
            name,
        );
        return Body::None;
    }
    let mime = if post.mime_type.is_empty() {
        content_type(headers).map(|(m, _)| m).unwrap_or_default()
    } else {
        post.mime_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    };
    if mime == "multipart/form-data" {
        let parts = if post.params.is_empty() {
            post.text
                .as_deref()
                .and_then(|t| multipart_text(t, &post.mime_type, headers))
        } else {
            Some(
                post.params
                    .iter()
                    .map(|p| Part {
                        name: p.name.clone(),
                        file: p.file_name.clone(),
                        value: p.value.clone().unwrap_or_default(),
                        content_type: p.content_type.clone(),
                    })
                    .collect(),
            )
        };
        if let Some(parts) = parts {
            // Butter makes its own boundary, so the browser's must go.
            remove_header(headers, "content-type");
            return Body::Multipart(
                parts
                    .into_iter()
                    .map(|p| {
                        let value = match p.file {
                            Some(file) => {
                                report.add(
                                    Level::Lost,
                                    "HAR files don't hold uploaded files' contents; choose each file again in the Body tab.",
                                    name,
                                );
                                PartValue::Files(vec![file.into()])
                            }
                            None => PartValue::Text(p.value),
                        };
                        FormPart {
                            name: p.name,
                            value,
                            content_type: p.content_type,
                            enabled: true,
                        }
                    })
                    .collect(),
            );
        }
    }
    let text = match &post.text {
        Some(text) => text.clone(),
        None if !post.params.is_empty() => {
            // A form given only as parameters.
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for p in &post.params {
                form.append_pair(&p.name, p.value.as_deref().unwrap_or_default());
            }
            form.finish()
        }
        None => return Body::None,
    };
    if text.is_empty() {
        return Body::None;
    }
    if content_type(headers).is_none() {
        if post.mime_type.is_empty() {
            report.add(
                Level::Changed,
                "The browser sent this body without a Content-Type; Butter sends it as text/plain.",
                name,
            );
            return Body::Text(text);
        }
        headers.push(KeyValue::new("Content-Type", &post.mime_type));
    }
    text_body(&text, false, headers)
}

struct Part {
    name: String,
    file: Option<String>,
    value: String,
    content_type: Option<String>,
}

/// The parts of a raw multipart body, as some browsers save it. `None`
/// when it can't be read, so the body is kept as text.
fn multipart_text(text: &str, mime: &str, headers: &[KeyValue]) -> Option<Vec<Part>> {
    let header_ct = headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.clone());
    let boundary = [mime.to_owned(), header_ct.unwrap_or_default()]
        .iter()
        .find_map(|ct| {
            ct.split(';').find_map(|p| {
                let (k, v) = p.split_once('=')?;
                k.trim()
                    .eq_ignore_ascii_case("boundary")
                    .then(|| v.trim().trim_matches('"').to_owned())
            })
        })?;
    let delimiter = format!("--{boundary}");
    let mut parts = Vec::new();
    let mut sections = text.split(delimiter.as_str());
    sections.next()?;
    for section in sections {
        if section.starts_with("--") {
            break;
        }
        let section = section
            .strip_prefix("\r\n")
            .or_else(|| section.strip_prefix('\n'))?;
        let (head, value) = section
            .split_once("\r\n\r\n")
            .or_else(|| section.split_once("\n\n"))?;
        let value = value
            .strip_suffix("\r\n")
            .or_else(|| value.strip_suffix('\n'))
            .unwrap_or(value);
        let mut name = None;
        let mut file = None;
        let mut content_type = None;
        for line in head.lines() {
            let (key, rest) = line.split_once(':')?;
            if key.trim().eq_ignore_ascii_case("content-disposition") {
                for param in rest.split(';').skip(1) {
                    if let Some((k, v)) = param.split_once('=') {
                        let v = v.trim().trim_matches('"').to_owned();
                        match k.trim().to_ascii_lowercase().as_str() {
                            "name" => name = Some(v),
                            "filename" => file = Some(v),
                            _ => {}
                        }
                    }
                }
            } else if key.trim().eq_ignore_ascii_case("content-type") {
                content_type = Some(rest.trim().to_owned());
            }
        }
        parts.push(Part {
            name: name?,
            content_type,
            file,
            value: value.to_owned(),
        });
    }
    Some(parts)
}
