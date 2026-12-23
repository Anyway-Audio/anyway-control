// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! OCP.1 over WebSocket (feature `websocket`): [`WsStream`], a WebSocket
//! seen as the byte stream the device server serves, so that
//! [`DeviceHandle::accept_stream`](crate::device::DeviceHandle::accept_stream)
//! takes it as it takes a TCP connection. The WebSocket protocol itself
//! (framing, masking, ping and close) is `tokio-tungstenite`'s. The stable
//! way in is [`WsStream::from_raw`]: a stream whose handshake is done,
//! whatever did it. Feature `unstable-tungstenite` adds `WsStream::new`
//! and `WsStream::into_inner` (from and to tungstenite's `WebSocketStream`),
//! `config` (its `WebSocketConfig` for the server's bounds) and the
//! re-export `ws::tokio_tungstenite`, so that your handshake and this
//! crate use the same version; those name tungstenite's types and are
//! exempt from semver: they change when this crate moves to another
//! `tokio-tungstenite`.
//!
//! The rules below come from other implementations' reading of AES70-3,
//! whose text is not in hand: each is PROVISIONAL and listed in
//! [`crate::PROVISIONAL`].
//!
//! - PROVISIONAL: the payloads of the binary messages, in order, are ONE
//!   byte stream of OCP.1 PDUs: a message may hold several PDUs or part of
//!   one, and an empty message adds nothing. [`WsStream`] reads them so and
//!   writes the device's bytes as binary messages of at most
//!   [`MAX_MESSAGE_BYTES`], cut wherever that falls.
//! - PROVISIONAL: the subprotocol is [`SUBPROTOCOL`], `AES70-OCP.1`: when
//!   the client offers it the server echoes it; a client offering no
//!   subprotocol is accepted (the web listener, feature `web`, refuses one
//!   that offers others but not this one).
//!
//! AES70-3-2024 8.4.3.4.4 fixes two close codes: a text message closes the
//! connection with [`TEXT_CLOSE_CODE`] (1011), and a malformed OCP.1
//! message with [`BAD_DATA_CLOSE_CODE`] (1007). The second needs the
//! device or controller to say why the session ended: the web listener and
//! `DeviceHandle::accept_ws_stream` do; a `WsStream` given to the plain
//! `accept_stream` closes with 1000.
//!
//! The rest is RFC 6455 and this adapter's own bounds: a message (or a
//! frame) larger than [`MAX_MESSAGE_BYTES`] closes the connection with 1009
//! ("message too big"), a protocol error with 1002, bad UTF-8 in a close
//! reason with 1007; a ping is answered with a pong by tungstenite and
//! adds no byte; a close from the peer is the end of the stream (the reply
//! is sent when the server shuts the stream down); when the server ends
//! the session it shuts the stream down, which sends a close with code
//! 1000 (or one of the codes above), then shuts the underlying stream down.
//!
//! A ping costs its receiver an answer, and a flood of them costs every
//! session of the server. So frames that carry nothing (pings, pongs, empty
//! messages) are counted: a connection has [`IDLE_FRAMES`] of them to begin
//! with and [`IDLE_FRAMES_PER_SECOND`] more each second, of which it keeps
//! up to [`IDLE_FRAMES_KEPT`]; past them it is closed with 1008.
//!
//! Memory: as built by [`WsStream::from_raw`] (or with `config`), one
//! connection holds at most tungstenite's
//! read buffer ([`READ_BUFFER_BYTES`], growing to one frame of at most
//! [`MAX_MESSAGE_BYTES`] plus its 14-byte header), one fragmented message
//! being assembled (at most [`MAX_MESSAGE_BYTES`]), one message received
//! and not yet read by the server (at most as much again) and one outgoing
//! message not yet written to the socket (at most [`MAX_MESSAGE_BYTES`]
//! plus a 10-byte header, and two control frames of at most 129 bytes):
//! under 4 x 64 KiB + 4 KiB + 1 KiB (261 KiB) at the very most, beside
//! what the server holds for every session.

