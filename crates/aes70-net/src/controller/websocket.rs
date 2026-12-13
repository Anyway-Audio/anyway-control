// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The controller over WebSocket (features `controller` and `websocket`):
//! [`connect_ws`] and [`mirror_ws`], for `ws://host[:port][/path]` URLs.
//!
//! The client side of the rules in [`crate::ws`] (all of them PROVISIONAL,
//! listed in [`crate::PROVISIONAL`]): it offers the subprotocol
//! [`SUBPROTOCOL`](crate::ws::SUBPROTOCOL) and takes the device's echo of
//! it (a server that does not echo it is refused), and the payloads of
//! binary messages are one byte stream, as [`WsStream`] reads and writes
//! them, in the client role. A message or frame past
//! [`MAX_MESSAGE_BYTES`](crate::ws::MAX_MESSAGE_BYTES) (64 KiB) closes the
//! connection with 1009, as on the device's side. Everything a
//! [`Client`](super::Client) does over TCP works unchanged over it
//! (commands, subscriptions, keep-alives, close), and [`mirror_ws`] is
//! [`mirror_tcp`](super::mirror_tcp) over it.
//!
//! **The request.** `GET <path> HTTP/1.1` with `Host` as the URL's
//! authority (the host as written, in lower case, with `:port` unless the
//! port is 80), `Sec-WebSocket-Protocol: AES70-OCP.1` and no `Origin`: a
//! program, not a browser, which the device's web listener accepts (its
//! rule for an upgrade without `Origin`). The listener checks `Host` on
//! every request: it must be an address of a private, link-local or
//! loopback range, a `.local` name, `localhost`, or a name the device's
//! owner has listed, else the answer is 403 ([`WsConnectError::Refused`]):
//! **a URL with a public name is refused by the device**, even when the
//! name resolves to the device's address. Dial a device by its address or
//! its `.local` name.
//!
//! **The URL** is read strictly, with a [`WsUrlError`] for what is wrong:
//! the scheme `ws` (any case); `wss` is refused, since this client has no
//! TLS; no user information; a host that is a name (letters, digits, `-`,
//! `_`, dots; no empty label), a dotted IPv4 literal (four plain decimal
//! parts: `127.1` and `0x7f.0.0.1` are refused, as a device would refuse
//! them as `Host`) or a bracketed IPv6 literal (no zone); a port from 1 to
//! 65535 written without leading zeros, 80 when absent; a path that starts
//! with `/` (`/` when absent), optionally followed by a query, of visible
//! ASCII only; no fragment.
//!
//! **Bounds.** The whole connect (name lookup, TCP, the handshake) is cut
//! at [`WS_CONNECT_TIMEOUT`] (10 s, as the mirror's default
//! `connect_timeout_ms`); the device's response head is read up to
//! [`WS_MAX_RESPONSE_HEAD_BYTES`] (16 KiB), past which the connect fails
//! and the socket is dropped; after the handshake the bounds of
//! [`crate::ws`] hold. A device that accepts the connection but has no
//! free session closes the WebSocket with 1013 after its 101: the
//! connection then ends at once (`CloseReason::Transport`), not at the
//! handshake.

use super::{connect_stream, mirror, Client, MirrorHandle, MirrorOptions};
use crate::ws::{client_config, WsStream, SUBPROTOCOL};
use aes70_controller::Limits;
use core::fmt;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::error::{Error as WsError, ProtocolError, SubProtocolError};
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::Request;

/// How long [`connect_ws`] may take in all: name lookup, TCP connection
/// and WebSocket handshake. 10 s, the mirror's default
/// `connect_timeout_ms`.
pub const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The most the device's response head may be, in bytes: 16 KiB. Past it
/// the connect fails ([`WsConnectError::Handshake`]) and the socket is
/// dropped, so a device that never ends its head costs no more than this.
pub const WS_MAX_RESPONSE_HEAD_BYTES: usize = 16 * 1024;

