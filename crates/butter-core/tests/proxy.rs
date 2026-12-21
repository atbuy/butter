//! Sending through proxies: HTTP proxies (requests in full and `CONNECT`
//! tunnels) and SOCKS5 proxies, all run here, on this machine.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use butter_core::http::{Client, ErrorKind, HttpRequest, Options, Proxy, ProxyRules};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type Seen = Arc<Mutex<Vec<String>>>;

/// Reads up to the end of a request head.
async fn read_head(socket: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if socket.read(&mut byte).await.unwrap_or(0) == 0 {
            break;
        }
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// A plain server answering "direct" to anything.
async fn plain_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                read_head(&mut socket).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndirect",
                    )
                    .await;
            });
        }
    });
    address
}

/// A TLS server for `localhost` answering "secure", and the PEM of its
/// certificate.
async fn tls_server() -> (u16, String) {
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        generated.signing_key.serialize_der(),
    ));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![generated.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let _ = tls.read(&mut buf).await;
                let _ = tls
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecure",
                    )
                    .await;
                let _ = tls.shutdown().await;
            });
        }
    });
    (port, generated.cert.pem())
}

/// How a test HTTP proxy behaves.
#[derive(Clone, Copy)]
enum Behaviour {
    /// Tunnels and answers plain requests itself.
    Serve,
    /// Wants `ada:secret` first, offering this sign-in scheme.
    SignIn(&'static str),
    /// Answers `CONNECT` with this status line.
    Refuse(&'static str),
}

/// An HTTP proxy: plain requests are answered with their request line and
/// `Proxy-Authorization`; `CONNECT` opens a tunnel. Every head is kept.
async fn http_proxy(behaviour: Behaviour) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let head = read_head(&mut socket).await;
                log.lock().unwrap().push(head.clone());
                let line = head.lines().next().unwrap_or_default().to_owned();
                let authorization = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Proxy-Authorization: "))
                    .unwrap_or("none")
                    .to_owned();
                match behaviour {
                    Behaviour::SignIn(scheme) => {
                        let expected = format!(
                            "Basic {}",
                            base64::engine::general_purpose::STANDARD.encode("ada:secret")
                        );
                        if authorization != expected {
                            let answer = format!(
                                "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: {scheme} realm=\"test\"\r\nContent-Length: 0\r\n\r\n"
                            );
                            let _ = socket.write_all(answer.as_bytes()).await;
                            return;
                        }
                    }
                    Behaviour::Refuse(status) => {
                        let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
                        let _ = socket.write_all(answer.as_bytes()).await;
                        return;
                    }
                    Behaviour::Serve => {}
                }
                if let Some(target) = line.strip_prefix("CONNECT ") {
                    let target = target.split(' ').next().unwrap().to_owned();
                    let Ok(mut upstream) = TcpStream::connect(&target).await else {
                        let _ = socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                        return;
                    };
                    socket
                        .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                        .await
                        .unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
                } else {
                    let body = format!("{line}\n{authorization}");
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(answer.as_bytes()).await;
                }
            });
        }
    });
    (address, seen)
}

/// A SOCKS5 proxy, wanting `ada:secret` when `sign_in`. Each request is
/// kept as `name host:port` or `address ip:port`; a request for port 9 is
/// answered "connection refused".
async fn socks_proxy(sign_in: bool) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                socket.read_exact(&mut greeting).await.unwrap();
                let mut methods = vec![0u8; usize::from(greeting[1])];
                socket.read_exact(&mut methods).await.unwrap();
                let wanted = if sign_in { 0x02 } else { 0x00 };
                if !methods.contains(&wanted) {
                    socket.write_all(&[0x05, 0xff]).await.unwrap();
                    return;
                }
                socket.write_all(&[0x05, wanted]).await.unwrap();
                if sign_in {
                    let mut version_len = [0u8; 2];
                    socket.read_exact(&mut version_len).await.unwrap();
                    let mut user = vec![0u8; usize::from(version_len[1])];
                    socket.read_exact(&mut user).await.unwrap();
                    let mut len = [0u8; 1];
                    socket.read_exact(&mut len).await.unwrap();
                    let mut password = vec![0u8; usize::from(len[0])];
                    socket.read_exact(&mut password).await.unwrap();
                    let ok = user == b"ada" && password == b"secret";
                    socket.write_all(&[0x01, u8::from(!ok)]).await.unwrap();
                    if !ok {
                        return;
                    }
                }
                let mut request = [0u8; 4];
                socket.read_exact(&mut request).await.unwrap();
                let (kept, host) = match request[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        socket.read_exact(&mut ip).await.unwrap();
                        let ip = std::net::Ipv4Addr::from(ip).to_string();
                        ("address", ip)
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        socket.read_exact(&mut len).await.unwrap();
                        let mut name = vec![0u8; usize::from(len[0])];
                        socket.read_exact(&mut name).await.unwrap();
                        ("name", String::from_utf8(name).unwrap())
                    }
                    _ => {
                        let mut ip = [0u8; 16];
                        socket.read_exact(&mut ip).await.unwrap();
                        ("address", format!("[{}]", std::net::Ipv6Addr::from(ip)))
                    }
                };
                let mut port = [0u8; 2];
                socket.read_exact(&mut port).await.unwrap();
                let port = u16::from_be_bytes(port);
                log.lock().unwrap().push(format!("{kept} {host}:{port}"));
                let answer = |code: u8| [0x05, code, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
                if port == 9 {
                    socket.write_all(&answer(0x05)).await.unwrap();
                    return;
                }
                let Ok(mut upstream) = TcpStream::connect(format!("{host}:{port}")).await else {
                    socket.write_all(&answer(0x04)).await.unwrap();
                    return;
                };
                socket.write_all(&answer(0x00)).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
            });
        }
    });
    (address, seen)
}

