// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A small web listener for the device server (feature `web`): one HTTP
//! port serves a page's files and the WebSocket upgrade to OCP.1, so that
//! a browser page the device serves can control it (and other devices).
//! `ServerBuilder::web` (in `device`) adds one, with
//! the [`WebOptions`] here.
//!
//! **What it serves.** `GET` and `HEAD` of the files in
//! [`WebOptions::files`], a table in memory (`&'static [File]`, filled
//! with `include_bytes!`): there is no file system behind it, so there is
//! nothing to walk. The path of the request (the part before any `?`) must
//! equal a file's path exactly, byte for byte (no percent-decoding, no
//! `..`, no directory index but `/`, which is [`WebOptions::index`]). A
//! file may be stored gzipped ([`File::gzip`]), and a path may have both
//! forms: the gzipped one is sent, with `Content-Encoding: gzip`, when the
//! request's `Accept-Encoding` takes gzip, the plain one otherwise; when
//! only the gzipped one exists and the request does not take gzip, the
//! answer is 406. A file is sent with an `ETag` of its bytes (each form of
//! a path has its own), and a request whose `If-None-Match` names it (or
//! is `*`) is answered 304 with no body: with `Cache-Control: no-cache` a
//! browser asks each time, and a file it holds is not sent again. Every
//! answer but a 304 has `Content-Length`; every answer has
//! `Cache-Control: no-cache`, `X-Content-Type-Options: nosniff`,
//! `Referrer-Policy: no-referrer`, `Cross-Origin-Resource-Policy:
//! same-origin` and `Connection: close`: one request per connection, no
//! keep-alive, so a
//! connection's cost is bounded and short. A file also has the
//! [`WebOptions::content_security_policy`] ([`CONTENT_SECURITY_POLICY`]
//! by default). Errors: 400 (a request that does not parse, a missing or
//! repeated `Host` on HTTP/1.1, a bad upgrade), 403 (a `Host` or `Origin`
//! refused), 404, 405 (with `Allow: GET, HEAD`), 406, 408 (no whole head
//! within [`HEAD_TIMEOUT`]), 426 (a WebSocket version other than 13, with
//! `Sec-WebSocket-Version: 13`), 431 (a head over [`MAX_HEAD_BYTES`] or
//! with more than [`MAX_HEADERS`] fields).
//!
//! **Streams.** With a [`WebOptions::stream`], a `GET` whose target starts
//! with its prefix is a body without an end, sent in chunks as it comes and
//! out of the bounds below once it starts: see [`StreamSource`]. It is the
//! one answer without `Content-Length`, and has `Cache-Control: no-store`.
//!
//! **The upgrade.** A `GET` with `Upgrade: websocket` at
//! [`WebOptions::ws_path`] becomes an OCP.1 session of the device, counted
//! in its session table with the TCP sessions (`Limits::max_sessions`),
//! once its handshake is done (with the table full and nobody to evict,
//! it is closed after its 101 with code 1013, try again later: the device
//! is asked for a seat only then); the WebSocket is a
//! [`crate::ws::WsStream`] (see `ws` for the framing rules). The
//! subprotocol `AES70-OCP.1` is echoed when offered; a request offering
//! no subprotocol is accepted; one offering others but not this one is
//! refused with 400 (PROVISIONAL, as the rules in `ws`). On a server with
//! secure control `x-anyway-ocp1-tls` is taken before it: the WebSocket
//! then carries the secure transport (`ws::SECURE_SUBPROTOCOL`). The upgrade must
//! have one `Upgrade` field that is exactly `websocket`, one `Connection`
//! field with the `Upgrade` token, one `Sec-WebSocket-Version: 13` and one
//! canonical `Sec-WebSocket-Key`, else 400 (426 for the version): the
//! checks tungstenite's handshake makes, made first so that each refusal
//! has an answer. The head is handed to tungstenite's handshake, which
//! answers 101; a client that
//! sends frames before that answer (RFC 6455 4.1 says it must wait) is
//! refused by it, the connection closed without a session.
//!
//! **Who may connect** (the owner's ruling: an engine accepts control only
//! from pages served by engines on the local network, its own page or
//! another engine's). On every request, under every policy, the `Host`
//! must name this network: an IPv4 literal in 10/8, 172.16/12, 192.168/16
//! (RFC 1918), 169.254/16 (link-local) or 127/8 (loopback); a bracketed
//! IPv6 literal in fc00::/7 (unique local), fe80::/10 (link-local) or
//! `::1`; a name ending in `.local`; `localhost`; or a name (or literal)
//! listed in [`WebOptions::allowed_hosts`] (exact names or literals only:
//! no wildcard, no range). 100.64/10 (shared address space: carrier NAT,
//! some mesh VPNs) is not among them and is refused unless listed. That
//! stops DNS rebinding: a hostile site's name pointed at a device's
//! address arrives with the hostile name as `Host`. On the upgrade, the
//! `Origin` must be absent (a program, not a browser) or an `http://`
//! origin that [`WebOptions::origin_policy`] accepts: by default
//! ([`OriginPolicy::SameHost`]) only the engine's own page, whose origin
//! is the request's own host and port; [`OriginPolicy::Listed`] adds exact
//! origins of other engines (fixed, or in an [`OriginList`] that may change
//! while the server runs); [`OriginPolicy::LocalNetwork`] takes any page
//! whose host passes the `Host` rule (wider: see there). `Origin: null` (a
//! sandboxed frame, a file opened from disk) is refused unless
//! [`WebOptions::allow_null_origin`]. An `https` origin is refused: a page
//! from `https` cannot open a `ws://` socket anyway (mixed content), and
//! this listener has no TLS.
//!
//! Hosts are read strictly, after lower-casing (host names are
//! case-insensitive); anything that is not plainly one of the forms above
//! is refused: no trailing dot, no user information (`@`), a port of 1 to
//! 65535 written without leading zeros, an IPv4 literal only as four
//! decimal parts without leading zeros (so `2130706433`, `0x7f.1`,
//! `0177.0.0.1` and `127.1` are refused), no IPv6 zone (`%`), no
//! IPv4-mapped IPv6 literal, and a name whose last label is a number
//! (decimal or `0x`) is refused, since a browser would read it as an
//! address. The scheme must be written `http`, in lower case, as browsers
//! send it.
//!
//! **Bounds** (per listener): the head within [`MAX_HEAD_BYTES`] and
//! [`HEAD_TIMEOUT`], counted from the accept; the answer (a file, an error
//! or the handshake's) within [`RESPONSE_TIMEOUT`]; at most
//! [`MAX_HANDSHAKES`] connections between accept and session (reading,
//! answering, handshaking) at once. From one address, two bounds:
//!
//! - at most [`MAX_HEADLESS_PER_ADDRESS`] connections that have not sent a
//!   whole head: past it, a newcomer closes that address's oldest such
//!   connection accepted at least [`HEADLESS_GRACE`] ago (when every one
//!   is younger, as in a browser's burst, it joins them under the pool's
//!   bound). So idle sockets older than the grace from an address past
//!   this bound are closed unanswered: a browser's preconnects (4 sockets,
//!   4 more 150 ms later, heads only at 400 ms) lose the first 4. Browsers
//!   are believed to retry a request on a fresh connection then;
//!   unverified (see below);
//! - at most [`MAX_ANSWERING_PER_ADDRESS`] being answered: a connection
//!   whose head comes when its address already has that many is answered
//!   at once `503 Service Unavailable` with `Retry-After: 1` (an upgrade
//!   too, before any 101), never closed silently.
//!
//! A refusal (400, 403, 404, 405, 406, 408, 426, 431, 503) is small: it is
//! written within [`REFUSAL_TIMEOUT`] (250 ms), shut down and dropped at
//! once, with no [`LINGER`] (what the client already sent is read and
//! dropped, nothing waited for), and its place given back. While it is
//! written it counts again as a connection without a head of its address,
//! so that its address's newcomers displace it first: a flood of refused
//! requests from one address displaces only itself.
//!
//! A connection whose whole head has come is never closed early, and a
//! newcomer is never closed for its address's connections being answered:
//! a browser's page load (6 connections at once, and preconnects) is never
//! cut. With every place taken, the oldest connection without a whole head
//! of the address that has the most of them is closed for the newcomer;
//! when every place is being answered, the newcomer waits and the listener
//! accepts nothing more until a place frees: connections queue in the
//! system's backlog, not dropped.
//!
//! So a peer that opens silent connections only ever displaces silent
//! connections, its own first, and a request whose head comes at once is
//! served. File answers share the places with heads (one pool, not two):
//! a client that never reads its answer holds its place up to
//! [`RESPONSE_TIMEOUT`]. Two addresses can so hold all 16 places for that
//! long (8 answers each; with one bound of 4 before, it took four): the
//! trade made so that a page load from one browser is never cut. Before
//! its session a connection holds its head buffer ([`MAX_HEAD_BYTES`],
//! allocated when it is accepted) and, while handshaking, tungstenite's (a
//! 4 KiB read buffer, the parsed head and the 101 answer): about 16 KiB,
//! 16 of them (and one waiting) under 300 KiB, beside the server's own
//! state. Files are written from the table, never copied.
//!
//! **Sessions.** A WebSocket session holds a seat of the device's session
//! table like a TCP one, under the same idle rule: when the table is full,
//! a session silent for `Limits::min_idle_evict_ms` (30 s) without a
//! heartbeat is evicted for a newcomer, so an open but idle page loses its
//! seat as an idle TCP controller does.
//!
//! **Not yet tried with a browser.** Everything here is tested with
//! programs on loopback, none with a real browser. Still to be seen with
//! one: how it retries a connection closed for a newcomer (an idle
//! preconnect past its address's bound), answered 503 or a WebSocket
//! closed with 1013; that a page served by name reaches the
//! WebSocket under [`OriginPolicy::SameHost`] when it builds the URL from
//! `location.host`; that a page keeping to the rules of the default
//! [`CONTENT_SECURITY_POLICY`] loads under it, its WebAssembly included.