use crate::bad_data::BadData;
use anyway_http::goodbye::Goodbye;
use futures_core::Stream;
use futures_sink::Sink;
use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::error::{Error as WsError, ProtocolError};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::frame::{CloseFrame, Utf8Bytes};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_tungstenite::WebSocketStream;

/// tokio-tungstenite, the version this crate uses (feature
/// `unstable-tungstenite`, exempt from semver).
#[cfg(feature = "unstable-tungstenite")]
pub use tokio_tungstenite;

/// The WebSocket subprotocol of OCP.1 (PROVISIONAL: see the module).
pub const SUBPROTOCOL: &str = "AES70-OCP.1";

/// The WebSocket subprotocol of the secure transport (feature `secure`)
/// inside a WebSocket, for a page: its binary messages carry the bytes of
/// a TLS 1.3 connection, as a secure listener's TCP connection does, cut
/// anywhere into messages of at most 20 KiB. A web listener takes it when its server has a
/// `secure::Security`, also where [`SUBPROTOCOL`] is offered beside it: a
/// controller that can be secure is. Without one the upgrade is refused
/// with 400, unless [`SUBPROTOCOL`] is offered too. (PROVISIONAL name.)
pub const SECURE_SUBPROTOCOL: &str = "x-anyway-ocp1-tls";

/// The largest WebSocket message, in and out: 64 KiB. A larger one coming
/// in (or a larger frame) closes the connection with 1009; the device's
/// bytes go out in messages of at most this.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// The close code sent when a text message arrives: 1011, which AES70-3-2024
/// 8.4.3.4.4 names for it (before 0.1.0-alpha.6 it was 1003).
pub const TEXT_CLOSE_CODE: u16 = 1011;

/// The close code sent when the session ends for malformed OCP.1 data
/// (bytes that do not frame, a PDU that does not decode): 1007, as
/// AES70-3-2024 8.4.3.4.4 requires. The device server sends it for a stream
/// given to [`DeviceHandle::accept_ws_stream`](crate::device::DeviceHandle::accept_ws_stream)
/// and the controller for its own WebSocket connections.
pub const BAD_DATA_CLOSE_CODE: u16 = 1007;

/// Bytes tungstenite reads from the socket at a time, per connection.
pub const READ_BUFFER_BYTES: usize = 4 * 1024;

/// The pings, pongs and empty messages a WebSocket may send at once when it
/// is new.
pub const IDLE_FRAMES: u32 = 60;
/// How many more of them it may send each second.
pub const IDLE_FRAMES_PER_SECOND: u32 = 10;
/// How many it may have kept, so that what waited while the receiver stood
/// still (a sleeping machine) closes nobody: a minute of them.
pub const IDLE_FRAMES_KEPT: u32 = 600;

/// How many a WebSocket may send that is to be a secure session and is not
/// one yet: it is new, and says who it is before anything else. A page's
/// script can send no ping.
#[cfg(all(feature = "secure", feature = "web"))]
const IDLE_FRAMES_WAITING: u32 = 8;

/// The largest message, and frame, of a WebSocket that carries the secure
/// transport ([`SECURE_SUBPROTOCOL`]): room for one whole TLS record, and no
/// more, as it is taken from who has not said who it is. Larger ones close
/// it with 1009: a page sends each TLS record in a message of its own, or
/// cuts it.
#[cfg(all(feature = "secure", feature = "web"))]
pub const MAX_SECURE_MESSAGE_BYTES: usize = 20 * 1024;

/// The frames with nothing in them that a WebSocket may still send.
#[derive(Debug)]
struct Idle {
    /// In millionths of a frame.
    left: u64,
    at: Instant,
}

const MILLIONTHS: u64 = 1_000_000;