fn through(proxy: &str) -> Client {
    let mut client = Client::without_system_roots();
    client.use_proxies(ProxyRules::all(Proxy::parse(proxy).unwrap()));
    client
}

async fn get(
    client: &Client,
    url: &str,
) -> Result<butter_core::http::Exchange, butter_core::http::SendError> {
    client
        .send(&HttpRequest::new("GET", url), &Options::default())
        .await
}

fn body(exchange: &butter_core::http::Exchange) -> String {
    String::from_utf8_lossy(&exchange.response().body).into_owned()
}

#[tokio::test]
async fn plain_requests_are_given_to_an_http_proxy_in_full() {
    let (proxy, _) = http_proxy(Behaviour::Serve).await;
    let client = through(&format!("http://{proxy}"));
    let exchange = get(&client, "http://api.example.invalid:8080/items?page=2#top")
        .await
        .unwrap();
    assert_eq!(
        body(&exchange),
        "GET http://api.example.invalid:8080/items?page=2 HTTP/1.1\nnone"
    );
    let hop = exchange.last();
    assert_eq!(hop.connection.remote, proxy);
    assert_eq!(
        hop.connection.proxy.as_deref(),
        Some(format!("http://{proxy}").as_str())
    );
    let raw = String::from_utf8_lossy(&hop.raw.request).into_owned();
    assert!(raw.starts_with("GET http://api.example.invalid:8080/items?page=2 HTTP/1.1\r\nHost: api.example.invalid:8080\r\n"), "{raw}");

    // With a sign-in, sent as Basic and kept secret.
    let client = through(&format!("http://ada:secret@{proxy}"));
    let exchange = get(&client, "http://api.example.invalid/").await.unwrap();
    let sign_in = base64::engine::general_purpose::STANDARD.encode("ada:secret");
    assert!(body(&exchange).ends_with(&format!("Basic {sign_in}")));
    assert_eq!(
        exchange.last().connection.proxy.as_deref(),
        Some(format!("http://ada@{proxy}").as_str())
    );
    let secrets = client.proxies().secrets();
    assert!(secrets.contains(&"secret".to_owned()));
    assert!(secrets.contains(&sign_in));
}

#[tokio::test]
async fn https_goes_through_a_tunnel() {
    let (port, pem) = tls_server().await;
    let (proxy, seen) = http_proxy(Behaviour::SignIn("Basic")).await;
    let mut client = through(&format!("http://ada:secret@{proxy}"));
    client.add_root_certificates_pem(pem.as_bytes()).unwrap();
    let exchange = get(&client, &format!("https://localhost:{port}/"))
        .await
        .unwrap();
    assert_eq!(body(&exchange), "secure");
    let hop = exchange.last();
    assert!(hop.connection.tls.is_some());
    assert_eq!(hop.connection.remote, proxy);
    let head = seen.lock().unwrap()[0].clone();
    assert!(
        head.starts_with(&format!(
            "CONNECT localhost:{port} HTTP/1.1\r\nHost: localhost:{port}\r\n"
        )),
        "{head}"
    );
    // The tunnel's sign-in is the proxy's business, not the server's.
    let raw = String::from_utf8_lossy(&hop.raw.request).into_owned();
    assert!(!raw.contains("Proxy-Authorization"), "{raw}");
}