use crate::ws::{server_config, WsStream, SECURE_SUBPROTOCOL, SUBPROTOCOL};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;

/// The largest request head read, in bytes: 8 KiB (a longer one is 431).
pub const MAX_HEAD_BYTES: usize = 8 * 1024;

/// Header fields in a request head, at most (more is 431).
pub const MAX_HEADERS: usize = 64;

/// How long a connection has to send its whole request head: 5 s (then
/// 408).
pub const HEAD_TIMEOUT: Duration = Duration::from_secs(5);

/// How long writing an answer may take (a file, an error, the handshake's
/// answer): 30 s, then the connection is dropped.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// Connections of one web listener between accept and session at once, at
/// most: 16 (see the module for what happens past it).
pub const MAX_HANDSHAKES: usize = 16;

/// Connections from one address that have not sent a whole head, at
/// most: 4 (see the module for what happens past it). Connections being
/// answered are not counted.
pub const MAX_HEADLESS_PER_ADDRESS: usize = 4;

/// How long a new connection is not closed for the per-address bound of
/// connections without a whole head: 100 ms, time for its head to come.
/// A browser opens several connections at once and the listener may
/// accept them all before any head arrives; without it, the newest would
/// close the oldest of the same page load.
pub const HEADLESS_GRACE: Duration = Duration::from_millis(100);

/// Connections from one address being answered (their whole head come),
/// at most: 8; one more is answered 503 with `Retry-After: 1` (see the
/// module).
pub const MAX_ANSWERING_PER_ADDRESS: usize = 8;

/// After a file's answer (not a refusal: see [`REFUSAL_TIMEOUT`]), how
/// long the listener reads (and drops) what the client still sends, waiting for it to close, so that its unread bytes
/// do not make the system reset the connection before the answer arrives.
pub const LINGER: Duration = Duration::from_secs(1);

/// How long writing a refusal (any 4xx or 5xx answer) may take: 250 ms.
/// It is small, and goes out at once to a client that reads; then the
/// connection is shut down and dropped, with no [`LINGER`], and its place
/// given back, so that a client sending requests that are refused holds
/// places only for that long.
pub const REFUSAL_TIMEOUT: Duration = Duration::from_millis(250);

/// The `Content-Security-Policy` of every file, by default: the page's own
/// scripts, styles, images and WebAssembly, `fetch` of its own files, and
/// WebSocket connections to any host (`ws:`), so that the page reaches
/// other devices as well; nothing from anywhere else, no plugins, and no
/// framing by another page.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self' ws:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Bytes the linger reads at most before it gives up waiting.
const LINGER_BYTES: usize = 64 * 1024;

/// One file the web listener serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct File {
    /// Its path, starting with `/`, as requested (`/index.html`).
    pub path: &'static str,
    /// Its `Content-Type` (`text/html; charset=utf-8`).
    pub content_type: &'static str,
    /// `bytes` are gzipped: sent with `Content-Encoding: gzip`.
    pub gzip: bool,
    /// Its content.
    pub bytes: &'static [u8],
}

impl File {
    /// A file served as it is.
    pub const fn new(path: &'static str, content_type: &'static str, bytes: &'static [u8]) -> File {
        File {
            path,
            content_type,
            gzip: false,
            bytes,
        }
    }

    /// A file stored gzipped: `bytes` are the gzip of the content whose type
    /// is `content_type`.
    pub const fn gzip(
        path: &'static str,
        content_type: &'static str,
        bytes: &'static [u8],
    ) -> File {
        File {
            path,
            content_type,
            gzip: true,
            bytes,
        }
    }

    /// A WebAssembly module, served as `application/wasm` (the type
    /// `WebAssembly.instantiateStreaming` requires).
    pub const fn wasm(path: &'static str, bytes: &'static [u8]) -> File {
        File::new(path, "application/wasm", bytes)
    }

    /// A gzipped WebAssembly module, served as `application/wasm` with
    /// `Content-Encoding: gzip`.
    pub const fn wasm_gzip(path: &'static str, bytes: &'static [u8]) -> File {
        File::gzip(path, "application/wasm", bytes)
    }
}

/// Which pages may open the WebSocket: the upgrade's `Origin` (when it has
/// one) against the request's own `Host`. Under every policy an upgrade
/// with no `Origin` (a program, not a browser) is accepted, `Origin: null`
/// is refused unless [`WebOptions::allow_null_origin`], the `Origin` must
/// be `http://`, and the `Host` is checked as on every request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum OriginPolicy {
    /// The engine's own page only (the default): the `Origin`'s host and
    /// port equal the request's `Host` (port 80 when not written), compared
    /// after strict parsing. A page must build its WebSocket URL from
    /// `location.host` (`"ws://" + location.host + "/"`): a page loaded by
    /// name that dials the engine by address (or the other way round) sends
    /// an `Origin` that differs from the `Host` and is refused.
    #[default]
    SameHost,
    /// The engine's own page, and pages of the origins in
    /// [`WebOptions::allowed_origins`], each an exact `host:port` (for
    /// other engines, from their peer list), and of those in
    /// [`WebOptions::origin_list`], which may change while the server runs
    /// (see [`OriginList`]).
    Listed,
    /// Any page whose host is on the local network by the `Host` rule
    /// (private, link-local and loopback literals, `.local` names,
    /// `localhost`, [`WebOptions::allowed_hosts`]), any port. Wider than
    /// "pages served by engines": a router's or a NAS's page, or a local
    /// development server, may then control the engine. For reaching an
    /// engine from another engine's page before peer lists exist.
    LocalNetwork,
}

/// What a web listener serves, and to whom.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct WebOptions {
    /// The files (default none: every file is 404).
    pub files: &'static [File],
    /// The path served for `/` (default `/index.html`).
    pub index: &'static str,
    /// The path of the WebSocket upgrade (default `/`).
    pub ws_path: &'static str,
    /// Host names (or literals) accepted beside this network's, in lower
    /// case as [`WebOptions::allow_host`] stores them (default none).
    pub allowed_hosts: Vec<String>,
    /// Which pages may open the WebSocket (default
    /// [`OriginPolicy::SameHost`]).
    pub origin_policy: OriginPolicy,
    /// The origins [`OriginPolicy::Listed`] accepts beside the engine's
    /// own, fixed, as [`WebOptions::allow_origin`] stores them (default
    /// none). Each is read as an [`OriginList`] reads its entries and
    /// compared in that normalised form; one that does not read is never
    /// matched.
    pub allowed_origins: Vec<String>,
    /// More origins [`OriginPolicy::Listed`] accepts, read at each upgrade:
    /// a list that may change while the server runs (default an empty one
    /// of its own; a clone of these options shares it). See [`OriginList`]
    /// and [`WebOptions::listed`].
    pub origin_list: OriginList,
    /// Accept an upgrade with `Origin: null` (default false; a sandboxed
    /// frame on any site sends it), under every policy.
    pub allow_null_origin: bool,
    /// See [`MAX_HEAD_BYTES`] (the default).
    pub max_head_bytes: usize,
    /// See [`HEAD_TIMEOUT`] (the default).
    pub head_timeout: Duration,
    /// See [`RESPONSE_TIMEOUT`] (the default).
    pub response_timeout: Duration,
    /// See [`MAX_HANDSHAKES`] (the default).
    pub max_handshakes: usize,
    /// See [`MAX_HEADLESS_PER_ADDRESS`] (the default).
    pub max_headless_per_address: usize,
    /// See [`HEADLESS_GRACE`] (the default).
    pub headless_grace: Duration,
    /// See [`MAX_ANSWERING_PER_ADDRESS`] (the default). Taken as at most
    /// [`WebOptions::max_handshakes`].
    pub max_answering_per_address: usize,
    /// The `Content-Security-Policy` of every file (default
    /// [`CONTENT_SECURITY_POLICY`]). The default allows no inline script,
    /// no inline style (no `<style>` element, no `style=` attribute), no
    /// `data:` or remote image, nothing from another site: a page must keep
    /// its scripts, styles and images in files of its own. A `.wasm` file
    /// must be served as `application/wasm` ([`File::wasm`]).
    pub content_security_policy: &'static str,
    /// Where `GET /sdp/<endpoint>` finds a send's SDP (default none: the
    /// path is a file path like any other). With one set, the request is
    /// answered `200` with `Content-Type: application/sdp` and the text the
    /// source gives for `<endpoint>`, or `404` when it gives none. Behind
    /// the same Host rule and peer filter as every request.
    pub sdp: Option<SdpSource>,
    /// What `GET <prefix><rest>` streams (default none). See
    /// [`StreamSource`] and [`WebOptions::with_stream`].
    pub stream: Option<StreamSource>,
    /// A private listener (default false): it serves a page and that
    /// page's own WebSocket, is not an AES70 transport and is never
    /// announced, so AES70-3-2024 8.4.3.4.1's port rule (80, or 49152 to
    /// 65535) does not hold it ([`WebOptions::private`]).
    pub private: bool,
    /// The server has a `secure::Security`: it takes
    /// [`SECURE_SUBPROTOCOL`]. Set as the server starts.
    pub(crate) secure: bool,
}

/// The SDPs a device core's listener serves at `/sdp/<endpoint>`: a
/// function from the path's last part (as requested, not decoded) to the
/// send's SDP text, `None` when there is no such send. Called on the
/// listener's task: it must return quickly (read a copy the device keeps).
#[derive(Clone)]
pub struct SdpSource(std::sync::Arc<SdpFn>);

