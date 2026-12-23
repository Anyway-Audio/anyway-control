// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-12 sessions over WebSocket: each upgraded connection of a listener
//! is a session of one [`Device`].
//!
//! The listener is the program's: it applies its peer filter, reads the
//! request (`anyway_http::io::read_unchecked`, say) and hands a WebSocket request to
//! [`Ncp::upgrade`]. This module checks the path, the `Host` and the
//! `Origin` as the registry's WebSocket does (browsers do not apply CORS
//! to WebSockets, so the server must), holds its own limits on sessions
//! (they stay open, so a listener's limit on short requests does not fit
//! them) and on what waits for a controller that does not read, and pings
//! to find one that has gone.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use anyway_http::head::UncheckedRequest;
use anyway_http::head::{encode, reason, Response};
pub use anyway_http::io::Pieces;
use anyway_http::io::{write_all, WRITE_TIMEOUT};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use super::message::MAX_MESSAGE_BYTES;
use super::{Access, Device, Host, SessionId, PATH};
use crate::api::Cors;
use crate::guard;
use crate::is05::NmosError;

/// The messages that may wait for one session; one more and it is closed.
pub const MAX_WAITING_MESSAGES: usize = 64;
/// The bytes that may wait for one session. One message is always taken by
/// a session with nothing waiting (the model bounds its size).
pub const MAX_WAITING_BYTES: usize = 4 * 1024 * 1024;

/// Bytes read from the socket at a time, held by each session for as long
/// as it lives (the library's default is 128 KiB).
const READ_BUFFER_BYTES: usize = 4 * 1024;

/// How sessions are taken.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Options {
    /// Which browser pages may connect, and which of them may change
    /// anything. A controller that is no browser sends no `Origin`.
    pub cors: Cors,
    /// The names this server is asked at, beside IP addresses and
    /// `localhost` ([`guard::host_allowed`]).
    pub host_names: Vec<String>,
    /// The most sessions at once.
    pub max_sessions: usize,
    /// The most sessions at once from one address.
    pub max_per_peer: usize,
    /// How often a session is pinged. One that has said nothing for two
    /// intervals and a half is closed.
    pub ping_interval: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            cors: Cors::default(),
            host_names: Vec::new(),
            max_sessions: 16,
            max_per_peer: 4,
            ping_interval: Duration::from_secs(20),
        }
    }
}

struct Queue {
    peer: IpAddr,
    tx: mpsc::Sender<String>,
    bytes: Arc<AtomicUsize>,
}

struct Shared {
    device: Mutex<Device>,
    host: Mutex<Box<dyn Host + Send>>,
    queues: Mutex<HashMap<SessionId, Queue>>,
    closed: AtomicBool,
    seats: Mutex<HashMap<IpAddr, usize>>,
    start: Instant,
    options: Options,
}

/// The device model and its sessions. Clones share both.
#[derive(Clone)]
pub struct Ncp(Arc<Shared>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere does not stop the sessions: what is locked is a
    // set of values, each replaced whole.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A whole refusal, with the NMOS error body, that ends the connection.
fn refusal(status: u16) -> Vec<u8> {
    let mut r = Response::new(status);
    r.headers.push(("Content-Type", "application/json".into()));
    r.body = serde_json::to_vec(&NmosError::new(status, reason(status))).unwrap_or_default();
    encode(&r, true)
}

/// The bounds of a session's WebSocket. A message one byte over the
/// model's limit is answered with an error by the model; one far over ends
/// the connection. What waits to be written is at most what one session
/// may have waiting, a header and two control frames: the library's
/// default is no bound at all.
fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(READ_BUFFER_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_WAITING_BYTES + 14 + 2 * 129)
        .max_message_size(Some(2 * MAX_MESSAGE_BYTES))
        .max_frame_size(Some(2 * MAX_MESSAGE_BYTES))
}

/// How often what the program told is looked at for its age.
const EXPIRE_EVERY: Duration = Duration::from_millis(500);
/// The least time between two notes of one session ([`Host::note`]).
const NOTE_EVERY: Duration = Duration::from_secs(10);

/// A session's place, given back when it is dropped.
struct Seat<'a> {
    shared: &'a Shared,
    peer: IpAddr,
}

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        let mut seats = lock(&self.shared.seats);
        if let Some(n) = seats.get_mut(&self.peer) {
            *n -= 1;
            if *n == 0 {
                seats.remove(&self.peer);
            }
        }
    }
}

/// A session of the model, ended when it is dropped: also when the task
/// that serves it is.
struct Session<'a> {
    shared: &'a Shared,
    id: SessionId,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let mut device = lock(&self.shared.device);
        lock(&self.shared.queues).remove(&self.id);
        device.disconnect(self.id);
        self.shared.deliver(&mut device);
    }
}

