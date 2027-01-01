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
mod identity;
mod pkcs12;
mod proxy;
mod trust;

pub(crate) use identity::host_matches;
pub use identity::{ClientIdentity, IdentityError, host_pattern};
pub use proxy::{Proxy, ProxyKind, ProxyRules};
pub use trust::CertificateInfo;

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::mock::Detour;

/// The value of `User-Agent` when the request doesn't set one.
pub fn user_agent() -> String {
    format!("butter/{}", crate::VERSION)
}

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
    Digest {
        username: String,
        password: String,
    },
    /// Sent over HTTP/1.1 only: the handshake needs one connection, which
    /// HTTP/2 doesn't give a request.
    Ntlm {
        username: String,
        password: String,
        domain: String,
    },
}

impl fmt::Debug for ChallengeAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChallengeAuth::Digest { username, .. } => f
                .debug_struct("Digest")
                .field("username", username)
                .finish_non_exhaustive(),
            ChallengeAuth::Ntlm {
                username, domain, ..
            } => f
                .debug_struct("Ntlm")
                .field("username", username)
                .field("domain", domain)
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
    /// Counts what arrives, for who wants to follow a long response.
    pub transfer: Option<Transfer>,
}

/// How much of a response's body has arrived. Clones count together, so one
/// can be read while the request is on its way.
#[derive(Debug, Clone, Default)]
pub struct Transfer(Arc<Counts>);

#[derive(Debug, Default)]
struct Counts {
    received: AtomicU64,
    /// 0 while it isn't known.
    total: AtomicU64,
}

impl Transfer {
    /// The bytes received so far.
    pub fn received(&self) -> u64 {
        self.0.received.load(Ordering::Relaxed)
    }

    /// The size the server gave, once its headers are there.
    pub fn total(&self) -> Option<u64> {
        Some(self.0.total.load(Ordering::Relaxed)).filter(|total| *total > 0)
    }

    /// A body begins: that of a redirect, or the last one.
    fn begin(&self, total: Option<u64>) {
        self.0.received.store(0, Ordering::Relaxed);
        self.0.total.store(total.unwrap_or(0), Ordering::Relaxed);
    }

    fn arrived(&self, bytes: usize) {
        self.0.received.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

impl PartialEq for Transfer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Transfer {}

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
            transfer: None,
        }
    }
}

/// Everything that happened for one request: one hop, plus one per redirect.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hop {
    pub request: SentRequest,
    pub response: Response,
    pub raw: Raw,
    pub timing: Timing,
    pub connection: Connection,
}

/// A request as it was sent, with the headers Butter added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub version: &'static str,
    pub headers: Vec<(String, String)>,
    #[serde(with = "bytes")]
    pub body: Vec<u8>,
}

/// A response as it was received.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub version: String,
    pub status: u16,
    /// The reason phrase, such as `Not Found`. Empty in HTTP/2.
    pub reason: String,
    /// In the order received, with names in the case received.
    pub headers: Vec<(String, String)>,
    /// The body, decoded when it was compressed and `decompress` is on.
    #[serde(with = "bytes")]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Raw {
    #[serde(with = "bytes")]
    pub request: Vec<u8>,
    #[serde(with = "bytes")]
    pub response: Vec<u8>,
    /// `true` for HTTP/1.1, where these are the bytes on the wire (inside
    /// TLS). `false` for HTTP/2, where they are rebuilt from the frames.
    pub exact: bool,
    /// Whether either side was cut off at `raw_limit`.
    pub truncated: bool,
}

/// Where the time of one hop went. Phases that didn't happen are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    /// The address connected to: the proxy's, when there is one.
    pub remote: SocketAddr,
    pub local: SocketAddr,
    pub tls: Option<TlsInfo>,
    /// The proxy the request went through, without its password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

