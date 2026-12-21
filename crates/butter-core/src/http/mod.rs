//! Sending requests and recording exactly what happened.
//!
//! [`Client::send`] sends one request and follows redirects one hop at a
//! time, so every hop is kept with its exact raw bytes, timing breakdown and
//! connection details.
//!
//! HTTP/1.1 is written and read by Butter itself, so header names keep the
//! case and order they were given in and the raw view shows the bytes that
//! went over the wire. HTTP/2 is used when a server offers it over TLS; its
//! raw view is rebuilt from the frames, since HTTP/2 is a binary protocol.

mod connect;
mod decode;
mod h1;
mod h2;

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use url::Url;

/// The value of `User-Agent` when the request doesn't set one.
pub const USER_AGENT: &str = concat!("butter/", env!("CARGO_PKG_VERSION"));

/// A request ready to send: placeholders filled in, body encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    /// Sent in this order, with names in this case (HTTP/2 lowercases them).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Credentials given only when the server asks for them with a `401`.
    pub challenge: Option<ChallengeAuth>,
}

/// Auth that answers the server's challenge, sending the request again.
#[derive(Clone, PartialEq, Eq)]
pub enum ChallengeAuth {
    Digest { username: String, password: String },
}

impl fmt::Debug for ChallengeAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChallengeAuth::Digest { username, .. } => f
                .debug_struct("Digest")
                .field("username", username)
                .finish_non_exhaustive(),
        }
    }
}

impl HttpRequest {
    pub fn new(method: &str, url: &str) -> Self {
        Self {
            method: method.to_owned(),
            url: url.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            challenge: None,
        }
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }
}

/// Which HTTP version to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HttpVersion {
    /// HTTP/2 when the server offers it over TLS, HTTP/1.1 otherwise.
    #[default]
    Auto,
    /// Always HTTP/1.1.
    Http1,
}

/// How a request is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub follow_redirects: bool,
    /// The most redirects followed before giving up.
    pub max_redirects: usize,
    /// The longest one hop may take, from looking up the host to the end of
    /// the response. `None` waits for as long as it takes.
    pub timeout: Option<Duration>,
    /// The longest connecting to one address may take.
    pub connect_timeout: Duration,
    /// Accept any TLS certificate. For local servers with self-made certificates.
    pub insecure: bool,
    pub version: HttpVersion,
    /// Decode `gzip`, `deflate` and `br` response bodies.
    pub decompress: bool,
    /// How many bytes of each raw request and response are kept.
    pub raw_limit: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            follow_redirects: true,
            max_redirects: 10,
            timeout: None,
            connect_timeout: Duration::from_secs(30),
            insecure: false,
            version: HttpVersion::Auto,
            decompress: true,
            raw_limit: 8 * 1024 * 1024,
        }
    }
}

/// Everything that happened for one request: one hop, plus one per redirect.
#[derive(Debug, Clone)]
pub struct Exchange {
    pub hops: Vec<Hop>,
}

impl Exchange {
    /// The last hop: the response the request ended with.
    ///
    /// # Panics
    ///
    /// Never for an exchange returned by [`Client::send`], which always has a hop.
    pub fn last(&self) -> &Hop {
        self.hops.last().expect("an exchange always has a hop")
    }

    /// The final response.
    pub fn response(&self) -> &Response {
        &self.last().response
    }

    /// The time all hops took together.
    pub fn total_time(&self) -> Duration {
        self.hops.iter().map(|h| h.timing.total).sum()
    }
}

/// One request and its response.
#[derive(Debug, Clone)]
pub struct Hop {
    pub request: SentRequest,
    pub response: Response,
    pub raw: Raw,
    pub timing: Timing,
    pub connection: Connection,
}

/// A request as it was sent, with the headers Butter added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub version: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// A response as it was received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub version: String,
    pub status: u16,
    /// The reason phrase, such as `Not Found`. Empty in HTTP/2.
    pub reason: String,
    /// In the order received, with names in the case received.
    pub headers: Vec<(String, String)>,
    /// The body, decoded when it was compressed and `decompress` is on.
    pub body: Vec<u8>,
    /// The body's size as sent, before decoding.
    pub encoded_size: usize,
    /// Why a compressed body couldn't be decoded; `body` is then as received.
    pub decode_error: Option<String>,
}

impl Response {
    /// The first header with this name, ignoring case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }
}

/// The raw bytes of one hop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Raw {
    pub request: Vec<u8>,
    pub response: Vec<u8>,
    /// `true` for HTTP/1.1, where these are the bytes on the wire (inside
    /// TLS). `false` for HTTP/2, where they are rebuilt from the frames.
    pub exact: bool,
    /// Whether either side was cut off at `raw_limit`.
    pub truncated: bool,
}

/// Where the time of one hop went. Phases that didn't happen are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timing {
    /// Looking up the host's addresses.
    pub dns: Duration,
    /// Opening the TCP connection.
    pub connect: Duration,
    /// The TLS handshake.
    pub tls: Duration,
    /// Writing the request.
    pub send: Duration,
    /// Waiting for the first byte of the response.
    pub wait: Duration,
    /// Reading the rest of the response.
    pub download: Duration,
    pub total: Duration,
}

