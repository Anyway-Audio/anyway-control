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

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};

pub use anyway_http::head::UncheckedRequest;
use anyway_http::head::{encode, reason, Response};
pub use anyway_http::io::Pieces;
use anyway_http::io::{write_all, WRITE_TIMEOUT};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;

use super::device::MAX_RESPONSE_BYTES;
use super::message::MAX_MESSAGE_BYTES;
use super::{Access, Device, Host, SessionId, PATH};
use crate::api::Cors;
use crate::guard;
use crate::is05::NmosError;

/// The messages that may wait for one session; one more and it is closed.
pub const MAX_WAITING_MESSAGES: usize = 64;
/// The bytes that may wait for one session, unless [`Options`] says
/// otherwise.
pub const MAX_WAITING_BYTES: usize = 4 * 1024 * 1024;
/// The bytes that may wait for all sessions together, unless [`Options`]
/// says otherwise.
pub const MAX_WAITING_TOTAL: usize = 12 * 1024 * 1024;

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
    /// The bytes that may wait for one session, the message being written
    /// included. One more message and it is closed; but a session with
    /// nothing waiting is given its message whatever its size, within
    /// `max_waiting_total`.
    pub max_waiting_bytes: usize,
    /// The bytes that may wait for all sessions together, a limit that is
    /// never passed. For a message that would, the session with the most
    /// waiting is closed, and the next.
    pub max_waiting_total: usize,
    /// The bytes of results in one answer; what a message asks past it is
    /// answered `BufferOverflow` ([`Device::set_max_response`]).
    pub max_response_bytes: usize,
    /// The longest message taken from a controller
    /// ([`Device::set_max_message`]).
    pub max_message_bytes: usize,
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
            max_waiting_bytes: MAX_WAITING_BYTES,
            max_waiting_total: MAX_WAITING_TOTAL,
            max_response_bytes: MAX_RESPONSE_BYTES,
            max_message_bytes: MAX_MESSAGE_BYTES,
            ping_interval: Duration::from_secs(20),
        }
    }
}

/// Why the server ended a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Too much waited for it.
    Behind,
    /// Too much waited for all, and the most of it for this one.
    Full,
    /// Its place went to a controller of another address.
    Place,
    /// More than [`MAX_CONTROL_FRAMES`] pings and pongs in a second.
    Flood,
    /// A message past what the WebSocket takes.
    TooLong,
    /// The program stops.
    Stopped,
}

impl End {
    /// The close code (RFC 6455 section 7.4.1; 1013, try again later, is
    /// registered with IANA) and the reason, for the controller.
    fn close(self) -> CloseFrame {
        let (code, reason) = match self {
            End::Behind => (1008, "too much was waiting to be read"),
            End::Full => (1013, "no room for what waits for all controllers"),
            End::Place => (1013, "the place went to another controller"),
            End::Flood => (1008, "too many pings and pongs"),
            End::TooLong => (1009, "the message is too long"),
            End::Stopped => (1001, "the device stops"),
        };
        CloseFrame {
            code: code.into(),
            reason: reason.into(),
        }
    }

    /// The same for the program's own record; none for its own stop.
    fn note(self, bytes: usize) -> Option<String> {
        let why = match self {
            End::Behind => "it does not read what it is sent",
            End::Full => "too much waited for all controllers, and the most for this one",
            End::Place => "every place was taken, and its address had the most",
            End::Flood => "too many pings and pongs",
            End::TooLong => "it sent a message that is too long",
            End::Stopped => return None,
        };
        Some(format!(
            "a status session was closed: {why} ({bytes} bytes waiting)"
        ))
    }
}

/// How the server ended a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ended {
    why: End,
    /// The bytes that had waited for it.
    bytes: usize,
    /// In the middle of a message: no reason can follow it.
    midway: bool,
}

/// What the task of a session is told, apart from its messages.
#[derive(Default)]
struct Signal {
    /// There are messages.
    wake: Notify,
    /// The server ended the session.
    gone: Notify,
    end: OnceLock<Ended>,
}