/// The function an [`SdpSource`] holds.
type SdpFn = dyn Fn(&str) -> Option<String> + Send + Sync;

impl SdpSource {
    /// A source answering with `f`.
    pub fn new(f: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> SdpSource {
        SdpSource(std::sync::Arc::new(f))
    }

    /// The SDP of `endpoint`.
    pub fn get(&self, endpoint: &str) -> Option<String> {
        (self.0)(endpoint)
    }
}

impl std::fmt::Debug for SdpSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SdpSource(..)")
    }
}

/// A body without an end, for `GET <prefix><rest>` (sound for a page's
/// `<audio>`, say): asked of a function on the listener's task, then sent
/// by the listener in pieces, as they come, until the source says it has
/// ended or the client goes.
///
/// The function is given the request's target after the prefix (its query
/// with it, as sent, not decoded) and answers with the body, or with why
/// not ([`StreamRefused`]: 404, 409 or 503, its text the body). It must
/// return quickly, and it bounds how many streams there are: the listener
/// has no bound of its own for them.
///
/// Once the body is given, the connection leaves the listener's places
/// (the bounds of [`MAX_HANDSHAKES`] and [`MAX_ANSWERING_PER_ADDRESS`] are
/// no longer its own) and is served with the listener's other connections
/// until it ends; it ends with the listener. The answer is `200` with the
/// body's `Content-Type`, `Transfer-Encoding: chunked` on HTTP/1.1 (on
/// HTTP/1.0 the body ends where the connection does), `Cache-Control:
/// no-store` and the headers every answer has (see the module). Every
/// [`Streamed::new`]'s `every` the listener asks the body for what it has
/// (`fill`), and sends it as one chunk if there is any; the body ends when
/// `fill` says so (a last empty chunk is sent), when the client closes its
/// side or fails (anything else it sends is read and dropped), or when a
/// piece cannot be written within [`WebOptions::response_timeout`]. In each
/// case the body is dropped, so that its `Drop` can give back what it held.
/// Only `GET`: a `HEAD` of the path is 405, an upgrade is not taken there.
/// Behind the same Host rule and peer filter as every request.
#[derive(Clone)]
pub struct StreamSource {
    prefix: &'static str,
    open: std::sync::Arc<StreamFn>,
}

/// The function a [`StreamSource`] holds.
type StreamFn = dyn Fn(&str) -> Result<Streamed, StreamRefused> + Send + Sync;

impl StreamSource {
    /// A source of the paths that start with `prefix` (`/listen/`), answering with `open`.
    pub fn new(
        prefix: &'static str,
        open: impl Fn(&str) -> Result<Streamed, StreamRefused> + Send + Sync + 'static,
    ) -> StreamSource {
        StreamSource {
            prefix,
            open: std::sync::Arc::new(open),
        }
    }

    /// The prefix of its paths.
    pub fn prefix(&self) -> &'static str {
        self.prefix
    }

    /// The body for `rest`, the target after the prefix.
    pub fn open(&self, rest: &str) -> Result<Streamed, StreamRefused> {
        (self.open)(rest)
    }
}

impl std::fmt::Debug for StreamSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StreamSource({:?}, ..)", self.prefix)
    }
}

/// Why a [`StreamSource`] gives no body: the answer's status and its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamRefused {
    /// 404: nothing there.
    NotFound,
    /// 409: there is, but it is taken (by another client, say).
    Busy(&'static str),
    /// 503: there is no room for it now.
    NoRoom(&'static str),
}

impl StreamRefused {
    /// Its status.
    pub fn status(&self) -> u16 {
        match self {
            StreamRefused::NotFound => 404,
            StreamRefused::Busy(_) => 409,
            StreamRefused::NoRoom(_) => 503,
        }
    }

    fn message(&self) -> &'static str {
        match self {
            StreamRefused::NotFound => "",
            StreamRefused::Busy(m) | StreamRefused::NoRoom(m) => m,
        }
    }
}

/// A body a [`StreamSource`] gives (see there).
pub struct Streamed {
    content_type: &'static str,
    every: Duration,
    fill: Box<FillFn>,
}

/// The function a [`Streamed`] holds.
type FillFn = dyn FnMut(&mut Vec<u8>) -> bool + Send;

impl Streamed {
    /// A body of `content_type`, asked every `every` (at least 1 ms) to
    /// append to the empty buffer it is given what it has now; it returns
    /// whether more is to come. It runs on the listener's task: it must not
    /// wait.
    pub fn new(
        content_type: &'static str,
        every: Duration,
        fill: impl FnMut(&mut Vec<u8>) -> bool + Send + 'static,
    ) -> Streamed {
        Streamed {
            content_type,
            every: every.max(Duration::from_millis(1)),
            fill: Box::new(fill),
        }
    }
}

impl std::fmt::Debug for Streamed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Streamed")
            .field("content_type", &self.content_type)
            .field("every", &self.every)
            .finish_non_exhaustive()
    }
}

impl Default for WebOptions {
    fn default() -> WebOptions {
        WebOptions {
            files: &[],
            index: "/index.html",
            ws_path: "/",
            allowed_hosts: Vec::new(),
            origin_policy: OriginPolicy::SameHost,
            allowed_origins: Vec::new(),
            origin_list: OriginList::new(),
            allow_null_origin: false,
            max_head_bytes: MAX_HEAD_BYTES,
            head_timeout: HEAD_TIMEOUT,
            response_timeout: RESPONSE_TIMEOUT,
            max_handshakes: MAX_HANDSHAKES,
            max_headless_per_address: MAX_HEADLESS_PER_ADDRESS,
            headless_grace: HEADLESS_GRACE,
            max_answering_per_address: MAX_ANSWERING_PER_ADDRESS,
            content_security_policy: CONTENT_SECURITY_POLICY,
            sdp: None,
            stream: None,
            private: false,
            secure: false,
        }
    }
}

impl WebOptions {
    /// The defaults, serving `files`.
    pub fn new(files: &'static [File]) -> WebOptions {
        WebOptions {
            files,
            ..WebOptions::default()
        }
    }

    /// The options of a device core's listener (the Anyway device
    /// contract, Provisional): no files; the stateless Origin rule,
    /// [`OriginPolicy::LocalNetwork`] with no extra hosts (no `Origin`
    /// accepted, `Origin: null` refused, an `https` origin refused, an
    /// `http://` origin accepted exactly when its host passes the Host
    /// rule, any port); the Host rule on every request. Add the SDP source
    /// with [`WebOptions::with_sdp`].
    pub fn device_core() -> WebOptions {
        WebOptions {
            origin_policy: OriginPolicy::LocalNetwork,
            ..WebOptions::default()
        }
    }

    /// The same options, serving `GET /sdp/<endpoint>` from `sdp`.
    pub fn with_sdp(mut self, sdp: SdpSource) -> WebOptions {
        self.sdp = Some(sdp);
        self
    }

    /// The same options, streaming `GET <prefix><rest>` from `stream`.
    pub fn with_stream(mut self, stream: StreamSource) -> WebOptions {
        self.stream = Some(stream);
        self
    }

    /// Accepts `host` as `Host` (and, under [`OriginPolicy::LocalNetwork`],
    /// in `Origin`), beside this network's: one exact name such as
    /// `studio.example`, or one literal such as `192.0.2.7` or
    /// `[2001:db8::7]`, without a port; no wildcard, no range, no
    /// sub-domains. Stored in lower case and compared without regard to
    /// case. Use it for a host outside the ranges the module lists, such
    /// as an address in 100.64/10 (carrier NAT, some mesh VPNs), which is
    /// refused otherwise.
    pub fn allow_host(mut self, host: &str) -> WebOptions {
        self.allowed_hosts.push(host.to_ascii_lowercase());
        self
    }

    /// Accepts pages of `origin` under [`OriginPolicy::Listed`]: an exact
    /// `host[:port]` or `http://host[:port]` (`192.0.2.7:65080`,
    /// `engine-2.local`), the port 80 when not written; stored in lower
    /// case, and compared as [`OriginList`] compares (normalised: case,
    /// IPv6 written longer or shorter, one trailing dot of a name or IPv4 literal). Fixed
    /// once the listener starts: use an [`OriginList`] for origins that
    /// change.
    pub fn allow_origin(mut self, origin: &str) -> WebOptions {
        self.allowed_origins.push(origin.to_ascii_lowercase());
        self
    }

    /// The same options, for a private listener: one that serves a page and
    /// the page's own WebSocket to it, is not an AES70 transport, and is
    /// never announced (`Bound::private`; discovery's `announce_server`
    /// passes it over). Any port is allowed for it, where an AES70
    /// WebSocket listener must use 80 or one of 49152 to 65535
    /// (AES70-3-2024 8.4.3.4.1).
    pub fn private(mut self) -> WebOptions {
        self.private = true;
        self
    }

    /// Sets [`OriginPolicy::Listed`] and accepts, beside the engine's own
    /// page, the pages of the origins in `list` as it is at each upgrade.
    /// Keep a clone of `list` to change it while the server runs.
    pub fn listed(mut self, list: OriginList) -> WebOptions {
        self.origin_policy = OriginPolicy::Listed;
        self.origin_list = list;
        self
    }
}

