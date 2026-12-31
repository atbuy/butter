//! A mock server, asked over HTTP.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use butter_core::mock::server::{Exchange, Server, Settings, next_free};
use butter_core::mock::{Choice, Mock, Origin};
use butter_core::specification::Specification;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

const SPEC: &str = r#"
openapi: 3.0.3
info: { title: Shop, version: "1" }
paths:
  /orders:
    get:
      summary: List orders
      responses:
        "200":
          description: All
          headers: { X-Total: { example: 2 } }
          content: { application/json: { example: { orders: [1, 2] } } }
        "401": { description: Who, content: { application/json: { example: { error: who } } } }
    post: { summary: Create order, responses: { "201": { description: Created } } }
"#;

struct Running {
    address: SocketAddr,
    settings: Arc<Settings>,
    seen: Arc<Mutex<Vec<Exchange>>>,
    task: tokio::task::JoinHandle<()>,
}

fn mock() -> Mock {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("api.yaml");
    std::fs::write(&file, SPEC).unwrap();
    Mock::of_specification(&Specification::read(&file).unwrap())
}

async fn start() -> Running {
    let server = Server::bind(([127, 0, 0, 1], 0).into()).await.unwrap();
    let address = server.address();
    let settings = Arc::new(Settings::new(mock(), Duration::ZERO));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let run = server.run(Arc::clone(&settings), move |exchange| {
        log.lock().unwrap().push(exchange);
    });
    Running {
        address,
        settings,
        seen,
        task: tokio::spawn(run),
    }
}

/// Sends `lines` as the head of a request, and returns all that comes back.
async fn send(address: SocketAddr, lines: &[&str], body: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let mut head = lines.join("\r\n");
    write!(
        head,
        "\r\nHost: {address}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).await.unwrap();
    out
}

fn has(response: &str, header: &str) -> bool {
    let head = response.split("\r\n\r\n").next().unwrap();
    head.lines().any(|line| line.eq_ignore_ascii_case(header))
}

#[tokio::test]
async fn requests_are_answered_and_told_of() {
    let server = start().await;
    let list = send(server.address, &["GET /orders?page=2 HTTP/1.1"], b"").await;
    assert!(list.starts_with("HTTP/1.1 200 OK\r\n"), "{list}");
    assert!(has(&list, "content-type: application/json"), "{list}");
    assert!(has(&list, "x-total: 2"), "{list}");
    assert!(!list.to_lowercase().contains("access-control"), "{list}");
    assert!(list.contains("\"orders\""), "{list}");

    let nothing = send(server.address, &["GET /ordrs?key=1 HTTP/1.1"], b"").await;
    assert!(
        nothing.starts_with("HTTP/1.1 404 Not Found\r\n"),
        "{nothing}"
    );
    let why = "Nothing answers GET /ordrs. The closest is GET /orders.";
    assert!(nothing.contains(why), "{nothing}");

    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].target, "/orders?page=2");
    assert_eq!(seen[0].status(), 200);
    assert_eq!(seen[0].problem(), None);
    let answer = seen[0].outcome.as_ref().unwrap();
    assert_eq!(answer.origin, Origin::Specification);
    assert_eq!(
        (seen[1].status(), seen[1].problem()),
        (404, Some(why.to_owned()))
    );
}

#[tokio::test]
async fn a_caller_can_ask_for_a_status() {
    let server = start().await;
    let ask = [
        "GET /orders HTTP/1.1",
        "Prefer: respond-async",
        "Prefer: code=401",
    ];
    let who = send(server.address, &ask, b"").await;
    assert!(who.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "{who}");
    let ask = ["GET /orders HTTP/1.1", "Prefer: code=500"];
    let none = send(server.address, &ask, b"").await;
    assert!(
        none.contains("List orders has no answer with code=500."),
        "{none}"
    );
}

#[tokio::test]
async fn head_has_no_body_and_a_large_body_is_read() {
    let server = start().await;
    let head = send(server.address, &["HEAD /orders HTTP/1.1"], b"").await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "{head}");
    let large = vec![b'x'; 4 * 1024 * 1024];
    let created = send(server.address, &["POST /orders HTTP/1.1"], &large).await;
    assert!(created.starts_with("HTTP/1.1 201 Created\r\n"), "{created}");
}

#[tokio::test]
async fn pages_in_a_browser_may_read_the_answers() {
    let server = start().await;
    let origin = "Origin: http://localhost:5173";
    let ask = [
        "OPTIONS /orders HTTP/1.1",
        origin,
        "Access-Control-Request-Method: POST",
        "Access-Control-Request-Headers: authorization,content-type",
    ];
    let may = send(server.address, &ask, b"").await;
    assert!(may.starts_with("HTTP/1.1 204 No Content\r\n"), "{may}");
    let allowed = "access-control-allow-origin: http://localhost:5173";
    for header in [
        allowed,
        "access-control-allow-methods: POST",
        "access-control-allow-headers: authorization,content-type",
        "access-control-allow-credentials: true",
    ] {
        assert!(has(&may, header), "no {header} in {may}");
    }
    // Asking isn't a request of the API's.
    assert!(server.seen.lock().unwrap().is_empty());

    let list = send(server.address, &["GET /orders HTTP/1.1", origin], b"").await;
    assert!(has(&list, allowed), "{list}");
    assert!(list.contains("access-control-expose-headers: "), "{list}");
    // Or the page would only see a network error.
    let nothing = send(server.address, &["GET /nothing HTTP/1.1", origin], b"").await;
    assert!(has(&nothing, allowed), "{nothing}");
}

#[tokio::test]
async fn what_it_answers_with_can_change_while_it_runs() {
    let server = start().await;
    let mut mock = mock();
    assert!(mock.choose(0, Some(Choice::Status(401))));
    server.settings.set_mock(mock);
    server.settings.set_delay(Duration::from_millis(120));
    let started = Instant::now();
    let who = send(server.address, &["GET /orders HTTP/1.1"], b"").await;
    assert!(who.starts_with("HTTP/1.1 401 "), "{who}");
    assert!(started.elapsed() >= Duration::from_millis(120));
    let took = server.seen.lock().unwrap()[0].took;
    assert!(took >= Duration::from_millis(120));
}

#[tokio::test]
async fn stopping_ends_connections_and_frees_the_port() {
    let server = start().await;
    let mut open = TcpStream::connect(server.address).await.unwrap();
    open.write_all(b"GET /orders HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    assert!(open.read(&mut [0; 4096]).await.unwrap() > 0);
    let taken = Server::bind(server.address).await.unwrap_err();
    assert_eq!(taken.kind(), std::io::ErrorKind::AddrInUse);
    assert!(next_free(server.address).await.unwrap() > server.address.port());

    server.task.abort();
    let _ = server.task.await;
    assert_eq!(open.read(&mut [0; 4096]).await.unwrap_or(0), 0);
    Server::bind(server.address).await.unwrap();
}