/// What waits for one session. Dropped, its messages are gone at once,
/// whatever its task is doing.
struct Queue {
    peer: IpAddr,
    /// The first is the one being written: it stays here until it is, so
    /// that it goes with the rest when the session is ended.
    messages: VecDeque<Waiting>,
    /// The bytes of the texts in `messages`.
    bytes: usize,
    /// Whether nothing waited when the last message came, or the first of
    /// those it goes on with.
    was_empty: bool,
    signal: Arc<Signal>,
}

/// A message that waits, as the frame to write.
struct Waiting {
    frame: Vec<u8>,
    /// The length of its text.
    text: usize,
    /// The bytes of `frame` that are written.
    written: usize,
}

/// The queues of the sessions, and the bytes in all of them.
#[derive(Default)]
struct Queues {
    of: HashMap<SessionId, Queue>,
    bytes: usize,
}

impl Queues {
    /// Ends a session for `why`; false if it is gone already.
    fn end(&mut self, id: SessionId, why: End) -> bool {
        let Some(q) = self.of.remove(&id) else {
            return false;
        };
        self.bytes -= q.bytes;
        let _ = q.signal.end.set(Ended {
            why,
            bytes: q.bytes,
            midway: q.messages.front().is_some_and(|m| m.written > 0),
        });
        q.signal.gone.notify_one();
        true
    }

    /// Takes a message for a session, within the limits. One that `goes_on`
    /// with the notifications of the last is taken as that one was: all that
    /// changed at once counts as one message for the session's own limits.
    fn push(&mut self, id: SessionId, text: String, goes_on: bool, options: &Options) {
        let len = text.len();
        let Some(q) = self.of.get_mut(&id) else {
            return;
        };
        if !goes_on {
            q.was_empty = q.messages.is_empty();
        }
        if !q.was_empty
            && (q.messages.len() >= MAX_WAITING_MESSAGES
                || q.bytes + len > options.max_waiting_bytes)
        {
            self.end(id, End::Behind);
            return;
        }
        while self.bytes + len > options.max_waiting_total {
            let most = self.of.iter().max_by_key(|(_, q)| q.bytes);
            // Nothing waits for anybody: the message alone is too large.
            let fullest = most.filter(|(_, q)| q.bytes > 0).map_or(id, |(i, _)| *i);
            self.end(fullest, End::Full);
            if fullest == id {
                return;
            }
        }
        if let Some(q) = self.of.get_mut(&id) {
            q.bytes += len;
            self.bytes += len;
            q.messages.push_back(Waiting {
                frame: text_frame(&text),
                text: len,
                written: 0,
            });
            q.signal.wake.notify_one();
        }
    }