/// Origins of pages that may open the WebSocket under
/// [`OriginPolicy::Listed`], changeable while the server runs: a handle to
/// one shared list, cheap to clone (an `Arc`); every clone sees every
/// change. Give one clone to [`WebOptions::listed`] (or
/// [`WebOptions::origin_list`]) and keep another to change the list, for
/// example from the engines found by DNS-SD. The same list may serve
/// several web listeners.
///
/// **What it holds.** `http` origins, normalised: written
/// `http://host[:port]` (as a browser sends `Origin`) or `host[:port]`
/// (as [`WebOptions::allow_origin`] takes them), the port 80 when not
/// written. One trailing dot of a name or IPv4 literal is dropped (`engine-2.local.`, as
/// DNS-SD gives an SRV target, is `engine-2.local`); a browser never sends
/// one, and an `Origin` with one is still refused. The host is then read by
/// the strict rules of the module (lower-cased; an IPv6 literal in
/// brackets, compared as an address, so `[fd00:0::7]` is `[fd00::7]`; no
/// user information, no path, no second trailing dot, no zone, no
/// IPv4-mapped literal, no IPv4 literal but four plain decimal parts) and
/// stored as `http://host:port`. Names are ASCII only: a name with other
/// characters (an internationalised name, which RFC 6762 allows in
/// DNS-SD) is refused, since this crate has no IDNA conversion; convert it
/// to its punycode form (`xn--…`, what a browser sends) before inserting
/// it. Anything else (`https`, `ws`, `null`, a path, even `/`) is refused
/// with [`BadOrigin`]; `Origin: null` is
/// [`WebOptions::allow_null_origin`]'s alone. An `Origin` is accepted when
/// it reads to the same host and port as one in the list: exactly that
/// origin, no wildcard, no range, no sub-domain. The `Host` rule (against
/// DNS rebinding) and the peer filter apply to every request as before.
///
/// **Feeding it from the network.** Build the whole list from each new set
/// of engines found and give it to [`OriginList::set_lossy`]: every valid
/// entry is set at once and the refused ones are returned, so one bad
/// record neither blocks the update nor leaves engines that have left in
/// the list ([`OriginList::set`] is all or nothing, and `clear` then
/// `insert` shows upgrades a partial list between the two). Entries come
/// from the network: bound the list with [`OriginList::with_limit`] (the
/// default, [`OriginList::new`], has no bound), or cap what you feed it.
/// Under a limit, put the entries you know first (the engine's own names,
/// fixed peers), since [`OriginList::set_lossy`] keeps the first ones, and
/// log the refusals whose [`BadOrigin::list_full`] is true: a full list
/// leaves engines out of it silently otherwise.
///
/// **What it can prove.** The list is only as trustworthy as what feeds
/// it. DNS-SD is not authenticated: any host on the local network that
/// announces itself as an engine gets its page's origin listed. So the
/// Origin check keeps out pages of remote web sites (and, with the list,
/// local pages that nobody announced), not hosts of the local network,
/// which can connect without a browser and send no `Origin` at all.
///
/// **When a change applies.** Each WebSocket upgrade reads the list when it
/// checks its `Origin`; a change applies to every upgrade checked after it.
/// Sessions already open are not closed when their origin is removed: the
/// origin is checked once, at the upgrade, and a session holds no record
/// of it, so there is no way to close the sessions of one origin. Every
/// session ends only with the server: abort the task running
/// [`Server::run`](crate::device::Server::run) (or drop its future). That
/// drops the device with its state (a new server starts from a new
/// `Device`), and a new listener may get another port (port 0, or the
/// fallback of `web_or`).
///
/// **The engine's own page needs no entry.** Under
/// [`OriginPolicy::Listed`], as under [`OriginPolicy::SameHost`], a page
/// whose origin is the request's own `Host` (host and port) is accepted,
/// whatever port the listener was bound to. To accept its page under
/// another name (a page loaded by name that dials the engine by address),
/// insert that origin once the port is known, after
/// [`ServerBuilder::start`](crate::device::ServerBuilder::start), from
/// [`Server::bound`](crate::device::Server::bound):
/// `list.insert(&format!("{name}:{}", bound.addr.port()))`.
#[derive(Clone, Default)]
pub struct OriginList {
    inner: Arc<ListInner>,
}

#[derive(Default)]
struct ListInner {
    /// The most origins held; `None`: no bound.
    limit: Option<usize>,
    set: std::sync::RwLock<std::collections::BTreeSet<String>>,
}

impl std::fmt::Debug for OriginList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("OriginList").field(&self.to_vec()).finish()
    }
}

/// An origin an [`OriginList`] refused: a text it does not take as an
/// `http` origin, or one more than its limit. The list is unchanged by it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadOrigin {
    text: String,
    full: bool,
}

impl BadOrigin {
    /// The text refused, as given.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether it was refused because the list held its limit
    /// ([`OriginList::with_limit`]) and not for its form.
    pub fn list_full(&self) -> bool {
        self.full
    }
}

impl std::fmt::Display for BadOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.full {
            write!(f, "origin list full, origin refused: {:?}", self.text)
        } else {
            write!(
                f,
                "not an http origin (http://host[:port] or host[:port]): {:?}",
                self.text
            )
        }
    }
}

impl std::error::Error for BadOrigin {}

impl OriginList {
    /// An empty list, with no bound on its size.
    pub fn new() -> OriginList {
        OriginList::default()
    }

    /// An empty list that holds at most `limit` origins: past it,
    /// [`OriginList::insert`] and [`OriginList::set`] refuse, and
    /// [`OriginList::set_lossy`] keeps the first `limit` valid ones given.
    pub fn with_limit(limit: usize) -> OriginList {
        OriginList {
            inner: Arc::new(ListInner {
                limit: Some(limit),
                set: Default::default(),
            }),
        }
    }

    /// Its bound on the origins it holds, if it has one.
    pub fn limit(&self) -> Option<usize> {
        self.inner.limit
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, std::collections::BTreeSet<String>> {
        // A panic while the lock was held cannot leave the set half-changed
        // (each change is one call), so a poisoned lock is still sound.
        self.inner.set.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, std::collections::BTreeSet<String>> {
        self.inner.set.write().unwrap_or_else(|e| e.into_inner())
    }

    fn room(&self, len: usize) -> bool {
        self.inner.limit.is_none_or(|limit| len < limit)
    }

    /// Adds `origin`: `Ok(true)` when it was not there, `Ok(false)` when it
    /// was (written in any of its forms), [`BadOrigin`] when it is not an
    /// `http` origin or the list holds its limit.
    pub fn insert(&self, origin: &str) -> Result<bool, BadOrigin> {
        let key = list_key(origin).ok_or_else(|| bad(origin, false))?;
        let mut set = self.write();
        if set.contains(&key) {
            return Ok(false);
        }
        if !self.room(set.len()) {
            return Err(bad(origin, true));
        }
        Ok(set.insert(key))
    }

    /// Removes `origin` (written in any of its forms): whether it was there.
    pub fn remove(&self, origin: &str) -> bool {
        list_key(origin).is_some_and(|key| self.write().remove(&key))
    }

    /// Replaces the whole list with `origins`, at once: an upgrade sees the
    /// old list or the new one, never part of each. When one of them is not
    /// an `http` origin, or they are more than the limit, nothing changes
    /// and the first refused is returned. See [`OriginList::set_lossy`] to
    /// set the valid ones whatever the others are.
    pub fn set<I>(&self, origins: I) -> Result<(), BadOrigin>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let (new, mut refused) = self.build(origins);
        if refused.is_empty() {
            *self.write() = new;
            Ok(())
        } else {
            Err(refused.swap_remove(0))
        }
    }

    /// Replaces the whole list, at once, with the valid ones of `origins`
    /// (the first ones up to the limit), and returns those refused, in the
    /// order given: an upgrade sees the old list or the new one, never part
    /// of each. Use it when the origins come from the network (see the type).
    pub fn set_lossy<I>(&self, origins: I) -> Vec<BadOrigin>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let (new, refused) = self.build(origins);
        *self.write() = new;
        refused
    }

    /// The set `origins` make, and those refused.
    fn build<I>(&self, origins: I) -> (std::collections::BTreeSet<String>, Vec<BadOrigin>)
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let mut new = std::collections::BTreeSet::new();
        let mut refused = Vec::new();
        for origin in origins {
            let origin = origin.as_ref();
            match list_key(origin) {
                None => refused.push(bad(origin, false)),
                Some(key) if new.contains(&key) => {}
                Some(_) if !self.room(new.len()) => refused.push(bad(origin, true)),
                Some(key) => {
                    new.insert(key);
                }
            }
        }
        (new, refused)
    }

    /// Empties the list.
    pub fn clear(&self) {
        self.write().clear();
    }

    /// Whether `origin` (written in any of its forms) is in the list.
    pub fn contains(&self, origin: &str) -> bool {
        list_key(origin).is_some_and(|key| self.read().contains(&key))
    }

    /// How many origins the list holds.
    pub fn len(&self) -> usize {
        self.read().len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.read().is_empty()
    }

    /// The origins, each as `http://host:port`, in the order of their text.
    pub fn to_vec(&self) -> Vec<String> {
        self.read().iter().cloned().collect()
    }

    /// Whether an `Origin` already read as `o` is in the list.
    fn holds(&self, o: &Authority) -> bool {
        self.read().contains(&canonical(o))
    }
}

fn bad(origin: &str, full: bool) -> BadOrigin {
    BadOrigin {
        text: origin.to_string(),
        full,
    }
}

/// The normalised form of an `Origin` as a browser sends it: `Some("http://host:port")`
/// (host lower case, read by the listener's strict rules, the port 80 when
/// not written, one trailing dot of a name or IPv4 literal dropped, an
/// IPv6 literal compressed), the form [`OriginList`] stores and compares;
/// `None` for anything that is not an `http` origin (`null`, `https`, a
/// bare host). For a host's own policy, to compare
/// [`Admission::origin`](crate::device::Admission::origin) with origins it
/// knows; the default policy does not use it. (Provisional.)
pub fn normalise_origin(origin: &str) -> Option<String> {
    if !origin
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        return None;
    }
    list_key(&origin[7..])
}