impl Idle {
    fn new(frames: u32) -> Idle {
        Idle {
            left: u64::from(frames) * MILLIONTHS,
            at: Instant::now(),
        }
    }

    /// Takes one; false: there is none left.
    fn take(&mut self) -> bool {
        let now = Instant::now();
        let passed = now.saturating_duration_since(self.at).as_micros();
        self.at = now;
        // A frame a second is one millionth a microsecond.
        let more = u64::try_from(passed).unwrap_or(u64::MAX);
        let more = more.saturating_mul(u64::from(IDLE_FRAMES_PER_SECOND));
        let kept = u64::from(IDLE_FRAMES_KEPT) * MILLIONTHS;
        self.left = self.left.saturating_add(more).min(kept);
        let left = self.left.checked_sub(MILLIONTHS);
        self.left = left.unwrap_or(self.left);
        left.is_some()
    }
}

/// Messages and control frames one `poll_read` takes before it lets the
/// server's other connections have a turn (it wakes itself to go on).
const MESSAGES_PER_READ: usize = 64;

/// The WebSocket configuration of the server side: messages and frames of
/// at most [`MAX_MESSAGE_BYTES`], a [`READ_BUFFER_BYTES`] read buffer, each
/// message written to the socket at once (no write buffering), and a write
/// buffer bounded by one message, its header and two control frames (a
/// write past it fails the stream). Pass it to tungstenite's
/// `accept_hdr_async_with_config` (or `from_raw_socket`) when you do the
/// handshake yourself (feature `unstable-tungstenite`, exempt from semver:
/// the type is tungstenite's).
#[cfg(feature = "unstable-tungstenite")]
pub fn config() -> WebSocketConfig {
    server_config()
}

/// See `config`.
pub(crate) fn server_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(READ_BUFFER_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE_BYTES + 14 + 2 * 129)
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

/// The server's for a WebSocket that carries the secure transport.
#[cfg(all(feature = "secure", feature = "web"))]
pub(crate) fn secure_config() -> WebSocketConfig {
    server_config()
        .max_message_size(Some(MAX_SECURE_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_SECURE_MESSAGE_BYTES))
}

/// The configuration of the client side (`controller::connect_ws`): the
/// same bounds as the server's.
#[cfg(feature = "controller")]
pub(crate) fn client_config() -> WebSocketConfig {
    server_config()
}

/// A WebSocket after its handshake, as a byte stream for
/// [`DeviceHandle::accept_stream`](crate::device::DeviceHandle::accept_stream):
/// the payloads of binary messages are read as bytes, and bytes written
/// go out as binary messages of at most [`MAX_MESSAGE_BYTES`] (see the
/// module for every rule).
///
/// Make it with [`WsStream::from_raw`]. With `WsStream::new` (feature
/// `unstable-tungstenite`), build the `WebSocketStream` with `config` (the
/// server's bounds); one built with tungstenite's defaults accepts messages
/// of up to 64 MiB.
#[derive(Debug)]
pub struct WsStream<S> {
    ws: WebSocketStream<S>,
    /// The rest of the last binary message read, not yet given out.
    pending: Bytes,
    /// No more bytes will be read: the peer closed, or we are closing.
    ended: bool,
    /// The close frame to send on shutdown, when not the normal one.
    close: Option<CloseFrame>,
    /// The close frame has been handed to tungstenite.
    close_sent: bool,
    /// tungstenite has written the close; the underlying stream is being
    /// shut down.
    close_flushed: bool,
    /// How it is: with what the peer still sends read and dropped until it
    /// closes too, since a socket closed with bytes unread is reset, and
    /// Windows then takes the reason from a peer that has not read it.
    /// None when that is over.
    goodbye: Option<Goodbye>,
    /// Raised by the device or controller when the session ended for
    /// malformed OCP.1 data: the close frame is then 1007.
    bad_data: BadData,
    idle: Idle,
    /// How many more of [`IDLE_FRAMES_WAITING`], while it is no session.
    #[cfg(all(feature = "secure", feature = "web"))]
    waiting: Option<u32>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> WsStream<S> {
    /// The byte stream over `stream`, a connection whose WebSocket
    /// handshake is done (by whatever did it), on the server's side, with
    /// the server's bounds (see the module): the stable constructor.
    pub fn from_raw(stream: S) -> WsStream<S> {
        let raw = WebSocketStream::from_raw_socket(stream, Role::Server, Some(server_config()));
        let mut raw = std::pin::pin!(raw);
        // tokio-tungstenite 0.30.0's from_raw_socket is async but does no
        // I/O: it is ready at its first poll. The waker it is given here
        // is replaced at every later poll of the stream.
        match raw
            .as_mut()
            .poll(&mut Context::from_waker(std::task::Waker::noop()))
        {
            Poll::Ready(ws) => WsStream::wrap(ws),
            Poll::Pending => unreachable!("from_raw_socket waits for nothing"),
        }
    }
}

impl<S> WsStream<S> {
    /// The byte stream over `ws`, a WebSocket whose handshake is done
    /// (server side; feature `unstable-tungstenite`, exempt from semver).
    #[cfg(feature = "unstable-tungstenite")]
    pub fn new(ws: WebSocketStream<S>) -> WsStream<S> {
        WsStream::wrap(ws)
    }

