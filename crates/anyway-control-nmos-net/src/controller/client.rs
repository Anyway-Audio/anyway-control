// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The [`Transport`] over real sockets (feature `client`): requests and
//! the opening of WebSockets by `anyway_http::client`, whose rules hold
//! here (every read under a bound, one deadline for a call, no redirect
//! followed, no name looked up, never this machine unless the program
//! opens that by name), and the frames by `tokio-tungstenite`.
//!
//! # A subscription's WebSocket
//!
//! - A message over the limit it is read with ends the socket, unread.
//! - At most one message that is over [`SMALL`] is read at a time, over all
//!   sockets of one [`Network`], and for no longer than [`LARGE_WITHIN`]:
//!   a registry that begins a large one on every socket takes the memory of
//!   one.
//! - A peer of which nothing is heard for [`SILENT_AFTER`] has gone; it is
//!   asked by a ping every [`PING_EVERY`].

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use anyway_control_nmos::controller::link::At;
use anyway_control_nmos::controller::mirror::{Closed, Failure};
use anyway_http::client::{self, Client, Error, Request, Scheme, Stream, Through, Url};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{timeout, Instant, Sleep};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::WebSocketStream;

use super::transport::{Head, Heard, HttpCall, HttpEnd, Later, Socket, Transport};

/// A WebSocket message up to this size is read whatever else is.
pub const SMALL: usize = 64 * 1024;
/// How long a larger one may take to come in.
pub const LARGE_WITHIN: Duration = Duration::from_secs(30);
/// How often a peer is asked whether it is there.
pub const PING_EVERY: Duration = Duration::from_secs(15);
/// How long nothing may be heard of it.
pub const SILENT_AFTER: Duration = Duration::from_secs(40);
/// What is read at once from a socket.
const CHUNK: usize = 16 * 1024;

/// The network. Cheap to clone; every clone shares the one place for a
/// large message.
#[derive(Clone)]
pub struct Network {
    client: Client,
    ways: Option<Ways>,
    large: Arc<Semaphore>,
    refused: Arc<AtomicBool>,
}

/// Which way a call goes out, by the way its address was found; and what that
/// rests on, in any words that are others when it is something else (the link
/// with how often it was lost). `browse::Door::way` is one.
pub type Ways = Arc<dyn Fn(At) -> (Through, String) + Send + Sync>;

impl Network {
    /// Calls by this client: what it admits is where this connects.
    pub fn new(client: Client) -> Network {
        Network {
            client,
            ways: None,
            large: Arc::new(Semaphore::new(1)),
            refused: Arc::default(),
        }
    }

    /// With somebody to say which way each call goes out. It is asked for the
    /// very address and way that the call was made with, right before the
    /// connection and once more when that stands: with another answer then, or
    /// the same for another reason (a cable was out while the connect waited),
    /// nothing is sent.
    #[must_use]
    pub fn with_ways(mut self, ways: Ways) -> Network {
        self.ways = Some(ways);
        self
    }

    /// The client for one call.
    fn client(&self, at: At) -> Client {
        let client = self.client.clone();
        let Some(ways) = self.ways.clone() else {
            return client;
        };
        let first = OnceLock::new();
        client.with_interfaces(move |_| {
            let now = ways(at);
            if *first.get_or_init(|| now.clone()) == now {
                now.0
            } else {
                Through::Refuse
            }
        })
    }

    /// Whether the last call that had to go out of one card
    /// ([`with_ways`](Self::with_ways)) could not: the system does not let this
    /// program choose, or that card is not there now. For a screen: such a
    /// call is not made, for by another card it might reach somebody else.
    pub fn is_refused_a_card(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }

    fn tell<T>(&self, answer: &Result<T, Error>) {
        let refused = matches!(answer, Err(Error::Interface));
        if refused || answer.is_ok() {
            self.refused.store(refused, Ordering::Relaxed);
        }
    }
}

fn head(h: &client::Head) -> Head {
    let field = |name: &str| h.get(name).map(str::to_owned);
    Head {
        status: h.status,
        paging_until: field("X-Paging-Until"),
        location: field("Location"),
        retry_after: field("Retry-After"),
    }
}

fn failure(e: &Error) -> Failure {
    match e {
        Error::Timeout => Failure::Timeout,
        Error::NoConnection
        | Error::Interface
        | Error::NotAdmitted
        | Error::Certificate
        | Error::NoTls
        | Error::Name(_) => Failure::NoConnection,
        _ => Failure::Unreadable,
    }
}

impl Transport for Network {
    fn http(&self, call: HttpCall, heard: Heard) -> Later<'static, HttpEnd> {
        let net = self.clone();
        let call_at = call.addr;
        Box::pin(async move {
            let Ok(url) = Url::at(Scheme::Http, call.addr.addr, &call.target) else {
                return HttpEnd::Failed(Failure::Unreadable);
            };
            let mut request = Request::new(call.method, url)
                .header("Accept", "application/json, application/sdp, */*;q=0.1")
                .limit(call.limit)
                .within(call.timeout);
            if let Some(body) = call.body {
                request = request.body("application/json", body);
            }
            let client = net.client(call_at);
            let answer = client.send_telling(request, move |_| heard()).await;
            net.tell(&answer);
            match answer {
                Ok(answer) => HttpEnd::Answer(head(&answer.head), answer.body),
                Err(Error::TooLarge(h)) => HttpEnd::TooLarge(head(&h)),
                Err(e) => HttpEnd::Failed(failure(&e)),
            }
        })
    }

    fn open(
        &self,
        addr: At,
        target: String,
        timeout: Duration,
    ) -> Later<'static, Option<Box<dyn Socket>>> {
        let net = self.clone();
        Box::pin(async move {
            let url = Url::at(Scheme::Ws, addr.addr, &target).ok()?;
            let request = Request::get(url).within(timeout);
            let opened = net.client(addr).websocket(request, &[]).await;
            net.tell(&opened);
            let opened = opened.ok()?;
            let socket: Box<dyn Socket> = Box::new(Wire::Opened {
                stream: Metered::new(opened.stream, net.large),
                rest: opened.rest,
            });
            Some(socket)
        })
    }
}

