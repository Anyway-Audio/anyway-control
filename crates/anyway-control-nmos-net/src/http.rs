// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! HTTP/1.1 for the NMOS request handlers: one request read under bounds,
//! one answer written.

use std::time::Duration;

use anyway_control_nmos::api::HttpResponse;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

/// The longest request head read.
pub const MAX_HEAD_BYTES: usize = 8192;
/// The longest request body read.
pub const MAX_BODY_BYTES: usize = 256 * 1024;
/// The most header fields read.
pub const MAX_HEADERS: usize = 48;
/// How long a head, once begun, or a body may take to arrive.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a connection may stay open with no request.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long an answer may take to write.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// A request as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// The method.
    pub method: String,
    /// The request target (path and query).
    pub target: String,
    /// `Host`.
    pub host: Option<String>,
    /// `Origin`.
    pub origin: Option<String>,
    /// `Content-Type`.
    pub content_type: Option<String>,
    /// `Access-Control-Request-Headers`.
    pub request_headers: Option<String>,
    /// `Sec-WebSocket-Key`, when the request asks to upgrade to WebSocket
    /// (`Upgrade: websocket`, `Connection: Upgrade`,
    /// `Sec-WebSocket-Version: 13`).
    pub websocket_key: Option<String>,
    /// Whether the connection ends after the answer (`Connection: close`,
    /// or HTTP/1.0 without `keep-alive`).
    pub close: bool,
    /// The body.
    pub body: Vec<u8>,
}

/// Why no request was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The peer closed, or sent nothing in time: no answer is due.
    Closed,
    /// The request is refused with this status, and the connection ends.
    Refused(u16),
}

fn has_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

/// Parses a complete head (through its blank line). `Err` is the status to
/// refuse it with.
pub fn parse_head(head: &[u8]) -> Result<(Request, usize), u16> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(head) {
        Ok(httparse::Status::Complete(n)) if n == head.len() => {}
        Ok(_) => return Err(400),
        Err(httparse::Error::TooManyHeaders) => return Err(431),
        Err(_) => return Err(400),
    }
    let version = parsed.version.ok_or(400u16)?;
    let target = parsed.path.ok_or(400u16)?;
    if !target.starts_with('/') {
        return Err(400);
    }
    let mut r = Request {
        method: parsed.method.ok_or(400u16)?.to_string(),
        target: target.to_string(),
        close: version == 0,
        ..Request::default()
    };
    let (mut hosts, mut length, mut upgrade, mut connection_upgrade, mut ws_version, mut key) =
        (0usize, None::<usize>, false, false, false, None);
    for h in parsed.headers.iter() {
        let value = std::str::from_utf8(h.value).map_err(|_| 400u16)?.trim();
        let once = |slot: &mut Option<String>| -> Result<(), u16> {
            if slot.replace(value.to_string()).is_some() {
                Err(400)
            } else {
                Ok(())
            }
        };
        match h.name.to_ascii_lowercase().as_str() {
            "host" => {
                hosts += 1;
                r.host = Some(value.to_string());
            }
            "origin" => once(&mut r.origin)?,
            "content-type" => once(&mut r.content_type)?,
            "access-control-request-headers" => r.request_headers = Some(value.to_string()),
            "content-length" => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(400);
                }
                let n: usize = value.parse().map_err(|_| 413u16)?;
                if length.replace(n).is_some_and(|m| m != n) {
                    return Err(400);
                }
            }
            // No chunked bodies: a length is required.
            "transfer-encoding" => return Err(411),
            "connection" => {
                if has_token(value, "close") {
                    r.close = true;
                }
                if has_token(value, "keep-alive") && version == 0 {
                    r.close = false;
                }
                connection_upgrade |= has_token(value, "upgrade");
            }
            "upgrade" => upgrade |= has_token(value, "websocket"),
            "sec-websocket-version" => ws_version = value == "13",
            "sec-websocket-key" => once(&mut key)?,
            _ => {}
        }
    }
    // Exactly one Host (RFC 9112 section 3.2), also asked of HTTP/1.0 here.
    if hosts != 1 {
        return Err(400);
    }
    if upgrade && connection_upgrade {
        if !ws_version {
            return Err(426);
        }
        r.websocket_key = Some(key.filter(|k| !k.is_empty()).ok_or(400u16)?);
    }
    let length = length.unwrap_or(0);
    if length > MAX_BODY_BYTES {
        return Err(413);
    }
    Ok((r, length))
}