/// The connection a hop used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub remote: SocketAddr,
    pub local: SocketAddr,
    pub tls: Option<TlsInfo>,
}

/// Details of a TLS connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsInfo {
    /// Such as `TLSv1.3`.
    pub version: String,
    /// Such as `TLS13_AES_256_GCM_SHA384`.
    pub cipher: String,
    /// The protocol agreed on, such as `h2`.
    pub alpn: Option<String>,
    /// The server's certificates in DER form, its own first.
    pub certificates: Vec<Vec<u8>>,
    /// Whether certificate checks were skipped.
    pub insecure: bool,
}

/// What kind of failure stopped a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The request itself is wrong, such as an invalid URL or header.
    InvalidRequest,
    Dns,
    Connect,
    Tls,
    Timeout,
    /// The server sent something that isn't valid HTTP.
    Protocol,
    /// The connection failed while sending or receiving.
    Io,
    TooManyRedirects,
}

/// Why a request failed, with the hops that completed before it.
#[derive(Debug, Clone)]
pub struct SendError {
    pub kind: ErrorKind,
    pub message: String,
    /// Redirect hops that completed before the failure.
    pub hops: Vec<Hop>,
}

impl SendError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hops: Vec::new(),
        }
    }

    /// Whether the request never got a usable response because of the network,
    /// as opposed to a mistake in the request.
    pub fn is_network(&self) -> bool {
        !matches!(self.kind, ErrorKind::InvalidRequest)
    }
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SendError {}

/// Why extra certificates couldn't be added.
#[derive(Debug)]
pub struct CertificateError(String);

impl fmt::Display for CertificateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CertificateError {}

/// Sends requests. Holds the trusted certificates, so make one and reuse it.
#[derive(Debug, Clone)]
pub struct Client {
    roots: Arc<RootCertStore>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// A client that trusts the system's certificate authorities.
    pub fn new() -> Self {
        let mut roots = RootCertStore::empty();
        let found = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(found.certs);
        Self {
            roots: Arc::new(roots),
        }
    }

    /// A client that trusts no certificate authority until some are added.
    pub fn without_system_roots() -> Self {
        Self {
            roots: Arc::new(RootCertStore::empty()),
        }
    }

    /// Also trusts the certificates in a PEM file's contents, such as a
    /// company's own certificate authority. Returns how many were added.
    ///
    /// # Errors
    ///
    /// Returns an error when the text holds no usable certificate.
    pub fn add_root_certificates_pem(&mut self, pem: &[u8]) -> Result<usize, CertificateError> {
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<_, _>>()
            .map_err(|e| CertificateError(format!("not a valid PEM file: {e}")))?;
        if certs.is_empty() {
            return Err(CertificateError("no certificates found".into()));
        }
        let (added, _ignored) = Arc::make_mut(&mut self.roots).add_parsable_certificates(certs);
        if added == 0 {
            return Err(CertificateError(
                "none of the certificates are usable".into(),
            ));
        }
        Ok(added)
    }

    /// Sends a request, following redirects when asked.
    ///
    /// # Errors
    ///
    /// Returns an error when no response arrives, such as when the host can't
    /// be found, the connection fails, or the request is invalid. A response
    /// with an error status, such as 404 or 500, is not an error.
    pub async fn send(
        &self,
        request: &HttpRequest,
        options: &Options,
    ) -> Result<Exchange, SendError> {
        let mut hops = Vec::new();
        let mut current = request.clone();
        let mut answered = false;
        loop {
            let result = match options.timeout {
                Some(limit) => tokio::time::timeout(limit, self.send_one(&current, options))
                    .await
                    .unwrap_or_else(|_| {
                        Err(SendError::new(
                            ErrorKind::Timeout,
                            format!(
                                "{} did not respond within {}",
                                host_of(&current.url),
                                format_duration(limit)
                            ),
                        ))
                    }),
                None => self.send_one(&current, options).await,
            };
            let hop = match result {
                Ok(hop) => hop,
                Err(mut err) => {
                    err.hops = hops;
                    return Err(err);
                }
            };
            if !answered {
                if let Some(next) = answer_challenge(&current, &hop) {
                    // The `401` stays in the exchange as a hop of its own.
                    answered = true;
                    hops.push(hop);
                    current = next;
                    continue;
                }
            }
            let next = options
                .follow_redirects
                .then(|| redirect(&current, &hop))
                .flatten();
            hops.push(hop);
            let Some(next) = next else {
                return Ok(Exchange { hops });
            };
            if hops.len() > options.max_redirects {
                let mut err = SendError::new(
                    ErrorKind::TooManyRedirects,
                    format!("stopped after {} redirects", options.max_redirects),
                );
                err.hops = hops;
                return Err(err);
            }
            current = next;
        }
    }