    pub(crate) fn wrap(ws: WebSocketStream<S>) -> WsStream<S> {
        WsStream {
            ws,
            pending: Bytes::new(),
            ended: false,
            close: None,
            close_sent: false,
            close_flushed: false,
            goodbye: Some(Goodbye::default()),
            bad_data: BadData::default(),
            idle: Idle::new(IDLE_FRAMES),
            #[cfg(all(feature = "secure", feature = "web"))]
            waiting: None,
        }
    }

    /// It is to be a secure session: until its handle says that it is one
    /// ([`BadData::session`]) it may send [`IDLE_FRAMES_WAITING`].
    #[cfg(all(feature = "secure", feature = "web"))]
    pub(crate) fn waits(&mut self) {
        self.waiting = Some(IDLE_FRAMES_WAITING);
    }

    /// A frame with nothing in it came.
    fn idle_frame(&mut self) {
        #[cfg(all(feature = "secure", feature = "web"))]
        match self.waiting {
            Some(_) if self.bad_data.is_session() => {
                self.waiting = None;
                self.idle = Idle::new(IDLE_FRAMES);
            }
            Some(0) => return self.end_with(CloseCode::Policy, "no secure session yet"),
            Some(n) => {
                self.waiting = Some(n - 1);
                return;
            }
            None => {}
        }
        if !self.idle.take() {
            self.end_with(CloseCode::Policy, "too many pings or empty messages");
        }
    }

    /// The handle for telling this stream the session ended for bad data.
    pub(crate) fn bad_data(&self) -> BadData {
        self.bad_data.clone()
    }

    /// The WebSocket back (bytes of a message read in part are lost;
    /// feature `unstable-tungstenite`, exempt from semver).
    #[cfg(feature = "unstable-tungstenite")]
    pub fn into_inner(self) -> WebSocketStream<S> {
        self.ws
    }

    /// Refused for want of a session: the close frame sent on shutdown is
    /// 1013, "try again later" (feature `web`).
    #[cfg(feature = "web")]
    pub(crate) fn refuse(&mut self) {
        self.end_with(CloseCode::from(1013), "no session free, try again later");
    }

