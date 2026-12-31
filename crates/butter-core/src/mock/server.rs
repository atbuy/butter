//! A [`Mock`] on an address, for programs to send requests to.

use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::{Answer, Mock, Received, Unanswered};

/// The port used when none is chosen.
pub const PORT: u16 = 4010;
/// How long a client may take to say what it wants.
const HEADERS_TIMEOUT: Duration = Duration::from_secs(30);

/// What a server answers with. It can be changed while the server runs.
#[derive(Debug, Default)]
pub struct Settings {
    mock: RwLock<Arc<Mock>>,
    delay: RwLock<Duration>,
}

impl Settings {
    /// Answers wait for `delay` before they are sent.
    pub fn new(mock: Mock, delay: Duration) -> Self {
        Self {
            mock: RwLock::new(Arc::new(mock)),
            delay: RwLock::new(delay),
        }
    }

    pub fn mock(&self) -> Arc<Mock> {
        let mock = self.mock.read().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&mock)
    }

    pub fn set_mock(&self, mock: Mock) {
        self.share_mock(Arc::new(mock));
    }

    /// [`Settings::set_mock`], for one that is used elsewhere too.
    pub fn share_mock(&self, mock: Arc<Mock>) {
        *self.mock.write().unwrap_or_else(PoisonError::into_inner) = mock;
    }

    pub fn delay(&self) -> Duration {
        *self.delay.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_delay(&self, delay: Duration) {
        *self.delay.write().unwrap_or_else(PoisonError::into_inner) = delay;
    }
}

/// A request that came, and what was said to it.
#[derive(Debug, Clone)]
pub struct Exchange {
    pub at: SystemTime,
    pub method: String,
    /// The path and query.
    pub target: String,
    pub outcome: Result<Answer, Unanswered>,
    /// What answered: the outcome's routes are places in it.
    pub mock: Arc<Mock>,
    /// From the request to its answer.
    pub took: Duration,
}

impl Exchange {
    pub fn status(&self) -> u16 {
        self.outcome.as_ref().map_or(404, |answer| answer.status)
    }

    /// Why there was no answer.
    pub fn problem(&self) -> Option<String> {
        let received = Received {
            method: &self.method,
            target: &self.target,
            prefer: None,
        };
        let why = self.outcome.as_ref().err()?;
        Some(why.text(&self.mock, &received))
    }
}

/// A server that has its address, and answers once it is run.
#[derive(Debug)]
pub struct Server {
    listener: TcpListener,
    address: SocketAddr,
}