/// Reads one request. `carry` holds bytes already read past the last
/// request, and is left holding any read past this one.
pub async fn read_request<S: AsyncRead + Unpin>(
    stream: &mut S,
    carry: &mut Vec<u8>,
) -> Result<Request, ReadError> {
    let end = loop {
        if let Some(i) = carry.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if carry.len() >= MAX_HEAD_BYTES {
            return Err(ReadError::Refused(431));
        }
        // Nothing yet: wait as an idle connection; a head begun must
        // finish in the read time.
        let wait = if carry.is_empty() {
            IDLE_TIMEOUT
        } else {
            READ_TIMEOUT
        };
        let mut buf = [0u8; 2048];
        let room = (MAX_HEAD_BYTES - carry.len()).min(buf.len());
        match timeout(wait, stream.read(&mut buf[..room])).await {
            Ok(Ok(0)) | Ok(Err(_)) => return Err(ReadError::Closed),
            Ok(Ok(n)) => carry.extend_from_slice(&buf[..n]),
            Err(_) if carry.is_empty() => return Err(ReadError::Closed),
            Err(_) => return Err(ReadError::Refused(408)),
        }
    };
    let (mut request, length) = parse_head(&carry[..end]).map_err(ReadError::Refused)?;
    carry.drain(..end);
    let read = async {
        while carry.len() < length {
            let mut buf = [0u8; 8192];
            let want = (length - carry.len()).min(buf.len());
            match stream.read(&mut buf[..want]).await {
                Ok(0) | Err(_) => return Err(ReadError::Closed),
                Ok(n) => carry.extend_from_slice(&buf[..n]),
            }
        }
        Ok(())
    };
    match timeout(READ_TIMEOUT, read).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(ReadError::Refused(408)),
    }
    request.body = carry.drain(..length).collect();
    Ok(request)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        307 => "Temporary Redirect",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        423 => "Locked",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// The bytes of an answer. Header values are the handler's own; a CR or LF
/// in one (there should be none) is written as a space.
pub fn encode(r: &HttpResponse, close: bool) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", r.status, reason(r.status)).into_bytes();
    for (name, value) in &r.headers {
        let value: String = value
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect();
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    if r.status != 204 {
        out.extend_from_slice(format!("Content-Length: {}\r\n", r.body.len()).as_bytes());
    }
    out.extend_from_slice(if close {
        b"Connection: close\r\n\r\n"
    } else {
        b"Connection: keep-alive\r\n\r\n"
    });
    if r.send_body && r.status != 204 {
        out.extend_from_slice(&r.body);
    }
    out
}

/// An answer with no handler behind it: the NMOS error body for `status`.
pub fn refusal(status: u16) -> Vec<u8> {
    let body = format!(
        "{{\"code\":{status},\"error\":\"{}\",\"debug\":null}}",
        reason(status)
    );
    format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        reason(status),
        body.len()
    )
    .into_bytes()
}