    /// Stops reading and keeps `code` for the close frame sent on shutdown.
    fn end_with(&mut self, code: CloseCode, reason: &'static str) {
        self.ended = true;
        if self.close.is_none() {
            self.close = Some(CloseFrame {
                code,
                reason: Utf8Bytes::from_static(reason),
            });
        }
    }
}

/// A tungstenite error as an I/O error.
fn io_error(e: WsError) -> io::Error {
    match e {
        WsError::Io(e) => e,
        WsError::ConnectionClosed | WsError::AlreadyClosed => {
            io::Error::new(io::ErrorKind::BrokenPipe, e)
        }
        e => io::Error::other(e),
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for WsStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        for _ in 0..MESSAGES_PER_READ {
            if !this.pending.is_empty() {
                let n = this.pending.len().min(buf.remaining());
                buf.put_slice(&this.pending.split_to(n));
                return Poll::Ready(Ok(()));
            }
            if this.ended {
                return Poll::Ready(Ok(()));
            }
            let message = match Pin::new(&mut this.ws).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    this.ended = true;
                    continue;
                }
                Poll::Ready(Some(m)) => m,
            };
            match message {
                Ok(Message::Binary(bytes)) if bytes.is_empty() => this.idle_frame(),
                Ok(Message::Binary(bytes)) => this.pending = bytes,
                // tungstenite queues the pong itself.
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => this.idle_frame(),
                // tungstenite queues the reply; it is sent on shutdown.
                Ok(Message::Close(_)) => this.ended = true,
                Ok(Message::Text(_)) => {
                    this.end_with(CloseCode::from(TEXT_CLOSE_CODE), "text message")
                }
                Err(WsError::Capacity(_)) => this.end_with(CloseCode::Size, "message too big"),
                Err(WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => {
                    this.ended = true
                }
                Err(WsError::Protocol(_)) => this.end_with(CloseCode::Protocol, "protocol error"),
                Err(WsError::Utf8(_)) => this.end_with(CloseCode::Invalid, "bad UTF-8"),
                Err(e) => return Poll::Ready(Err(io_error(e))),
            }
        }
        // A burst of pings or empty messages: the rest on a later turn.
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WsStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let this = &mut *self;
        match Pin::new(&mut this.ws).poll_ready(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(e)) => return Poll::Ready(Err(io_error(e))),
            Poll::Ready(Ok(())) => {}
        }
        let n = buf.len().min(MAX_MESSAGE_BYTES);
        let message = Message::Binary(Bytes::copy_from_slice(&buf[..n]));
        match Pin::new(&mut this.ws).start_send(message) {
            Ok(()) => Poll::Ready(Ok(n)),
            Err(e) => Poll::Ready(Err(io_error(e))),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.ws).poll_flush(cx).map_err(io_error)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        #[cfg(all(feature = "secure", feature = "web"))]
        if this.bad_data.is_no_seat() {
            this.refuse();
        }
        if !this.close_sent {
            match Pin::new(&mut this.ws).poll_ready(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(io_error(e))),
                Poll::Ready(Ok(())) => {}
            }
            let bad_data = this.bad_data.raised();
            let frame = this.close.take().unwrap_or(if bad_data {
                CloseFrame {
                    code: CloseCode::from(BAD_DATA_CLOSE_CODE),
                    reason: Utf8Bytes::from_static("malformed OCP.1 message"),
                }
            } else {
                CloseFrame {
                    code: CloseCode::Normal,
                    reason: Utf8Bytes::from_static(""),
                }
            });
            this.close_sent = true;
            // Closed by the peer already: tungstenite sends its reply
            // instead, and refuses ours, which is right.
            let _ = Pin::new(&mut this.ws).start_send(Message::Close(Some(frame)));
        }
        if !this.close_flushed {
            match Pin::new(&mut this.ws).poll_close(cx) {
                Poll::Pending => return Poll::Pending,
                // The close could not be written: the stream underneath is
                // shut down all the same.
                Poll::Ready(_) => this.close_flushed = true,
            }
        }
        if let Some(goodbye) = &mut this.goodbye {
            ready!(goodbye.poll(this.ws.get_mut(), cx));
            this.goodbye = None;
        }
        Poll::Ready(Ok(()))
    }
}