/// Details of a TLS connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsInfo {
    /// Such as `TLSv1.3`.
    pub version: String,
    /// Such as `TLS13_AES_256_GCM_SHA384`.
    pub cipher: String,
    /// The protocol agreed on, such as `h2`.
    pub alpn: Option<String>,
    /// The server's certificates in DER form, its own first.
    #[serde(with = "bytes_list")]
    pub certificates: Vec<Vec<u8>>,
    /// Whether certificate checks were skipped.
    pub insecure: bool,
    /// Whether the server asked for a client certificate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub client_certificate_requested: bool,
    /// The client certificate shown, by its name, when the server asked
    /// and one was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_certificate: Option<String>,
}

/// What kind of failure stopped a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
    /// The client was told not to send it (see [`Client::ask_before_each`]).
    NotAllowed,
}

/// Why a request failed, with the hops that completed before it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendError {
    pub kind: ErrorKind,
    pub message: String,
    /// Redirect hops that completed before the failure.
    pub hops: Vec<Hop>,
    /// The server's certificate, when it was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<Box<ServerCertificate>>,
    /// The server (`host:port`) that wants a client certificate, when none
    /// was set for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_certificate_wanted: Option<String>,
    /// The proxy (without its password), when the failure is its own or
    /// happened on the way to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Whether a variable without a value keeps the URL from being one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing_variable: bool,
}

/// A certificate a server presented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCertificate {
    /// The server, as `host:port`.
    pub authority: String,
    /// The certificate, in DER form.
    #[serde(with = "bytes")]
    pub der: Vec<u8>,
}

impl ServerCertificate {
    /// What the certificate says about itself.
    pub fn info(&self) -> Option<CertificateInfo> {
        CertificateInfo::read(&self.der)
    }
}

impl SendError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hops: Vec::new(),
            certificate: None,
            client_certificate_wanted: None,
            proxy: None,
            missing_variable: false,
        }
    }

    /// Whether the request never got a usable response because of the network,
    /// as opposed to a mistake in the request.
    pub fn is_network(&self) -> bool {
        !matches!(self.kind, ErrorKind::InvalidRequest | ErrorKind::NotAllowed)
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
    trust: Arc<trust::Trust>,
    proxies: Arc<ProxyRules>,
    gate: Option<Gate>,
    detour: Option<Detour>,
}

/// A request about to go out: the first, one a redirect leads to, or one
/// sent again to answer a login challenge.
#[derive(Debug, Clone, Copy)]
pub struct Leaving<'a> {
    pub request: &'a HttpRequest,
    /// Where it goes.
    pub url: &'a Url,
    /// The proxy it goes through.
    pub proxy: Option<&'a Proxy>,
    /// Whether [`Options::insecure`] is set.
    pub insecure: bool,
}