impl Server {
    /// Takes `address`. With port 0 it is any that is free.
    ///
    /// # Errors
    ///
    /// Returns an error when the address can't be used, such as
    /// [`io::ErrorKind::AddrInUse`] for a port another program has.
    pub async fn bind(address: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        Ok(Self { listener, address })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Answers until it is dropped, which also ends the connections that
    /// are open. `answered` is told of every request but those a browser
    /// asks for permission with.
    pub async fn run<F>(self, settings: Arc<Settings>, answered: F)
    where
        F: Fn(Exchange) + Send + Sync + 'static,
    {
        let answered = Arc::new(answered);
        let mut connections = JoinSet::new();
        loop {
            let Ok((stream, _)) = self.listener.accept().await else {
                // Too many open files, say: others may be closed soon.
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let _ = stream.set_nodelay(true);
            while connections.try_join_next().is_some() {}
            let settings = Arc::clone(&settings);
            let answered = Arc::clone(&answered);
            connections.spawn(async move {
                let service = service_fn(move |request| {
                    let settings = Arc::clone(&settings);
                    let answered = Arc::clone(&answered);
                    async move {
                        Ok::<_, Infallible>(answer(request, &settings, answered.as_ref()).await)
                    }
                });
                // Errors are the client's: it went away, or sent no HTTP.
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(HEADERS_TIMEOUT)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    }
}

/// The first free port after `port` on the same address.
pub async fn next_free(address: SocketAddr) -> Option<u16> {
    for port in address.port().checked_add(1)?..=address.port().saturating_add(100) {
        if Server::bind(SocketAddr::new(address.ip(), port))
            .await
            .is_ok()
        {
            return Some(port);
        }
    }
    None
}

/// This computer's address in its network. Nothing is sent: the system only
/// says which one it would send from.
pub fn own_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address for documentation, which is nobody's.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

async fn answer(
    request: Request<Incoming>,
    settings: &Settings,
    answered: &(impl Fn(Exchange) + Sync),
) -> Response<Full<Bytes>> {
    let (at, started) = (SystemTime::now(), Instant::now());
    let (head, mut body) = request.into_parts();
    // Read to the end, or the client may see its connection closed while it
    // still sends.
    while let Some(Ok(_)) = body.frame().await {}
    let origin = head.headers.get(header::ORIGIN).cloned();
    if head.method == Method::OPTIONS
        && let Some(origin) = &origin
        && let Some(method) = head.headers.get(header::ACCESS_CONTROL_REQUEST_METHOD)
    {
        return allowed(origin, method, &head.headers);
    }
    let mock = settings.mock();
    let target = head
        .uri
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str);
    let prefer: Vec<&str> = head
        .headers
        .get_all("prefer")
        .iter()
        .filter_map(|value| std::str::from_utf8(value.as_bytes()).ok())
        .collect();
    let prefer = prefer.join(",");
    let received = Received {
        method: head.method.as_str(),
        target,
        prefer: Some(prefer.as_str()),
    };
    let outcome = mock.answer(&received);
    let mut response = match &outcome {
        Ok(answer) => of_answer(answer),
        Err(why) => of_problem(&why.text(&mock, &received)),
    };
    if let Some(origin) = origin {
        open_to(&origin, response.headers_mut());
    }
    tokio::time::sleep(settings.delay()).await;
    answered(Exchange {
        at,
        method: received.method.to_owned(),
        target: target.to_owned(),
        outcome,
        mock: Arc::clone(&mock),
        took: started.elapsed(),
    });
    response
}

fn of_answer(answer: &Answer) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(answer.body.clone())));
    *response.status_mut() = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::OK);
    for (name, value) in &answer.headers {
        let name = HeaderName::from_bytes(name.as_bytes());
        if let (Ok(name), Ok(value)) = (name, HeaderValue::from_str(value)) {
            response.headers_mut().append(name, value);
        }
    }
    response
}

fn of_problem(text: &str) -> Response<Full<Bytes>> {
    let body = serde_json::json!({ "error": "no_answer", "message": text });
    let mut response = Response::new(Full::new(Bytes::from(format!("{body:#}\n"))));
    *response.status_mut() = StatusCode::NOT_FOUND;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// Lets the page at `origin` read the response, as development servers do:
/// the page of the app being made is usually at another port.
fn open_to(origin: &HeaderValue, headers: &mut HeaderMap) {
    let names: Vec<&str> = headers.keys().map(HeaderName::as_str).collect();
    let names = HeaderValue::from_str(&names.join(", "));
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    if let Ok(names) = names {
        headers.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, names);
    }
}

/// What a browser is told when it asks whether a page may send a request.
fn allowed(origin: &HeaderValue, method: &HeaderValue, asked: &HeaderMap) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::default());
    *response.status_mut() = StatusCode::NO_CONTENT;
    let headers = response.headers_mut();
    open_to(origin, headers);
    headers.remove(header::ACCESS_CONTROL_EXPOSE_HEADERS);
    headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, method.clone());
    if let Some(names) = asked.get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, names.clone());
    }
    if asked.contains_key("access-control-request-private-network") {
        headers.insert(
            HeaderName::from_static("access-control-allow-private-network"),
            HeaderValue::from_static("true"),
        );
    }
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    response
}
