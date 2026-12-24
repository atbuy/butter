//! Looking up the host, connecting, and the TLS handshake, each timed.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::{Host, Url};

use super::identity::ClientAuth;
use super::proxy::{self, Proxy, ProxyKind};
use super::trust::{Refused, Trust, Verifier};
use super::{
    Connection, ErrorKind, HttpVersion, Options, SendError, ServerCertificate, TlsInfo,
    format_duration,
};

/// A plain or TLS connection.
pub(super) enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>, Arc<TlsContext>),
}

/// What a TLS connection needs to explain a client certificate refused
/// after the handshake, as TLS 1.3 servers do.
pub(super) struct TlsContext {
    authority: String,
    client_auth: Arc<ClientAuth>,
}

/// A client certificate missing or refused, explained.
#[derive(Debug)]
pub(super) struct ClientAuthFailure {
    text: String,
    /// The server (`host:port`), when it wants a certificate none was set
    /// for.
    wanted: Option<String>,
}

impl std::fmt::Display for ClientAuthFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for ClientAuthFailure {}

/// The [`SendError`] for a client certificate missing or refused, when
/// that is why `err` happened.
pub(super) fn client_auth_error(
    err: &(dyn std::error::Error + 'static),
    host: &str,
) -> Option<SendError> {
    let mut current = Some(err);
    while let Some(e) = current {
        let failure = e.downcast_ref::<ClientAuthFailure>().or_else(|| {
            e.downcast_ref::<io::Error>()
                .and_then(io::Error::get_ref)
                .and_then(|inner| inner.downcast_ref::<ClientAuthFailure>())
        });
        if let Some(failure) = failure {
            let mut error = SendError::new(
                ErrorKind::Tls,
                format!("the TLS handshake with `{host}` failed: {}", failure.text),
            );
            error.client_certificate_wanted.clone_from(&failure.wanted);
            return Some(error);
        }
        current = e.source();
    }
    None
}

/// The TLS alert a server ended the connection with, if that is what `err`
/// is.
fn alert_of(err: &io::Error) -> Option<rustls::AlertDescription> {
    match err.get_ref()?.downcast_ref::<rustls::Error>()? {
        rustls::Error::AlertReceived(alert) => Some(*alert),
        _ => None,
    }
}

/// Why the server ended the connection, when it was over the client
/// certificate.
fn client_auth_failure(
    alert: rustls::AlertDescription,
    client_auth: &ClientAuth,
    authority: &str,
) -> Option<ClientAuthFailure> {
    use rustls::AlertDescription as A;

    let Some(name) = client_auth.name() else {
        let wanted = match alert {
            A::CertificateRequired => true,
            A::HandshakeFailure | A::BadCertificate | A::CertificateUnknown => client_auth.asked(),
            _ => false,
        };
        return wanted.then(|| ClientAuthFailure {
            text: format!(
                "the server wants a client certificate, and none is set for `{authority}`"
            ),
            wanted: Some(authority.to_owned()),
        });
    };
    let text = match alert {
        A::UnknownCA => {
            format!("the server doesn't trust the issuer of the client certificate `{name}`")
        }
        A::CertificateExpired => {
            format!("the server says the client certificate `{name}` has expired")
        }
        A::CertificateRevoked => {
            format!("the server says the client certificate `{name}` was revoked")
        }
        A::AccessDenied => {
            format!("the server accepted the client certificate `{name}`, but denies it access")
        }
        A::BadCertificate | A::UnsupportedCertificate | A::CertificateUnknown => {
            format!("the server refused the client certificate `{name}`")
        }
        A::HandshakeFailure | A::DecryptError if client_auth.asked() => {
            format!("the server refused the client certificate `{name}`")
        }
        _ => return None,
    };
    Some(ClientAuthFailure { text, wanted: None })
}

impl TlsContext {
    /// `err` explained, when the server refused over the client
    /// certificate.
    fn explain(&self, err: io::Error) -> io::Error {
        match alert_of(&err)
            .and_then(|alert| client_auth_failure(alert, &self.client_auth, &self.authority))
        {
            Some(failure) => io::Error::other(failure),
            None => err,
        }
    }
}

/// An open connection and what it took to open it.
pub(super) struct Connected {
    pub stream: Stream,
    pub info: Connection,
    pub dns: Duration,
    pub connect: Duration,
    pub tls: Duration,
    /// Whether the server agreed to HTTP/2.
    pub http2: bool,
    /// Set when the request is given in full to an HTTP proxy.
    pub forward: Option<Forward>,
}

/// A plain request given in full to an HTTP proxy, and the proxy's
/// sign-in.
#[derive(Debug, Clone)]
pub(super) struct Forward {
    pub authorization: Option<String>,
}

/// How a request to `url` is given to `proxy`: in full, for a plain
/// request to an HTTP proxy, or `None` when it goes through a tunnel or
/// straight to the server.
pub(super) fn forward(url: &Url, proxy: Option<&Proxy>) -> Option<Forward> {
    let proxy = proxy?;
    (url.scheme() == "http" && proxy.kind() == ProxyKind::Http).then(|| Forward {
        authorization: proxy.authorization(),
    })
}

/// A TCP connection to the server, or through a proxy to it.
struct Reached {
    tcp: TcpStream,
    remote: SocketAddr,
    local: SocketAddr,
    dns: Duration,
    connect: Duration,
}

pub(super) async fn open(
    url: &Url,
    options: &Options,
    trust: &Arc<Trust>,
    proxy: Option<&Proxy>,
) -> Result<Connected, SendError> {
    let host = url.host().expect("checked before connecting");
    let port = url.port_or_known_default().unwrap_or(80);
    let host_name = match &host {
        Host::Domain(d) => (*d).to_owned(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    };
    let authority = match &host {
        Host::Ipv6(ip) => format!("[{ip}]:{port}"),
        _ => format!("{host_name}:{port}"),
    };
    let tls = url.scheme() == "https";
    let route = Route {
        host: &host,
        host_name: &host_name,
        port,
        authority: &authority,
        tunnel: tls,
        proxy,
        options,
    };
    let reached = route.reach().await?;
    let Reached {
        tcp,
        remote,
        local,
        dns,
        connect,
    } = reached;
    let proxy_name = proxy.map(ToString::to_string);

    if !tls {
        return Ok(Connected {
            stream: Stream::Plain(tcp),
            info: Connection {
                remote,
                local,
                tls: None,
                proxy: proxy_name,
            },
            dns,
            connect,
            tls: Duration::ZERO,
            http2: false,
            forward: forward(url, proxy),
        });
    }

    let started = Instant::now();
    let (stream, info, client_auth) =
        match handshake(tcp, &host_name, &authority, trust, options, true).await {
            Ok(done) => done,
            // Some older servers drop the connection when the first message is
            // as large as the post-quantum key exchange makes it. They take the
            // classic one, so ask again with that alone.
            Err(failed) if failed.reset => {
                let tcp = route.reach().await?.tcp;
                handshake(tcp, &host_name, &authority, trust, options, false)
                    .await
                    .map_err(|failed| failed.error)?
            }
            Err(failed) => return Err(failed.error),
        };
    let tls = started.elapsed();
    let alpn = info.alpn.clone();
    Ok(Connected {
        stream: Stream::Tls(
            Box::new(stream),
            Arc::new(TlsContext {
                authority,
                client_auth,
            }),
        ),
        info: Connection {
            remote,
            local,
            tls: Some(info),
            proxy: proxy_name,
        },
        dns,
        connect,
        tls,
        http2: alpn.as_deref() == Some("h2"),
        forward: None,
    })
}

/// Where a connection goes, and through what.
struct Route<'a> {
    host: &'a Host<&'a str>,
    host_name: &'a str,
    port: u16,
    /// `host:port`.
    authority: &'a str,
    /// Whether an HTTP proxy is asked for a tunnel, for TLS.
    tunnel: bool,
    proxy: Option<&'a Proxy>,
    options: &'a Options,
}

impl Route<'_> {
    /// A TCP connection to the server, through the proxy when there is
    /// one.
    async fn reach(&self) -> Result<Reached, SendError> {
        let Some(proxy) = self.proxy else {
            let started = Instant::now();
            let addresses = lookup(self.host, self.port, None).await?;
            let dns = started.elapsed();
            let started = Instant::now();
            let tcp = connect_any(
                &addresses,
                &format!("`{}`", self.host_name),
                "server",
                self.options.connect_timeout,
            )
            .await?;
            return Ok(reached(tcp, &addresses, dns, started.elapsed()));
        };
        let marked = |mut err: SendError| {
            err.proxy.get_or_insert_with(|| proxy.to_string());
            err
        };
        let (proxy_name, proxy_port) = (proxy.host(), proxy.port());
        let started = Instant::now();
        let proxy_addresses = match proxy_name.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, proxy_port)],
            Err(_) => lookup(&Host::Domain(proxy_name), proxy_port, Some("the proxy "))
                .await
                .map_err(marked)?,
        };
        // A SOCKS5 proxy is given an address Butter looks up, unless it
        // looks names up itself.
        let target = match (proxy.kind(), self.host) {
            // One address is given; IPv4, when there is one, since more
            // proxies reach it.
            (ProxyKind::Socks5, Host::Domain(_)) => {
                let addresses = lookup(self.host, self.port, None).await?;
                addresses
                    .iter()
                    .find(|a| a.is_ipv4())
                    .or(addresses.first())
                    .copied()
            }
            (_, Host::Ipv4(ip)) => Some(SocketAddr::new(IpAddr::V4(*ip), self.port)),
            (_, Host::Ipv6(ip)) => Some(SocketAddr::new(IpAddr::V6(*ip), self.port)),
            _ => None,
        };
        let dns = started.elapsed();

        let started = Instant::now();
        let mut tcp = connect_any(
            &proxy_addresses,
            &format!("the proxy `{proxy_name}`"),
            "proxy",
            self.options.connect_timeout,
        )
        .await
        .map_err(marked)?;
        let limit = self.options.connect_timeout;
        let through = async {
            match proxy.kind() {
                ProxyKind::Http if self.tunnel => {
                    proxy::connect_tunnel(&mut tcp, proxy, self.authority).await
                }
                ProxyKind::Http => Ok(()),
                ProxyKind::Socks5 | ProxyKind::Socks5h => {
                    proxy::socks5_connect(&mut tcp, proxy, self.host_name, target, self.port).await
                }
            }
        };
        match tokio::time::timeout(limit, through).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(proxy::proxy_error(
                    proxy,
                    ErrorKind::Timeout,
                    format!(
                        "the proxy `{}` didn't answer within {}{}",
                        proxy.authority(),
                        format_duration(limit),
                        match proxy.kind() {
                            ProxyKind::Http => "",
                            ProxyKind::Socks5 | ProxyKind::Socks5h => {
                                "; if it's an HTTP proxy, use `http://`"
                            }
                        }
                    ),
                ));
            }
        }
        Ok(reached(tcp, &proxy_addresses, dns, started.elapsed()))
    }
}