/// The stored form of an origin given to an [`OriginList`] (or
/// [`WebOptions::allow_origin`]), or `None`.
fn list_key(origin: &str) -> Option<String> {
    // `null` is no host here: `Origin: null` is WebOptions::allow_null_origin's.
    if origin.eq_ignore_ascii_case("null") {
        return None;
    }
    let rest = origin.strip_prefix("http://").unwrap_or(origin);
    if rest.is_empty() || rest.contains("://") {
        return None;
    }
    // One trailing dot of a name or IPv4 literal (an SRV target's) dropped.
    let rest = if rest.starts_with('[') {
        std::borrow::Cow::Borrowed(rest)
    } else {
        let (host, port) = rest.split_at(rest.find(':').unwrap_or(rest.len()));
        match host.strip_suffix('.') {
            Some(host) => std::borrow::Cow::Owned(format!("{host}{port}")),
            None => std::borrow::Cow::Borrowed(rest),
        }
    };
    authority(&rest).map(|a| canonical(&a))
}

/// `http://host:port` of an authority read strictly: the host as its parsed
/// form writes it (an IPv6 literal compressed, in brackets).
fn canonical(a: &Authority) -> String {
    match &a.host {
        Key::V4(ip) => format!("http://{ip}:{}", a.port),
        Key::V6(ip) => format!("http://[{ip}]:{}", a.port),
        Key::Name(name) => format!("http://{name}:{}", a.port),
    }
}

/// A stream that gives `head` first, then what `inner` reads: the request
/// head already read, handed to tungstenite's handshake.
pub(crate) struct Replay<S> {
    head: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S> Replay<S> {
    #[cfg(feature = "secure")]
    pub(crate) fn new(head: Vec<u8>, inner: S) -> Replay<S> {
        Replay {
            head,
            pos: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Replay<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.pos < this.head.len() {
            let n = (this.head.len() - this.pos).min(buf.remaining());
            buf.put_slice(&this.head[this.pos..this.pos + n]);
            this.pos += n;
            if this.pos == this.head.len() {
                // Given out: its memory goes now, not with the session.
                this.head = Vec::new();
                this.pos = 0;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Replay<S> {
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

/// Serves one connection of a web listener: a file or an error, or the
/// WebSocket upgrade, whose stream is returned for a session.
#[cfg(test)]
pub(crate) async fn serve<S>(stream: S, options: &WebOptions) -> Option<WsStream<Replay<S>>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    serve_origin(stream, options).await.map(|(ws, _)| ws)
}

/// For the fuzz targets (feature `fuzzing`; no stability promise): what
/// the listener makes of a whole request head, as the status it answers
/// (101 for a WebSocket upgrade it would accept) and whether that is an
/// upgrade.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub fn fuzz_route(head: &[u8], options: &WebOptions) -> (u16, bool) {
    match route(head, options) {
        Route::Answer(a) => (a.status, false),
        Route::Stream { .. } => (200, false),
        Route::Upgrade { .. } => (101, true),
    }
}

/// For the fuzz targets (feature `fuzzing`; no stability promise): serves
/// one connection as the listener does, from its head to its answer or
/// its WebSocket, with the listener's own head timeout.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub async fn fuzz_serve<S>(
    stream: S,
    options: &WebOptions,
) -> Option<impl AsyncRead + AsyncWrite + Unpin>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = Instant::now() + options.head_timeout;
    let mark = Mark {
        headed: Arc::new(AtomicBool::new(false)),
        answering: Arc::new(AtomicUsize::new(0)),
        counted: false,
    };
    match serve_until(stream, options, deadline, mark).await {
        Some(Done::Upgraded(o)) => Some(o.ws),
        _ => None,
    }
}

/// As [`serve`], with the upgrade's `Origin`.
#[cfg(test)]
pub(crate) async fn serve_origin<S>(
    stream: S,
    options: &WebOptions,
) -> Option<(WsStream<Replay<S>>, Option<String>)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = Instant::now() + options.head_timeout;
    let mark = Mark {
        headed: Arc::new(AtomicBool::new(false)),
        answering: Arc::new(AtomicUsize::new(0)),
        counted: false,
    };
    match serve_until(stream, options, deadline, mark).await {
        Some(Done::Upgraded(o)) => Some((o.ws, o.origin)),
        _ => None,
    }
}

/// As [`serve`], a stream's head and body sent too.
#[cfg(test)]
pub(crate) async fn serve_streaming<S>(stream: S, options: &WebOptions)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = Instant::now() + options.head_timeout;
    let mark = Mark {
        headed: Arc::new(AtomicBool::new(false)),
        answering: Arc::new(AtomicUsize::new(0)),
        counted: false,
    };
    if let Some(Done::Streaming {
        stream,
        body,
        chunked,
    }) = serve_until(stream, options, deadline, mark).await
    {
        stream_out(stream, options.response_timeout, body, chunked).await;
    }
}

/// What a connection tells its pool: whether its whole head has come, and
/// (once it has) its place among its address's connections being
/// answered, given back when it ends, however it ends.
struct Mark {
    headed: Arc<AtomicBool>,
    /// Its address's connections being answered.
    answering: Arc<AtomicUsize>,
    counted: bool,
}

impl Mark {
    /// It is being refused: counted again as without a head (so that its
    /// address's newcomers displace it first), no more as being answered.
    fn refusing(&mut self) {
        self.headed.store(false, Ordering::Relaxed);
        if self.counted {
            self.answering.fetch_sub(1, Ordering::Relaxed);
            self.counted = false;
        }
    }

