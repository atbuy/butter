//! The HTTP engine, against local servers only.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use butter_core::http::{
    ChallengeAuth, Client, ClientIdentity, ErrorKind, HttpRequest, HttpVersion, IdentityError,
    Options, Transfer, user_agent,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Received = Arc<Mutex<Vec<Vec<u8>>>>;

/// A server that answers each connection with `respond(request bytes)` and
/// then closes it, keeping every request exactly as received.
async fn serve(respond: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> (String, Received) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let received: Received = Arc::default();
    let log = received.clone();
    let respond = Arc::new(respond);
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let log = log.clone();
            let respond = respond.clone();
            tokio::spawn(async move {
                let request = read_request(&mut socket).await;
                log.lock().unwrap().push(request.clone());
                let response = respond(&String::from_utf8_lossy(&request));
                let _ = socket.write_all(&response).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{address}"), received)
}

/// Reads one request: the head, then as many bytes as Content-Length says.
async fn read_request(socket: &mut (impl AsyncReadExt + Unpin)) -> Vec<u8> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
            let length: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map_or(0, |v| v.trim().parse().unwrap());
            if data.len() >= end + 4 + length {
                return data;
            }
        }
        let n = socket.read(&mut chunk).await.unwrap();
        if n == 0 {
            return data;
        }
        data.extend_from_slice(&chunk[..n]);
    }
}