/// An open WebSocket.
enum Wire {
    /// Before its first message is asked for, with the limit of that.
    Opened {
        stream: Metered<Stream>,
        rest: Vec<u8>,
    },
    Read(Box<WebSocketStream<Metered<Stream>>>),
    Over,
}

impl Socket for Wire {
    fn next(&mut self, limit: usize) -> Later<'_, Result<String, Closed>> {
        Box::pin(async move {
            // (Dropped half way, it is not used again.)
            let mut socket = match std::mem::replace(self, Wire::Over) {
                Wire::Opened { stream, rest } => {
                    // The first message has the largest limit; a smaller
                    // one is held by `Metered`.
                    let config = WebSocketConfig::default()
                        .max_message_size(Some(limit))
                        .max_frame_size(Some(limit))
                        .read_buffer_size(CHUNK)
                        .write_buffer_size(0)
                        .max_write_buffer_size(CHUNK);
                    let role = Role::Client;
                    Box::new(
                        WebSocketStream::from_partially_read(stream, rest, role, Some(config))
                            .await,
                    )
                }
                Wire::Read(socket) => socket,
                Wire::Over => return Err(Closed::Other),
            };
            socket.get_mut().begin(limit);
            let text = message(&mut socket).await?;
            if text.len() > limit {
                return Err(Closed::TooLarge);
            }
            socket.get_mut().ended();
            *self = Wire::Read(socket);
            Ok(text)
        })
    }
}

/// The next text message.
async fn message(socket: &mut WebSocketStream<Metered<Stream>>) -> Result<String, Closed> {
    loop {
        let heard = socket.get_ref().heard;
        let read = timeout(PING_EVERY, socket.next()).await;
        match read {
            Ok(Some(Ok(Message::Text(text)))) => {
                // (The bytes are its own: this copies nothing.)
                let bytes: Vec<u8> = tungstenite::Bytes::from(text).into();
                return String::from_utf8(bytes).map_err(|_| Closed::Other);
            }
            // (Pings are answered by the library, with the next flush.)
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {
                socket.get_mut().ended_control();
                flush(socket).await?;
            }
            Ok(Some(Ok(_)) | None) => return Err(Closed::Other),
            Ok(Some(Err(e))) => {
                let too_large = matches!(e, tungstenite::Error::Capacity(_));
                return Err(if too_large || socket.get_ref().over {
                    Closed::TooLarge
                } else {
                    Closed::Other
                });
            }
            Err(_) => {
                if heard.max(socket.get_ref().heard).elapsed() >= SILENT_AFTER {
                    return Err(Closed::Other);
                }
                let ping = socket.send(Message::Ping(tungstenite::Bytes::new()));
                match timeout(PING_EVERY, ping).await {
                    Ok(Ok(())) => {}
                    _ => return Err(Closed::Other),
                }
            }
        }
    }
}

async fn flush(socket: &mut WebSocketStream<Metered<Stream>>) -> Result<(), Closed> {
    match timeout(PING_EVERY, socket.flush()).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Closed::Other),
    }
}

/// A stream that counts what one message takes, and waits for the one
/// place there is before it reads more than [`SMALL`] of it.
struct Metered<S> {
    inner: S,
    /// Read since the last message was whole. Of a chunk that ends in the
    /// next message, that part counts for the one before: at most a
    /// [`CHUNK`] too few.
    read: usize,
    limit: usize,
    /// It was longer than its limit.
    over: bool,
    heard: Instant,
    large: Arc<Semaphore>,
    waiting: Option<Pin<Box<dyn Future<Output = Option<OwnedSemaphorePermit>> + Send>>>,
    place: Option<(OwnedSemaphorePermit, Pin<Box<Sleep>>)>,
}

impl<S> Metered<S> {
    fn new(inner: S, large: Arc<Semaphore>) -> Metered<S> {
        Metered {
            inner,
            read: 0,
            limit: 0,
            over: false,
            heard: Instant::now(),
            large,
            waiting: None,
            place: None,
        }
    }

    fn begin(&mut self, limit: usize) {
        self.limit = limit;
    }

    fn ended(&mut self) {
        self.read = 0;
        self.place = None;
        self.waiting = None;
    }

    /// A ping between messages, or between the frames of one: what was read
    /// of a large one still counts.
    fn ended_control(&mut self) {
        if self.place.is_none() {
            self.read = 0;
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Metered<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = &mut *self;
        // (Frame heads and pings take a little more than the message.)
        if me.read > me.limit.saturating_add(2 * CHUNK) {
            me.over = true;
            return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
        }
        if me.read > SMALL && me.place.is_none() {
            let large = &me.large;
            let waiting = me.waiting.get_or_insert_with(|| {
                let place = Arc::clone(large).acquire_owned();
                Box::pin(async move { place.await.ok() })
            });
            let Some(place) = ready!(waiting.as_mut().poll(cx)) else {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            };
            me.waiting = None;
            me.place = Some((place, Box::pin(tokio::time::sleep(LARGE_WITHIN))));
        }
        if let Some((_, until)) = &mut me.place {
            if until.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
        }
        let before = buf.filled().len();
        ready!(Pin::new(&mut me.inner).poll_read(cx, buf))?;
        let n = buf.filled().len() - before;
        me.read += n;
        if n > 0 {
            me.heard = Instant::now();
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Metered<S> {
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