fn reached(tcp: TcpStream, addresses: &[SocketAddr], dns: Duration, connect: Duration) -> Reached {
    let _ = tcp.set_nodelay(true);
    let remote = tcp.peer_addr().unwrap_or(addresses[0]);
    let local = tcp
        .local_addr()
        .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
    Reached {
        tcp,
        remote,
        local,
        dns,
        connect,
    }
}

/// The addresses of `host`. `what` names it in an error, such as
/// "the proxy ".
async fn lookup(
    host: &Host<&str>,
    port: u16,
    what: Option<&str>,
) -> Result<Vec<SocketAddr>, SendError> {
    let addresses: Vec<SocketAddr> = match host {
        Host::Ipv4(ip) => vec![SocketAddr::new(IpAddr::V4(*ip), port)],
        Host::Ipv6(ip) => vec![SocketAddr::new(IpAddr::V6(*ip), port)],
        Host::Domain(domain) => tokio::net::lookup_host((*domain, port))
            .await
            .map_err(|e| {
                SendError::new(
                    ErrorKind::Dns,
                    format!(
                        "could not find the address of {}`{domain}`: {}",
                        what.unwrap_or(""),
                        dns_reason(&e)
                    ),
                )
            })?
            .collect(),
    };
    if addresses.is_empty() {
        return Err(SendError::new(
            ErrorKind::Dns,
            format!("{}`{host}` has no addresses", what.unwrap_or("")),
        ));
    }
    Ok(addresses)
}