fn ok(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn redirect(status: &str, location: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n").into_bytes()
}

fn path_of(request: &str) -> &str {
    request.split(' ').nth(1).unwrap_or_default()
}

#[tokio::test]
async fn sends_headers_as_written_and_records_the_exact_bytes() {
    let (base, received) = serve(|_| ok("hello")).await;
    let request = HttpRequest::new("POST", &format!("{base}/items?page=2&q=a%20b"))
        .header("X-API-Key", "abc")
        .header("content-type", "application/json")
        .header("X-Twice", "1")
        .header("X-Twice", "2")
        .body(r#"{"a":1}"#);
    let exchange = Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();

    let sent = &received.lock().unwrap()[0];
    let host = base.trim_start_matches("http://");
    let expected = format!(
        "POST /items?page=2&q=a%20b HTTP/1.1\r\nHost: {host}\r\nX-API-Key: abc\r\ncontent-type: application/json\r\nX-Twice: 1\r\nX-Twice: 2\r\nUser-Agent: {}\r\nAccept: */*\r\nContent-Length: 7\r\n\r\n{{\"a\":1}}",
        user_agent()
    );
    assert_eq!(String::from_utf8_lossy(sent), expected);

    let hop = exchange.last();
    assert_eq!(hop.raw.request, sent.as_slice());
    assert_eq!(hop.raw.response, ok("hello"));
    assert!(hop.raw.exact);
    assert_eq!(hop.response.status, 200);
    assert_eq!(hop.response.reason, "OK");
    assert_eq!(hop.response.version, "HTTP/1.1");
    assert_eq!(hop.response.body, b"hello");
    assert_eq!(hop.response.header("content-type"), Some("text/plain"));
    assert_eq!(hop.connection.remote.to_string(), host);
    assert!(hop.connection.tls.is_none());
}

#[tokio::test]
async fn the_users_own_values_win_and_content_length_always_matches() {
    let (base, received) = serve(|_| ok("")).await;
    let request = HttpRequest::new("PUT", &format!("{base}/"))
        .header("user-agent", "my-tool/1")
        .header("Content-Length", "999")
        .header("Accept", "application/json")
        .body("four");
    Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    let sent = String::from_utf8_lossy(&received.lock().unwrap()[0]).into_owned();
    assert!(sent.contains("\r\nuser-agent: my-tool/1\r\n"), "{sent}");
    assert!(sent.contains("\r\nContent-Length: 4\r\n"), "{sent}");
    assert!(sent.contains("\r\nAccept: application/json\r\n"), "{sent}");
    assert!(!sent.contains("*/*"), "{sent}");
    assert!(!sent.contains("butter/"), "{sent}");

    // A GET with no body sends no Content-Length.
    Client::new()
        .send(&HttpRequest::new("GET", &base), &Options::default())
        .await
        .unwrap();
    let sent = String::from_utf8_lossy(&received.lock().unwrap()[1]).to_ascii_lowercase();
    assert!(!sent.contains("content-length"), "{sent}");
}

#[tokio::test]
async fn reads_every_kind_of_body_framing() {
    let (base, _) = serve(|request| match path_of(request) {
        "/chunked" => b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n7\r\n, world\r\n0\r\nX-Trailer: yes\r\n\r\n".to_vec(),
        "/close" => b"HTTP/1.0 200 OK\r\n\r\nuntil the end".to_vec(),
        "/continue" => b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok".to_vec(),
        "/empty" => b"HTTP/1.1 204 No Content\r\nContent-Length: 10\r\n\r\n".to_vec(),
        _ => ok("plain"),
    })
    .await;
    let client = Client::new();
    let get = |path: &str| HttpRequest::new("GET", &format!("{base}{path}"));
    let options = Options::default();

    let chunked = client.send(&get("/chunked"), &options).await.unwrap();
    assert_eq!(chunked.response().body, b"hello, world");
    assert!(
        chunked
            .last()
            .raw
            .response
            .ends_with(b"X-Trailer: yes\r\n\r\n")
    );

    let close = client.send(&get("/close"), &options).await.unwrap();
    assert_eq!(close.response().body, b"until the end");
    assert_eq!(close.response().version, "HTTP/1.0");

    let cont = client.send(&get("/continue"), &options).await.unwrap();
    assert_eq!(cont.response().status, 201);
    assert_eq!(cont.response().body, b"ok");

    let empty = client.send(&get("/empty"), &options).await.unwrap();
    assert_eq!(empty.response().status, 204);
    assert_eq!(empty.response().body, b"");

    let head = client
        .send(
            &HttpRequest::new("HEAD", &format!("{base}/plain")),
            &options,
        )
        .await
        .unwrap();
    assert_eq!(head.response().header("content-length"), Some("5"));
    assert_eq!(head.response().body, b"");
}

#[tokio::test]
async fn follows_redirects_and_records_every_hop() {
    let (base, received) = serve(|request| match path_of(request) {
        "/login" => redirect("302 Found", "/step"),
        "/step" => redirect("307 Temporary Redirect", "done?x=1"),
        "/done?x=1" => ok("arrived"),
        _ => ok("?"),
    })
    .await;
    let request = HttpRequest::new("POST", &format!("{base}/login"))
        .header("Content-Type", "text/plain")
        .body("payload");
    let exchange = Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();

    let summary: Vec<_> = exchange
        .hops
        .iter()
        .map(|h| {
            (
                h.request.method.as_str(),
                h.request.url.trim_start_matches(&base).to_owned(),
                h.response.status,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("POST", "/login".to_owned(), 302),
            ("GET", "/step".to_owned(), 307),
            ("GET", "/done?x=1".to_owned(), 200),
        ]
    );
    assert_eq!(exchange.response().body, b"arrived");
    // 302 turned the POST into a GET without its body or body headers.
    let second = String::from_utf8_lossy(&received.lock().unwrap()[1]).into_owned();
    assert!(
        !second.to_ascii_lowercase().contains("content-type"),
        "{second}"
    );
    assert!(second.ends_with("\r\n\r\n"), "{second}");
    assert!(exchange.total_time() >= exchange.hops[0].timing.total);
}

#[tokio::test]
async fn redirects_307_and_308_keep_the_method_and_body() {
    let (base, received) = serve(|request| match path_of(request) {
        "/a" => redirect("308 Permanent Redirect", "/b"),
        _ => ok("done"),
    })
    .await;
    let request = HttpRequest::new("PUT", &format!("{base}/a")).body("data");
    Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    let second = String::from_utf8_lossy(&received.lock().unwrap()[1]).into_owned();
    assert!(second.starts_with("PUT /b HTTP/1.1\r\n"), "{second}");
    assert!(second.ends_with("\r\n\r\ndata"), "{second}");
}

#[tokio::test]
async fn credentials_are_not_sent_to_another_site() {
    let (other, other_received) = serve(|_| ok("elsewhere")).await;
    let target = format!("{other}/landing");
    let (base, received) = serve(move |_| redirect("302 Found", &target)).await;
    let request = HttpRequest::new("GET", &format!("{base}/"))
        .header("Authorization", "Bearer secret")
        .header("Cookie", "session=1")
        .header("X-Kept", "yes");
    Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    let first = String::from_utf8_lossy(&received.lock().unwrap()[0]).into_owned();
    assert!(first.contains("Authorization: Bearer secret"), "{first}");
    let second = String::from_utf8_lossy(&other_received.lock().unwrap()[0]).into_owned();
    assert!(!second.contains("secret"), "{second}");
    assert!(!second.contains("session"), "{second}");
    assert!(second.contains("X-Kept: yes"), "{second}");
}

#[tokio::test]
async fn a_transfer_counts_the_last_body() {
    let (base, _) = serve(|request| match path_of(request) {
        "/old" => redirect("302 Found", "/new"),
        "/chunked" => b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n".to_vec(),
        _ => ok(&"x".repeat(100_000)),
    })
    .await;
    let transfer = Transfer::default();
    let options = Options {
        transfer: Some(transfer.clone()),
        ..Options::default()
    };
    let request = HttpRequest::new("GET", &format!("{base}/old"));
    Client::new().send(&request, &options).await.unwrap();
    assert_eq!(transfer.received(), 100_000);
    assert_eq!(transfer.total(), Some(100_000));

    // The size isn't known ahead, and the framing is counted too.
    let request = HttpRequest::new("GET", &format!("{base}/chunked"));
    Client::new().send(&request, &options).await.unwrap();
    assert!((5..=20).contains(&transfer.received()));
    assert_eq!(transfer.total(), None);
}

#[tokio::test]
async fn redirects_can_be_turned_off_or_limited() {
    let (base, _) = serve(|request| {
        let n: u32 = path_of(request)[1..].parse().unwrap_or(0);
        redirect("302 Found", &format!("/{}", n + 1))
    })
    .await;
    let request = HttpRequest::new("GET", &format!("{base}/0"));

    let options = Options {
        follow_redirects: false,
        ..Options::default()
    };
    let exchange = Client::new().send(&request, &options).await.unwrap();
    assert_eq!(exchange.hops.len(), 1);
    assert_eq!(exchange.response().status, 302);

    let options = Options {
        max_redirects: 3,
        ..Options::default()
    };
    let err = Client::new().send(&request, &options).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::TooManyRedirects);
    assert_eq!(err.hops.len(), 4);
    assert_eq!(err.to_string(), "stopped after 3 redirects");
}

#[tokio::test]
async fn decodes_compressed_bodies() {
    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }
    let text = "compressed ".repeat(100);
    let packed = gzip(text.as_bytes());
    let size = packed.len();
    let (base, _) = serve(move |request| {
        let (encoding, body) = match path_of(request) {
            "/gzip" => ("gzip", packed.clone()),
            _ => ("gzip", b"not gzip at all".to_vec()),
        };
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend(body);
        response
    })
    .await;

    let client = Client::new();
    let exchange = client
        .send(
            &HttpRequest::new("GET", &format!("{base}/gzip")),
            &Options::default(),
        )
        .await
        .unwrap();
    let response = exchange.response();
    assert_eq!(response.body, text.as_bytes());
    assert_eq!(response.encoded_size, size);
    assert!(response.decode_error.is_none());

    let options = Options {
        decompress: false,
        ..Options::default()
    };
    let exchange = client
        .send(&HttpRequest::new("GET", &format!("{base}/gzip")), &options)
        .await
        .unwrap();
    assert_eq!(exchange.response().body.len(), size);

    let exchange = client
        .send(
            &HttpRequest::new("GET", &format!("{base}/broken")),
            &Options::default(),
        )
        .await
        .unwrap();
    let response = exchange.response();
    assert_eq!(response.body, b"not gzip at all");
    assert!(
        response
            .decode_error
            .as_deref()
            .unwrap()
            .contains("not valid gzip"),
        "{:?}",
        response.decode_error
    );
}

#[tokio::test]
async fn explains_requests_that_cannot_be_sent() {
    let client = Client::new();
    let options = Options::default();
    let cases = [
        (
            HttpRequest::new("GET", "example.com/x"),
            "is not a full URL",
        ),
        (
            HttpRequest::new("GET", "ftp://example.com/"),
            "only http and https",
        ),
        (
            HttpRequest::new("GE T", "http://127.0.0.1/"),
            "not a valid method",
        ),
        (
            HttpRequest::new("GET", "http://127.0.0.1/").header("Bad Name", "x"),
            "not a valid header name",
        ),
        (
            HttpRequest::new("GET", "http://127.0.0.1/").header("X", "a\r\nInjected: 1"),
            "contains a line break",
        ),
        (
            HttpRequest::new("GET", "http://127.0.0.1:9/").header("Transfer-Encoding", "chunked"),
            "remove the `Transfer-Encoding` header",
        ),
    ];
    for (request, expected) in cases {
        let err = client.send(&request, &options).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest, "{err}");
        assert!(!err.is_network());
        assert!(err.to_string().contains(expected), "{err}");
    }
}

