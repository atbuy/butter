//! HTTP/2, through hyper. The raw view is rebuilt from the frames.

use std::time::Instant;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{HeaderName, HeaderValue};
use hyper_util::rt::{TokioExecutor, TokioIo};
use url::Url;

use super::connect::{self, Connected, Stream};
use super::h1::{authority, headers_to_send};
use super::{
    ErrorKind, Hop, HttpRequest, Options, Raw, Response, SendError, SentRequest, Timing, capped,
};

/// Headers HTTP/2 doesn't allow: they describe the HTTP/1.1 connection.
const CONNECTION_HEADERS: [&str; 6] = [
    "host",
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
];

pub(super) async fn send(
    connected: Connected,
    url: &Url,
    request: &HttpRequest,
    options: &Options,
    start: Instant,
) -> Result<Hop, SendError> {
    let Connected {
        stream,
        info,
        dns,
        connect,
        tls,
        http2: _,
        forward: _,
    } = connected;
    let (headers, message) = build(url, request)?;
    let write_start = Instant::now();
    let host = url.host_str().unwrap_or_default();
    let (parts, body, first_byte) =
        exchange(stream, message, host, options.transfer.as_ref()).await?;
    let end = Instant::now();

    let response_headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();

    let mut truncated = false;
    let request_line = format!(
        "{} {} HTTP/2\r\n:authority: {}\r\n",
        request.method,
        target(url),
        authority(url)
    );
    let raw_request = rebuild(request_line, &headers, &request.body);
    let raw_request = capped(&raw_request, options.raw_limit, &mut truncated);
    let status_line = format!("HTTP/2 {}\r\n", parts.status.as_u16());
    let raw_response = rebuild(status_line, &response_headers, &body);
    let raw_response = capped(&raw_response, options.raw_limit, &mut truncated);

    Ok(Hop {
        request: SentRequest {
            method: request.method.clone(),
            url: url.to_string(),
            version: "HTTP/2",
            headers,
            body: request.body.clone(),
        },
        response: Response {
            version: "HTTP/2".to_owned(),
            status: parts.status.as_u16(),
            reason: String::new(),
            headers: response_headers,
            encoded_size: body.len(),
            body,
            decode_error: None,
        },
        raw: Raw {
            request: raw_request,
            response: raw_response,
            exact: false,
            truncated,
        },
        timing: Timing {
            dns,
            connect,
            tls,
            send: std::time::Duration::ZERO,
            wait: first_byte - write_start,
            download: end - first_byte,
            total: end - start,
        },
        connection: info,
    })
}

/// Opens the HTTP/2 session, sends the request and reads the whole response.
/// Returns when the response's first frame arrived.
async fn exchange(
    stream: Stream,
    message: hyper::Request<Full<Bytes>>,
    host: &str,
    transfer: Option<&super::Transfer>,
) -> Result<(http::response::Parts, Vec<u8>, Instant), SendError> {
    let failed = |e: hyper::Error| {
        if let Some(error) = connect::client_auth_error(&e, host) {
            return error;
        }
        SendError::new(
            if e.is_timeout() {
                ErrorKind::Timeout
            } else {
                ErrorKind::Protocol
            },
            format!("the HTTP/2 exchange with `{host}` failed: {e}"),
        )
    };
    let (mut sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .map_err(failed)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let result = async {
        let response = sender.send_request(message).await.map_err(failed)?;
        let first_byte = Instant::now();
        let (parts, mut body) = response.into_parts();
        let mut data = Vec::new();
        if let Some(transfer) = transfer {
            let length = parts.headers.get("content-length");
            transfer.begin(length.and_then(|l| l.to_str().ok()?.parse().ok()));
        }
        while let Some(frame) = body.frame().await {
            if let Ok(chunk) = frame.map_err(failed)?.into_data() {
                if let Some(transfer) = transfer {
                    transfer.arrived(chunk.len());
                }
                data.extend_from_slice(&chunk);
            }
        }
        Ok((parts, data, first_byte))
    }
    .await;
    driver.abort();
    result
}

type Headers = Vec<(String, String)>;

/// The headers to send, lowercased and without HTTP/1.1 connection headers,
/// and the request built from them.
fn build(
    url: &Url,
    request: &HttpRequest,
) -> Result<(Headers, hyper::Request<Full<Bytes>>), SendError> {
    let headers: Vec<(String, String)> = headers_to_send(url, request)
        .into_iter()
        .filter(|(name, _)| {
            !CONNECTION_HEADERS
                .iter()
                .any(|h| name.eq_ignore_ascii_case(h))
        })
        .map(|(name, value)| (name.to_ascii_lowercase(), value))
        .collect();

    let mut builder = hyper::Request::builder()
        .method(request.method.as_str())
        .uri(url.as_str());
    for (name, value) in &headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid(&format!("`{name}` is not a valid header name")))?;
        let value = HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| invalid(&format!("the value of `{name}` is not valid")))?;
        builder = builder.header(name, value);
    }
    let message = builder
        .body(Full::new(Bytes::from(request.body.clone())))
        .map_err(|e| invalid(&e.to_string()))?;
    Ok((headers, message))
}

/// A message in HTTP/1.1 layout: first line, headers, blank line, body.
fn rebuild(first_line: String, headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    let mut text = first_line;
    for (name, value) in headers {
        text.push_str(name);
        text.push_str(": ");
        text.push_str(value);
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    let mut bytes = text.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn target(url: &Url) -> String {
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    }
}

fn invalid(why: &str) -> SendError {
    SendError::new(ErrorKind::InvalidRequest, why)
}