/// A handshake that didn't finish.
struct Failed {
    error: SendError,
    /// The server dropped the connection without a word.
    reset: bool,
}

/// The TLS handshake, and what was agreed in it. `post_quantum` offers the
/// post-quantum key exchange first, as is the default.
async fn handshake(
    tcp: TcpStream,
    host_name: &str,
    authority: &str,
    trust: &Arc<Trust>,
    options: &Options,
    post_quantum: bool,
) -> Result<(TlsStream<TcpStream>, TlsInfo, Arc<ClientAuth>), Failed> {
    let unchecked = options.insecure || trust.skips(authority);
    let client_auth = Arc::new(ClientAuth::new(trust.identity_for(authority).cloned()));
    let config = tls_config(
        trust,
        unchecked,
        options,
        post_quantum,
        authority,
        client_auth.clone(),
    );
    let server_name = ServerName::try_from(host_name.to_owned()).map_err(|_| Failed {
        error: SendError::new(
            ErrorKind::InvalidRequest,
            format!("`{host_name}` is not a valid name for TLS"),
        ),
        reset: false,
    })?;
    let stream = TlsConnector::from(Arc::new(config))
        .connect(server_name, tcp)
        .await
        .map_err(|e| Failed {
            reset: post_quantum
                && matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
                ),
            error: {
                let (reason, certificate) = match alert_of(&e)
                    .and_then(|alert| client_auth_failure(alert, &client_auth, authority))
                {
                    Some(failure) => {
                        let mut error = SendError::new(
                            ErrorKind::Tls,
                            format!("the TLS handshake with `{host_name}` failed: {failure}"),
                        );
                        error.client_certificate_wanted = failure.wanted;
                        return Failed {
                            error,
                            reset: false,
                        };
                    }
                    None => tls_reason(&e),
                };
                let mut error = SendError::new(
                    ErrorKind::Tls,
                    format!("the TLS handshake with `{host_name}` failed: {reason}"),
                );
                error.certificate = certificate.map(|der| {
                    Box::new(ServerCertificate {
                        authority: authority.to_owned(),
                        der,
                    })
                });
                error
            },
        })?;

    let (_, session) = stream.get_ref();
    let info = TlsInfo {
        version: session
            .protocol_version()
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .replace("TLSv1_", "TLSv1."),
        cipher: session
            .negotiated_cipher_suite()
            .and_then(|c| c.suite().as_str())
            .unwrap_or("unknown")
            .to_owned(),
        alpn: session
            .alpn_protocol()
            .map(|p| String::from_utf8_lossy(p).into_owned()),
        certificates: session
            .peer_certificates()
            .unwrap_or_default()
            .iter()
            .map(|c| c.as_ref().to_vec())
            .collect(),
        insecure: unchecked,
        client_certificate_requested: client_auth.asked(),
        client_certificate: client_auth.asked().then(|| client_auth.name()).flatten(),
    };
    Ok((stream, info, client_auth))
}