#[tokio::test]
async fn explains_network_failures() {
    let client = Client::new();
    let options = Options::default();

    // A port nothing listens on.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let err = client
        .send(
            &HttpRequest::new("GET", &format!("http://127.0.0.1:{port}/")),
            &options,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect);
    assert!(err.is_network());
    assert_eq!(
        err.to_string(),
        format!(
            "could not connect to `127.0.0.1` on port {port}: the connection was refused; is the server running?"
        )
    );

    // `.invalid` names never exist.
    let err = client
        .send(&HttpRequest::new("GET", "http://butter.invalid/"), &options)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Dns);
    assert!(
        err.to_string()
            .starts_with("could not find the address of `butter.invalid`"),
        "{err}"
    );

    // A server that never answers.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = silent.local_addr().unwrap();
    let options = Options {
        timeout: Some(Duration::from_millis(200)),
        ..Options::default()
    };
    let err = client
        .send(
            &HttpRequest::new("GET", &format!("http://{address}/")),
            &options,
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert_eq!(err.to_string(), "127.0.0.1 did not respond within 200 ms");
    drop(silent);

    // A server that hangs up mid-body.
    let (base, _) = serve(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort".to_vec()).await;
    let err = client
        .send(&HttpRequest::new("GET", &base), &Options::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Io);
    assert!(
        err.to_string().contains("before the response was complete"),
        "{err}"
    );

    // Something that isn't HTTP.
    let (base, _) = serve(|_| b"SSH-2.0-OpenSSH_9.0\r\n\r\n".to_vec()).await;
    let err = client
        .send(&HttpRequest::new("GET", &base), &Options::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Protocol);
    assert!(
        err.to_string().contains("sent an invalid response"),
        "{err}"
    );
}

#[tokio::test]
async fn timing_adds_up() {
    let (base, _) = serve(|_| ok("x")).await;
    let exchange = Client::new()
        .send(&HttpRequest::new("GET", &base), &Options::default())
        .await
        .unwrap();
    let t = exchange.last().timing;
    let phases = t.dns + t.connect + t.tls + t.send + t.wait + t.download;
    assert!(phases <= t.total, "{t:?}");
    assert_eq!(t.tls, Duration::ZERO);
}

// --- TLS and HTTP/2 -------------------------------------------------------

struct TlsServer {
    url: String,
    ca_pem: String,
}

/// A TLS server for `localhost` with a fresh self-signed certificate,
/// offering the given ALPN protocols and answering HTTP/1.1 or HTTP/2.
async fn tls_server(alpn: &[&[u8]]) -> TlsServer {
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    serve_tls(generated.cert.der().clone(), &generated.signing_key, alpn).await
}

/// A TLS server for `localhost` presenting `cert`.
async fn serve_tls(
    cert: rustls::pki_types::CertificateDer<'static>,
    signing_key: &rcgen::KeyPair,
    alpn: &[&[u8]],
) -> TlsServer {
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

    let ca_pem = pem_of(&cert);
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(signing_key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    serve_config(config, ca_pem).await
}

/// A TLS server with `config`, answering "secure".
async fn serve_config(config: rustls::ServerConfig, ca_pem: String) -> TlsServer {
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                if tls.get_ref().1.alpn_protocol() == Some(b"h2") {
                    serve_h2(tls).await;
                } else {
                    read_request(&mut tls).await;
                    let _ = tls.write_all(&ok("secure")).await;
                    let _ = tls.shutdown().await;
                }
            });
        }
    });
    TlsServer {
        url: format!("https://localhost:{}/path?q=1", address.port()),
        ca_pem,
    }
}

fn no_secrets() -> Box<dyn butter_core::secrets::SecretStore> {
    Box::new(butter_core::secrets::MemoryStore::new())
}

fn pem_of(cert: &[u8]) -> String {
    use base64::Engine as _;
    let text = base64::engine::general_purpose::STANDARD.encode(cert);
    let lines: Vec<&str> = text
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        lines.join("\n")
    )
}

/// A self-signed certificate made the way OpenSSL makes them by default:
/// its own certificate authority.
fn self_signed_authority(
    names: &[&str],
    common_name: &str,
    valid: (i32, i32),
) -> (rustls::pki_types::CertificateDer<'static>, rcgen::KeyPair) {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params =
        rcgen::CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>())
            .unwrap();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, common_name);
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.not_before = rcgen::date_time_ymd(valid.0, 1, 1);
    params.not_after = rcgen::date_time_ymd(valid.1, 1, 1);
    let cert = params.self_signed(&key).unwrap();
    (cert.der().clone(), key)
}

/// Sends to `server` trusting only its certificate, and returns the error.
async fn refusal(server: &TlsServer, trusted: bool) -> String {
    let mut client = Client::without_system_roots();
    if trusted {
        client
            .add_root_certificates_pem(server.ca_pem.as_bytes())
            .unwrap();
    }
    let err = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls);
    err.to_string()
}

#[tokio::test]
async fn a_trusted_self_signed_authority_is_accepted_as_the_server() {
    let (cert, key) = self_signed_authority(&["localhost"], "localhost", (2020, 2090));
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    let mut client = Client::without_system_roots();
    client
        .add_root_certificates_pem(server.ca_pem.as_bytes())
        .unwrap();
    let exchange = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    assert_eq!(exchange.last().response.body, b"secure");
}

#[tokio::test]
async fn a_trusted_certificate_still_needs_the_right_name() {
    let (cert, key) = self_signed_authority(
        &["api.example.test", "*.example.test", "10.0.0.7"],
        "api",
        (2020, 2090),
    );
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    assert_eq!(
        refusal(&server, true).await,
        "the TLS handshake with `localhost` failed: the certificate is for \
         `api.example.test`, `*.example.test` and `10.0.0.7`, not `localhost`"
    );
}

#[tokio::test]
async fn a_trusted_certificate_still_needs_to_be_in_date() {
    let (cert, key) = self_signed_authority(&["localhost"], "localhost", (2019, 2021));
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    assert!(
        refusal(&server, true)
            .await
            .ends_with("the certificate expired on 1 Jan 2021"),
    );
    let (cert, key) = self_signed_authority(&["localhost"], "localhost", (2090, 2095));
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    assert!(refusal(&server, true).await.ends_with(
        "the certificate is only valid from 1 Jan 2090; is this computer's clock right?"
    ));
}

#[tokio::test]
async fn a_server_that_drops_the_post_quantum_hello_is_asked_again() {
    let server = tls_server(&[b"http/1.1"]).await;
    let port: u16 = server.url["https://localhost:".len()..]
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // In front of the server: drops the first connection once it has the
    // client's first message, and passes the next through.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front = listener.local_addr().unwrap().port();
    let hellos: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let seen = hellos.clone();
    tokio::spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut hello = vec![0; 16 * 1024];
            let n = client.read(&mut hello).await.unwrap();
            hello.truncate(n);
            let first = {
                let mut seen = seen.lock().unwrap();
                seen.push(hello.clone());
                seen.len() == 1
            };
            if first {
                drop(client);
                continue;
            }
            let mut backend = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            backend.write_all(&hello).await.unwrap();
            tokio::spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut backend).await;
            });
        }
    });
    let mut client = Client::without_system_roots();
    client
        .add_root_certificates_pem(server.ca_pem.as_bytes())
        .unwrap();
    let url = format!("https://localhost:{front}/");
    let exchange = client
        .send(&HttpRequest::new("GET", &url), &Options::default())
        .await
        .unwrap();
    assert_eq!(exchange.last().response.body, b"secure");
    // X25519MLKEM768 (0x11EC): offered first, left out the second time;
    // X25519 (0x001D) both times.
    let hellos = hellos.lock().unwrap();
    assert_eq!(hellos.len(), 2);
    let (first, second) = (offered_groups(&hellos[0]), offered_groups(&hellos[1]));
    assert!(
        first.contains(&0x11EC) && first.contains(&0x001D),
        "{first:x?}"
    );
    assert!(
        !second.contains(&0x11EC) && second.contains(&0x001D),
        "{second:x?}"
    );
}

/// The key exchange groups a TLS `ClientHello` offers, from its
/// `supported_groups` extension.
fn offered_groups(hello: &[u8]) -> Vec<u16> {
    let u16_at = |at: usize| u16::from_be_bytes([hello[at], hello[at + 1]]);
    // Record header (5), handshake header (4), version (2), random (32).
    let mut at = 5 + 4 + 2 + 32;
    at += 1 + usize::from(hello[at]); // session id
    at += 2 + usize::from(u16_at(at)); // cipher suites
    at += 1 + usize::from(hello[at]); // compression methods
    let end = at + 2 + usize::from(u16_at(at));
    at += 2;
    while at < end {
        let (kind, len) = (u16_at(at), usize::from(u16_at(at + 2)));
        if kind == 0x000A {
            let list = usize::from(u16_at(at + 4));
            return (0..list / 2).map(|i| u16_at(at + 6 + i * 2)).collect();
        }
        at += 4 + len;
    }
    Vec::new()
}