/// What is wrong with a `ws://` URL, as [`connect_ws`] and [`mirror_ws`]
/// read it (see the module). Each one's text says what to write instead.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WsUrlError {
    /// Not a URL: no `scheme://`.
    NotAUrl,
    /// `wss://`: this client has no TLS.
    Tls,
    /// A scheme other than `ws` and `wss` (as written).
    Scheme(String),
    /// User information (`user:password@`) before the host.
    UserInfo,
    /// No host.
    NoHost,
    /// A host that is not a name, a dotted IPv4 literal or a bracketed
    /// IPv6 literal, as the module reads them.
    BadHost,
    /// A port that is not a plain number from 1 to 65535.
    BadPort,
    /// A fragment (`#...`): it is never sent.
    Fragment,
    /// A path or query with a byte that is not visible ASCII.
    BadPath,
}

impl fmt::Display for WsUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsUrlError::NotAUrl => f.write_str("not a WebSocket URL: write ws://host[:port][/path]"),
            WsUrlError::Tls => f.write_str(
                "wss:// is refused: TLS is not supported by this client; use ws://host[:port][/path]",
            ),
            WsUrlError::Scheme(s) => {
                write!(f, "the scheme {s}:// is not supported: use ws://host[:port][/path]")
            }
            WsUrlError::UserInfo => f.write_str("a WebSocket URL has no user information (user@)"),
            WsUrlError::NoHost => f.write_str("the WebSocket URL has no host"),
            WsUrlError::BadHost => f.write_str(
                "the host is not a name, a dotted IPv4 address (four plain decimal parts) or a bracketed IPv6 address with no zone",
            ),
            WsUrlError::BadPort => {
                f.write_str("the port must be a number from 1 to 65535, written without leading zeros")
            }
            WsUrlError::Fragment => f.write_str("a WebSocket URL has no fragment (#...)"),
            WsUrlError::BadPath => {
                f.write_str("the path and query may hold visible ASCII characters only")
            }
        }
    }
}

impl std::error::Error for WsUrlError {}

impl From<WsUrlError> for io::Error {
    fn from(e: WsUrlError) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, e)
    }
}

/// Why [`connect_ws`] did not connect. Its text reads as a sentence, with
/// what to do about it where that is known; it converts to `io::Error`
/// (`From`), keeping that text.
#[derive(Debug)]
#[non_exhaustive]
pub enum WsConnectError {
    /// The URL is not one this client opens (nothing was sent).
    Url(WsUrlError),
    /// The TCP connection failed (refused, unreachable, the name did not
    /// resolve): the operating system's error.
    Connect(io::Error),
    /// No outcome within [`WS_CONNECT_TIMEOUT`].
    Timeout,
    /// The server answered the upgrade with an HTTP status other than 101
    /// (403 for a `Host` the listener refuses, 503 busy, 404 for a path
    /// that is not the WebSocket's; 200 for a plain web server).
    Refused {
        /// The HTTP status.
        status: u16,
    },
    /// The server did not complete a WebSocket handshake: not HTTP, an
    /// answer that is not a WebSocket's, no echo of the subprotocol, a
    /// head past [`WS_MAX_RESPONSE_HEAD_BYTES`], the connection closed or
    /// failing meanwhile. The text says which.
    Handshake(String),
}

impl fmt::Display for WsConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsConnectError::Url(e) => e.fmt(f),
            WsConnectError::Connect(e) => write!(f, "cannot connect: {e}"),
            WsConnectError::Timeout => write!(
                f,
                "no answer within {} s: the server did not complete the WebSocket handshake",
                WS_CONNECT_TIMEOUT.as_secs()
            ),
            WsConnectError::Refused { status } => match status {
                403 => f.write_str(
                    "the device refused the connection (HTTP 403): its web listener accepts a Host that is a private, link-local or loopback address, a .local name or a name it lists (a public name is refused), and no Origin from a page that is not its own",
                ),
                503 => f.write_str(
                    "the device is busy (HTTP 503 Service Unavailable): try again shortly",
                ),
                404 => f.write_str(
                    "the device has no WebSocket at that path (HTTP 404): check the path of the URL",
                ),
                400 => f.write_str(
                    "the device rejected the WebSocket request (HTTP 400): it may not offer the subprotocol AES70-OCP.1",
                ),
                200..=299 => write!(
                    f,
                    "the server answered HTTP {status}, not a WebSocket upgrade: this is not a WebSocket endpoint (a page's address, perhaps)"
                ),
                _ => write!(f, "the server refused the WebSocket upgrade (HTTP {status})"),
            },
            WsConnectError::Handshake(why) => write!(f, "WebSocket handshake failed: {why}"),
        }
    }
}