    /// Writes the first message of a session, from where it waits: none if
    /// the session is ended, before or meanwhile.
    fn poll_write<S: AsyncWrite + Unpin>(
        &mut self,
        id: SessionId,
        stream: &mut S,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::io::Result<()>>> {
        let Some(q) = self.of.get_mut(&id) else {
            return Poll::Ready(None);
        };
        let Some(first) = q.messages.front_mut() else {
            return Poll::Ready(Some(Ok(())));
        };
        let mut stream = Pin::new(stream);
        while first.written < first.frame.len() {
            match ready!(stream
                .as_mut()
                .poll_write(cx, &first.frame[first.written..]))
            {
                Ok(0) => return Poll::Ready(Some(Err(std::io::ErrorKind::WriteZero.into()))),
                Ok(n) => first.written += n,
                Err(e) => return Poll::Ready(Some(Err(e))),
            }
        }
        if let Err(e) = ready!(stream.poll_flush(cx)) {
            return Poll::Ready(Some(Err(e)));
        }
        self.written(id);
        Poll::Ready(Some(Ok(())))
    }

    /// Lets go of the first message of a session.
    fn written(&mut self, id: SessionId) {
        let Some(q) = self.of.get_mut(&id) else {
            return;
        };
        if let Some(first) = q.messages.pop_front() {
            q.bytes -= first.text;
            self.bytes -= first.text;
        }
        if !q.messages.is_empty() {
            // The next one gets a turn of its own, beside what comes in.
            q.signal.wake.notify_one();
        }
    }
}

struct Shared {
    device: Mutex<Device>,
    host: Mutex<Box<dyn Host + Send>>,
    queues: Mutex<Queues>,
    closed: AtomicBool,
    seats: Mutex<HashMap<IpAddr, usize>>,
    notes: Mutex<Notes>,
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
/// the connection. The library writes only control frames; the messages go
/// out from the queue ([`Queues::poll_write`]), when nothing of the
/// library's waits: each control frame is flushed before anything else is
/// done.
fn websocket_config(options: &Options) -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(READ_BUFFER_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(1024)
        .max_message_size(Some(options.max_message_bytes.saturating_add(OVER_BYTES)))
        .max_frame_size(Some(options.max_message_bytes.saturating_add(OVER_BYTES)))
}

/// A text message as one frame (RFC 6455 section 5.2), header and text
/// together: written apart, the text would wait for the peer to confirm the
/// header, 40 ms, on a socket without `TCP_NODELAY`.
fn text_frame(text: &str) -> Vec<u8> {
    let len = text.len();
    // No room to spare: what is counted is what is held.
    let mut frame = Vec::with_capacity(len + 10);
    frame.push(0x81);
    match (u8::try_from(len), u16::try_from(len)) {
        (Ok(n @ ..=125), _) => frame.push(n),
        (_, Ok(n)) => {
            frame.push(126);
            frame.extend(n.to_be_bytes());
        }
        _ => {
            frame.push(127);
            frame.extend((len as u64).to_be_bytes());
        }
    }
    frame.extend(text.as_bytes());
    frame
}

/// Ends a connection so that what was written last arrives: says that no more
/// comes, then waits for the peer to close, within [`LINGER`] and
/// [`LINGER_BYTES`]. Holds nothing of what it reads.
async fn goodbye<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S) {
    let _ = tokio::time::timeout(LINGER, async {
        if stream.shutdown().await.is_err() {
            return;
        }
        let mut sink = [0; 1024];
        let mut left = LINGER_BYTES;
        while left > 0 {
            match stream.read(&mut sink).await {
                Ok(0) | Err(_) => return,
                Ok(n) => left = left.saturating_sub(n),
            }
        }
    })
    .await;
}

/// How far over [`Options::max_message_bytes`] a message is still read, to
/// be answered with an error.
const OVER_BYTES: usize = 1024;
/// How long the reason of a close may take to write.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a session that has ended waits for its peer to close, and the
/// most it reads (and drops) of what the peer still sends: with bytes unread
/// the system resets the connection, and on Windows the peer then loses what
/// it had not read yet, the reason.
const LINGER: Duration = Duration::from_secs(1);
const LINGER_BYTES: usize = 1024 * 1024;
/// How often what the program told is looked at for its age.
const EXPIRE_EVERY: Duration = Duration::from_millis(500);
/// How long after one note of an address ([`Host::note`]) the next of the
/// same sort ([`About`]) may come, however many sessions it opens: longer
/// each time, so that a controller that tries for days does not fill the
/// program's record. From the start again after [`NOTE_QUIET`] without any.
const NOTE_AFTER: [Duration; 4] = [
    Duration::from_secs(10),
    Duration::from_secs(60),
    Duration::from_secs(600),
    Duration::from_secs(3600),
];
const NOTE_QUIET: Duration = Duration::from_secs(3600);
/// The notes of one sort in the first of [`NOTE_AFTER`], from all addresses.
/// The sorts apart, so that a flood of one does not leave a reset unsaid.
const NOTES_IN_ALL: usize = 6;
/// The addresses and sorts remembered; the one longest quiet goes first.
const NOTES_KEPT: usize = 256;
/// More pings and pongs than this in a second end a session.
const MAX_CONTROL_FRAMES: u32 = 1000;
/// The places kept for controllers on this computer (loopback), of a table
/// of 8 or more; of a smaller one a quarter.
const LOCAL_PLACES: usize = 2;

/// What a note is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum About {
    Setting,
    Reset,
    /// A session closed or refused for a limit.
    Limit,
}

impl About {
    /// The longest of [`NOTE_AFTER`] this waits. A reset takes a fault from
    /// everybody's sight, so it is never left unsaid for long.
    fn longest(self) -> usize {
        match self {
            About::Reset => 1,
            About::Setting | About::Limit => NOTE_AFTER.len() - 1,
        }
    }
}

/// The last note of an address of one sort.
struct Noted {
    peer: IpAddr,
    about: About,
    at: Instant,
    /// Which of [`NOTE_AFTER`] the next one waits.
    step: usize,
    /// When there was last something to note, said or not.
    tried: Instant,
}