fn port_of(url: &str) -> u16 {
    url.rsplit_once(':')
        .unwrap()
        .1
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn a_refusal_carries_the_certificate() {
    let (cert, key) = self_signed_authority(&["localhost"], "Dev server", (2020, 2090));
    let server = serve_tls(cert.clone(), &key, &[b"http/1.1"]).await;
    let err = Client::without_system_roots()
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap_err();
    let refused = err
        .certificate
        .expect("the certificate comes with the error");
    assert_eq!(
        refused.authority,
        format!("localhost:{}", port_of(&server.url))
    );
    assert_eq!(refused.der, cert.as_ref());
    let info = refused.info().unwrap();
    assert_eq!(info.common_name.as_deref(), Some("Dev server"));
    assert_eq!(info.names, ["localhost"]);
    assert!(info.self_signed && info.authority);
    assert_eq!(info.sha256.len(), 32 * 3 - 1);
}

#[tokio::test]
async fn an_exception_trusts_one_certificate_for_one_server() {
    // Expired and for another name: an exception takes it as it is.
    let (cert, key) = self_signed_authority(&["elsewhere.test"], "x", (2019, 2021));
    let server = serve_tls(cert.clone(), &key, &[b"http/1.1"]).await;
    let port = port_of(&server.url);
    let mut client = Client::without_system_roots();
    client.trust_certificate_for(&format!("localhost:{}", port + 1), cert.as_ref().to_vec());
    let other_port = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await;
    assert!(
        other_port.is_err(),
        "an exception is for its own server only"
    );
    client.trust_certificate_for(&format!("LOCALHOST:{port}"), cert.as_ref().to_vec());
    let exchange = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    assert_eq!(exchange.last().response.body, b"secure");
    assert!(!exchange.last().connection.tls.as_ref().unwrap().insecure);
}

#[tokio::test]
async fn checks_can_be_skipped_for_one_server() {
    let server = tls_server(&[b"http/1.1"]).await;
    let mut client = Client::without_system_roots();
    client.skip_checks_for(&format!("localhost:{}", port_of(&server.url)));
    let exchange = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    assert!(exchange.last().connection.tls.as_ref().unwrap().insecure);
    let other = tls_server(&[b"http/1.1"]).await;
    assert!(
        client
            .send(&HttpRequest::new("GET", &other.url), &Options::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn exceptions_are_kept_with_the_collection() {
    use butter_core::local::LocalSettings;

    let (cert, key) = self_signed_authority(&["localhost"], "localhost", (2020, 2090));
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    let refused = Client::without_system_roots()
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap_err()
        .certificate
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut local = LocalSettings::default();
    local.trust_certificate(&refused);
    local.set_skip_certificate_checks("example.test:443", true);
    local.save(dir.path()).unwrap();
    let text = std::fs::read_to_string(LocalSettings::path(dir.path())).unwrap();
    assert!(text.contains("\"trustedCertificates\""), "{text}");
    assert!(text.contains("-----BEGIN CERTIFICATE-----"), "{text}");
    assert!(
        text.contains("\"skipCertificateChecks\": [\n    \"example.test:443\""),
        "{text}"
    );

    let local = LocalSettings::load(dir.path()).unwrap();
    let (client, problems) =
        local.configure(dir.path(), &Client::without_system_roots(), no_secrets);
    assert!(problems.is_empty(), "{problems:?}");
    let exchange = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    assert_eq!(exchange.last().response.body, b"secure");
}

#[tokio::test]
async fn ca_files_are_kept_with_the_collection() {
    use butter_core::local::{LocalSettings, read_certificate_file};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    let outside = dir.path().join("elsewhere");
    std::fs::create_dir_all(root.join("certs")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    // One authority in PEM inside the collection, one in DER outside it.
    let (inner, inner_key) = self_signed_authority(&["localhost"], "Shop CA", (2020, 2090));
    let (outer, outer_key) = self_signed_authority(&["localhost"], "Other CA", (2020, 2090));
    std::fs::write(root.join("certs/ca.pem"), pem_of(&inner)).unwrap();
    std::fs::write(outside.join("other.der"), outer.as_ref()).unwrap();
    std::fs::write(outside.join("notes.txt"), "not a certificate").unwrap();
    let infos = read_certificate_file(&outside.join("other.der")).unwrap();
    assert_eq!(infos[0].common_name.as_deref(), Some("Other CA"));
    assert_eq!(
        read_certificate_file(&outside.join("notes.txt")).unwrap_err(),
        "it isn't a certificate file"
    );
    assert_eq!(
        read_certificate_file(&outside.join("gone.pem")).unwrap_err(),
        "the file is gone"
    );

    let mut local = LocalSettings::default();
    assert_eq!(
        local.add_ca_file(&root, &root.join("certs/ca.pem")),
        "certs/ca.pem"
    );
    let other = local.add_ca_file(&root, &outside.join("other.der"));
    assert_eq!(other, outside.join("other.der").to_string_lossy());
    local.add_ca_file(&root, &root.join("certs/ca.pem"));
    local.add_ca_file(&root, &outside.join("gone.pem"));
    assert_eq!(local.ca_files().len(), 3);
    local.save(&root).unwrap();

    let local = LocalSettings::load(&root).unwrap();
    let (client, problems) = local.configure(&root, &Client::without_system_roots(), no_secrets);
    assert_eq!(
        problems,
        [format!(
            "the CA file `{}` isn't used: the file is gone",
            outside.join("gone.pem").display()
        )]
    );
    for (cert, key) in [(inner, inner_key), (outer, outer_key)] {
        let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
        let exchange = client
            .send(&HttpRequest::new("GET", &server.url), &Options::default())
            .await
            .unwrap();
        assert_eq!(exchange.last().response.body, b"secure");
    }
    let mut local = local;
    local.remove_ca_file("certs/ca.pem");
    local.remove_ca_file(&outside.join("gone.pem").to_string_lossy());
    assert_eq!(local.ca_files(), [other]);
}

#[tokio::test]
async fn an_untrusted_self_signed_authority_is_called_untrusted() {
    let (cert, key) = self_signed_authority(&["localhost"], "localhost", (2020, 2090));
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    assert!(
        refusal(&server, false)
            .await
            .ends_with("the certificate is self-signed, and this computer doesn't trust it"),
    );
    // Another certificate of the same name trusted instead.
    let (other, _) = self_signed_authority(&["localhost"], "localhost", (2020, 2090));
    let mut server = server;
    server.ca_pem = pem_of(&other);
    assert!(
        refusal(&server, true)
            .await
            .ends_with("the certificate is self-signed, and this computer doesn't trust it"),
    );
}

#[tokio::test]
async fn a_name_only_in_the_common_name_is_explained() {
    let (cert, key) = self_signed_authority(&[], "localhost", (2020, 2090));
    let server = serve_tls(cert, &key, &[b"http/1.1"]).await;
    assert!(refusal(&server, true).await.ends_with(
        "the certificate names no host: it has no subject alternative names, \
         and its common name (`localhost`) isn't used for this"
    ));
}

#[tokio::test]
async fn a_wrong_name_under_a_trusted_authority_is_explained() {
    // Signed by a trusted authority, so rustls itself finds the wrong name.
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name
        .push(rcgen::DnType::CommonName, "Test authority");
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let key = rcgen::KeyPair::generate().unwrap();
    let mut leaf = rcgen::CertificateParams::new(vec!["shop.test".to_owned()]).unwrap();
    leaf.distinguished_name
        .push(rcgen::DnType::CommonName, "shop.test");
    let leaf = leaf.signed_by(&key, &issuer).unwrap();
    let mut server = serve_tls(leaf.der().clone(), &key, &[b"http/1.1"]).await;
    server.ca_pem = ca_cert.pem();
    assert!(
        refusal(&server, true)
            .await
            .ends_with("the certificate is for `shop.test`, not `localhost`"),
    );
    // Not trusted at all: said as such, not as self-signed.
    assert!(
        refusal(&server, false)
            .await
            .ends_with("the certificate is not signed by an authority this computer trusts"),
    );
}

async fn serve_h2(io: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static) {
    use http_body_util::Full;
    use hyper::body::Bytes;
    let service = hyper::service::service_fn(
        |request: hyper::Request<hyper::body::Incoming>| async move {
            let echoed = request
                .headers()
                .get("x-echo")
                .map_or_default(|v| v.to_str().unwrap().to_owned());
            Ok::<_, std::convert::Infallible>(
                hyper::Response::builder()
                    .header("X-Echoed", echoed)
                    .body(Full::new(Bytes::from_static(b"over h2")))
                    .unwrap(),
            )
        },
    );
    let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
        .serve_connection(hyper_util::rt::TokioIo::new(io), service)
        .await;
}

#[tokio::test]
async fn untrusted_certificates_are_refused_with_a_reason() {
    let server = tls_server(&[b"http/1.1"]).await;
    let err = Client::new()
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls);
    assert!(
        err.to_string()
            .ends_with("the certificate is self-signed, and this computer doesn't trust it"),
        "{err}"
    );
}

#[tokio::test]
async fn trusts_an_added_certificate_authority() {
    let server = tls_server(&[b"http/1.1"]).await;
    let mut client = Client::without_system_roots();
    assert_eq!(
        client
            .add_root_certificates_pem(server.ca_pem.as_bytes())
            .unwrap(),
        1
    );
    let exchange = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    let hop = exchange.last();
    assert_eq!(hop.response.body, b"secure");
    assert_eq!(hop.response.version, "HTTP/1.1");
    let tls = hop.connection.tls.as_ref().unwrap();
    assert_eq!(tls.version, "TLSv1.3");
    assert_eq!(tls.alpn.as_deref(), Some("http/1.1"));
    assert_eq!(tls.certificates.len(), 1);
    assert!(!tls.insecure);
    assert!(hop.timing.tls > Duration::ZERO);
    // The raw view shows the request inside TLS.
    assert!(
        hop.raw
            .request
            .starts_with(b"GET /path?q=1 HTTP/1.1\r\nHost: localhost:")
    );

    assert!(
        Client::without_system_roots()
            .add_root_certificates_pem(b"not a certificate")
            .is_err()
    );
}

#[tokio::test]
async fn insecure_mode_accepts_any_certificate() {
    let server = tls_server(&[b"http/1.1"]).await;
    let options = Options {
        insecure: true,
        ..Options::default()
    };
    let exchange = Client::new()
        .send(&HttpRequest::new("GET", &server.url), &options)
        .await
        .unwrap();
    assert_eq!(exchange.response().body, b"secure");
    assert!(exchange.last().connection.tls.as_ref().unwrap().insecure);
}

#[tokio::test]
async fn uses_http2_when_the_server_offers_it() {
    let server = tls_server(&[b"h2", b"http/1.1"]).await;
    let mut client = Client::without_system_roots();
    client
        .add_root_certificates_pem(server.ca_pem.as_bytes())
        .unwrap();
    let request = HttpRequest::new("GET", &server.url).header("X-Echo", "Hi");

    let transfer = Transfer::default();
    let options = Options {
        transfer: Some(transfer.clone()),
        ..Options::default()
    };
    let exchange = client.send(&request, &options).await.unwrap();
    assert_eq!((transfer.received(), transfer.total()), (7, Some(7)));
    let hop = exchange.last();
    assert_eq!(hop.response.version, "HTTP/2");
    assert_eq!(hop.response.status, 200);
    assert_eq!(hop.response.body, b"over h2");
    assert_eq!(hop.response.header("x-echoed"), Some("Hi"));
    assert_eq!(
        hop.connection.tls.as_ref().unwrap().alpn.as_deref(),
        Some("h2")
    );
    assert!(!hop.raw.exact);
    let raw = String::from_utf8_lossy(&hop.raw.request);
    assert!(
        raw.starts_with("GET /path?q=1 HTTP/2\r\n:authority: localhost:"),
        "{raw}"
    );
    assert!(raw.contains("\r\nx-echo: Hi\r\n"), "{raw}");
    assert!(!raw.contains("\r\nhost:"), "{raw}");
    assert!(String::from_utf8_lossy(&hop.raw.response).starts_with("HTTP/2 200\r\n"));

    // Asking for HTTP/1.1 gets HTTP/1.1 from the same server.
    let options = Options {
        version: HttpVersion::Http1,
        ..Options::default()
    };
    let exchange = client.send(&request, &options).await.unwrap();
    assert_eq!(exchange.response().version, "HTTP/1.1");
}

/// A field of a Digest `Authorization` header, quoted or not.
fn digest_field<'a>(header: &'a str, name: &str) -> &'a str {
    let at = header.find(&format!("{name}=")).unwrap() + name.len() + 1;
    let rest = &header[at..];
    match rest.strip_prefix('"') {
        Some(quoted) => &quoted[..quoted.find('"').unwrap()],
        None => &rest[..rest.find(',').unwrap_or(rest.len())],
    }
}

fn md5_hex(text: &str) -> String {
    use md5::Digest as _;
    md5::Md5::digest(text)
        .iter()
        .fold(String::new(), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[tokio::test]
async fn digest_auth_answers_the_challenge_and_keeps_the_401_as_a_hop() {
    let (base, received) = serve(|request| {
        let Some(line) = request
            .lines()
            .find(|l| l.starts_with("Authorization: Digest "))
        else {
            return b"HTTP/1.1 401 Unauthorized\r\n\
                WWW-Authenticate: Basic realm=\"shop\"\r\n\
                WWW-Authenticate: Digest realm=\"shop\", qop=\"auth\", nonce=\"abc\", opaque=\"xyz\"\r\n\
                Content-Length: 0\r\n\r\n"
                .to_vec();
        };
        // Checked the server's way, independently of the client's code.
        let header = line.trim_start_matches("Authorization: ");
        let field = |name| digest_field(header, name);
        let ha1 = md5_hex("ada:shop:s3cret");
        let ha2 = md5_hex(&format!("GET:{}", field("uri")));
        let expected = md5_hex(&format!(
            "{ha1}:abc:{}:{}:auth:{ha2}",
            field("nc"),
            field("cnonce")
        ));
        if field("response") == expected && field("opaque") == "xyz" && field("username") == "ada"
        {
            ok("welcome")
        } else {
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_vec()
        }
    })
    .await;
    let mut request = HttpRequest::new("GET", &format!("{base}/orders?page=2"));
    request.challenge = Some(ChallengeAuth::Digest {
        username: "ada".into(),
        password: "s3cret".into(),
    });
    let exchange = Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    let statuses: Vec<u16> = exchange.hops.iter().map(|h| h.response.status).collect();
    assert_eq!(statuses, [401, 200]);
    assert_eq!(exchange.response().body, b"welcome");
    let second = String::from_utf8_lossy(&received.lock().unwrap()[1]).into_owned();
    assert!(second.contains("uri=\"/orders?page=2\""), "{second}");
    // The password itself is never sent.
    assert!(!second.contains("s3cret"));
}

#[tokio::test]
async fn a_wrong_password_ends_with_the_second_401() {
    let (base, received) = serve(|_| {
        b"HTTP/1.1 401 Unauthorized\r\n\
          WWW-Authenticate: Digest realm=\"r\", nonce=\"n\"\r\nContent-Length: 0\r\n\r\n"
            .to_vec()
    })
    .await;
    let mut request = HttpRequest::new("GET", &format!("{base}/"));
    request.challenge = Some(ChallengeAuth::Digest {
        username: "a".into(),
        password: "wrong".into(),
    });
    let exchange = Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    // Answered once, never again.
    assert_eq!(exchange.hops.len(), 2);
    assert_eq!(received.lock().unwrap().len(), 2);
    assert_eq!(exchange.response().status, 401);
}

#[tokio::test]
async fn aws_headers_and_digest_credentials_stay_behind_on_another_site() {
    let (other, other_received) = serve(|_| {
        b"HTTP/1.1 401 Unauthorized\r\n\
          WWW-Authenticate: Digest realm=\"r\", nonce=\"n\"\r\nContent-Length: 0\r\n\r\n"
            .to_vec()
    })
    .await;
    let target = format!("{other}/landing");
    let (base, _) = serve(move |_| redirect("302 Found", &target)).await;
    let mut request = HttpRequest::new("GET", &format!("{base}/"))
        .header("X-Amz-Date", "20150830T123600Z")
        .header("X-Amz-Security-Token", "tok");
    request.challenge = Some(ChallengeAuth::Digest {
        username: "a".into(),
        password: "p".into(),
    });
    let exchange = Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    // The other site's challenge isn't answered with these credentials.
    assert_eq!(exchange.hops.len(), 2);
    let landing = String::from_utf8_lossy(&other_received.lock().unwrap()[0]).into_owned();
    assert!(
        !landing.to_ascii_lowercase().contains("x-amz-"),
        "{landing}"
    );
}

/// A server that keeps each connection open and does NTLM with a fixed
/// challenge: the last message is checked here, the way a server does, and
/// only on the connection that got the challenge. Each request is logged
/// with the number of its connection.
async fn ntlm_server(close_after_challenge: bool) -> (String, Arc<Mutex<Vec<(usize, String)>>>) {
    use base64::Engine as _;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let log: Arc<Mutex<Vec<(usize, String)>>> = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        let mut number = 0;
        loop {
            number += 1;
            let (mut socket, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut challenged = false;
                loop {
                    let request = read_request(&mut socket).await;
                    if request.is_empty() {
                        return;
                    }
                    let text = String::from_utf8_lossy(&request).into_owned();
                    seen.lock().unwrap().push((number, text.clone()));
                    let token = text
                        .lines()
                        .find_map(|l| l.strip_prefix("Authorization: NTLM "))
                        .map(|t| base64::engine::general_purpose::STANDARD.decode(t).unwrap());
                    let (status, extra, close) = match token {
                        None => (
                            "401 Unauthorized",
                            "WWW-Authenticate: Negotiate\r\nWWW-Authenticate: NTLM\r\n".to_owned(),
                            false,
                        ),
                        Some(t) if t[8] == 1 => {
                            challenged = true;
                            let challenge =
                                base64::engine::general_purpose::STANDARD.encode(NTLM_CHALLENGE);
                            (
                                "401 Unauthorized",
                                format!("WWW-Authenticate: NTLM {challenge}\r\n"),
                                close_after_challenge,
                            )
                        }
                        Some(t) if challenged && ntlm_answer_is_right(&t) => {
                            ("200 OK", String::new(), false)
                        }
                        Some(_) => ("401 Unauthorized", String::new(), true),
                    };
                    let connection = if close { "Connection: close\r\n" } else { "" };
                    let body = if status == "200 OK" { "welcome" } else { "" };
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{extra}{connection}Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    if close {
                        let _ = socket.shutdown().await;
                        return;
                    }
                }
            });
        }
    });
    (format!("http://{address}"), log)
}

/// A challenge message: Unicode, challenge 0123456789abcdef, the target
/// information `Domain` and `Server` (as in Microsoft's MS-NLMP examples).
const NTLM_CHALLENGE: [u8; 84] = {
    let mut m = [0u8; 84];
    let head: [u8; 48] = [
        b'N', b'T', b'L', b'M', b'S', b'S', b'P', 0, 2, 0, 0, 0, 0, 0, 0, 0, 48, 0, 0, 0, 0x35,
        0x82, 0x8a, 0xe2, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0, 0, 0, 0, 0, 0, 0, 0,
        36, 0, 36, 0, 48, 0, 0, 0,
    ];
    let info: [u8; 36] = [
        2, 0, 12, 0, b'D', 0, b'o', 0, b'm', 0, b'a', 0, b'i', 0, b'n', 0, 1, 0, 12, 0, b'S', 0,
        b'e', 0, b'r', 0, b'v', 0, b'e', 0, b'r', 0, 0, 0, 0, 0,
    ];
    let mut i = 0;
    while i < 48 {
        m[i] = head[i];
        i += 1;
    }
    while i < 84 {
        m[i] = info[i - 48];
        i += 1;
    }
    m
};

/// Checks a version 2 NTLM answer for `CORP\ada` with the password `s3cret`.
fn ntlm_answer_is_right(message: &[u8]) -> bool {
    use hmac::{KeyInit as _, Mac as _};
    use md4::Digest as _;
    let field = |at: usize| {
        let len = usize::from(u16::from_le_bytes([message[at], message[at + 1]]));
        let offset = u32::from_le_bytes(message[at + 4..at + 8].try_into().unwrap()) as usize;
        &message[offset..offset + len]
    };
    let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let hmac = |key: &[u8], data: &[&[u8]]| {
        let mut mac = hmac::Hmac::<md5::Md5>::new_from_slice(key).unwrap();
        for d in data {
            mac.update(d);
        }
        mac.finalize().into_bytes().to_vec()
    };
    let (nt, domain, user) = (field(20), field(28), field(36));
    if domain != utf16("CORP") || user != utf16("ada") || nt.len() < 16 {
        return false;
    }
    let hash = md4::Md4::digest(utf16("s3cret"));
    let key = hmac(&hash, &[&utf16("ADACORP")]);
    hmac(&key, &[&NTLM_CHALLENGE[24..32], &nt[16..]]) == nt[..16]
}

fn ntlm_request(base: &str) -> HttpRequest {
    let mut request = HttpRequest::new("POST", &format!("{base}/report")).body("data");
    request.challenge = Some(ChallengeAuth::Ntlm {
        username: "CORP\\ada".into(),
        password: "s3cret".into(),
        domain: String::new(),
    });
    request
}

#[tokio::test]
async fn ntlm_does_its_handshake_on_one_connection() {
    let (base, log) = ntlm_server(false).await;
    let exchange = Client::new()
        .send(&ntlm_request(&base), &Options::default())
        .await
        .unwrap();
    let statuses: Vec<u16> = exchange.hops.iter().map(|h| h.response.status).collect();
    assert_eq!(statuses, [401, 401, 200]);
    assert_eq!(exchange.response().body, b"welcome");
    let log = log.lock().unwrap();
    // The negotiate and authenticate messages share a connection, and the
    // body goes with every request.
    assert_eq!(log[1].0, log[2].0);
    assert!(
        log[1].1.contains("Authorization: NTLM TlRMTVNTUAAB"),
        "{}",
        log[1].1
    );
    assert!(log.iter().all(|(_, r)| r.ends_with("\r\n\r\ndata")));
    // A kept connection costs no new lookup or connect.
    assert_eq!(exchange.hops[2].timing.connect, Duration::ZERO);
}

#[tokio::test]
async fn ntlm_stops_when_the_server_drops_the_connection() {
    let (base, log) = ntlm_server(true).await;
    let exchange = Client::new()
        .send(&ntlm_request(&base), &Options::default())
        .await
        .unwrap();
    // Without the challenge's connection the answer is refused; never
    // tried again.
    assert_eq!(exchange.response().status, 401);
    assert_eq!(exchange.hops.len(), 3);
    let log = log.lock().unwrap();
    assert_ne!(log[1].0, log[2].0);
}

#[tokio::test]
async fn ntlm_credentials_stay_behind_on_another_site() {
    let (target, _) = ntlm_server(false).await;
    let next = format!("{target}/report");
    let (base, received) = serve(move |_| redirect("307 Temporary Redirect", &next)).await;
    let mut request = ntlm_request(&base);
    request.url = format!("{base}/start");
    let exchange = Client::new()
        .send(&request, &Options::default())
        .await
        .unwrap();
    let statuses: Vec<u16> = exchange.hops.iter().map(|h| h.response.status).collect();
    // A different port is another site: its challenge isn't answered.
    assert_eq!(statuses, [307, 401]);
    assert_eq!(received.lock().unwrap().len(), 1);
}

// --- Client certificates --------------------------------------------------

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/client-certificates")
        .join(name)
}