    /// The head has come: counted as being answered, unless its address
    /// already has `max` (then `false`, and not counted).
    fn headed(&mut self, max: usize) -> bool {
        self.headed.store(true, Ordering::Relaxed);
        if self.answering.fetch_add(1, Ordering::Relaxed) >= max {
            self.answering.fetch_sub(1, Ordering::Relaxed);
            return false;
        }
        self.counted = true;
        true
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        if self.counted {
            self.answering.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// A WebSocket upgraded: with its upgrade's `Origin`, if it had one, and
/// whether it is to carry the secure transport.
struct Opened<S> {
    ws: WsStream<Replay<S>>,
    origin: Option<String>,
    secure: bool,
}

/// What a connection served by [`serve_until`] goes on as.
// Nearly every one is an upgrade; a stream is the rare one.
#[allow(clippy::large_enum_variant)]
enum Done<S> {
    /// A WebSocket, for a session.
    Upgraded(Opened<S>),
    /// A stream's body, to send ([`stream_out`]); `chunked` on HTTP/1.1.
    Streaming {
        stream: S,
        body: Streamed,
        chunked: bool,
    },
}

/// [`serve`], the whole head due by `deadline` (the accept's time plus the
/// head timeout), telling its pool by `mark`: the WebSocket and its
/// upgrade's `Origin`, if it had one, or a stream's body to send.
async fn serve_until<S>(
    mut stream: S,
    options: &WebOptions,
    deadline: Instant,
    mut mark: Mark,
) -> Option<Done<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut head = vec![0u8; options.max_head_bytes];
    let len = match timeout_at(deadline, read_head(&mut stream, &mut head)).await {
        Ok(Ok(len)) => {
            let max = options
                .max_answering_per_address
                .min(options.max_handshakes);
            if !mark.headed(max) {
                // Its address has as many being answered as it may: told
                // to come back, never closed silently (a GET or an upgrade).
                let head_only = head.starts_with(b"HEAD ");
                let mut a = Answer::error(503, head_only);
                a.extra = "Retry-After: 1";
                mark.refusing();
                answer(&mut stream, options, a).await;
                return None;
            }
            len
        }
        Ok(Err(HeadEnd::TooLarge)) => {
            mark.refusing();
            answer(&mut stream, options, Answer::error(431, false)).await;
            return None;
        }
        // The client closed or failed before a whole head: nobody to answer.
        Ok(Err(HeadEnd::Closed)) => return None,
        Err(_) => {
            mark.refusing();
            answer(&mut stream, options, Answer::error(408, false)).await;
            return None;
        }
    };
    head.truncate(len);
    let route = route(&head, options);
    match route {
        Route::Answer(a) => {
            if a.status >= 400 {
                mark.refusing();
            }
            answer(&mut stream, options, a).await;
            None
        }
        Route::Stream { rest, chunked } => {
            let opened = options.stream.as_ref().map(|s| s.open(&rest));
            match opened {
                Some(Ok(body)) => Some(Done::Streaming {
                    stream,
                    body,
                    chunked,
                }),
                refused => {
                    let refused = match refused {
                        Some(Err(r)) => r,
                        _ => StreamRefused::NotFound,
                    };
                    let mut a = Answer::error(refused.status(), false);
                    a.message = refused.message();
                    mark.refusing();
                    answer(&mut stream, options, a).await;
                    None
                }
            }
        }
        Route::Upgrade { protocol, origin } => {
            let replay = Replay {
                head,
                pos: 0,
                inner: stream,
            };
            let callback = move |_: &Request, mut response: Response| {
                let h = response.headers_mut();
                if let Some(protocol) = protocol {
                    h.insert("sec-websocket-protocol", HeaderValue::from_static(protocol));
                }
                h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                h.insert(
                    "cross-origin-resource-policy",
                    HeaderValue::from_static("same-origin"),
                );
                Ok::<Response, ErrorResponse>(response)
            };
            #[cfg(feature = "secure")]
            let config = match protocol == Some(SECURE_SUBPROTOCOL) {
                true => crate::ws::secure_config(),
                false => server_config(),
            };
            #[cfg(not(feature = "secure"))]
            let config = server_config();
            let handshake =
                tokio_tungstenite::accept_hdr_async_with_config(replay, callback, Some(config));
            match timeout(options.response_timeout, handshake).await {
                Ok(Ok(ws)) => Some(Done::Upgraded(Opened {
                    ws: WsStream::wrap(ws),
                    origin,
                    secure: protocol == Some(SECURE_SUBPROTOCOL),
                })),
                _ => None,
            }
        }
    }
}

/// A WebSocket upgraded on a web listener's connection.
pub(crate) type Upgraded = WsStream<Replay<TcpStream>>;

type Served = Option<Done<TcpStream>>;

/// One connection of a web listener between accept and session.
struct Slot {
    source: IpAddr,
    /// The peer's address and port.
    peer: SocketAddr,
    accepted: Instant,
    /// Its whole request head has come: it is being answered or
    /// handshaking, and is never the one closed for a newcomer.
    headed: Arc<AtomicBool>,
    serving: Pin<Box<dyn Future<Output = Served> + Send>>,
}

/// The connections of one web listener between accept and session, bounded
/// as the module says.
pub(crate) struct Pool {
    options: Arc<WebOptions>,
    /// Oldest first.
    slots: Vec<Slot>,
    /// A connection accepted while every place was held by one with a
    /// whole head: placed as soon as one frees. While it waits the
    /// listener accepts nothing more (the system's backlog queues).
    waiting: Option<(TcpStream, SocketAddr, Instant)>,
    /// Per address with a connection here: how many are being answered.
    answering: HashMap<IpAddr, Arc<AtomicUsize>>,
    /// The streams being sent ([`StreamSource`]): out of the places.
    streams: Vec<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Pool {
    pub(crate) fn new(options: WebOptions) -> Pool {
        Pool {
            options: Arc::new(options),
            slots: Vec::new(),
            waiting: None,
            answering: HashMap::new(),
            streams: Vec::new(),
        }
    }

    /// Whether the listener should accept another connection now.
    pub(crate) fn accepting(&self) -> bool {
        self.waiting.is_none()
    }

    /// A connection just accepted from `source`.
    pub(crate) fn offer(&mut self, stream: TcpStream, source: SocketAddr) {
        self.place(stream, source, Instant::now());
    }

    /// Gives `stream` a place: past its address's bound of connections
    /// without a whole head, that address's oldest such (accepted at least
    /// the grace ago) is closed for it; with every place taken, the oldest
    /// connection without a whole head of the address with the most of
    /// them is closed for it (or, when none, the newcomer waits). A
    /// newcomer is never closed for connections being answered.
    fn place(&mut self, stream: TcpStream, peer: SocketAddr, accepted: Instant) {
        let source = peer.ip();
        let unheaded = |s: &Slot| !s.headed.load(Ordering::Relaxed);
        let headless = |slots: &[Slot], a: IpAddr| {
            slots
                .iter()
                .filter(|s| s.source == a && unheaded(s))
                .count()
        };
        if headless(&self.slots, source) >= self.options.max_headless_per_address {
            let old = Instant::now().checked_sub(self.options.headless_grace);
            let evictable = |s: &Slot| {
                s.source == source && unheaded(s) && old.is_some_and(|old| s.accepted <= old)
            };
            if let Some(i) = self.slots.iter().position(evictable) {
                drop(self.slots.remove(i));
            }
            // Else every one is within its grace: the newcomer joins them,
            // under the pool's bound.
        }
        if self.slots.len() >= self.options.max_handshakes {
            let worst = self
                .slots
                .iter()
                .filter(|s| unheaded(s))
                .map(|s| s.source)
                .max_by_key(|&a| headless(&self.slots, a));
            match worst.and_then(|a| self.slots.iter().position(|s| s.source == a && unheaded(s))) {
                Some(i) => drop(self.slots.remove(i)),
                None => {
                    self.waiting = Some((stream, peer, accepted));
                    return;
                }
            }
        }
        // Evictions too leave counts behind: at most one per place.
        self.forget();
        let headed = Arc::new(AtomicBool::new(false));
        let mark = Mark {
            headed: Arc::clone(&headed),
            answering: Arc::clone(self.answering.entry(source).or_default()),
            counted: false,
        };
        let options = Arc::clone(&self.options);
        let deadline = accepted + options.head_timeout;
        self.slots.push(Slot {
            source,
            peer,
            accepted,
            headed,
            serving: Box::pin(async move { serve_until(stream, &options, deadline, mark).await }),
        });
    }

    /// Forgets the counts of addresses with no connection here.
    fn forget(&mut self) {
        self.answering.retain(|_, n| Arc::strong_count(n) > 1);
    }

    /// Polls every connection, giving each upgraded one to `upgraded` with
    /// its peer's address and port, its upgrade's `Origin` and whether it is
    /// to carry the secure transport, and
    /// places the waiting one when a place frees. Whether anything ended.
    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        mut upgraded: impl FnMut(Upgraded, SocketAddr, Option<&str>, bool),
    ) -> bool {
        let mut progressed = false;
        loop {
            let mut i = 0;
            while let Some(slot) = self.slots.get_mut(i) {
                match slot.serving.as_mut().poll(cx) {
                    Poll::Pending => i += 1,
                    Poll::Ready(ws) => {
                        progressed = true;
                        let peer = slot.peer;
                        drop(self.slots.remove(i));
                        match ws {
                            Some(Done::Upgraded(o)) => {
                                upgraded(o.ws, peer, o.origin.as_deref(), o.secure);
                            }
                            Some(Done::Streaming {
                                stream,
                                body,
                                chunked,
                            }) => {
                                let limit = self.options.response_timeout;
                                self.streams
                                    .push(Box::pin(stream_out(stream, limit, body, chunked)));
                            }
                            None => {}
                        }
                    }
                }
            }
            if progressed {
                self.forget();
            }
            let room = self.slots.len() < self.options.max_handshakes
                || self.slots.iter().any(|s| !s.headed.load(Ordering::Relaxed));
            match self.waiting.take() {
                Some((stream, peer, accepted)) if room => {
                    progressed = true;
                    self.place(stream, peer, accepted);
                    // Polled now, so that it registers its wakers.
                }
                waiting => {
                    self.waiting = waiting;
                    // The streams, the new ones too, so that they register their wakers.
                    let before = self.streams.len();
                    self.streams
                        .retain_mut(|s| s.as_mut().poll(cx).is_pending());
                    return progressed || self.streams.len() != before;
                }
            }
        }
    }
}

/// Why no whole head was read.
#[derive(Debug, PartialEq, Eq)]
enum HeadEnd {
    /// The client ended its side, or the stream failed.
    Closed,
    /// `buf` is full and holds no whole head.
    TooLarge,
}

/// Reads into `buf` until it holds a whole request head (up to an empty
/// line): its length with what came after it, all of `buf` it filled.
async fn read_head<S: AsyncRead + Unpin>(stream: &mut S, buf: &mut [u8]) -> Result<usize, HeadEnd> {
    let mut filled = 0;
    loop {
        if filled == buf.len() {
            return Err(HeadEnd::TooLarge);
        }
        let n = match stream.read(&mut buf[filled..]).await {
            Ok(0) | Err(_) => return Err(HeadEnd::Closed),
            Ok(n) => n,
        };
        // The end of the head may straddle reads: look back 3 bytes.
        let from = filled.saturating_sub(3);
        filled += n;
        let seen = &buf[from..filled];
        if seen.windows(2).any(|w| w == b"\n\n") || seen.windows(3).any(|w| w == b"\n\r\n") {
            return Ok(filled);
        }
    }
}

/// What to do with a request.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// Answer it (a file or an error) and close.
    Answer(Answer),
    /// Hand it to the WebSocket handshake; echo the subprotocol
    /// `protocol`, when there is one. `origin`: the request's `Origin`, as sent, when it had
    /// one (it passed the origin rule), for the access policy.
    Upgrade {
        protocol: Option<&'static str>,
        origin: Option<String>,
    },
    /// Ask [`WebOptions::stream`] for the body of `rest` (the target after
    /// its prefix); `chunked` on HTTP/1.1.
    Stream { rest: String, chunked: bool },
}

/// An answer: a status, maybe a file, maybe one more header.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: u16,
    /// A `HEAD`: no body.
    head_only: bool,
    file: Option<&'static File>,
    /// A body made for this request (an SDP from [`WebOptions::sdp`]),
    /// served as `application/sdp`, when there is no file.
    made: Option<Vec<u8>>,
    /// `Vary: Accept-Encoding`: the path has a gzipped form.
    vary: bool,
    /// One more header line, without its CRLF, or empty.
    extra: &'static str,
    /// An error's body in place of its status line, or empty.
    message: &'static str,
}

impl Answer {
    fn error(status: u16, head_only: bool) -> Answer {
        Answer {
            status,
            head_only,
            file: None,
            made: None,
            vary: false,
            extra: match status {
                405 => "Allow: GET, HEAD",
                426 => "Sec-WebSocket-Version: 13",
                _ => "",
            },
            message: "",
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        304 => "Not Modified",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// Writes `a`, shuts the stream down, then, for a file, waits a little for
/// the client to close (see [`LINGER`]); a refusal (4xx, 5xx) is written
/// within [`REFUSAL_TIMEOUT`] and has no linger: what the client has
/// already sent is read and dropped (so that the system does not reset the
/// connection for unread bytes), nothing is waited for.
async fn answer<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    options: &WebOptions,
    a: Answer,
) {
    let mut head = String::with_capacity(512);
    let body: &[u8];
    let error_body;
    // Writing to a String does not fail.
    let _ = write!(head, "HTTP/1.1 {} {}\r\n", a.status, reason(a.status));
    match a.file {
        Some(file) => {
            // A 304 has the file's head and no body.
            body = if a.status == 304 { &[] } else { file.bytes };
            let _ = write!(head, "ETag: {}\r\n", etag(file));
            let _ = write!(head, "Content-Type: {}\r\n", file.content_type);
            if file.gzip {
                head.push_str("Content-Encoding: gzip\r\n");
            }
            if a.vary {
                head.push_str("Vary: Accept-Encoding\r\n");
            }
            let _ = write!(
                head,
                "Content-Security-Policy: {}\r\n",
                options.content_security_policy
            );
        }
        None if a.made.is_some() => {
            body = a.made.as_deref().unwrap_or_default();
            head.push_str("Content-Type: application/sdp\r\n");
        }
        None => {
            error_body = if a.message.is_empty() {
                format!("{} {}\n", a.status, reason(a.status))
            } else {
                format!("{}\n", a.message)
            };
            body = error_body.as_bytes();
            head.push_str("Content-Type: text/plain; charset=utf-8\r\n");
        }
    }
    if a.status != 304 {
        let _ = write!(head, "Content-Length: {}\r\n", body.len());
    }
    if !a.extra.is_empty() {
        let _ = write!(head, "{}\r\n", a.extra);
    }
    head.push_str(
        "Cache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n\r\n",
    );
    let write = async {
        stream.write_all(head.as_bytes()).await?;
        if !a.head_only {
            for piece in body.chunks(crate::MAX_WRITE_BYTES) {
                stream.write_all(piece).await?;
            }
        }
        stream.flush().await?;
        stream.shutdown().await
    };
    let refusal = a.status >= 400;
    let limit = if refusal {
        REFUSAL_TIMEOUT
    } else {
        options.response_timeout
    };
    if !matches!(timeout(limit, write).await, Ok(Ok(()))) {
        return;
    }
    if refusal {
        let mut sink = [0u8; 512];
        let mut read = 0;
        std::future::poll_fn(|cx| {
            while read < LINGER_BYTES {
                let mut buf = ReadBuf::new(&mut sink);
                match Pin::new(&mut *stream).poll_read(cx, &mut buf) {
                    Poll::Ready(Ok(())) if !buf.filled().is_empty() => read += buf.filled().len(),
                    _ => break,
                }
            }
            Poll::Ready(())
        })
        .await;
        return;
    }
    let linger = async {
        let mut sink = [0u8; 512];
        let mut read = 0;
        while read < LINGER_BYTES {
            match stream.read(&mut sink).await {
                Ok(0) | Err(_) => return,
                Ok(n) => read += n,
            }
        }
    };
    let _ = timeout(LINGER, linger).await;
}

/// The values of every header field named `name`, as text (a value that is
/// not UTF-8 is `None`).
fn values<'h>(
    headers: &'h [httparse::Header<'h>],
    name: &'static str,
) -> impl Iterator<Item = Option<&'h str>> + 'h {
    headers
        .iter()
        .filter(move |h| h.name.eq_ignore_ascii_case(name))
        .map(|h| {
            std::str::from_utf8(h.value)
                .ok()
                .map(|v| v.trim_matches([' ', '\t']))
        })
}

/// The one value of header `name`: `Ok(None)` when absent, `Err(())` when
/// repeated or not text.
fn single<'h>(
    headers: &'h [httparse::Header<'h>],
    name: &'static str,
) -> Result<Option<&'h str>, ()> {
    let mut all = values(headers, name);
    let first = all.next();
    if all.next().is_some() {
        return Err(());
    }
    match first {
        None => Ok(None),
        Some(None) => Err(()),
        Some(Some(v)) => Ok(Some(v)),
    }
}