/// Tries each address in turn, returning the first that connects. `host`
/// names it in an error, such as "`example.com`", and `role` says what it
/// is, such as "server".
async fn connect_any(
    addresses: &[SocketAddr],
    host: &str,
    role: &str,
    limit: Duration,
) -> Result<TcpStream, SendError> {
    let mut last = None;
    for address in addresses {
        match tokio::time::timeout(limit, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last = Some(connect_reason(&err, role)),
            Err(_) => last = Some(format!("no answer within {}", format_duration(limit))),
        }
    }
    let port = addresses[0].port();
    let reason = last.unwrap_or_default();
    let kind = if reason.starts_with("no answer") {
        ErrorKind::Timeout
    } else {
        ErrorKind::Connect
    };
    Err(SendError::new(
        kind,
        format!("could not connect to {host} on port {port}: {reason}"),
    ))
}

/// `unchecked` accepts any certificate; otherwise they are checked against
/// `trust` for `authority`.
fn tls_config(
    trust: &Arc<Trust>,
    unchecked: bool,
    options: &Options,
    post_quantum: bool,
    authority: &str,
    client_auth: Arc<ClientAuth>,
) -> ClientConfig {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    if !post_quantum {
        provider
            .kx_groups
            .retain(|group| group.name() != rustls::NamedGroup::X25519MLKEM768);
    }
    let provider = Arc::new(provider);
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("the default protocol versions are supported");
    let verifier: Arc<dyn ServerCertVerifier> = if unchecked {
        Arc::new(AcceptAny(provider))
    } else {
        Arc::new(Verifier::new(trust.clone(), provider, authority.to_owned()))
    };
    let mut config = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_cert_resolver(client_auth);
    config.alpn_protocols = match options.version {
        HttpVersion::Auto => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        HttpVersion::Http1 => vec![b"http/1.1".to_vec()],
    };
    config
}