/// How a test server treats client certificates.
#[derive(Clone, Copy)]
enum ClientAuthMode {
    /// Required, issued by the fixtures' authority.
    Required,
    /// Asked for, not required.
    Optional,
    /// Required, issued by an authority the fixtures' certificates aren't
    /// from.
    OtherIssuer,
}

/// A TLS server for `localhost` that asks for client certificates, over
/// TLS 1.3 or, with `tls12`, TLS 1.2 only.
async fn serve_mtls(mode: ClientAuthMode, tls12: bool) -> TlsServer {
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let ca_pem = pem_of(generated.cert.der());
    let issuer = match mode {
        ClientAuthMode::OtherIssuer => {
            let other = rcgen::generate_simple_self_signed(vec!["Other CA".to_owned()]).unwrap();
            other.cert.der().clone()
        }
        _ => CertificateDer::from_pem_file(fixture("ca.pem")).unwrap(),
    };
    let mut roots = rustls::RootCertStore::empty();
    roots.add(issuer).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    );
    let verifier = match mode {
        ClientAuthMode::Optional => verifier.allow_unauthenticated(),
        _ => verifier,
    }
    .build()
    .unwrap();
    let versions: &[&rustls::SupportedProtocolVersion] = if tls12 {
        &[&rustls::version::TLS12]
    } else {
        &[&rustls::version::TLS13]
    };
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        generated.signing_key.serialize_der(),
    ));
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![generated.cert.der().clone()], key)
        .unwrap();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    serve_config(config, ca_pem).await
}

