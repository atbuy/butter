//! HTTP/1.1, written and read byte for byte.

use std::io;
use std::time::Instant;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use super::connect::{self, Connected, Stream};
use super::{
    ErrorKind, Hop, HttpRequest, Options, Raw, Response, SendError, SentRequest, Timing, capped,
};

/// The largest response head accepted.
const MAX_HEAD: usize = 1024 * 1024;
const MAX_HEADERS: usize = 512;

/// Sends the request and reads the response. Gives the connection back when
/// it can carry another request.
pub(super) async fn send(
    connected: Connected,
    url: &Url,
    request: &HttpRequest,
    options: &Options,
    start: Instant,
) -> Result<(Hop, Option<Stream>), SendError> {
    let Connected {
        mut stream,
        info,
        dns,
        connect,
        tls,
        http2: _,
        forward,
    } = connected;
    let host = url.host_str().unwrap_or_default();

    let (headers, head) = request_head(url, request, forward.as_ref());

    let write_start = Instant::now();
    let io_err = |doing: &str, e: io::Error| {
        connect::client_auth_error(&e, host).unwrap_or_else(|| {
            SendError::new(
                ErrorKind::Io,
                format!("the connection to `{host}` failed while {doing}: {e}"),
            )
        })
    };
    let mut message = Vec::with_capacity(head.len() + request.body.len());
    message.extend_from_slice(head.as_bytes());
    message.extend_from_slice(&request.body);
    stream
        .write_all(&message)
        .await
        .map_err(|e| io_err("sending the request", e))?;
    stream
        .flush()
        .await
        .map_err(|e| io_err("sending the request", e))?;
    let sent = Instant::now();

    let mut truncated = false;
    let raw_request = capped(&message, options.raw_limit, &mut truncated);

    let mut reader = Reader {
        stream: &mut stream,
        buf: Vec::new(),
        pos: 0,
        wire: Vec::new(),
        limit: options.raw_limit,
        truncated: false,
        first_byte: None,
        host,
        chunk: vec![0; 16 * 1024],
        closed: false,
        transfer: None,
    };
    let is_head = request.method.eq_ignore_ascii_case("HEAD");
    let (version, status, reason, response_headers) = reader.head().await?;
    if let Some(transfer) = &options.transfer {
        let length = list_values(&response_headers, "content-length");
        transfer.begin(length.first().and_then(|l| l.parse().ok()));
        transfer.arrived(reader.buf.len() - reader.pos);
        reader.transfer = Some(transfer);
    }
    let body = reader.body(status, is_head, &response_headers).await?;
    let end = Instant::now();
    let first_byte = reader.first_byte.unwrap_or(end);
    truncated |= reader.truncated;
    let raw_response = std::mem::take(&mut reader.wire);
    let reusable = !reader.closed
        && reader.pos == reader.buf.len()
        && keeps_alive(&version, &response_headers);

    let hop = Hop {
        request: SentRequest {
            method: request.method.clone(),
            url: url.to_string(),
            version: "HTTP/1.1",
            headers,
            body: request.body.clone(),
        },
        response: Response {
            version,
            status,
            reason,
            headers: response_headers,
            encoded_size: body.len(),
            body,
            decode_error: None,
        },
        raw: Raw {
            request: raw_request,
            response: raw_response,
            exact: true,
            truncated,
        },
        timing: Timing {
            dns,
            connect,
            tls,
            send: sent - write_start,
            wait: first_byte.saturating_duration_since(sent),
            download: end.saturating_duration_since(first_byte),
            total: end - start,
        },
        connection: info,
    };
    Ok((hop, reusable.then_some(stream)))
}

/// The headers sent and the request's head, request line and all. A proxy
/// is given the whole URL, and its sign-in unless the request has one of
/// its own.
fn request_head(
    url: &Url,
    request: &HttpRequest,
    forward: Option<&connect::Forward>,
) -> (Vec<(String, String)>, String) {
    let mut headers = headers_to_send(url, request);
    let target = match forward {
        Some(forward) => {
            if let Some(authorization) = &forward.authorization
                && !headers
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case("proxy-authorization"))
            {
                headers.push(("Proxy-Authorization".to_owned(), authorization.clone()));
            }
            url[..url::Position::AfterQuery].to_owned()
        }
        None => target(url),
    };
    let mut head = format!("{} {target} HTTP/1.1\r\n", request.method);
    for (name, value) in &headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    (headers, head)
}