/// The comma-separated tokens of every header `name`, trimmed; a value that
/// is not text gives one empty token.
fn tokens<'h>(
    headers: &'h [httparse::Header<'h>],
    name: &'static str,
) -> impl Iterator<Item = &'h str> + 'h {
    values(headers, name).flat_map(|v| {
        v.unwrap_or("")
            .split(',')
            .map(|t| t.trim_matches([' ', '\t']))
    })
}

/// At most this many files' tags are kept (a server's files are few; past it a tag is worked
/// out anew on each request).
const ETAGS_KEPT: usize = 1024;

/// A file's entity tag, a strong one: `"<length>-<hash>"` in hexadecimal, the hash FNV-1a
/// (64 bits) of its bytes as sent (the gzipped form's tag is of the gzipped bytes). It tells
/// one build of a file from the next, not a forged file from the true one. Worked out once for
/// each file (its bytes are `'static`, so their place and length name them) and kept.
fn etag(file: &File) -> String {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static KEPT: OnceLock<Mutex<HashMap<(usize, usize), u64>>> = OnceLock::new();
    let key = (file.bytes.as_ptr() as usize, file.bytes.len());
    let kept = KEPT.get_or_init(Default::default);
    let known = kept
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .copied();
    let hash = known.unwrap_or_else(|| {
        let hash = file.bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let mut kept = kept.lock().unwrap_or_else(|p| p.into_inner());
        if kept.len() < ETAGS_KEPT {
            kept.insert(key, hash);
        }
        hash
    });
    format!("\"{:x}-{hash:016x}\"", file.bytes.len())
}

/// Whether the `Accept-Encoding` fields take gzip.
fn accepts_gzip(headers: &[httparse::Header<'_>]) -> bool {
    let mut gzip = None;
    let mut any = None;
    for t in tokens(headers, "accept-encoding") {
        let mut parts = t.split(';');
        let coding = parts.next().unwrap_or("").trim();
        let mut q = true;
        for p in parts {
            let p = p.trim();
            if let Some(v) = p.strip_prefix("q=").or_else(|| p.strip_prefix("Q=")) {
                // q=0, 0.0, 0.00, 0.000: not acceptable.
                q = !(v.starts_with('0') && v.bytes().skip(1).all(|b| b == b'.' || b == b'0'));
            }
        }
        if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
            gzip = Some(q);
        } else if coding == "*" {
            any = Some(q);
        }
    }
    gzip.or(any).unwrap_or(false)
}

/// Whether `key` is a `Sec-WebSocket-Key`: 16 bytes in canonical base64
/// (the last character before `==` carries only 2 bits: A, Q, g or w).
fn key_ok(key: &str) -> bool {
    key.len() == 24
        && key.ends_with("==")
        && key[..22]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
        && matches!(key.as_bytes()[21], b'A' | b'Q' | b'g' | b'w')
}

/// The one value of header `name` as sent, untrimmed (tungstenite reads
/// these so): `Ok(None)` when absent, `Err(())` when repeated or not text.
fn single_raw<'h>(
    headers: &'h [httparse::Header<'h>],
    name: &'static str,
) -> Result<Option<&'h str>, ()> {
    let mut all = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let first = all.next();
    if all.next().is_some() {
        return Err(());
    }
    match first {
        None => Ok(None),
        Some(h) => std::str::from_utf8(h.value).map(Some).map_err(|_| ()),
    }
}

/// The client's data a stream reads (and drops) at most in one turn.
const STREAM_READ_BYTES: usize = 4 * 1024;