/// Writes bytes within [`WRITE_TIMEOUT`]; false if it could not.
pub async fn write_all<S: AsyncWrite + Unpin>(stream: &mut S, bytes: &[u8]) -> bool {
    matches!(
        timeout(WRITE_TIMEOUT, async {
            stream.write_all(bytes).await?;
            stream.flush().await
        })
        .await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(text: &str) -> Result<(Request, usize), u16> {
        parse_head(text.replace('\n', "\r\n").as_bytes())
    }

    #[test]
    fn a_head_is_read() {
        let (r, n) = head(
            "POST /x-nmos/registration/v1.3/resource?a=b HTTP/1.1\nHost: 192.0.2.1:8010\nContent-Type: application/json\nOrigin: http://desk.example\ncontent-length: 12\n\n",
        )
        .unwrap();
        assert_eq!(
            (r.method.as_str(), r.target.as_str(), n),
            ("POST", "/x-nmos/registration/v1.3/resource?a=b", 12)
        );
        assert_eq!(r.host.as_deref(), Some("192.0.2.1:8010"));
        assert_eq!(r.content_type.as_deref(), Some("application/json"));
        assert_eq!(r.origin.as_deref(), Some("http://desk.example"));
        assert!(!r.close && r.websocket_key.is_none());
        let (r, _) = head("GET / HTTP/1.1\nHost: a\nConnection: close\n\n").unwrap();
        assert!(r.close);
        let (r, _) = head("GET / HTTP/1.0\nHost: a\n\n").unwrap();
        assert!(r.close);
        let (r, _) = head("GET / HTTP/1.0\nHost: a\nConnection: keep-alive\n\n").unwrap();
        assert!(!r.close);
    }

    #[test]
    fn heads_that_are_refused() {
        for (text, want) in [
            ("GET / HTTP/1.1\n\n", 400),
            ("GET / HTTP/1.1\nHost: a\nHost: b\n\n", 400),
            ("GET http://a/ HTTP/1.1\nHost: a\n\n", 400),
            ("GET / HTTP/1.1\nHost: a\nContent-Length: x\n\n", 400),
            ("GET / HTTP/1.1\nHost: a\nContent-Length: 1\nContent-Length: 2\n\n", 400),
            ("GET / HTTP/1.1\nHost: a\nContent-Length: 99999999\n\n", 413),
            ("POST / HTTP/1.1\nHost: a\nTransfer-Encoding: chunked\n\n", 411),
            ("GET / HTTP/1.1\nHost: a\nOrigin: a\nOrigin: b\n\n", 400),
            ("GET / HTTP/1.1\nHost: a\nUpgrade: websocket\nConnection: Upgrade\n\n", 426),
            ("GET / HTTP/1.1\nHost: a\nUpgrade: websocket\nConnection: Upgrade\nSec-WebSocket-Version: 13\n\n", 400),
            ("garbage\n\n", 400),
        ] {
            assert_eq!(head(text).unwrap_err(), want, "{text}");
        }
        let many: String = (0..MAX_HEADERS + 1)
            .map(|i| format!("X-{i}: 1\n"))
            .collect();
        assert_eq!(
            head(&format!("GET / HTTP/1.1\nHost: a\n{many}\n")).unwrap_err(),
            431
        );
    }

    #[test]
    fn a_websocket_request_is_seen() {
        let (r, _) = head(
            "GET /ws HTTP/1.1\nHost: a\nUpgrade: WebSocket\nConnection: keep-alive, Upgrade\nSec-WebSocket-Version: 13\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\n\n",
        )
        .unwrap();
        assert_eq!(r.websocket_key.as_deref(), Some("dGhlIHNhbXBsZSBub25jZQ=="));
    }

    #[tokio::test]
    async fn requests_are_read_one_after_another() {
        let text = b"POST /a HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\n\r\nabcGET /b HTTP/1.1\r\nHost: a\r\n\r\n";
        let mut stream = &text[..];
        let mut carry = Vec::new();
        let r = read_request(&mut stream, &mut carry).await.unwrap();
        assert_eq!((r.target.as_str(), r.body.as_slice()), ("/a", &b"abc"[..]));
        let r = read_request(&mut stream, &mut carry).await.unwrap();
        assert_eq!((r.target.as_str(), r.body.len()), ("/b", 0));
        assert_eq!(
            read_request(&mut stream, &mut carry).await,
            Err(ReadError::Closed)
        );
        // A body that ends early.
        let mut stream = &b"POST /a HTTP/1.1\r\nHost: a\r\nContent-Length: 9\r\n\r\nabc"[..];
        assert_eq!(
            read_request(&mut stream, &mut Vec::new()).await,
            Err(ReadError::Closed)
        );
        // A head with no end.
        let long = vec![b'a'; MAX_HEAD_BYTES + 10];
        let mut stream = &long[..];
        assert_eq!(
            read_request(&mut stream, &mut Vec::new()).await,
            Err(ReadError::Refused(431))
        );
    }

    #[test]
    fn answers_are_written() {
        let mut r = HttpResponse {
            status: 200,
            headers: vec![
                ("Content-Type", "application/json".into()),
                ("X-A", "a\r\nb".into()),
            ],
            body: b"[]".to_vec(),
            send_body: true,
        };
        let text = String::from_utf8(encode(&r, false)).unwrap();
        assert_eq!(
            text,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-A: a  b\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\n[]"
        );
        r.send_body = false;
        assert!(String::from_utf8(encode(&r, true))
            .unwrap()
            .ends_with("Content-Length: 2\r\nConnection: close\r\n\r\n"));
        r.status = 204;
        r.headers.clear();
        assert_eq!(
            encode(&r, true),
            b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
        );
        let text = String::from_utf8(refusal(413)).unwrap();
        assert!(
            text.starts_with("HTTP/1.1 413 Content Too Large\r\n")
                && text.ends_with("\"debug\":null}")
        );
    }
}
