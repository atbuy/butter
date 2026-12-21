//! The HTTP engine, against local servers only.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use butter_core::http::{
    ChallengeAuth, Client, ErrorKind, HttpRequest, HttpVersion, Options, USER_AGENT,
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
        "POST /items?page=2&q=a%20b HTTP/1.1\r\nHost: {host}\r\nX-API-Key: abc\r\ncontent-type: application/json\r\nX-Twice: 1\r\nX-Twice: 2\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nContent-Length: 7\r\n\r\n{{\"a\":1}}"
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
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert: CertificateDer<'static> = generated.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        generated.signing_key.serialize_der(),
    ));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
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
        ca_pem: generated.cert.pem(),
    }
}

async fn serve_h2(io: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static) {
    use http_body_util::Full;
    use hyper::body::Bytes;
    let service = hyper::service::service_fn(
        |request: hyper::Request<hyper::body::Incoming>| async move {
            let echoed = request
                .headers()
                .get("x-echo")
                .map(|v| v.to_str().unwrap().to_owned())
                .unwrap_or_default();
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
            .contains("the certificate is not signed by a trusted authority"),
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

    let exchange = client.send(&request, &Options::default()).await.unwrap();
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