#[tokio::test]
async fn a_proxys_refusals_are_explained() {
    let (port, _) = tls_server().await;
    let url = format!("https://localhost:{port}/");

    let (proxy, _) = http_proxy(Behaviour::SignIn("Basic")).await;
    let err = get(&through(&format!("http://{proxy}")), &url)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect);
    assert_eq!(
        err.message,
        format!(
            "the proxy `{proxy}` wants a username and password (407 Proxy Authentication Required)"
        )
    );
    assert_eq!(
        err.proxy.as_deref(),
        Some(format!("http://{proxy}").as_str())
    );
    let err = get(&through(&format!("http://ada:wrong@{proxy}")), &url)
        .await
        .unwrap_err();
    assert!(
        err.message.starts_with(&format!(
            "the proxy `{proxy}` refused the username and password"
        )),
        "{}",
        err.message
    );

    let (proxy, _) = http_proxy(Behaviour::SignIn("NTLM")).await;
    let err = get(&through(&format!("http://{proxy}")), &url)
        .await
        .unwrap_err();
    assert!(
        err.message
            .contains("wants to sign in with NTLM, which Butter doesn't do for proxies"),
        "{}",
        err.message
    );

    let (proxy, _) = http_proxy(Behaviour::Refuse("403 Forbidden")).await;
    let err = get(&through(&format!("http://{proxy}")), &url)
        .await
        .unwrap_err();
    assert_eq!(
        err.message,
        format!("the proxy `{proxy}` refused to connect to `localhost:{port}` (403 Forbidden)")
    );
    let (proxy, _) = http_proxy(Behaviour::Refuse("502 Bad Gateway")).await;
    let err = get(&through(&format!("http://{proxy}")), &url)
        .await
        .unwrap_err();
    assert_eq!(
        err.message,
        format!("the proxy `{proxy}` couldn't reach `localhost:{port}` (502 Bad Gateway)")
    );

    // Nothing listening.
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let err = get(&through(&format!("http://{closed}")), &url)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect);
    assert!(
        err.message.starts_with(&format!(
            "could not connect to the proxy `127.0.0.1` on port {}",
            closed.port()
        )),
        "{}",
        err.message
    );
    assert!(err.proxy.is_some());

    // The wrong kind of proxy, both ways.
    let (socks, _) = socks_proxy(false).await;
    let err = get(&through(&format!("http://{socks}")), &url)
        .await
        .unwrap_err();
    assert!(err.message.contains("socks5://"), "{}", err.message);
    // An HTTP proxy waits for the rest of a request that never comes.
    let (http, _) = http_proxy(Behaviour::Serve).await;
    let quick = Options {
        connect_timeout: std::time::Duration::from_millis(300),
        ..Options::default()
    };
    let err = through(&format!("socks5://{http}"))
        .send(&HttpRequest::new("GET", &url), &quick)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert_eq!(
        err.message,
        format!(
            "the proxy `{http}` didn't answer within 300 ms; if it's an HTTP proxy, use `http://`"
        )
    );
}

#[tokio::test]
async fn socks5_proxies_carry_every_connection() {
    let (port, pem) = tls_server().await;
    let plain = plain_server().await;

    // socks5h: the proxy looks the name up.
    let (proxy, seen) = socks_proxy(false).await;
    let mut client = through(&format!("socks5h://{proxy}"));
    client.add_root_certificates_pem(pem.as_bytes()).unwrap();
    let exchange = get(&client, &format!("https://localhost:{port}/"))
        .await
        .unwrap();
    assert_eq!(body(&exchange), "secure");
    assert_eq!(exchange.last().connection.remote, proxy);
    let exchange = get(&client, &format!("http://{plain}/")).await.unwrap();
    assert_eq!(body(&exchange), "direct");
    assert_eq!(
        *seen.lock().unwrap(),
        [format!("name localhost:{port}"), format!("address {plain}")]
    );

    // socks5: Butter looks it up, and signs in.
    let (proxy, seen) = socks_proxy(true).await;
    let mut client = through(&format!("socks5://ada:secret@{proxy}"));
    client.add_root_certificates_pem(pem.as_bytes()).unwrap();
    let exchange = get(&client, &format!("https://localhost:{port}/"))
        .await
        .unwrap();
    assert_eq!(body(&exchange), "secure");
    let asked = seen.lock().unwrap()[0].clone();
    assert!(asked.starts_with("address "), "{asked}");

    let err = get(
        &through(&format!("socks5://ada:wrong@{proxy}")),
        &format!("http://{plain}/"),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        format!("the proxy `{proxy}` refused the username and password")
    );
    let err = get(
        &through(&format!("socks5://{proxy}")),
        &format!("http://{plain}/"),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        format!("the proxy `{proxy}` wants a username and password")
    );

    let (proxy, _) = socks_proxy(false).await;
    let err = get(
        &through(&format!("socks5h://{proxy}")),
        "http://localhost:9/",
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.message,
        format!("`localhost` on port 9 refused the proxy `{proxy}`'s connection")
    );
}

#[tokio::test]
async fn hosts_left_out_are_reached_directly() {
    let plain = plain_server().await;
    let (proxy, seen) = http_proxy(Behaviour::Serve).await;
    let mut rules = ProxyRules::all(Proxy::parse(&format!("http://{proxy}")).unwrap());
    rules.set_bypass("127.0.0.1");
    let mut client = Client::without_system_roots();
    client.use_proxies(rules);
    let exchange = get(&client, &format!("http://{plain}/")).await.unwrap();
    assert_eq!(body(&exchange), "direct");
    assert_eq!(exchange.last().connection.proxy, None);
    assert!(seen.lock().unwrap().is_empty());
}