/// Whether this computer, not the server, is why a connection can't be
/// opened: too many are open already, or no local port is free.
fn out_of_connections(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::AddrNotAvailable {
        return true;
    }
    // EMFILE and ENFILE, the same on every Unix; WSAEMFILE and WSAENOBUFS.
    let codes: &[i32] = if cfg!(windows) {
        &[10024, 10055]
    } else {
        &[24, 23]
    };
    err.raw_os_error().is_some_and(|code| codes.contains(&code))
}

const OUT_OF_CONNECTIONS: &str =
    "this computer can't open any more connections; send fewer requests at once";

fn dns_reason(err: &io::Error) -> String {
    let text = err.to_string();
    // Looking up a name needs a connection too, and doesn't say when it
    // couldn't have one: see whether one can be opened now.
    let out = out_of_connections(err)
        || std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .is_err_and(|e| out_of_connections(&e));
    if out {
        OUT_OF_CONNECTIONS.to_owned()
    } else if text.contains("not known")
        || text.contains("No address")
        || text.contains("not found")
    {
        "the name doesn't exist, or no DNS server could be reached".to_owned()
    } else {
        text
    }
}

/// Why connecting failed; `role` is what was connected to, such as
/// "server".
fn connect_reason(err: &io::Error, role: &str) -> String {
    if out_of_connections(err) {
        return OUT_OF_CONNECTIONS.to_owned();
    }
    match err.kind() {
        io::ErrorKind::ConnectionRefused => {
            format!("the connection was refused; is the {role} running?")
        }
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            "the host can't be reached from this network".into()
        }
        _ => err.to_string(),
    }
}

/// Why the handshake failed, and the server's certificate when that was
/// the reason.
fn tls_reason(err: &io::Error) -> (String, Option<Vec<u8>>) {
    let Some(inner) = err
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
    else {
        return (err.to_string(), None);
    };
    let text = match inner {
        rustls::Error::InvalidCertificate(rustls::CertificateError::Other(other)) => {
            match other.0.downcast_ref::<Refused>() {
                Some(refused) => {
                    let certificate = Some(refused.certificate.clone()).filter(|c| !c.is_empty());
                    return (refused.text.clone(), certificate);
                }
                None => format!("the certificate is not valid: {}", other.0),
            }
        }
        rustls::Error::InvalidCertificate(cert) => format!("the certificate is not valid: {cert}"),
        other => other.to_string(),
    };
    (text, None)
}

/// Accepts every certificate. Only used when the user turns TLS checks off.
#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s, context) => match Pin::new(s.as_mut()).poll_read(cx, buf) {
                Poll::Ready(Err(err)) => Poll::Ready(Err(context.explain(err))),
                other => other,
            },
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s, context) => match Pin::new(s.as_mut()).poll_write(cx, buf) {
                Poll::Ready(Err(err)) => Poll::Ready(Err(context.explain(err))),
                other => other,
            },
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s, context) => match Pin::new(s.as_mut()).poll_flush(cx) {
                Poll::Ready(Err(err)) => Poll::Ready(Err(context.explain(err))),
                other => other,
            },
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s, _) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_out_of_connections_does_not_blame_the_server() {
        let many = io::Error::from_raw_os_error(if cfg!(windows) { 10024 } else { 24 });
        let no_port = io::Error::from(io::ErrorKind::AddrNotAvailable);
        for err in [many, no_port] {
            assert_eq!(connect_reason(&err, "server"), OUT_OF_CONNECTIONS);
            assert_eq!(dns_reason(&err), OUT_OF_CONNECTIONS);
        }
        let refused = io::Error::from(io::ErrorKind::ConnectionRefused);
        assert!(connect_reason(&refused, "server").contains("refused"));
    }
}