impl std::error::Error for WsConnectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WsConnectError::Url(e) => Some(e),
            WsConnectError::Connect(e) => Some(e),
            _ => None,
        }
    }
}

impl From<WsUrlError> for WsConnectError {
    fn from(e: WsUrlError) -> WsConnectError {
        WsConnectError::Url(e)
    }
}

impl From<WsConnectError> for io::Error {
    fn from(e: WsConnectError) -> io::Error {
        let kind = match &e {
            WsConnectError::Url(_) => io::ErrorKind::InvalidInput,
            WsConnectError::Connect(io) => io.kind(),
            WsConnectError::Timeout => io::ErrorKind::TimedOut,
            WsConnectError::Refused { status: 403 } => io::ErrorKind::PermissionDenied,
            WsConnectError::Refused { status: 503 } => io::ErrorKind::ConnectionRefused,
            WsConnectError::Refused { .. } => io::ErrorKind::Other,
            WsConnectError::Handshake(_) => io::ErrorKind::InvalidData,
        };
        io::Error::new(kind, e)
    }
}

/// A parsed `ws://` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WsUrl {
    /// Lower case; an IPv6 literal without its brackets.
    host: String,
    ipv6: bool,
    port: u16,
    /// Starts with `/`, with the query if any.
    target: String,
}

