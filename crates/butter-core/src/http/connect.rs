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

use super::trust::{Refused, Trust, Verifier};
use super::{
    Connection, ErrorKind, HttpVersion, Options, SendError, ServerCertificate, TlsInfo,
    format_duration,
};

/// A plain or TLS connection.
pub(super) enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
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
}

pub(super) async fn open(
    url: &Url,
    options: &Options,
    trust: &Arc<Trust>,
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

    let started = Instant::now();
    let addresses: Vec<SocketAddr> = match host {
        Host::Ipv4(ip) => vec![SocketAddr::new(IpAddr::V4(ip), port)],
        Host::Ipv6(ip) => vec![SocketAddr::new(IpAddr::V6(ip), port)],
        Host::Domain(domain) => tokio::net::lookup_host((domain, port))
            .await
            .map_err(|e| {
                SendError::new(
                    ErrorKind::Dns,
                    format!(
                        "could not find the address of `{domain}`: {}",
                        dns_reason(&e)
                    ),
                )
            })?
            .collect(),
    };
    if addresses.is_empty() {
        return Err(SendError::new(
            ErrorKind::Dns,
            format!("`{host_name}` has no addresses"),
        ));
    }
    let dns = started.elapsed();

    let started = Instant::now();
    let tcp = connect_any(&addresses, &host_name, options.connect_timeout).await?;
    let connect = started.elapsed();
    let _ = tcp.set_nodelay(true);
    let remote = tcp.peer_addr().unwrap_or(addresses[0]);
    let local = tcp
        .local_addr()
        .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));

    if url.scheme() != "https" {
        return Ok(Connected {
            stream: Stream::Plain(tcp),
            info: Connection {
                remote,
                local,
                tls: None,
            },
            dns,
            connect,
            tls: Duration::ZERO,
            http2: false,
        });
    }

    let started = Instant::now();
    let (stream, info) = match handshake(tcp, &host_name, &authority, trust, options, true).await {
        Ok(done) => done,
        // Some older servers drop the connection when the first message is
        // as large as the post-quantum key exchange makes it. They take the
        // classic one, so ask again with that alone.
        Err(failed) if failed.reset => {
            let tcp = connect_any(&[remote], &host_name, options.connect_timeout).await?;
            let _ = tcp.set_nodelay(true);
            handshake(tcp, &host_name, &authority, trust, options, false)
                .await
                .map_err(|failed| failed.error)?
        }
        Err(failed) => return Err(failed.error),
    };
    let tls = started.elapsed();
    let alpn = info.alpn.clone();
    Ok(Connected {
        stream: Stream::Tls(Box::new(stream)),
        info: Connection {
            remote,
            local,
            tls: Some(info),
        },
        dns,
        connect,
        tls,
        http2: alpn.as_deref() == Some("h2"),
    })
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
) -> Result<(TlsStream<TcpStream>, TlsInfo), Failed> {
    let unchecked = options.insecure || trust.skips(authority);
    let config = tls_config(trust, unchecked, options, post_quantum, authority);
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
                let (reason, certificate) = tls_reason(&e);
                let mut error = SendError::new(
                    ErrorKind::Tls,
                    format!("the TLS handshake with `{host_name}` failed: {reason}"),
                );
                error.certificate = certificate.map(|der| ServerCertificate {
                    authority: authority.to_owned(),
                    der,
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
    };
    Ok((stream, info))
}

/// Tries each address in turn, returning the first that connects.
async fn connect_any(
    addresses: &[SocketAddr],
    host: &str,
    limit: Duration,
) -> Result<TcpStream, SendError> {
    let mut last = None;
    for address in addresses {
        match tokio::time::timeout(limit, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last = Some(connect_reason(&err)),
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
        format!("could not connect to `{host}` on port {port}: {reason}"),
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
        .with_no_client_auth();
    config.alpn_protocols = match options.version {
        HttpVersion::Auto => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        HttpVersion::Http1 => vec![b"http/1.1".to_vec()],
    };
    config
}

fn dns_reason(err: &io::Error) -> String {
    let text = err.to_string();
    if text.contains("not known") || text.contains("No address") || text.contains("not found") {
        "the name doesn't exist, or no DNS server could be reached".to_owned()
    } else {
        text
    }
}

fn connect_reason(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::ConnectionRefused => {
            "the connection was refused; is the server running?".into()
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
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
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
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}