    async fn send_one(&self, request: &HttpRequest, options: &Options) -> Result<Hop, SendError> {
        let start = Instant::now();
        let url = parse_url(&request.url)?;
        validate(request)?;
        let connected = connect::open(&url, options, &self.roots).await?;
        let mut hop = if connected.http2 {
            h2::send(connected, &url, request, options, start).await?
        } else {
            h1::send(connected, &url, request, options, start).await?
        };
        if options.decompress {
            decode::response(&mut hop.response);
        }
        hop.timing.total = start.elapsed();
        Ok(hop)
    }
}

fn parse_url(text: &str) -> Result<Url, SendError> {
    let invalid = |why: String| SendError::new(ErrorKind::InvalidRequest, why);
    let url = Url::parse(text.trim()).map_err(|e| match e {
        url::ParseError::RelativeUrlWithoutBase => invalid(format!(
            "`{text}` is not a full URL: it needs to start with http:// or https://"
        )),
        _ => invalid(format!("`{text}` is not a valid URL: {e}")),
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(format!(
            "`{text}` uses `{}`, but only http and https are supported",
            url.scheme()
        )));
    }
    if url.host().is_none() {
        return Err(invalid(format!("`{text}` has no host")));
    }
    Ok(url)
}

fn validate(request: &HttpRequest) -> Result<(), SendError> {
    let invalid = |why: String| Err(SendError::new(ErrorKind::InvalidRequest, why));
    if request.method.is_empty() || !request.method.bytes().all(is_token_byte) {
        return invalid(format!("`{}` is not a valid method", request.method));
    }
    for (name, value) in &request.headers {
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return invalid(format!("`{name}` is not a valid header name"));
        }
        if value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return invalid(format!(
                "the value of header `{name}` contains a line break, which HTTP doesn't allow"
            ));
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return invalid(format!(
                "remove the `{name}` header: Butter sends bodies with Content-Length"
            ));
        }
    }
    Ok(())
}

/// Characters allowed in methods and header names.
fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// The request to send next, if this hop's response is a redirect to follow.
fn redirect(request: &HttpRequest, hop: &Hop) -> Option<HttpRequest> {
    let response = &hop.response;
    if !response.is_redirect() {
        return None;
    }
    let from = Url::parse(&hop.request.url).ok()?;
    let to = from.join(response.header("location")?).ok()?;

    let mut next = request.clone();
    next.url = to.to_string();
    let method = request.method.to_ascii_uppercase();
    let to_get = match response.status {
        303 => method != "HEAD",
        301 | 302 => method == "POST",
        _ => false,
    };
    if to_get {
        "GET".clone_into(&mut next.method);
        next.body.clear();
        next.headers.retain(|(name, _)| !is_body_header(name));
    }
    if from.origin() != to.origin() {
        next.headers.retain(|(name, _)| !is_credential_header(name));
        next.challenge = None;
    }
    Some(next)
}

/// The request sent again with an answer to the hop's auth challenge, when
/// it was a `401` the request has credentials for.
fn answer_challenge(request: &HttpRequest, hop: &Hop) -> Option<HttpRequest> {
    let response = &hop.response;
    if response.status != 401
        || request
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("authorization"))
    {
        return None;
    }
    match request.challenge.as_ref()? {
        ChallengeAuth::Digest { username, password } => {
            let challenge = crate::auth::digest::Challenge::pick(
                response
                    .headers
                    .iter()
                    .filter(|(n, _)| n.eq_ignore_ascii_case("www-authenticate"))
                    .map(|(_, v)| v.as_str()),
            )?;
            let url = Url::parse(request.url.trim()).ok()?;
            let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
            let header =
                challenge.answer(username, password, &request.method, target, &request.body);
            let mut next = request.clone();
            next.headers.push(("Authorization".to_owned(), header));
            Some(next)
        }
    }
}

fn is_body_header(name: &str) -> bool {
    [
        "content-type",
        "content-length",
        "content-encoding",
        "content-language",
        "content-location",
    ]
    .iter()
    .any(|h| name.eq_ignore_ascii_case(h))
}

/// Headers never carried to another site by a redirect. An AWS signature
/// is made for one host, so its headers stay behind too.
fn is_credential_header(name: &str) -> bool {
    ["authorization", "cookie", "proxy-authorization", "host"]
        .iter()
        .any(|h| name.eq_ignore_ascii_case(h))
        || name
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("x-amz-"))
}

fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| url.to_owned())
}

/// Such as `250 ms` or `1.5 s`.
pub fn format_duration(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1.0 {
        format!("{} µs", d.as_micros())
    } else if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

/// Such as `310 B`, `1.2 kB` or `3.4 MB`.
pub fn format_size(bytes: usize) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if bytes < 1000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} kB", b / 1000.0)
    } else {
        format!("{:.1} MB", b / 1_000_000.0)
    }
}

/// Keeps at most `limit` bytes, noting when some were dropped.
pub(crate) fn capped(bytes: &[u8], limit: usize, truncated: &mut bool) -> Vec<u8> {
    if bytes.len() > limit {
        *truncated = true;
        bytes[..limit].to_vec()
    } else {
        bytes.to_vec()
    }
}