impl WsUrl {
    pub(crate) fn parse(text: &str) -> Result<WsUrl, WsUrlError> {
        let (scheme, rest) = text.split_once("://").ok_or(WsUrlError::NotAUrl)?;
        match scheme.to_ascii_lowercase().as_str() {
            "ws" => {}
            "wss" => return Err(WsUrlError::Tls),
            other => return Err(WsUrlError::Scheme(other.to_string())),
        }
        if rest.contains('#') {
            return Err(WsUrlError::Fragment);
        }
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if authority.contains('@') {
            return Err(WsUrlError::UserInfo);
        }
        let (host, ipv6, port) = if let Some(inner) = authority.strip_prefix('[') {
            let (literal, after) = inner.split_once(']').ok_or(WsUrlError::BadHost)?;
            let ip = literal
                .parse::<Ipv6Addr>()
                .map_err(|_| WsUrlError::BadHost)?;
            // The device's Host rule refuses an IPv4 address written as IPv6.
            if ip.to_ipv4_mapped().is_some() {
                return Err(WsUrlError::BadHost);
            }
            let port = match after {
                "" => None,
                p => Some(p.strip_prefix(':').ok_or(WsUrlError::BadHost)?),
            };
            (literal.to_ascii_lowercase(), true, port)
        } else {
            match authority.split_once(':') {
                Some((host, port)) if !port.contains(':') => {
                    (host.to_ascii_lowercase(), false, Some(port))
                }
                Some(_) => return Err(WsUrlError::BadHost),
                None => (authority.to_ascii_lowercase(), false, None),
            }
        };
        if !ipv6 {
            check_host(&host)?;
        }
        let port = match port {
            None => 80,
            Some(p) => parse_port(p)?,
        };
        let target = match tail {
            "" => "/".to_string(),
            t if t.starts_with('?') => format!("/{t}"),
            t => t.to_string(),
        };
        if !target.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
            return Err(WsUrlError::BadPath);
        }
        Ok(WsUrl {
            host,
            ipv6,
            port,
            target,
        })
    }

    /// The `Host` field: the host as written (lower case), `:port` unless 80.
    pub(crate) fn host_header(&self) -> String {
        let host = if self.ipv6 {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 80 {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

fn parse_port(p: &str) -> Result<u16, WsUrlError> {
    if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || p.starts_with('0') {
        return Err(WsUrlError::BadPort);
    }
    match p.parse::<u16>() {
        Ok(n) if n != 0 => Ok(n),
        _ => Err(WsUrlError::BadPort),
    }
}

/// A host name or dotted IPv4 literal, strictly (lower case already).
fn check_host(host: &str) -> Result<(), WsUrlError> {
    if host.is_empty() {
        return Err(WsUrlError::NoHost);
    }
    if host.len() > 253 {
        return Err(WsUrlError::BadHost);
    }
    for label in host.split('.') {
        let plain = label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if label.is_empty()
            || label.len() > 63
            || !plain
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return Err(WsUrlError::BadHost);
        }
    }
    // A name whose last label is a number (decimal or 0x) is an address
    // written some other way: only four plain decimal parts pass.
    let last = host.rsplit('.').next().unwrap_or("");
    let numeric = last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x");
    if numeric && host.parse::<Ipv4Addr>().is_err() {
        return Err(WsUrlError::BadHost);
    }
    Ok(())
}

/// A stream that fails once more than `left` bytes have been read from it,
/// until [`Capped::release`]: the bound on the response head.
struct Capped<S> {
    inner: S,
    left: Option<usize>,
}

impl<S> Capped<S> {
    fn release(&mut self) {
        self.left = None;
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Capped<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let (Poll::Ready(Ok(())), Some(left)) = (&polled, self.left) {
            let got = buf.filled().len() - before;
            if got > left {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the response head is too large",
                )));
            }
            self.left = Some(left - got);
        }
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Capped<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// The WebSocket to the device at `url`, handshake done.
async fn open(url: &WsUrl) -> Result<WsStream<Capped<TcpStream>>, WsConnectError> {
    let attempt = async {
        let tcp = TcpStream::connect((url.host.as_str(), url.port))
            .await
            .map_err(WsConnectError::Connect)?;
        // Without it the connection still works, only slower.
        let _ = tcp.set_nodelay(true);
        let request = Request::builder()
            .method("GET")
            .uri(format!("ws://{}{}", url.host_header(), url.target))
            .header("Host", url.host_header())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", generate_key())
            .header("Sec-WebSocket-Protocol", SUBPROTOCOL)
            .body(())
            .map_err(|e| WsConnectError::Handshake(e.to_string()))?;
        let stream = Capped {
            inner: tcp,
            left: Some(WS_MAX_RESPONSE_HEAD_BYTES),
        };
        let (mut ws, _response) =
            tokio_tungstenite::client_async_with_config(request, stream, Some(client_config()))
                .await
                .map_err(handshake_error)?;
        ws.get_mut().release();
        Ok(WsStream::wrap(ws))
    };
    timeout(WS_CONNECT_TIMEOUT, attempt)
        .await
        .unwrap_or(Err(WsConnectError::Timeout))
}

/// A tungstenite handshake failure as ours.
fn handshake_error(e: WsError) -> WsConnectError {
    match e {
        WsError::Http(response) => WsConnectError::Refused {
            status: response.status().as_u16(),
        },
        WsError::Io(e) if e.kind() == io::ErrorKind::InvalidData => WsConnectError::Handshake(
            format!(
                "the response head is too large (over {WS_MAX_RESPONSE_HEAD_BYTES} bytes)"
            ),
        ),
        WsError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
            WsConnectError::Handshake("the connection closed before the answer".to_string())
        }
        WsError::Io(e) => WsConnectError::Handshake(e.to_string()),
        WsError::Protocol(ProtocolError::HandshakeIncomplete) => {
            WsConnectError::Handshake("the connection closed before the answer".to_string())
        }
        WsError::Protocol(ProtocolError::SecWebSocketSubProtocolError(e)) => WsConnectError::Handshake(match e {
            SubProtocolError::NoSubProtocol => format!(
                "the server did not choose the subprotocol {SUBPROTOCOL}: it is not an OCP.1 WebSocket endpoint"
            ),
            e => format!("the server's subprotocol is not {SUBPROTOCOL} ({e})"),
        }),
        other => WsConnectError::Handshake(format!(
            "the server did not answer as a WebSocket server ({other})"
        )),
    }
}

/// Reads `url` as [`connect_ws`] does, sending nothing: `Ok` when it
/// would be opened, else what is wrong with it (a command-line tool checks
/// its argument with it before it touches the network).
pub fn check_ws_url(url: &str) -> Result<(), WsUrlError> {
    WsUrl::parse(url).map(|_| ())
}

/// Connects to the device at `url` (`ws://host[:port][/path]`; see the
/// module for what is read and sent) and spawns the task that runs the
/// connection, with `limits`, on the current tokio runtime, as
/// [`connect_tcp`](super::connect_tcp) does over TCP. The connect is cut
/// at [`WS_CONNECT_TIMEOUT`]. The connection's clock counts milliseconds
/// from the handshake.
///
/// # Errors
///
/// [`WsConnectError`]: a URL that is refused before anything is sent
/// (`wss://` among them), the TCP connection failing, no answer in time,
/// or the server's refusal or malformed answer.
pub async fn connect_ws(url: &str, limits: Limits) -> Result<Client, WsConnectError> {
    let url = WsUrl::parse(url)?;
    let ws = open(&url).await?;
    Ok(connect_stream(ws, limits))
}