/// A client trusting `server`, showing `identity` to `hosts`.
fn mtls_client(server: &TlsServer, identity: Option<(&str, ClientIdentity)>) -> Client {
    let mut client = Client::without_system_roots();
    client
        .add_root_certificates_pem(server.ca_pem.as_bytes())
        .unwrap();
    if let Some((hosts, identity)) = identity {
        client.use_client_certificate(hosts, identity);
    }
    client
}

fn test_client() -> ClientIdentity {
    ClientIdentity::read(&fixture("client.pem"), Some(&fixture("client.key")), None).unwrap()
}

#[test]
fn client_certificates_are_read_in_every_usual_form() {
    let read = |cert: &str, key: Option<&str>, password: Option<&str>| {
        let key = key.map(fixture);
        ClientIdentity::read(&fixture(cert), key.as_deref(), password).map(|i| i.name())
    };
    let ok = Ok("Test Client".to_owned());
    assert_eq!(read("client.pem", Some("client.key"), None), ok);
    assert_eq!(read("client-combined.pem", None, None), ok);
    assert_eq!(
        read("rsa.pem", Some("rsa-pkcs1.key"), None),
        Ok("Test RSA Client".to_owned())
    );
    // An encrypted key, and PKCS#12 files old and new.
    for (cert, key) in [
        ("client.pem", Some("client-encrypted.key")),
        ("client.p12", None),
        ("client-legacy.p12", None),
        ("client-rc2.p12", None),
    ] {
        assert_eq!(
            read(cert, key, None),
            Err(IdentityError::NeedsPassword),
            "{cert}"
        );
        assert_eq!(
            read(cert, key, Some("nope")),
            Err(IdentityError::WrongPassword),
            "{cert}"
        );
        assert_eq!(read(cert, key, Some("butter")), ok, "{cert}");
    }
    assert_eq!(read("client-no-password.p12", None, None), ok);
    let problem = |cert: &str, key: Option<&str>| read(cert, key, None).unwrap_err().to_string();
    assert_eq!(
        problem("client.pem", Some("other.key")),
        "the key doesn't belong to the certificate"
    );
    assert_eq!(
        problem("client.pem", None),
        "the file holds no private key; choose the key's file too"
    );
    assert_eq!(problem("gone.pem", None), "`gone.pem` is gone");
    assert_eq!(
        problem("README.md", None),
        "it isn't a certificate, a key or a PKCS#12 file"
    );
}