impl Shared {
    /// Hands what the model has to say to the sessions' queues. Called
    /// with the model locked, so that each session's messages keep their
    /// order. A session that cannot take its message is dropped from the
    /// queues; its task then closes it.
    fn deliver(&self, device: &mut Device) {
        let out = device.take_outgoing();
        if out.is_empty() {
            return;
        }
        let mut queues = lock(&self.queues);
        for (session, text) in out {
            let Some(q) = queues.get(&session) else {
                continue;
            };
            let len = text.len();
            let waiting = q.bytes.load(Ordering::Relaxed);
            let fits = waiting == 0 || waiting + len <= MAX_WAITING_BYTES;
            // Counted before it is sent: the receiver takes it away.
            q.bytes.fetch_add(len, Ordering::Relaxed);
            if !fits || q.tx.try_send(text).is_err() {
                queues.remove(&session);
            }
        }
    }

    fn seat(&self, peer: IpAddr) -> Option<Seat<'_>> {
        let peer = peer.to_canonical();
        let mut seats = lock(&self.seats);
        let all: usize = seats.values().sum();
        let mine = seats.get(&peer).copied().unwrap_or(0);
        if self.closed.load(Ordering::SeqCst) || mine >= self.options.max_per_peer {
            return None;
        }
        if all >= self.options.max_sessions && !self.make_room(mine, all) {
            return None;
        }
        seats.insert(peer, mine + 1);
        Some(Seat { shared: self, peer })
    }

    /// With every place taken: ends the oldest session of the address that
    /// has the most, for a newcomer whose own address would still have
    /// fewer. So a few addresses cannot keep every other one out. False
    /// when there is no such session.
    fn make_room(&self, mine: usize, all: usize) -> bool {
        // Sessions being ended still have their seats, for a few seconds.
        if all >= 2 * self.options.max_sessions {
            return false;
        }
        let mut queues = lock(&self.queues);
        let mut held: HashMap<IpAddr, (usize, SessionId)> = HashMap::new();
        for (id, q) in queues.iter() {
            let e = held.entry(q.peer).or_insert((0, *id));
            e.0 += 1;
            e.1 = e.1.min(*id);
        }
        let Some((most, oldest)) = held.into_values().max_by_key(|h| h.0) else {
            return false;
        };
        mine + 1 < most && queues.remove(&oldest).is_some()
    }

    /// The status to refuse a request with, or what its session may do.
    fn check(&self, request: &UncheckedRequest, access: Access) -> Result<Access, u16> {
        let path = request.target.split('?').next().unwrap_or("");
        if path.strip_suffix('/').unwrap_or(path) != PATH {
            return Err(404);
        }
        let host_ok = request
            .host
            .as_deref()
            .is_some_and(|h| guard::host_allowed(h, &self.options.host_names));
        if !host_ok {
            return Err(403);
        }
        let access = match request.origin.as_deref() {
            None => access,
            Some(o) if self.options.cors.allows_write(o) => access,
            // A page that may read may look, whoever its peer is.
            Some(_) if matches!(self.options.cors, Cors::AnyRead(_)) => Access::Read,
            Some(_) => return Err(403),
        };
        if request.method != "GET" {
            return Err(405);
        }
        if request.websocket_key.is_none() {
            return Err(426);
        }
        Ok(access)
    }
}

impl Ncp {
    /// Sessions of `device`. `host` keeps what a controller sets
    /// ([`Host`]); it is called on the runtime's threads, so it must not
    /// block for long.
    pub fn new(device: Device, host: Box<dyn Host + Send>, options: Options) -> Ncp {
        Ncp(Arc::new(Shared {
            device: Mutex::new(device),
            host: Mutex::new(host),
            queues: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            seats: Mutex::new(HashMap::new()),
            start: Instant::now(),
            options,
        }))
    }

    /// Reads or changes the model, at the monotonic time given to
    /// `change`, and tells the sessions what changed. Not async, and never
    /// waits for a session.
    pub fn with_device<R>(&self, change: impl FnOnce(&mut Device, Duration) -> R) -> R {
        let mut device = lock(&self.0.device);
        let r = change(&mut device, self.0.start.elapsed());
        self.0.deliver(&mut device);
        r
    }

    /// Ends every session, and refuses new ones (503) from now on: for a
    /// program that stops what it tells the model, so that nobody goes on
    /// reading what was true before.
    pub fn close(&self) {
        // Set before the queues are cleared: a session looks at it once its
        // queue is in.
        self.0.closed.store(true, Ordering::SeqCst);
        lock(&self.0.queues).clear();
    }

    /// The sessions open now.
    pub fn sessions(&self) -> usize {
        lock(&self.0.seats).values().sum()
    }

    /// Whether a request is for this endpoint, whatever its method and
    /// headers.
    pub fn is_for(target: &str) -> bool {
        let path = target.split('?').next().unwrap_or("");
        path.strip_suffix('/').unwrap_or(path) == PATH
    }