impl Leaving<'_> {
    /// The values of the request's headers called `name`.
    pub fn headers(&self, name: &str) -> impl Iterator<Item = &str> {
        self.request
            .headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// See [`Client::ask_before_each`].
#[derive(Clone)]
struct Gate(Arc<Check>);

type Check = dyn Fn(&Leaving<'_>) -> Result<(), String> + Send + Sync;

impl fmt::Debug for Gate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Gate")
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// A client that trusts the system's certificate authorities.
    pub fn new() -> Self {
        let mut trust = trust::Trust::default();
        trust.add(rustls_native_certs::load_native_certs().certs);
        Self {
            trust: Arc::new(trust),
            proxies: Arc::default(),
            gate: None,
            detour: None,
        }
    }

    /// A client that trusts no certificate authority until some are added.
    pub fn without_system_roots() -> Self {
        Self {
            trust: Arc::new(trust::Trust::default()),
            proxies: Arc::default(),
            gate: None,
            detour: None,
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
        let added = Arc::make_mut(&mut self.trust).add(certs);
        if added == 0 {
            return Err(CertificateError(
                "none of the certificates are usable".into(),
            ));
        }
        Ok(added)
    }

    /// Trusts `der`, a server's certificate, as it is for `authority`
    /// (`host:port`) only, whatever it says: an exception for a server the
    /// user knows. It replaces an earlier exception for the same server.
    pub fn trust_certificate_for(&mut self, authority: &str, der: Vec<u8>) {
        Arc::make_mut(&mut self.trust).except(authority, der);
    }

    /// Shows `identity` to the servers that ask for a client certificate:
    /// those `hosts` stands for (`host:port`, `host`, `*.domain` or `*`;
    /// see [`host_pattern`]). The closest match is used.
    pub fn use_client_certificate(&mut self, hosts: &str, identity: ClientIdentity) {
        Arc::make_mut(&mut self.trust).identify(hosts, identity);
    }

    /// Sends requests through the proxies `rules` give, in place of those
    /// set before. A new client uses none.
    pub fn use_proxies(&mut self, rules: ProxyRules) {
        self.proxies = Arc::new(rules);
    }

    /// The proxies requests go through.
    pub fn proxies(&self) -> &ProxyRules {
        &self.proxies
    }

    /// Stops checking certificates for `authority` (`host:port`).
    pub fn skip_checks_for(&mut self, authority: &str) {
        Arc::make_mut(&mut self.trust).skip(authority);
    }

    /// Takes requests to the collection's own API to its mock server, those a
    /// redirect leads to as well.
    pub fn use_detour(&mut self, detour: Detour) {
        self.detour = Some(detour);
    }

    /// See [`Client::use_detour`].
    pub fn detour(&self) -> Option<&Detour> {
        self.detour.as_ref()
    }

    /// Has `check` say whether each request may go, before anything is sent
    /// or connected to: the first, every redirect and every answer to a
    /// login challenge. An error stops it there, as
    /// [`ErrorKind::NotAllowed`] with its text.
    pub fn ask_before_each(
        &mut self,
        check: impl Fn(&Leaving<'_>) -> Result<(), String> + Send + Sync + 'static,
    ) {
        self.gate = Some(Gate(Arc::new(check)));
    }

    /// As [`Client::send`], for a request whose URL was `written` so, with
    /// its variables: the detour needs to know.
    ///
    /// # Errors
    ///
    /// As [`Client::send`].
    pub async fn send_written(
        &self,
        written: &str,
        request: &HttpRequest,
        options: &Options,
    ) -> Result<Exchange, SendError> {
        let instead = self
            .detour
            .as_ref()
            .and_then(|detour| detour.of(written, &request.url));
        match instead {
            Some(url) => {
                let request = HttpRequest {
                    url,
                    ..request.clone()
                };
                self.send(&request, options).await
            }
            None => self.send(request, options).await,
        }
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
        let ntlm_options;
        let options = if matches!(request.challenge, Some(ChallengeAuth::Ntlm { .. })) {
            ntlm_options = Options {
                version: HttpVersion::Http1,
                ..options.clone()
            };
            &ntlm_options
        } else {
            options
        };
        // An Authorization header of the user's own is never replaced.
        let own_authorization = has_authorization(request);
        let mut hops = Vec::new();
        let mut current = request.clone();
        // Challenges answered for the current URL: Digest needs one, NTLM two.
        let mut answers = 0;
        let mut kept: Option<Kept> = None;
        loop {
            let reuse = kept.take();
            let result = match options.timeout {
                Some(limit) => tokio::time::timeout(limit, self.send_one(&current, options, reuse))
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
                None => self.send_one(&current, options, reuse).await,
            };
            let (hop, stream) = match result {
                Ok(sent) => sent,
                Err(mut err) => {
                    err.hops = hops;
                    return Err(err);
                }
            };
            if answers < 2
                && !own_authorization
                && let Some(answer) = answer_challenge(&current, &hop)
            {
                // The `401` stays in the exchange as a hop of its own.
                answers += 1;
                if answer.same_connection {
                    kept = stream.map(|stream| Kept {
                        url: hop.request.url.clone(),
                        stream,
                        connection: hop.connection.clone(),
                    });
                }
                hops.push(hop);
                current = answer.request;
                continue;
            }
            let next = options
                .follow_redirects
                .then(|| redirect(&current, &hop))
                .flatten()
                .map(|mut next| {
                    // An answer is for one URL; the next one is asked anew.
                    if !own_authorization {
                        next.headers
                            .retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                        answers = 0;
                    }
                    let detour = self.detour.as_ref();
                    if let Some(url) = detour.and_then(|detour| detour.of_url(&next.url)) {
                        next.url = url;
                    }
                    next
                });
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

    /// Sends one request, on `reuse` when it's to the same place. Gives the
    /// connection back when it can carry another request.
    async fn send_one(
        &self,
        request: &HttpRequest,
        options: &Options,
        reuse: Option<Kept>,
    ) -> Result<(Hop, Option<connect::Stream>), SendError> {
        let start = Instant::now();
        let url = parse_url(&request.url)?;
        validate(request)?;
        let reuse = reuse
            .filter(|kept| Url::parse(&kept.url).is_ok_and(|from| from.origin() == url.origin()));
        let is_mock = self.detour.as_ref().is_some_and(|d| d.leads_to(&url));
        // A proxy elsewhere can't reach this computer's mock server.
        let proxy = self.proxies.for_url(&url).filter(|_| !is_mock);
        if let Some(Gate(check)) = &self.gate {
            check(&Leaving {
                request,
                url: &url,
                proxy,
                insecure: options.insecure,
            })
            .map_err(|why| SendError::new(ErrorKind::NotAllowed, why))?;
        }
        let connected = if let Some(kept) = reuse {
            connect::Connected {
                stream: kept.stream,
                info: kept.connection,
                dns: Duration::ZERO,
                connect: Duration::ZERO,
                tls: Duration::ZERO,
                http2: false,
                forward: connect::forward(&url, proxy),
            }
        } else {
            connect::open(&url, options, &self.trust, proxy).await?
        };
        let (mut hop, stream) = if connected.http2 {
            (
                h2::send(connected, &url, request, options, start).await?,
                None,
            )
        } else {
            h1::send(connected, &url, request, options, start).await?
        };
        if options.decompress {
            decode::response(&mut hop.response);
        }
        hop.timing.total = start.elapsed();
        Ok((hop, stream))
    }
}

/// An HTTP/1.1 connection left open for the next request.
struct Kept {
    /// Where the last request on it went.
    url: String,
    stream: connect::Stream,
    connection: Connection,
}

fn has_authorization(request: &HttpRequest) -> bool {
    request
        .headers
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case("authorization"))
}

fn parse_url(text: &str) -> Result<Url, SendError> {
    let invalid = |why: String| SendError::new(ErrorKind::InvalidRequest, why);
    let url = Url::parse(text.trim()).map_err(|e| match (missing_in_server(text.trim()), e) {
        (Some(name), _) => SendError {
            missing_variable: true,
            ..invalid(format!(
                "the URL can't be used while {{{{{name}}}}} has no value"
            ))
        },
        (None, url::ParseError::RelativeUrlWithoutBase) => invalid(format!(
            "`{text}` is not a full URL: it needs to start with http:// or https://"
        )),
        (None, _) => invalid(format!("`{text}` is not a valid URL: {e}")),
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

/// The first variable still a placeholder in the part of a URL that says
/// where it goes: the scheme and server, or the start when it has neither.
fn missing_in_server(url: &str) -> Option<&str> {
    let part = match url.split_once("://") {
        Some((scheme, rest)) if !scheme.contains(['/', '?', '#']) => {
            let server = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            &url[..scheme.len() + 3 + server]
        }
        _ if url.starts_with("{{") => url,
        _ => return None,
    };
    let (_, after) = part.split_once("{{")?;
    let (name, _) = after.split_once("}}")?;
    Some(name.trim())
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

struct Answer {
    request: HttpRequest,
    /// Whether it must go on the connection the challenge came on.
    same_connection: bool,
}

/// The request sent again with an answer to the hop's auth challenge, when
/// it was a `401` the request has credentials for.
fn answer_challenge(request: &HttpRequest, hop: &Hop) -> Option<Answer> {
    let response = &hop.response;
    if response.status != 401 {
        return None;
    }
    let challenges = response
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("www-authenticate"))
        .map(|(_, v)| v.trim());
    let sent = request
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.as_str());
    let (header, same_connection) = match request.challenge.as_ref()? {
        ChallengeAuth::Digest { username, password } => {
            if sent.is_some() {
                return None;
            }
            let challenge = crate::auth::digest::Challenge::pick(challenges)?;
            let url = Url::parse(request.url.trim()).ok()?;
            let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
            let answer =
                challenge.answer(username, password, &request.method, target, &request.body);
            (answer, false)
        }
        ChallengeAuth::Ntlm {
            username,
            password,
            domain,
        } => {
            use crate::auth::ntlm;
            // `NTLM`, or `Negotiate`, which takes NTLM messages too.
            let offers: Vec<(&str, &str)> = challenges
                .filter_map(|v| {
                    let (scheme, token) = v.split_once(' ').unwrap_or((v, ""));
                    ["NTLM", "Negotiate"]
                        .into_iter()
                        .find(|s| s.eq_ignore_ascii_case(scheme))
                        .map(|s| (s, token.trim()))
                })
                .collect();
            match sent {
                // First the negotiate message, kept on one connection with
                // the rest of the handshake (the first `401`'s, when the
                // server leaves it open).
                None => {
                    let scheme = offers
                        .iter()
                        .map(|(s, _)| *s)
                        .min_by_key(|s| usize::from(*s != "NTLM"))?;
                    (format!("{scheme} {}", ntlm::negotiate()), true)
                }
                // Then the answer to the server's challenge.
                Some(sent) => {
                    let (scheme, _) = sent.split_once(' ')?;
                    if sent != format!("{scheme} {}", ntlm::negotiate()) {
                        return None;
                    }
                    let token = offers
                        .iter()
                        .find(|(s, t)| s.eq_ignore_ascii_case(scheme) && !t.is_empty())?
                        .1;
                    let challenge = ntlm::Challenge::parse(token).ok()?;
                    let answer = challenge.authenticate(username, password, domain);
                    (format!("{scheme} {answer}"), true)
                }
            }
        }
    };
    let mut next = request.clone();
    next.headers
        .retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
    next.headers.push(("Authorization".to_owned(), header));
    Some(Answer {
        request: next,
        same_connection,
    })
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

/// The usual words for a status, such as `Not Found`; empty for one that has
/// none.
pub fn status_reason(status: u16) -> &'static str {
    http::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or_default()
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

/// Bytes as base64 text, much smaller in JSON than a list of numbers.
mod bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        BASE64.decode(text).map_err(serde::de::Error::custom)
    }
}

mod bytes_list {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use serde::{Deserialize, Deserializer, Serializer};

    #[allow(clippy::ptr_arg, reason = "serde passes the field as it is")]
    pub fn serialize<S: Serializer>(list: &Vec<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(list.iter().map(|b| BASE64.encode(b)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<u8>>, D::Error> {
        Vec::<String>::deserialize(d)?
            .into_iter()
            .map(|t| BASE64.decode(t).map_err(serde::de::Error::custom))
            .collect()
    }
}

/// A [`SentRequest`] as read back: its version is owned until it's matched
/// to one of the versions sent.
#[derive(Deserialize)]
struct SentRequestRead {
    method: String,
    url: String,
    version: String,
    headers: Vec<(String, String)>,
    #[serde(with = "bytes")]
    body: Vec<u8>,
}

impl<'de> Deserialize<'de> for SentRequest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        SentRequestRead::deserialize(d).map(Into::into)
    }
}

impl From<SentRequestRead> for SentRequest {
    fn from(read: SentRequestRead) -> Self {
        SentRequest {
            method: read.method,
            url: read.url,
            version: match read.version.as_str() {
                "HTTP/2" => "HTTP/2",
                "HTTP/1.0" => "HTTP/1.0",
                _ => "HTTP/1.1",
            },
            headers: read.headers,
            body: read.body,
        }
    }
}