/// Which notes were made of late, to hold back a flood of them.
#[derive(Default)]
struct Notes {
    /// At most [`NOTES_KEPT`].
    of: Vec<Noted>,
    /// Those held back since the last one made.
    unsaid: usize,
}

impl Notes {
    /// Whether a note of `peer` may be made at `now`; then how many were
    /// held back before it.
    fn admit(&mut self, peer: IpAddr, about: About, now: Instant) -> Option<usize> {
        let since = |at: Instant| now.saturating_duration_since(at);
        self.of.retain(|n| since(n.tried) < NOTE_QUIET);
        let of_late = (self.of.iter())
            .filter(|n| n.about == about && since(n.at) < NOTE_AFTER[0])
            .count();
        let mine = (self.of.iter_mut()).find(|n| (n.peer, n.about) == (peer, about));
        let early = match mine {
            Some(n) => {
                n.tried = now;
                let early = of_late >= NOTES_IN_ALL || since(n.at) < NOTE_AFTER[n.step];
                if !early {
                    n.at = now;
                    n.step = (n.step + 1).min(about.longest());
                }
                early
            }
            None if of_late >= NOTES_IN_ALL => true,
            None => {
                if self.of.len() >= NOTES_KEPT {
                    let quiet = (self.of.iter().enumerate()).min_by_key(|(_, n)| n.tried);
                    if let Some((i, _)) = quiet {
                        self.of.swap_remove(i);
                    }
                }
                self.of.push(Noted {
                    peer,
                    about,
                    at: now,
                    step: 0,
                    tried: now,
                });
                false
            }
        };
        if early {
            self.unsaid += 1;
            return None;
        }
        Some(std::mem::take(&mut self.unsaid))
    }
}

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
        // Not `end`: nobody is left to be told.
        let mut queues = lock(&self.shared.queues);
        if let Some(q) = queues.of.remove(&self.id) {
            queues.bytes -= q.bytes;
        }
        drop(queues);
        device.disconnect(self.id);
        self.shared.deliver(&mut device);
    }
}

impl Shared {
    /// Hands what the model has to say to the sessions' queues. Called
    /// with the model locked, so that each session's messages keep their
    /// order. A session that cannot take its message is ended; its task
    /// then closes it.
    fn deliver(&self, device: &mut Device) {
        let mut queues = lock(&self.queues);
        device.each_outgoing(|session, text, goes_on| {
            queues.push(session, text, goes_on, &self.options);
        });
    }