/// [`mirror_tcp`](super::mirror_tcp) over WebSocket: the live mirror of
/// the device at `url`, connecting again after a failed attempt or a loss
/// (see [`mirror`](super::mirror())). The URL is read once, here; an
/// attempt that fails (refused, a 403, a timeout...) is counted by
/// [`MirrorHandle::failed_attempts`], and each attempt is cut at the
/// options' `connect_timeout_ms` (and at [`WS_CONNECT_TIMEOUT`]).
///
/// # Errors
///
/// [`WsUrlError`], for a URL [`connect_ws`] would refuse before sending.
///
/// # Panics
///
/// Outside a tokio runtime, as `tokio::spawn` does.
pub fn mirror_ws(url: &str, options: MirrorOptions) -> Result<MirrorHandle, WsUrlError> {
    let url = WsUrl::parse(url)?;
    Ok(mirror(
        move || {
            let url = url.clone();
            async move { open(&url).await.map_err(io::Error::from) }
        },
        options,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> (String, u16, String, String) {
        let u = WsUrl::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        (u.host.clone(), u.port, u.target.clone(), u.host_header())
    }

    /// URLs that read, with what they come to: host, port, request
    /// target, `Host` field.
    #[test]
    fn urls_that_read() {
        let ok = |text: &str, host: &str, port: u16, target: &str, header: &str| {
            assert_eq!(
                parsed(text),
                (host.into(), port, target.into(), header.into()),
                "{text}"
            );
        };
        ok("ws://127.0.0.1", "127.0.0.1", 80, "/", "127.0.0.1");
        ok("ws://127.0.0.1/", "127.0.0.1", 80, "/", "127.0.0.1");
        ok("ws://127.0.0.1:80/", "127.0.0.1", 80, "/", "127.0.0.1");
        ok(
            "ws://127.0.0.1:8080",
            "127.0.0.1",
            8080,
            "/",
            "127.0.0.1:8080",
        );
        ok(
            "WS://10.0.0.5:65080/",
            "10.0.0.5",
            65080,
            "/",
            "10.0.0.5:65080",
        );
        ok(
            "Ws://Amp-1.LOCAL:65080/",
            "amp-1.local",
            65080,
            "/",
            "amp-1.local:65080",
        );
        ok("ws://localhost:1", "localhost", 1, "/", "localhost:1");
        ok(
            "ws://localhost:65535/",
            "localhost",
            65535,
            "/",
            "localhost:65535",
        );
        ok("ws://[::1]:65080/", "::1", 65080, "/", "[::1]:65080");
        ok("ws://[::1]/", "::1", 80, "/", "[::1]");
        ok("ws://[FD00::1]:81", "fd00::1", 81, "/", "[fd00::1]:81");
        ok("ws://[fe80::1]:81/", "fe80::1", 81, "/", "[fe80::1]:81");
        ok("ws://a_b.local:9/x", "a_b.local", 9, "/x", "a_b.local:9");
        ok("ws://h:9/aes70", "h", 9, "/aes70", "h:9");
        ok("ws://h:9/a/b/c", "h", 9, "/a/b/c", "h:9");
        ok("ws://h:9/ocp?x=1&y=2", "h", 9, "/ocp?x=1&y=2", "h:9");
        ok("ws://h:9?x=1", "h", 9, "/?x=1", "h:9");
        ok("ws://h?x", "h", 80, "/?x", "h");
        ok("ws://h:9/a%20b", "h", 9, "/a%20b", "h:9");
        ok(
            "ws://192.168.1.20:65080/",
            "192.168.1.20",
            65080,
            "/",
            "192.168.1.20:65080",
        );
    }

    /// URLs that do not, and why.
    #[test]
    fn urls_that_do_not() {
        use WsUrlError as E;
        let long_label = format!("ws://{}.local/", "a".repeat(64));
        let long_host = format!("ws://{}/", vec!["a".repeat(60); 5].join("."));
        let cases: Vec<(&str, WsUrlError)> = vec![
            ("", E::NotAUrl),
            ("127.0.0.1:65080", E::NotAUrl),
            ("amp.local", E::NotAUrl),
            ("//127.0.0.1/", E::NotAUrl),
            ("wss://127.0.0.1:65080/", E::Tls),
            ("WSS://amp.local/", E::Tls),
            ("http://127.0.0.1:65080/", E::Scheme("http".into())),
            ("tcp://127.0.0.1:65000", E::Scheme("tcp".into())),
            ("udp://127.0.0.1:65000", E::Scheme("udp".into())),
            ("ws://user@127.0.0.1/", E::UserInfo),
            ("ws://user:pw@127.0.0.1:81/", E::UserInfo),
            ("ws://@127.0.0.1/", E::UserInfo),
            ("ws://", E::NoHost),
            ("ws:///x", E::NoHost),
            ("ws://:81/", E::NoHost),
            ("ws://127.0.0.1:/", E::BadPort),
            ("ws://127.0.0.1:0/", E::BadPort),
            ("ws://127.0.0.1:65536/", E::BadPort),
            ("ws://127.0.0.1:080/", E::BadPort),
            ("ws://127.0.0.1:+80/", E::BadPort),
            ("ws://127.0.0.1:8x/", E::BadPort),
            ("ws://127.0.0.1:-1/", E::BadPort),
            ("ws://[::1]:/", E::BadPort),
            ("ws://[::1]x/", E::BadHost),
            ("ws://[::1/", E::BadHost),
            ("ws://[::1%eth0]:81/", E::BadHost),
            ("ws://[1:2:3]/", E::BadHost),
            ("ws://[::ffff:127.0.0.1]:81/", E::BadHost),
            ("ws://::1/", E::BadHost),
            ("ws://127.0.0.1:81:82/", E::BadHost),
            ("ws://127.1/", E::BadHost),
            ("ws://2130706433/", E::BadHost),
            ("ws://0x7f.0.0.1/", E::BadHost),
            ("ws://0177.0.0.1/", E::BadHost),
            ("ws://127.0.0.256/", E::BadHost),
            ("ws://127.0.0/", E::BadHost),
            ("ws://amp.1/", E::BadHost),
            ("ws://amp.local./", E::BadHost),
            (".local", E::NotAUrl),
            ("ws://.local/", E::BadHost),
            ("ws://a..local/", E::BadHost),
            ("ws://-a.local/", E::BadHost),
            ("ws://a-.local/", E::BadHost),
            ("ws://am p.local/", E::BadHost),
            ("ws://amp\u{e9}.local/", E::BadHost),
            ("ws://a$b.local/", E::BadHost),
            ("ws://a.local/#frag", E::Fragment),
            ("ws://a.local#frag", E::Fragment),
            ("ws://a.local/x?y#z", E::Fragment),
            ("ws://a.local/a b", E::BadPath),
            ("ws://a.local/a\tb", E::BadPath),
            ("ws://a.local/\u{e9}", E::BadPath),
            ("ws://a.local/a\r\nX: y", E::BadPath),
            ("ws://a.local/?q=a b", E::BadPath),
        ];
        assert!(cases.len() >= 25);
        for (text, want) in cases {
            assert_eq!(WsUrl::parse(text).unwrap_err(), want, "{text:?}");
        }
        for text in [&long_label, &long_host] {
            assert_eq!(WsUrl::parse(text).unwrap_err(), E::BadHost, "{text:?}");
        }
    }

    /// Every error says what to write, and `wss` says TLS.
    #[test]
    fn url_errors_read() {
        for e in [
            WsUrlError::NotAUrl,
            WsUrlError::Tls,
            WsUrlError::Scheme("http".into()),
            WsUrlError::UserInfo,
            WsUrlError::NoHost,
            WsUrlError::BadHost,
            WsUrlError::BadPort,
            WsUrlError::Fragment,
            WsUrlError::BadPath,
        ] {
            let text = e.to_string();
            assert!(text.len() > 20 && !text.ends_with('.'), "{text}");
        }
        assert!(WsUrlError::Tls.to_string().contains("TLS is not supported"));
        assert!(WsUrlError::Scheme("http".into())
            .to_string()
            .contains("http://"));
    }
}