/// Sends a stream's head, then its body in chunks as [`StreamSource`]
/// says, until it ends, the client goes, or a write takes longer than
/// `limit`. The body is dropped when it returns.
async fn stream_out<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    limit: Duration,
    mut body: Streamed,
    chunked: bool,
) {
    let mut head = String::with_capacity(320);
    let _ = write!(
        head,
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\n",
        body.content_type
    );
    if chunked {
        head.push_str("Transfer-Encoding: chunked\r\n");
    }
    head.push_str(
        "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n\r\n",
    );
    let first = async {
        stream.write_all(head.as_bytes()).await?;
        stream.flush().await
    };
    if !matches!(timeout(limit, first).await, Ok(Ok(()))) {
        return;
    }
    let mut tick = tokio::time::interval(body.every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut piece = Vec::new();
    let mut out = Vec::new();
    let mut sink = [0u8; 512];
    let ended = loop {
        // The next turn, or the client's end: what it sends is dropped.
        let gone = std::future::poll_fn(|cx| {
            let mut read = 0;
            while read < STREAM_READ_BYTES {
                let mut buf = ReadBuf::new(&mut sink);
                match Pin::new(&mut stream).poll_read(cx, &mut buf) {
                    Poll::Ready(Ok(())) if !buf.filled().is_empty() => read += buf.filled().len(),
                    Poll::Ready(_) => return Poll::Ready(true),
                    Poll::Pending => break,
                }
            }
            tick.poll_tick(cx).map(|_| false)
        })
        .await;
        if gone {
            break false;
        }
        piece.clear();
        let more = (body.fill)(&mut piece);
        if !piece.is_empty() {
            out.clear();
            if chunked {
                let _ = write!(Vecw(&mut out), "{:x}\r\n", piece.len());
            }
            out.extend_from_slice(&piece);
            if chunked {
                out.extend_from_slice(b"\r\n");
            }
            let write = async {
                for part in out.chunks(crate::MAX_WRITE_BYTES) {
                    stream.write_all(part).await?;
                }
                stream.flush().await
            };
            if !matches!(timeout(limit, write).await, Ok(Ok(()))) {
                break false;
            }
        }
        if !more {
            break true;
        }
    };
    drop(body);
    if ended && chunked {
        let _ = timeout(REFUSAL_TIMEOUT, stream.write_all(b"0\r\n\r\n")).await;
    }
    let _ = timeout(REFUSAL_TIMEOUT, stream.shutdown()).await;
}

/// `write!` into a `Vec<u8>`.
struct Vecw<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for Vecw<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

/// Decides what a whole request head is answered with.
fn route(head: &[u8], options: &WebOptions) -> Route {
    let mut fields = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut req = httparse::Request::new(&mut fields);
    match req.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Route::Answer(Answer::error(400, false)),
        Err(httparse::Error::TooManyHeaders) => return Route::Answer(Answer::error(431, false)),
        Err(_) => return Route::Answer(Answer::error(400, false)),
    }
    let (Some(method), Some(target), Some(version)) = (req.method, req.path, req.version) else {
        return Route::Answer(Answer::error(400, false));
    };
    let headers: &[httparse::Header<'_>] = req.headers;
    let head_only = method == "HEAD";
    let refuse = |status| Route::Answer(Answer::error(status, head_only));

    let host = match single(headers, "host") {
        Err(()) => return refuse(400),
        Ok(None) if version >= 1 => return refuse(400),
        Ok(None) => "",
        Ok(Some(host)) if !host_allowed(host, &options.allowed_hosts) => return refuse(403),
        Ok(Some(host)) => host,
    };
    if !target.starts_with('/') {
        return refuse(400);
    }
    let path = target.split('?').next().unwrap_or(target);

    if tokens(headers, "upgrade").any(|t| t.eq_ignore_ascii_case("websocket")) {
        if method != "GET" || version < 1 {
            return refuse(400);
        }
        if path != options.ws_path {
            return refuse(404);
        }
        let origin = match single(headers, "origin") {
            Err(()) => return refuse(400),
            Ok(None) => None,
            Ok(Some(origin)) if !origin_allowed(origin, host, options) => return refuse(403),
            Ok(Some(origin)) => Some(origin.to_string()),
        };
        // As tungstenite reads them, so that nothing passes here that its
        // handshake then refuses without an answer: one Upgrade field that
        // is exactly websocket, one Connection field with the Upgrade
        // token, one version field that is exactly 13, one canonical key.
        match single_raw(headers, "upgrade") {
            Ok(Some(v)) if v.eq_ignore_ascii_case("websocket") => {}
            _ => return refuse(400),
        }
        match single_raw(headers, "connection") {
            Ok(Some(v))
                if v.split([' ', ','])
                    .any(|t| t.eq_ignore_ascii_case("upgrade")) => {}
            _ => return refuse(400),
        }
        if single_raw(headers, "sec-websocket-version") != Ok(Some("13")) {
            return refuse(426);
        }
        match single_raw(headers, "sec-websocket-key") {
            Ok(Some(key)) if key_ok(key) => {}
            _ => return refuse(400),
        }
        let offers = |p: &str| tokens(headers, "sec-websocket-protocol").any(|t| t == p);
        let any = tokens(headers, "sec-websocket-protocol").any(|t| !t.is_empty());
        let protocol = match (offers(SECURE_SUBPROTOCOL), offers(SUBPROTOCOL)) {
            // Before the plain one: who can be secure is, whatever else it
            // offers.
            (true, _) if options.secure => Some(SECURE_SUBPROTOCOL),
            (_, true) => Some(SUBPROTOCOL),
            (secure, false) if any => {
                let mut a = Answer::error(400, head_only);
                if secure {
                    a.message = "this device has no secure control";
                }
                return Route::Answer(a);
            }
            _ => None,
        };
        return Route::Upgrade { protocol, origin };
    }

    if method != "GET" && method != "HEAD" {
        return refuse(405);
    }
    if let (Some(endpoint), Some(sdp)) = (path.strip_prefix("/sdp/"), &options.sdp) {
        return match sdp.get(endpoint) {
            Some(text) => Route::Answer(Answer {
                status: 200,
                head_only,
                file: None,
                made: Some(text.into_bytes()),
                vary: false,
                extra: "",
                message: "",
            }),
            None => refuse(404),
        };
    }
    if let Some(source) = options.stream.as_ref() {
        if let Some(rest) = target.strip_prefix(source.prefix()) {
            if head_only {
                let mut a = Answer::error(405, true);
                a.extra = "Allow: GET";
                return Route::Answer(a);
            }
            return Route::Stream {
                rest: rest.to_string(),
                chunked: version >= 1,
            };
        }
    }
    let path = if path == "/" { options.index } else { path };
    let mut plain = None;
    let mut gzipped = None;
    for f in options.files.iter().filter(|f| f.path == path) {
        if f.gzip {
            gzipped = gzipped.or(Some(f));
        } else {
            plain = plain.or(Some(f));
        }
    }
    let file = match (gzipped, plain) {
        (None, None) => return refuse(404),
        (Some(g), _) if accepts_gzip(headers) => g,
        (_, Some(p)) => p,
        (Some(_), None) => return refuse(406),
    };
    // Held by the client as it is (RFC 9110 13.1.2: `*`, or a tag that names these bytes; the
    // comparison is weak, so `W/` is dropped): not sent again.
    let tag = etag(file);
    let held = tokens(headers, "if-none-match")
        .any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == tag);
    Route::Answer(Answer {
        status: if held { 304 } else { 200 },
        head_only,
        file: Some(file),
        made: None,
        vary: gzipped.is_some(),
        extra: "",
        message: "",
    })
}

/// Whether an `Origin` may open the WebSocket of a request whose `Host` is
/// `host`, by the options' policy (see [`OriginPolicy`]).
fn origin_allowed(origin: &str, host: &str, options: &WebOptions) -> bool {
    if origin == "null" {
        return options.allow_null_origin;
    }
    let Some(rest) = origin.strip_prefix("http://") else {
        return false;
    };
    let Some(o) = authority(rest) else {
        return false;
    };
    let same = authority(host).is_some_and(|h| h.host == o.host && h.port == o.port);
    match options.origin_policy {
        OriginPolicy::SameHost => same,
        OriginPolicy::Listed => {
            same || {
                let key = canonical(&o);
                options
                    .allowed_origins
                    .iter()
                    .any(|a| list_key(a).is_some_and(|a| a == key))
                    || options.origin_list.holds(&o)
            }
        }
        OriginPolicy::LocalNetwork => host_allowed(rest, &options.allowed_hosts),
    }
}

/// Whether an authority (`host` or `host:port`, as in `Host`) names this
/// network or a listed host (see the module for the forms).
fn host_allowed(text: &str, listed: &[String]) -> bool {
    let Some(a) = authority(text) else {
        return false;
    };
    let local = match &a.host {
        Key::V4(ip) => {
            let [a, b, ..] = ip.octets();
            a == 10
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 169 && b == 254)
                || a == 127
        }
        Key::V6(ip) => {
            let first = ip.segments()[0];
            *ip == Ipv6Addr::LOCALHOST || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
        Key::Name(name) => {
            name == "localhost"
                || name
                    .strip_suffix(".local")
                    .is_some_and(|rest| !rest.is_empty())
        }
    };
    local || listed.contains(&a.text)
}

/// A host, as read strictly.
#[derive(Debug, PartialEq, Eq)]
enum Host<'a> {
    V4(Ipv4Addr),
    V6(Ipv6Addr),
    Name(&'a str),
}

/// A host, owned, for comparing two authorities.
#[derive(Debug, PartialEq, Eq)]
enum Key {
    V4(Ipv4Addr),
    V6(Ipv6Addr),
    Name(String),
}

/// An authority read strictly after lower-casing (host names are
/// case-insensitive): its host as text (brackets kept), its host, its port
/// (80 when not written).
#[derive(Debug)]
struct Authority {
    text: String,
    host: Key,
    port: u16,
}

fn authority(text: &str) -> Option<Authority> {
    let lower = text.to_ascii_lowercase();
    let (host, port) = host_of(&lower)?;
    let host = match host {
        Host::V4(ip) => Key::V4(ip),
        Host::V6(ip) => Key::V6(ip),
        Host::Name(n) => Key::Name(n.to_string()),
    };
    Some(Authority {
        text: authority_host(&lower).to_string(),
        host,
        port: port.unwrap_or(80),
    })
}

/// The host part of an authority, text as given (brackets kept).
fn authority_host(authority: &str) -> &str {
    if authority.starts_with('[') {
        match authority.find(']') {
            Some(i) => &authority[..=i],
            None => authority,
        }
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

/// The host and port of a lower-case `authority` when it is plainly one of
/// the allowed forms, with a valid port or none; `None` otherwise.
fn host_of(authority: &str) -> Option<(Host<'_>, Option<u16>)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let inner = &rest[..end];
        let after = &rest[end + 1..];
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?),
        };
        if !inner
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b':'))
        {
            // No zone (%), no embedded IPv4.
            return None;
        }
        let ip: Ipv6Addr = inner.parse().ok()?;
        if ip.to_ipv4_mapped().is_some() {
            return None;
        }
        (Host::V6(ip), port)
    } else {
        let mut parts = authority.split(':');
        let host = parts.next()?;
        let port = parts.next();
        if parts.next().is_some() {
            return None;
        }
        (name_or_v4(host)?, port)
    };
    let port = match port {
        None => None,
        Some(port) => {
            let plain = !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|b| b.is_ascii_digit())
                && !port.starts_with('0');
            Some(port.parse::<u16>().ok().filter(|&p| plain && p >= 1)?)
        }
    };
    Some((host, port))
}

/// An IPv4 literal written as four decimal parts, or a lower-case DNS name
/// whose last label is not a number.
fn name_or_v4(host: &str) -> Option<Host<'_>> {
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        let parts: Vec<&str> = host.split('.').collect();
        let plain = parts.len() == 4
            && parts.iter().all(|p| {
                !p.is_empty()
                    && p.len() <= 3
                    && (p.len() == 1 || !p.starts_with('0'))
                    && p.parse::<u16>().is_ok_and(|v| v <= 255)
            });
        return if plain {
            host.parse().ok().map(Host::V4)
        } else {
            None
        };
    }
    let mut labels = host.split('.').peekable();
    while let Some(label) = labels.next() {
        let ok = !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok {
            return None;
        }
        if labels.peek().is_none() {
            // A browser reads a last label that is a number as an address.
            let hex = label
                .strip_prefix("0x")
                .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
            if hex || label.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
    }
    Some(Host::Name(host))
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