#[tokio::test]
async fn a_client_certificate_is_shown_to_the_servers_it_is_for() {
    for tls12 in [false, true] {
        let server = serve_mtls(ClientAuthMode::Required, tls12).await;
        let authority = format!("localhost:{}", port_of(&server.url));

        // None set: the server's refusal is explained, naming the server.
        let err = mtls_client(&server, None)
            .send(&HttpRequest::new("GET", &server.url), &Options::default())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Tls, "{err}");
        assert!(
            err.message.ends_with(&format!(
                "the server wants a client certificate, and none is set for `{authority}`"
            )),
            "TLS 1.2: {tls12}: {err}"
        );
        assert_eq!(
            err.client_certificate_wanted.as_deref(),
            Some(authority.as_str())
        );

        // One for another host isn't shown.
        let other = mtls_client(&server, Some(("api.example.com", test_client())))
            .send(&HttpRequest::new("GET", &server.url), &Options::default())
            .await
            .unwrap_err();
        assert!(other.client_certificate_wanted.is_some(), "{other}");

        for hosts in ["localhost", authority.as_str(), "*"] {
            let exchange = mtls_client(&server, Some((hosts, test_client())))
                .send(&HttpRequest::new("GET", &server.url), &Options::default())
                .await
                .unwrap();
            let hop = exchange.last();
            assert_eq!(hop.response.body, b"secure");
            let tls = hop.connection.tls.as_ref().unwrap();
            assert!(tls.client_certificate_requested);
            assert_eq!(tls.client_certificate.as_deref(), Some("Test Client"));
        }
    }
}