/// Whether the server leaves the connection open after this response.
fn keeps_alive(version: &str, headers: &[(String, String)]) -> bool {
    let connection = list_values(headers, "connection");
    let says = |word: &str| connection.iter().any(|v| v == word);
    if version == "HTTP/1.0" {
        says("keep-alive")
    } else {
        !says("close")
    }
}

/// The path and query, as sent in the request line.
fn target(url: &Url) -> String {
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    }
}

/// The request's headers plus the ones HTTP/1.1 needs, in the user's order
/// and case. `Host` goes first; `User-Agent` and `Accept` are added when
/// missing; `Content-Length` always matches the body.
pub(super) fn headers_to_send(url: &Url, request: &HttpRequest) -> Vec<(String, String)> {
    let mut headers = request.headers.clone();
    let has = |headers: &[(String, String)], name: &str| {
        headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    if !has(&headers, "host") {
        headers.insert(0, ("Host".to_owned(), authority(url)));
    }
    if !has(&headers, "user-agent") {
        headers.push(("User-Agent".to_owned(), super::user_agent()));
    }
    if !has(&headers, "accept") {
        headers.push(("Accept".to_owned(), "*/*".to_owned()));
    }
    let needs_length = !request.body.is_empty()
        || ["POST", "PUT", "PATCH"]
            .iter()
            .any(|m| request.method.eq_ignore_ascii_case(m));
    let length = request.body.len().to_string();
    let mut found = false;
    headers.retain_mut(|(name, value)| {
        if !name.eq_ignore_ascii_case("content-length") {
            return true;
        }
        if found || !needs_length {
            return false;
        }
        found = true;
        value.clone_from(&length);
        true
    });
    if needs_length && !found {
        headers.push(("Content-Length".to_owned(), length));
    }
    headers
}

/// `host` or `host:port` when the port isn't the scheme's default.
pub(super) fn authority(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// The comma-separated values of every header with this name, lowercased.
fn list_values(headers: &[(String, String)], name: &str) -> Vec<String> {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .flat_map(|(_, v)| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect()
}

/// Parses a complete response head, returning its length, or `None` when
/// more bytes are needed. Kept out of async code so the header slots never
/// become part of a future.
fn parse_head(bytes: &[u8]) -> Result<Option<(usize, Head)>, httparse::Error> {
    let mut slots = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Response::new(&mut slots);
    let httparse::Status::Complete(len) = parsed.parse(bytes)? else {
        return Ok(None);
    };
    let headers = parsed
        .headers
        .iter()
        .map(|h| {
            (
                h.name.to_owned(),
                String::from_utf8_lossy(h.value).into_owned(),
            )
        })
        .collect();
    Ok(Some((
        len,
        (
            format!("HTTP/1.{}", parsed.version.unwrap_or(1)),
            parsed.code.unwrap_or_default(),
            parsed.reason.unwrap_or_default().to_owned(),
            headers,
        ),
    )))
}

struct Reader<'a> {
    stream: &'a mut Stream,
    buf: Vec<u8>,
    /// How much of `buf` has been used.
    pos: usize,
    /// Everything received, up to `limit` bytes.
    wire: Vec<u8>,
    limit: usize,
    truncated: bool,
    first_byte: Option<Instant>,
    host: &'a str,
    /// Where each read lands, on the heap to keep the futures small.
    chunk: Vec<u8>,
    /// Whether the body ran until the server closed the connection.
    closed: bool,
    /// Counts the body as it arrives.
    transfer: Option<&'a super::Transfer>,
}

type Head = (String, u16, String, Vec<(String, String)>);

impl Reader<'_> {
    /// Reads more bytes. Returns how many arrived: 0 when the server closed.
    async fn fill(&mut self) -> Result<usize, SendError> {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        let n = match self.stream.read(&mut self.chunk).await {
            Ok(n) => n,
            // Servers often close TLS without saying goodbye; treat it as the end.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
            Err(e) => {
                return Err(
                    connect::client_auth_error(&e, self.host).unwrap_or_else(|| {
                        SendError::new(
                            ErrorKind::Io,
                            format!(
                                "the connection to `{}` failed while reading the response: {e}",
                                self.host
                            ),
                        )
                    }),
                );
            }
        };
        if n > 0 {
            self.first_byte.get_or_insert_with(Instant::now);
            if let Some(transfer) = self.transfer {
                transfer.arrived(n);
            }
            let chunk = &self.chunk[..n];
            self.buf.extend_from_slice(chunk);
            let room = self.limit.saturating_sub(self.wire.len());
            if n > room {
                self.truncated = true;
            }
            self.wire.extend_from_slice(&chunk[..n.min(room)]);
        }
        Ok(n)
    }

    fn protocol(&self, what: &str) -> SendError {
        SendError::new(
            ErrorKind::Protocol,
            format!("`{}` sent an invalid response: {what}", self.host),
        )
    }

    fn closed_early(&self) -> SendError {
        SendError::new(
            ErrorKind::Io,
            format!(
                "`{}` closed the connection before the response was complete",
                self.host
            ),
        )
    }

    /// Reads the status line and headers, skipping `100 Continue` and other
    /// interim responses.
    async fn head(&mut self) -> Result<Head, SendError> {
        loop {
            match parse_head(&self.buf[self.pos..]) {
                Ok(Some((len, head))) => {
                    self.pos += len;
                    let status = head.1;
                    if (100..200).contains(&status) && status != 101 {
                        continue;
                    }
                    return Ok(head);
                }
                Ok(None) => {
                    if self.buf.len() - self.pos > MAX_HEAD {
                        return Err(self.protocol("the headers are larger than 1 MiB"));
                    }
                    if self.fill().await? == 0 {
                        return Err(if self.buf.len() == self.pos {
                            SendError::new(
                                ErrorKind::Io,
                                format!("`{}` closed the connection without responding", self.host),
                            )
                        } else {
                            self.closed_early()
                        });
                    }
                }
                Err(httparse::Error::TooManyHeaders) => {
                    return Err(self.protocol("more than 512 headers"));
                }
                Err(e) => return Err(self.protocol(&e.to_string())),
            }
        }
    }

    /// Reads the body as framed by the headers, undoing chunked encoding.
    async fn body(
        &mut self,
        status: u16,
        is_head: bool,
        headers: &[(String, String)],
    ) -> Result<Vec<u8>, SendError> {
        if is_head || status == 204 || status == 304 || (100..200).contains(&status) {
            return Ok(Vec::new());
        }
        if list_values(headers, "transfer-encoding")
            .last()
            .map(String::as_str)
            == Some("chunked")
        {
            return self.chunked().await;
        }
        let lengths: Vec<String> = list_values(headers, "content-length");
        if let Some(first) = lengths.first() {
            if lengths.iter().any(|l| l != first) {
                return Err(self.protocol("it has conflicting Content-Length headers"));
            }
            let length: usize = first
                .parse()
                .map_err(|_| self.protocol(&format!("`{first}` is not a valid Content-Length")))?;
            return self.exactly(length).await;
        }
        // No length given: the body ends when the server closes the connection.
        while self.fill().await? > 0 {}
        self.closed = true;
        let body = self.buf[self.pos..].to_vec();
        self.pos = self.buf.len();
        Ok(body)
    }

    async fn exactly(&mut self, length: usize) -> Result<Vec<u8>, SendError> {
        while self.buf.len() - self.pos < length {
            if self.fill().await? == 0 {
                return Err(self.closed_early());
            }
        }
        let body = self.buf[self.pos..self.pos + length].to_vec();
        self.pos += length;
        Ok(body)
    }

    async fn line(&mut self) -> Result<String, SendError> {
        loop {
            if let Some(i) = self.buf[self.pos..].iter().position(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(&self.buf[self.pos..self.pos + i])
                    .trim_end_matches('\r')
                    .to_owned();
                self.pos += i + 1;
                return Ok(line);
            }
            if self.buf.len() - self.pos > 64 * 1024 {
                return Err(self.protocol("a chunk header is too long"));
            }
            if self.fill().await? == 0 {
                return Err(self.closed_early());
            }
        }
    }

    async fn chunked(&mut self) -> Result<Vec<u8>, SendError> {
        let mut body = Vec::new();
        loop {
            let line = self.line().await?;
            let size_text = line.split(';').next().unwrap_or_default().trim();
            let size = usize::from_str_radix(size_text, 16)
                .map_err(|_| self.protocol(&format!("`{size_text}` is not a valid chunk size")))?;
            if size == 0 {
                // Trailers, then an empty line.
                while !self.line().await?.is_empty() {}
                return Ok(body);
            }
            body.extend(self.exactly(size).await?);
            if !self.line().await?.is_empty() {
                return Err(self.protocol("a chunk is longer than its size says"));
            }
        }
    }
}