    fn seat(&self, peer: IpAddr) -> Option<Seat<'_>> {
        let peer = peer.to_canonical();
        let mut seats = lock(&self.seats);
        // The last places are for this computer only: others count among
        // themselves, up to the rest.
        let local = peer.is_loopback();
        let all: usize = (seats.iter())
            .filter(|(ip, _)| local || !ip.is_loopback())
            .map(|(_, n)| n)
            .sum();
        let most = self.options.max_sessions;
        let limit = if local {
            most
        } else {
            most - LOCAL_PLACES.min(most / 4)
        };
        let mine = seats.get(&peer).copied().unwrap_or(0);
        if self.closed.load(Ordering::SeqCst) || mine >= self.options.max_per_peer {
            return None;
        }
        if all >= limit && !(all < 2 * limit && self.make_room(mine, local)) {
            return None;
        }
        seats.insert(peer, mine + 1);
        Some(Seat { shared: self, peer })
    }

    /// With every place taken: ends the oldest session of the address that
    /// has the most, for a newcomer whose own address would still have
    /// fewer. So a few addresses cannot keep every other one out. False
    /// when there is no such session.
    /// Sessions being ended keep their seats for a few seconds, so more
    /// than the limit may be there for so long, and never twice as many.
    fn make_room(&self, mine: usize, local: bool) -> bool {
        let mut queues = lock(&self.queues);
        let mut held: HashMap<IpAddr, (usize, SessionId)> = HashMap::new();
        for (id, q) in (queues.of)
            .iter()
            .filter(|(_, q)| local || !q.peer.is_loopback())
        {
            let e = held.entry(q.peer).or_insert((0, *id));
            e.0 += 1;
            e.1 = e.1.min(*id);
        }
        let Some((most, oldest)) = held.into_values().max_by_key(|h| h.0) else {
            return false;
        };
        mine + 1 < most && queues.end(oldest, End::Place)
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
    pub fn new(mut device: Device, host: Box<dyn Host + Send>, options: Options) -> Ncp {
        device.set_max_response(options.max_response_bytes);
        device.set_max_message(options.max_message_bytes);
        Ncp(Arc::new(Shared {
            device: Mutex::new(device),
            host: Mutex::new(host),
            queues: Mutex::default(),
            closed: AtomicBool::new(false),
            seats: Mutex::new(HashMap::new()),
            notes: Mutex::default(),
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
        let mut queues = lock(&self.0.queues);
        let all: Vec<SessionId> = queues.of.keys().copied().collect();
        for id in all {
            queues.end(id, End::Stopped);
        }
    }

    /// The bytes that wait for the sessions, those being written included:
    /// never more than [`Options::max_waiting_total`].
    pub fn waiting_bytes(&self) -> usize {
        lock(&self.0.queues).bytes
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
    ///
    /// Set `TCP_NODELAY` on a socket before it is given here: without it the
    /// end of a long answer, and a message right after another, can wait for
    /// the peer to confirm what went before (40 ms and more). The session's
    /// queue is locked while `stream` is written to, so its `poll_write` must
    /// not call this [`Ncp`].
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
                if status == 503 && !shared.closed.load(Ordering::SeqCst) {
                    let what = format!(
                        "a status session was refused: {} are open, of {}, {} from one address",
                        self.sessions(),
                        shared.options.max_sessions,
                        shared.options.max_per_peer,
                    );
                    shared.note(peer, About::Limit, &what);
                }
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
        let ws = WebSocketStream::from_raw_socket(
            stream,
            Role::Server,
            Some(websocket_config(&shared.options)),
        )
        .await;
        shared.serve(ws, peer, access).await;
    }
}

impl Shared {
    /// Hands the program a note, unless there were too many of late. Not
    /// with the host locked.
    fn note(&self, peer: IpAddr, about: About, what: &str) {
        let peer = peer.to_canonical();
        // Let go before the host is locked.
        let admitted = lock(&self.notes).admit(peer, about, Instant::now());
        match admitted {
            None => {}
            Some(0) => lock(&self.host).note(peer, what),
            Some(n) => {
                lock(&self.host).note(peer, &format!("{what} (and {n} not listed before it)"))
            }
        }
    }

    async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut ws: WebSocketStream<S>,
        peer: IpAddr,
        access: Access,
    ) {
        let signal = Arc::new(Signal::default());
        let session = {
            let mut device = lock(&self.device);
            let id = device.connect();
            let queue = Queue {
                peer: peer.to_canonical(),
                messages: VecDeque::new(),
                bytes: 0,
                was_empty: true,
                signal: signal.clone(),
            };
            let mut queues = lock(&self.queues);
            queues.of.insert(id, queue);
            // Closed since its seat was taken.
            if self.closed.load(Ordering::SeqCst) {
                queues.end(id, End::Stopped);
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
        // Pings and pongs in the second that began then.
        let mut control = (Instant::now(), 0u32);
        let mut cut = false;
        // The peer said that it closes.
        let mut left = false;
        loop {
            tokio::select! {
                _ = signal.gone.notified() => break,
                _ = signal.wake.notified() => {
                    let write = poll_fn(|cx| {
                        lock(&self.queues).poll_write(session.id, ws.get_mut(), cx)
                    });
                    let sent = tokio::select! {
                        sent = tokio::time::timeout(WRITE_TIMEOUT, write) => sent,
                        _ = signal.gone.notified() => break,
                    };
                    match sent {
                        Ok(Some(Ok(()))) => {}
                        // Ended meanwhile, or the connection failed.
                        Ok(None | Some(Err(_))) => break,
                        Err(_) => {
                            lock(&self.queues).end(session.id, End::Behind);
                            cut = true;
                            break;
                        }
                    }
                }
                message = ws.next() => {
                    let text = match message {
                        Some(Ok(Message::Text(t))) => t,
                        // IS-12 is JSON text: refused by the model's reader.
                        Some(Ok(Message::Binary(_))) => "".into(),
                        Some(Err(WsError::Capacity(_))) => {
                            lock(&self.queues).end(session.id, End::TooLong);
                            break;
                        }
                        Some(Ok(Message::Close(_))) => {
                            left = true;
                            break;
                        }
                        Some(Err(_)) | None => break,
                        // The library queues the answer to a ping. It is
                        // written before anything more is read: a client
                        // that sends pings and never reads would queue one
                        // for each. One that takes no bytes is closed.
                        Some(Ok(frame @ (Message::Ping(_) | Message::Pong(_)))) => {
                            heard = tokio::time::Instant::now();
                            if control.0.elapsed() >= Duration::from_secs(1) {
                                control = (Instant::now(), 0);
                            }
                            control.1 += 1;
                            if control.1 > MAX_CONTROL_FRAMES {
                                lock(&self.queues).end(session.id, End::Flood);
                                break;
                            }
                            if frame.is_pong() {
                                continue;
                            }
                            match tokio::time::timeout(WRITE_TIMEOUT, ws.flush()).await {
                                Ok(Ok(())) => continue,
                                Ok(Err(_)) => break,
                                Err(_) => {
                                    lock(&self.queues).end(session.id, End::Behind);
                                    cut = true;
                                    break;
                                }
                            }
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
                    // Told before the message is read into memory.
                    self.deliver(&mut device);
                    device.receive(session.id, text.as_str(), access, &mut **host);
                    let notes = device.take_notes();
                    self.deliver(&mut device);
                    drop((device, host));
                    for note in notes {
                        let about = if note.reset { About::Reset } else { About::Setting };
                        self.note(peer, about, &note.text);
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
        // Nothing is made for it from here on.
        drop(session);
        let end = signal.end.get().copied();
        let said = if left {
            // The library has the answer to a close ready, and writes it
            // with the next thing it does.
            tokio::time::timeout(CLOSE_TIMEOUT, ws.flush())
                .await
                .is_ok()
        } else if let Some(end) = end.filter(|e| !cut && !e.midway) {
            let close = ws.close(Some(end.why.close()));
            matches!(tokio::time::timeout(CLOSE_TIMEOUT, close).await, Ok(Ok(())))
        } else {
            false
        };
        // Its buffers go before the wait.
        let stream = ws.into_inner();
        if let Some(what) = end.and_then(|e| e.why.note(e.bytes)) {
            self.note(peer, About::Limit, &what);
        }
        if said {
            goodbye(stream).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ncp::{Config, NoLabels};

    fn ncp(max_sessions: usize) -> Ncp {
        let options = Options {
            max_sessions,
            ..Options::default()
        };
        let device = Device::new(Config::default(), "Desk");
        Ncp::new(device, Box::new(NoLabels), options)
    }

    fn ip(last: u8) -> IpAddr {
        [192, 0, 2, last].into()
    }

    #[test]
    fn the_last_places_are_for_this_computer() {
        let ncp = ncp(16);
        let others: Vec<_> = (1..=14).map(|n| ncp.0.seat(ip(n)).unwrap()).collect();
        // One session each: nobody to take a place from.
        assert!(ncp.0.seat(ip(15)).is_none());
        let here: IpAddr = [127, 0, 0, 1].into();
        let _a = ncp.0.seat(here).unwrap();
        let _b = ncp.0.seat(here).unwrap();
        assert!(ncp.0.seat(here).is_none(), "16 in all");
        // This computer's own do not count against the others.
        drop(others);
        let others: Vec<_> = (1..=14).map(|n| ncp.0.seat(ip(n)).unwrap()).collect();
        assert_eq!(ncp.sessions(), 16);
        drop(others);
        // A table of one has a place for anybody.
        assert!(self::ncp(1).0.seat(ip(1)).is_some());
    }

    /// A stream that counts what it is offered, and takes at most `room`
    /// bytes in all.
    struct Offered {
        writes: usize,
        taken: Vec<u8>,
        room: usize,
    }

    impl AsyncWrite for Offered {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            let n = buf.len().min(self.room - self.taken.len());
            if n == 0 {
                return Poll::Pending;
            }
            self.writes += 1;
            self.taken.extend(&buf[..n]);
            Poll::Ready(Ok(n))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_message_is_one_write_of_one_frame() {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        for len in [1, 125, 126, 1019, 1020, 1021, 65_535, 65_536, 100_000] {
            let text = "x".repeat(len);
            let (mut q, _) = queues(1);
            q.push(SessionId(1), text.clone(), false, &Options::default());
            let mut to = Offered {
                writes: 0,
                taken: Vec::new(),
                room: usize::MAX,
            };
            let done = q.poll_write(SessionId(1), &mut to, &mut cx);
            assert!(matches!(done, Poll::Ready(Some(Ok(())))));
            assert_eq!((to.writes, q.bytes), (1, 0), "{len}");
            let (mut a, b) = tokio::io::duplex(200_000);
            tokio::io::AsyncWriteExt::write_all(&mut a, &to.taken)
                .await
                .unwrap();
            drop(a);
            let mut ws = WebSocketStream::from_raw_socket(b, Role::Client, None).await;
            let read = ws.next().await.unwrap().unwrap();
            assert_eq!(read, Message::text(text), "{len}");
        }
    }

    #[test]
    fn a_session_ended_in_the_middle_of_a_message_holds_nothing_of_it() {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let (mut q, signals) = queues(2);
        q.push(SessionId(1), "x".repeat(5000), false, &Options::default());
        let mut to = Offered {
            writes: 0,
            taken: Vec::new(),
            room: 1000,
        };
        assert!(q.poll_write(SessionId(1), &mut to, &mut cx).is_pending());
        // Counted whole until it is written, and gone with the session.
        assert_eq!(q.bytes, 5000);
        q.end(SessionId(1), End::Full);
        assert_eq!(q.bytes, 0);
        assert!(signals[0].end.get().unwrap().midway);
        let next = q.poll_write(SessionId(1), &mut to, &mut cx);
        assert!(matches!(next, Poll::Ready(None)));
        // Ended between two messages, it can be told why.
        q.push(SessionId(2), "x".into(), false, &Options::default());
        q.end(SessionId(2), End::Full);
        assert!(!signals[1].end.get().unwrap().midway);
    }

    /// Queues of sessions 1 to `n`, each of its own address.
    fn queues(n: u64) -> (Queues, Vec<Arc<Signal>>) {
        let mut queues = Queues::default();
        let mut signals = Vec::new();
        for i in 1..=n {
            let signal = Arc::new(Signal::default());
            signals.push(signal.clone());
            let queue = Queue {
                peer: ip(i as u8),
                messages: VecDeque::new(),
                bytes: 0,
                was_empty: true,
                signal,
            };
            queues.of.insert(SessionId(i), queue);
        }
        (queues, signals)
    }

    #[test]
    fn what_waits_for_all_has_a_limit_and_the_fullest_goes_first() {
        let options = Options {
            max_waiting_bytes: 500,
            max_waiting_total: 1000,
            ..Options::default()
        };
        let text = |n: usize| "x".repeat(n);
        let (mut q, signals) = queues(4);
        let end = |i: usize| signals[i - 1].end.get().map(|e| e.why);
        q.push(SessionId(1), text(300), false, &options);
        q.push(SessionId(2), text(400), false, &options);
        q.push(SessionId(3), text(250), false, &options);
        assert_eq!((q.bytes, q.of.len()), (950, 4));
        // No room: 2 has the most, not the one the message is for.
        q.push(SessionId(4), text(100), false, &options);
        assert_eq!((q.bytes, end(2), end(4)), (650, Some(End::Full), None));
        // Its own limit: a message more than it may have.
        q.push(SessionId(3), text(251), false, &options);
        assert_eq!((q.bytes, end(3)), (400, Some(End::Behind)));
        // Nothing waits for 4 but 100: larger than its limit, taken only
        // with nothing waiting, and counted until it is written.
        assert_eq!(q.bytes, 400);
        q.written(SessionId(4));
        q.push(SessionId(4), text(700), false, &options);
        assert_eq!((q.bytes, end(4), end(1)), (1000, None, None));
        // Larger than all there is room for: nobody else pays but in turn.
        q.push(SessionId(1), text(1), false, &options);
        assert_eq!((q.bytes, end(4)), (301, Some(End::Full)));
        let (mut q, signals) = queues(1);
        q.push(SessionId(1), text(1001), false, &options);
        assert_eq!((q.bytes, q.of.len()), (0, 0));
        assert_eq!(
            signals[0].end.get().map(|e| (e.why, e.bytes)),
            Some((End::Full, 0))
        );
        // Too many messages, however short.
        let (mut q, signals) = queues(1);
        for _ in 0..=MAX_WAITING_MESSAGES {
            q.push(SessionId(1), String::new(), false, &options);
        }
        assert_eq!(
            signals[0].end.get().map(|e| (e.why, e.bytes)),
            Some((End::Behind, 0))
        );
    }

    #[test]
    fn notifications_that_go_on_are_one_message_for_a_session_s_own_limits() {
        let options = Options {
            max_waiting_bytes: 500,
            max_waiting_total: 100_000,
            ..Options::default()
        };
        let text = || "x".repeat(400);
        let (mut q, signals) = queues(2);
        // Nothing waited: all of it is taken, however many parts.
        for i in 0..MAX_WAITING_MESSAGES + 6 {
            q.push(SessionId(1), text(), i > 0, &options);
        }
        assert_eq!(q.bytes, 400 * (MAX_WAITING_MESSAGES + 6));
        // The next is another message.
        q.push(SessionId(1), text(), false, &options);
        assert_eq!(signals[0].end.get().map(|e| e.why), Some(End::Behind));
        // Something waited: the parts are counted.
        q.push(SessionId(2), "x".into(), false, &options);
        q.push(SessionId(2), text(), false, &options);
        assert!(signals[1].end.get().is_none());
        q.push(SessionId(2), text(), true, &options);
        assert_eq!(signals[1].end.get().map(|e| e.why), Some(End::Behind));
    }

    #[test]
    fn notes_are_held_back_by_address_and_in_all() {
        let mut notes = Notes::default();
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        assert_eq!(notes.admit(ip(1), About::Setting, at(0)), Some(0));
        // 300 short sessions of one address: no line more.
        for _ in 0..300 {
            assert_eq!(notes.admit(ip(1), About::Setting, at(1)), None);
        }
        // A reset is said all the same.
        assert_eq!(notes.admit(ip(1), About::Reset, at(1)), Some(300));
        assert_eq!(notes.admit(ip(1), About::Reset, at(2)), None);
        assert_eq!(notes.admit(ip(2), About::Setting, at(2)), Some(1));
        // Many addresses: six in ten seconds.
        let said = (3..200).filter(|&n| notes.admit(ip(n), About::Setting, at(3)).is_some());
        assert_eq!(said.count(), NOTES_IN_ALL - 2);
        assert!(notes.admit(ip(1), About::Setting, at(10)).is_some());
    }

    #[test]
    fn one_that_goes_on_for_hours_is_noted_ever_less() {
        let start = Instant::now();
        let hours = |about: About, every: u64| {
            let mut notes = Notes::default();
            let tries = (0..8 * 3600).step_by(every as usize);
            tries
                .filter(|&t| {
                    let now = start + Duration::from_secs(t);
                    notes.admit(ip(1), about, now).is_some()
                })
                .count()
        };
        // At 0, 10 s, 70 s, 11 min 10 s, then each hour: 11 in 8 hours, where
        // there were 2,880.
        assert_eq!(hours(About::Limit, 1), 11);
        assert_eq!(hours(About::Setting, 10), 11);
        // A reset at least once a minute.
        assert_eq!(hours(About::Reset, 1), 481);
        // After a quiet hour from the start again.
        let mut notes = Notes::default();
        let mut at = |s: u64| {
            let now = start + Duration::from_secs(s);
            notes.admit(ip(1), About::Limit, now)
        };
        assert_eq!((at(0), at(10), at(20)), (Some(0), Some(0), None));
        assert_eq!((at(3619), at(3629)), (Some(1), None));
        assert_eq!((at(7300), at(7310)), (Some(1), Some(0)));
    }

    #[test]
    fn the_addresses_remembered_are_bounded() {
        let mut notes = Notes::default();
        let start = Instant::now();
        for n in 0..5_000u32 {
            let peer = IpAddr::from(n.to_be_bytes());
            let now = start + Duration::from_secs(u64::from(n) * 2);
            assert!(notes.admit(peer, About::Limit, now).is_some());
            assert!(notes.of.len() <= NOTES_KEPT);
        }
    }
}