#[tokio::test]
async fn a_refused_client_certificate_is_explained() {
    let server = serve_mtls(ClientAuthMode::OtherIssuer, false).await;
    let err = mtls_client(&server, Some(("localhost", test_client())))
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap_err();
    assert!(
        err.message.ends_with(
            "the server doesn't trust the issuer of the client certificate `Test Client`"
        ),
        "{err}"
    );
    assert_eq!(err.client_certificate_wanted, None);
}

#[tokio::test]
async fn a_server_that_only_asks_gets_an_answer_without_one() {
    let server = serve_mtls(ClientAuthMode::Optional, false).await;
    let exchange = mtls_client(&server, None)
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    let tls = exchange.last().connection.tls.clone().unwrap();
    assert!(tls.client_certificate_requested);
    assert_eq!(tls.client_certificate, None);
    // A server that doesn't ask is shown nothing.
    let plain = tls_server(&[b"http/1.1"]).await;
    let exchange = mtls_client(&plain, Some(("*", test_client())))
        .send(&HttpRequest::new("GET", &plain.url), &Options::default())
        .await
        .unwrap();
    let tls = exchange.last().connection.tls.clone().unwrap();
    assert!(!tls.client_certificate_requested);
    assert_eq!(tls.client_certificate, None);
}

#[tokio::test]
async fn client_certificates_are_kept_with_the_collection() {
    use butter_core::local::{CLIENT_CERTIFICATE_SECRETS, LocalSettings};
    use butter_core::secrets::{MemoryStore, SecretStore};

    let server = serve_mtls(ClientAuthMode::Required, false).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    std::fs::create_dir_all(root.join("certs")).unwrap();
    std::fs::copy(fixture("client.p12"), root.join("certs/me.p12")).unwrap();
    let mut local = LocalSettings::default();
    local.set_client_certificate(&root, "LOCALHOST", &root.join("certs/me.p12"), None);
    local.set_client_certificate(
        &root,
        "*.example.com",
        &fixture("client.pem"),
        Some(&fixture("client.key")),
    );
    local.save(&root).unwrap();
    let text = std::fs::read_to_string(LocalSettings::path(&root)).unwrap();
    assert!(
        text.contains("\"host\": \"localhost\",\n      \"certificate\": \"certs/me.p12\""),
        "{text}"
    );
    assert!(
        !text.contains("password"),
        "no password in the file: {text}"
    );

    let local = LocalSettings::load(&root).unwrap();
    let mut client = Client::without_system_roots();
    client
        .add_root_certificates_pem(server.ca_pem.as_bytes())
        .unwrap();
    // Without its password kept, it is left out, with why.
    let (_, problems) = local.configure(&root, &client, no_secrets);
    assert_eq!(
        problems,
        [
            "the client certificate for `localhost` isn't used: it needs its password, and none is kept on this machine"
        ]
    );
    let secrets = MemoryStore::new();
    secrets
        .set(CLIENT_CERTIFICATE_SECRETS, "localhost", "butter")
        .unwrap();
    let (client, problems) = local.configure(&root, &client, move || Box::new(secrets));
    assert!(problems.is_empty(), "{problems:?}");
    let exchange = client
        .send(&HttpRequest::new("GET", &server.url), &Options::default())
        .await
        .unwrap();
    assert_eq!(exchange.last().response.body, b"secure");

    let mut local = local;
    local.remove_client_certificate("localhost");
    assert_eq!(local.client_certificates().len(), 1);
}

#[tokio::test]
async fn a_proxy_is_kept_with_the_collection() {
    use butter_core::local::{
        LocalSettings, PROXY_PASSWORD, PROXY_SECRETS, ProxyMode, ProxySetting,
    };
    use butter_core::secrets::{MemoryStore, SecretStore as _};

    let dir = tempfile::tempdir().unwrap();
    let mut local = LocalSettings::default();
    local.set_proxy(ProxySetting {
        mode: ProxyMode::Custom,
        url: "http://proxy.example:3128".to_owned(),
        no_proxy: "internal.example".to_owned(),
        username: "ada".to_owned(),
    });
    local.save(dir.path()).unwrap();
    let text = std::fs::read_to_string(LocalSettings::path(dir.path())).unwrap();
    assert!(text.contains("\"mode\": \"custom\""), "{text}");
    assert!(text.contains("\"noProxy\": \"internal.example\""), "{text}");
    let local = LocalSettings::load(dir.path()).unwrap();

    let store = std::sync::Arc::new(MemoryStore::default());
    store.set(PROXY_SECRETS, PROXY_PASSWORD, "secret").unwrap();
    let (client, problems) = local.configure(dir.path(), &Client::without_system_roots(), || {
        Box::new(store.clone())
    });
    assert!(problems.is_empty(), "{problems:?}");
    let rules = client.proxies();
    let url = |u: &str| url::Url::parse(u).unwrap();
    let proxy = rules.for_url(&url("https://api.example/")).unwrap();
    assert_eq!(proxy.to_string(), "http://ada@proxy.example:3128");
    assert!(proxy.has_password());
    assert!(rules.for_url(&url("https://internal.example/")).is_none());

    // Off, and a broken address: a warning, and no proxy.
    let mut off = local.clone();
    off.set_proxy(ProxySetting {
        mode: ProxyMode::Off,
        ..local.proxy().clone()
    });
    let (client, _) = off.configure(dir.path(), &client, no_secrets);
    assert!(client.proxies().is_empty());
    let mut broken = local.clone();
    broken.set_proxy(ProxySetting {
        url: "ftp://proxy".to_owned(),
        ..local.proxy().clone()
    });
    let (_, problems) = broken.configure(dir.path(), &Client::without_system_roots(), no_secrets);
    assert_eq!(
        problems,
        ["the proxy isn't used: `ftp://` isn't a kind of proxy"]
    );
}

#[tokio::test]
async fn a_missing_variable_in_the_server_is_the_reason_given() {
    let client = Client::new();
    let cases = [
        ("{{baseUrl}}/orders", Some("baseUrl")),
        ("http://{{ host }}:80/x", Some("host")),
        ("{{scheme}}://127.0.0.1/x", Some("scheme")),
        // The variable isn't what is wrong with these.
        ("example.com/{{id}}", None),
        ("/x?to=http://{{host}}", None),
    ];
    for (url, name) in cases {
        let request = HttpRequest::new("GET", url);
        let err = client
            .send(&request, &Options::default())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidRequest);
        assert_eq!(err.missing_variable, name.is_some(), "{url}: {err}");
        match name {
            Some(name) => assert_eq!(
                err.message,
                format!("the URL can't be used while {{{{{name}}}}} has no value")
            ),
            None => assert!(err.message.contains("is not a full URL"), "{err}"),
        }
    }
}