    /// Takes a request read from `stream`: refuses it (404, 405, 403, 426,
    /// 503) or upgrades it and serves the session until either side ends
    /// it. `access` is what the program lets this peer do; a browser page
    /// that may only read gets [`Access::Read`] whatever it says.
    pub async fn upgrade<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut stream: S,
        request: &UncheckedRequest,
        peer: IpAddr,
        access: Access,
    ) {
        let shared = &*self.0;
        let taken = shared
            .check(request, access)
            .and_then(|a| shared.seat(peer).map(|s| (a, s)).ok_or(503));
        let (access, _seat) = match taken {
            Ok(t) => t,
            Err(status) => {
                let _ = write_all(&mut stream, &refusal(status)).await;
                return;
            }
        };
        let key = request.websocket_key.as_deref().unwrap_or_default();
        let accept = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            derive_accept_key(key.as_bytes())
        );
        if !write_all(&mut stream, accept.as_bytes()).await {
            return;
        }
        let ws =
            WebSocketStream::from_raw_socket(stream, Role::Server, Some(websocket_config())).await;
        shared.serve(ws, peer, access).await;
    }
}

impl Shared {
    async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut ws: WebSocketStream<S>,
        peer: IpAddr,
        access: Access,
    ) {
        let (tx, mut rx) = mpsc::channel::<String>(MAX_WAITING_MESSAGES);
        let waiting = Arc::new(AtomicUsize::new(0));
        let session = {
            let mut device = lock(&self.device);
            let id = device.connect();
            let bytes = waiting.clone();
            let peer = peer.to_canonical();
            let mut queues = lock(&self.queues);
            // Closed since its seat was taken: no queue, so it ends below.
            if !self.closed.load(Ordering::SeqCst) {
                queues.insert(id, Queue { peer, tx, bytes });
            }
            drop(queues);
            Session { shared: self, id }
        };
        let every = self.options.ping_interval;
        let mut ping = tokio::time::interval(every);
        ping.tick().await;
        let mut heard = tokio::time::Instant::now();
        let mut expire = tokio::time::interval(EXPIRE_EVERY);
        expire.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // When this session's last note was made, and those left out since.
        let (mut noted, mut unsaid) = (None::<Instant>, 0usize);
        loop {
            tokio::select! {
                text = rx.recv() => {
                    let Some(text) = text else {
                        // Dropped for falling behind.
                        let _ = tokio::time::timeout(WRITE_TIMEOUT, ws.close(None)).await;
                        break;
                    };
                    let len = text.len();
                    let sent = tokio::time::timeout(WRITE_TIMEOUT, ws.send(Message::text(text))).await;
                    waiting.fetch_sub(len, Ordering::Relaxed);
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
                message = ws.next() => {
                    let text = match message {
                        Some(Ok(Message::Text(t))) => t,
                        // IS-12 is JSON text: refused by the model's reader.
                        Some(Ok(Message::Binary(_))) => "".into(),
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                        // The library queues the answer to a ping. It is
                        // written before anything more is read: a client
                        // that sends pings and never reads would queue one
                        // for each. One that takes no bytes is closed.
                        Some(Ok(Message::Ping(_))) => {
                            heard = tokio::time::Instant::now();
                            if !matches!(tokio::time::timeout(WRITE_TIMEOUT, ws.flush()).await, Ok(Ok(()))) {
                                break;
                            }
                            continue;
                        }
                        Some(Ok(_)) => {
                            heard = tokio::time::Instant::now();
                            continue;
                        }
                    };
                    heard = tokio::time::Instant::now();
                    let mut device = lock(&self.device);
                    let mut host = lock(&self.host);
                    device.expire(self.start.elapsed());
                    device.receive(session.id, text.as_str(), access, &mut **host);
                    let notes = device.take_notes();
                    self.deliver(&mut device);
                    drop(device);
                    for note in notes {
                        if noted.is_some_and(|t| t.elapsed() < NOTE_EVERY) {
                            unsaid += 1;
                            continue;
                        }
                        noted = Some(Instant::now());
                        match std::mem::take(&mut unsaid) {
                            0 => host.note(peer, &note),
                            n => host.note(peer, &format!("{note} (and {n} changes before it)")),
                        }
                    }
                }
                _ = expire.tick() => {
                    let mut device = lock(&self.device);
                    device.expire(self.start.elapsed());
                    self.deliver(&mut device);
                }
                _ = ping.tick() => {
                    if heard.elapsed() > every * 2 + every / 2 {
                        break;
                    }
                    let sent = tokio::time::timeout(WRITE_TIMEOUT, ws.send(Message::Ping(Vec::new().into()))).await;
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
            }
        }
    }
}
