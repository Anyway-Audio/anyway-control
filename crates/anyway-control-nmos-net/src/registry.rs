// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! An IS-04 registry on a TCP listener: the Registration API and the Query
//! API of [`Registry`], the WebSocket connections of its subscriptions, and
//! the timer behind garbage collection and data Grains.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyway_control_nmos::guard;
use anyway_control_nmos::registry::{ConnectionId, Outgoing, Registry};
use anyway_http::goodbye::{Goodbye, Goodbyes};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::http::{self, ReadError};
use crate::peer::{canonical, PeerFilter};
use crate::Clock;

/// The Grains that may wait for one WebSocket connection; one more and the
/// connection is closed.
pub const MAX_WAITING_GRAINS: usize = 64;
/// The bytes of Grains that may wait for one WebSocket connection. A
/// Grain is always taken by a connection with nothing waiting (its first
/// Grain is the whole state, bounded by [`MAX_FIRST_GRAIN_BYTES`]).
pub const MAX_WAITING_BYTES: usize = 4 * 1024 * 1024;
/// The bytes of Grains that may wait for all connections together. A
/// connection whose next Grain would pass it is closed.
pub const MAX_WAITING_BYTES_TOTAL: usize = 256 * 1024 * 1024;
/// The largest first Grain (the whole state a subscription sees) a
/// connection is sent; one whose state is larger is closed. It holds a
/// full store of 64 MiB, whose Grain names each resource twice (`pre` and
/// `post`).
pub const MAX_FIRST_GRAIN_BYTES: usize = 160 * 1024 * 1024;
/// The longest message read from a WebSocket client (it has nothing to
/// say; this bounds what it can make the server hold).
pub const MAX_CLIENT_MESSAGE: usize = 4096;
/// The connections that have ended and wait for their peers to close, at
/// most, each for 1 s and outside of [`Options::max_connections`]; for one
/// more, the one that has waited longest is dropped.
const MAX_GOODBYES: usize = 64;
/// How often a WebSocket connection is pinged, so that one whose peer is
/// gone is found.
pub const PING_INTERVAL: Duration = Duration::from_secs(20);

/// How the listener is run.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Options {
    /// The peers answered.
    pub peers: PeerFilter,
    /// The most connections at once (HTTP and WebSocket together).
    pub max_connections: usize,
    /// The most connections at once from one address.
    pub max_per_peer: usize,
    /// The most connections at once from the addresses of one IPv6 /64
    /// together (link-local addresses are one /64). A host can give
    /// itself any address of its /64, so one address's limit alone would
    /// not hold it; but a LAN is normally one /64, so this is larger than
    /// one address's share.
    pub max_per_ipv6_subnet: usize,
    /// How often a WebSocket connection is sent a ping. One that has said
    /// nothing (no pong, no message) for two intervals is closed.
    pub ping_interval: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            peers: PeerFilter::default(),
            max_connections: 512,
            max_per_peer: 64,
            max_per_ipv6_subnet: 256,
            ping_interval: PING_INTERVAL,
        }
    }
}

/// What the tasks share.
struct Shared {
    registry: Mutex<Registry>,
    /// Where each WebSocket connection's Grains go.
    grains: Mutex<HashMap<ConnectionId, Queue>>,
    /// The bytes of Grains waiting for all connections.
    waiting: AtomicUsize,
    clock: Clock,
    /// Woken after each request: there may be Grains to send.
    changed: Notify,
    seats: Mutex<Seats>,
    /// The connections that have ended, until their peers close.
    goodbyes: Goodbyes,
    options: Options,
}

/// One connection's queue of Grains.
struct Queue {
    tx: mpsc::Sender<String>,
    /// The bytes waiting in it.
    bytes: Arc<AtomicUsize>,
}

/// The /64 of an IPv6 peer, which has a limit of its own; none for an
/// IPv4 peer (an IPv4-mapped address is its IPv4 address).
fn subnet_of(ip: IpAddr) -> Option<IpAddr> {
    match canonical(ip) {
        IpAddr::V6(v6) => {
            let mut s = v6.segments();
            s[4..].fill(0);
            Some(IpAddr::V6(s.into()))
        }
        IpAddr::V4(_) => None,
    }
}

/// The connections open, by address and by IPv6 /64.
#[derive(Default)]
struct Seats {
    by_address: HashMap<IpAddr, usize>,
    by_subnet: HashMap<IpAddr, usize>,
}

impl Seats {
    /// Takes a seat for `ip`, unless its address or its /64 is full.
    fn take(&mut self, ip: IpAddr, options: &Options) -> bool {
        let ip = canonical(ip);
        let subnet = subnet_of(ip);
        if self.by_address.get(&ip).copied().unwrap_or(0) >= options.max_per_peer
            || subnet.is_some_and(|s| {
                self.by_subnet.get(&s).copied().unwrap_or(0) >= options.max_per_ipv6_subnet
            })
        {
            return false;
        }
        *self.by_address.entry(ip).or_insert(0) += 1;
        if let Some(s) = subnet {
            *self.by_subnet.entry(s).or_insert(0) += 1;
        }
        true
    }

    fn leave(&mut self, ip: IpAddr) {
        let ip = canonical(ip);
        for (map, key) in [
            (&mut self.by_address, Some(ip)),
            (&mut self.by_subnet, subnet_of(ip)),
        ] {
            let Some(key) = key else { continue };
            if let Some(n) = map.get_mut(&key) {
                *n -= 1;
                if *n == 0 {
                    map.remove(&key);
                }
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere does not stop the registry: the data is a store
    // of values, each replaced whole.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// Hands Grains to their connections. One that cannot take its Grain
    /// (too many waiting, or too many bytes, for it or for all) is
    /// dropped: its task then closes it, and the client connects again
    /// for the whole state (to a new subscription, if its own was not
    /// persistent and so went with the connection).
    ///
    /// Called with the registry locked, so that Grains reach each queue in
    /// the order the registry made them, whatever thread made them.
    fn deliver(&self, out: Vec<Outgoing>) {
        let mut grains = lock(&self.grains);
        for o in out {
            let Some(q) = grains.get(&o.connection) else {
                continue;
            };
            let len = o.text.len();
            let mine = q.bytes.load(Ordering::Relaxed);
            let fits = if mine == 0 {
                len <= MAX_FIRST_GRAIN_BYTES
            } else {
                mine + len <= MAX_WAITING_BYTES
            } && self.waiting.load(Ordering::Relaxed) + len <= MAX_WAITING_BYTES_TOTAL;
            // Counted before it is sent: the receiver takes it away.
            q.bytes.fetch_add(len, Ordering::Relaxed);
            self.waiting.fetch_add(len, Ordering::Relaxed);
            if !fits || q.tx.try_send(o.text).is_err() {
                q.bytes.fetch_sub(len, Ordering::Relaxed);
                self.waiting.fetch_sub(len, Ordering::Relaxed);
                grains.remove(&o.connection);
            }
        }
    }

    /// Garbage collection and due Grains, then how long until there is
    /// more to do.
    fn pump(&self) -> Option<Duration> {
        let now = self.clock.now();
        let mut r = lock(&self.registry);
        let out = r.poll(now);
        self.deliver(out);
        let closed = r.take_closed();
        if !closed.is_empty() {
            let mut grains = lock(&self.grains);
            for c in closed {
                grains.remove(&c);
            }
        }
        r.next_deadline().map(|t| t.saturating_sub(now.mono))
    }
}

/// A running registry listener: dropping it stops nothing; use
/// [`serve`]'s future.
pub struct Handle {
    shared: Arc<Shared>,
}

impl Handle {
    /// The bytes of Grains held for the WebSocket connections: those
    /// waiting, and those being written.
    pub fn waiting_bytes(&self) -> usize {
        self.shared.waiting.load(Ordering::Relaxed)
    }

    /// The registry, to read or change it from the program.
    pub fn registry(&self) -> MutexGuard<'_, Registry> {
        lock(&self.shared.registry)
    }
}

/// Serves `registry` on `listener` until the future is dropped. Returns
/// the future and a handle to the registry.
pub fn serve(
    listener: TcpListener,
    registry: Registry,
    options: Options,
) -> (Handle, impl std::future::Future<Output = ()>) {
    let shared = Arc::new(Shared {
        registry: Mutex::new(registry),
        grains: Mutex::new(HashMap::new()),
        waiting: AtomicUsize::new(0),
        clock: Clock::start(),
        changed: Notify::new(),
        seats: Mutex::new(Seats::default()),
        goodbyes: Goodbyes::new(MAX_GOODBYES),
        options,
    });
    let handle = Handle {
        shared: shared.clone(),
    };
    (handle, run(listener, shared))
}

async fn run(listener: TcpListener, shared: Arc<Shared>) {
    let timer = {
        let shared = shared.clone();
        async move {
            loop {
                // The other tasks that are ready run first, and the
                // runtime looks at its sockets: connections whose
                // requests have arrived (the heartbeats of live Nodes
                // among them) are served before the next step of a long
                // removal. It is one turn, not a wait: a heartbeat still
                // on its way is not waited for.
                tokio::task::yield_now().await;
                let wait = shared.pump();
                match wait {
                    // More is due at once (a large Node is being removed
                    // in parts): round again, through the yield above.
                    Some(Duration::ZERO) => {}
                    Some(d) => {
                        tokio::select! {
                            _ = shared.changed.notified() => {}
                            _ = tokio::time::sleep(d) => {}
                        }
                    }
                    None => shared.changed.notified().await,
                }
            }
        }
    };
    let accept = async {
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            // Finished connections leave the set.
            while tasks.try_join_next().is_some() {}
            let Ok((stream, peer)) = listener.accept().await else {
                // Out of descriptors, say: wait, do not spin.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            if !shared.options.peers.admits(canonical(peer.ip())) {
                // Closed unanswered.
                continue;
            }
            // Those that ended while this one was waited for, too.
            while tasks.try_join_next().is_some() {}
            let ip = peer.ip();
            // Those that only wait for their peers to close hold no place.
            let open = tasks.len().saturating_sub(shared.goodbyes.waiting());
            let over = open >= shared.options.max_connections
                || !lock(&shared.seats).take(ip, &shared.options);
            if over {
                let mut stream = stream;
                tasks.spawn(async move {
                    let _ = http::write_all(&mut stream, &http::refusal(503)).await;
                });
                continue;
            }
            let shared = shared.clone();
            tasks.spawn(async move {
                // In pieces: see `http::Pieces` (Windows takes a write whole).
                let ended = connection(http::Pieces::new(stream), &shared).await;
                lock(&shared.seats).leave(ip);
                if let Some(stream) = ended {
                    shared.goodbyes.say(stream, Goodbye::default()).await;
                }
            });
        }
    };
    tokio::select! {
        _ = timer => {}
        _ = accept => {}
    }
}

/// Serves a connection until it ends. The connection, if something was said
/// last that is to arrive.
async fn connection(
    mut stream: http::Pieces<TcpStream>,
    shared: &Arc<Shared>,
) -> Option<http::Pieces<TcpStream>> {
    let mut carry = Vec::new();
    loop {
        let request = match http::read_request(&mut stream, &mut carry).await {
            Ok(r) => r,
            Err(ReadError::Closed) => return None,
            Err(ReadError::Refused(status)) => {
                let said = http::write_all(&mut stream, &http::refusal(status)).await;
                return said.then_some(stream);
            }
        };
        if let Some(key) = &request.websocket_key {
            return websocket(stream, &request, key, shared).await;
        }
        let answer = lock(&shared.registry).handle(&request.as_api(), shared.clock.now());
        shared.changed.notify_one();
        let said = http::write_all(&mut stream, &http::encode(&answer, request.close)).await;
        if !said || request.close {
            return said.then_some(stream);
        }
    }
}

/// The bounds of a subscription's WebSocket. What waits to be written is
/// at most the largest Grain, its header and two control frames; the
/// library's default is no bound at all.
fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_FIRST_GRAIN_BYTES + 14 + 2 * 129)
        .max_message_size(Some(MAX_CLIENT_MESSAGE))
        .max_frame_size(Some(MAX_CLIENT_MESSAGE))
}

/// A WebSocket request: checked as any request is (the Host; an Origin
/// must be one that may read), then upgraded and fed its subscription's
/// Grains until either side closes.
async fn websocket(
    mut stream: http::Pieces<TcpStream>,
    request: &http::Request,
    key: &str,
    shared: &Arc<Shared>,
) -> Option<http::Pieces<TcpStream>> {
    let refused = {
        let r = lock(&shared.registry);
        let config = r.config();
        let host_ok = request
            .host
            .as_deref()
            .is_some_and(|h| guard::host_allowed(h, &config.host_names));
        // Browsers do not apply CORS to WebSockets: the server must look
        // at the Origin itself. A page may connect if it may read.
        let origin_ok = request.origin.as_deref().is_none_or(|o| {
            matches!(
                config.cors,
                anyway_control_nmos::api::Cors::Any | anyway_control_nmos::api::Cors::AnyRead(_)
            ) || config.cors.allows_write(o)
        });
        if request.method != "GET" {
            Some(405)
        } else if !host_ok || !origin_ok {
            Some(403)
        } else if r.websocket_target(&request.target).is_none() {
            Some(404)
        } else {
            None
        }
    };
    if let Some(status) = refused {
        let said = http::write_all(&mut stream, &http::refusal(status)).await;
        return said.then_some(stream);
    }
    let accept = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        derive_accept_key(key.as_bytes())
    );
    if !http::write_all(&mut stream, accept.as_bytes()).await {
        return None;
    }
    let mut ws =
        WebSocketStream::from_raw_socket(stream, Role::Server, Some(websocket_config())).await;

    // The subscription may have gone between the check and here.
    let (tx, mut rx) = mpsc::channel::<String>(MAX_WAITING_GRAINS);
    let waiting = Arc::new(AtomicUsize::new(0));
    let connection = {
        let mut r = lock(&shared.registry);
        let subscription = r.websocket_target(&request.target)?;
        let (connection, out) = r.connect(subscription, shared.clock.now())?;
        // Under the registry's lock, so no Grain for this connection can
        // be made before its channel is known, and Grains keep their
        // order.
        lock(&shared.grains).insert(
            connection,
            Queue {
                tx,
                bytes: waiting.clone(),
            },
        );
        shared.deliver(out);
        connection
    };
    let every = shared.options.ping_interval;
    let mut ping = tokio::time::interval(every);
    ping.tick().await;
    let mut heard = tokio::time::Instant::now();
    // Whether the peer was told that the connection ends.
    let mut said = false;
    loop {
        tokio::select! {
            grain = rx.recv() => match grain {
                Some(text) => {
                    // Counted until it has been written: a Grain being
                    // written to a client that does not read is held in
                    // memory as much as one that waits.
                    let len = text.len();
                    let sent = tokio::time::timeout(http::WRITE_TIMEOUT, ws.send(Message::text(text))).await;
                    waiting.fetch_sub(len, Ordering::Relaxed);
                    shared.waiting.fetch_sub(len, Ordering::Relaxed);
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
                // Dropped by the registry (the subscription was deleted)
                // or for falling behind.
                None => {
                    let close = tokio::time::timeout(http::WRITE_TIMEOUT, ws.close(None)).await;
                    said = matches!(close, Ok(Ok(())));
                    break;
                }
            },
            message = ws.next() => match message {
                Some(Ok(Message::Close(_))) => {
                    // The library has the answer to it ready, and writes it
                    // with the next thing it does.
                    said = tokio::time::timeout(http::WRITE_TIMEOUT, ws.flush()).await.is_ok();
                    break;
                }
                Some(Err(_)) | None => break,
                // The library queues the answer to a ping. It is written
                // before anything more is read: a client that sends pings
                // and never reads would queue one for each, outside every
                // count here. One that takes no bytes in time is closed.
                Some(Ok(Message::Ping(_))) => {
                    heard = tokio::time::Instant::now();
                    if !matches!(tokio::time::timeout(http::WRITE_TIMEOUT, ws.flush()).await, Ok(Ok(()))) {
                        break;
                    }
                }
                // Anything else a client says is ignored, but shows that
                // it is there.
                Some(Ok(_)) => heard = tokio::time::Instant::now(),
            },
            _ = ping.tick() => {
                // No pong to the last two pings: the peer has gone
                // without closing (a cable pulled, a machine asleep).
                if heard.elapsed() > every * 2 + every / 2 {
                    break;
                }
                let sent = tokio::time::timeout(http::WRITE_TIMEOUT, ws.send(Message::Ping(Vec::new().into()))).await;
                if !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
        }
    }
    lock(&shared.grains).remove(&connection);
    // What was still waiting for it is no longer held.
    shared
        .waiting
        .fetch_sub(waiting.swap(0, Ordering::Relaxed), Ordering::Relaxed);
    lock(&shared.registry).disconnect(connection);
    said.then(|| ws.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyway_control_nmos::id::Uuid;
    use anyway_control_nmos::registry::Config;

    fn shared() -> Shared {
        Shared {
            registry: Mutex::new(Registry::new(Config::new(Uuid::new_v4([1; 16]))).unwrap()),
            grains: Mutex::new(HashMap::new()),
            waiting: AtomicUsize::new(0),
            clock: Clock::start(),
            changed: Notify::new(),
            seats: Mutex::new(Seats::default()),
            goodbyes: Goodbyes::new(1),
            options: Options::default(),
        }
    }

    fn queue(s: &Shared, n: u64, room: usize) -> (mpsc::Receiver<String>, Arc<AtomicUsize>) {
        let (tx, rx) = mpsc::channel(room);
        let bytes = Arc::new(AtomicUsize::new(0));
        lock(&s.grains).insert(
            ConnectionId(n),
            Queue {
                tx,
                bytes: bytes.clone(),
            },
        );
        (rx, bytes)
    }

    fn grain(n: u64, len: usize) -> Outgoing {
        Outgoing {
            connection: ConnectionId(n),
            text: "x".repeat(len),
        }
    }

    #[test]
    fn a_full_queue_drops_its_connection_and_counts_nothing_twice() {
        let s = shared();
        // Too many Grains.
        let (mut rx, bytes) = queue(&s, 1, 2);
        s.deliver(vec![grain(1, 10), grain(1, 10)]);
        assert_eq!(
            (
                bytes.load(Ordering::Relaxed),
                s.waiting.load(Ordering::Relaxed)
            ),
            (20, 20)
        );
        assert!(lock(&s.grains).contains_key(&ConnectionId(1)));
        s.deliver(vec![grain(1, 10)]);
        assert!(!lock(&s.grains).contains_key(&ConnectionId(1)));
        // What was queued is still there to be read, then the end.
        assert_eq!(rx.try_recv().unwrap().len(), 10);
        assert_eq!(rx.try_recv().unwrap().len(), 10);
        assert!(rx.try_recv().is_err());
        assert_eq!(s.waiting.load(Ordering::Relaxed), 20);

        // The first Grain (the whole state) has a bound of its own.
        let s = shared();
        let (_rx, bytes) = queue(&s, 5, 8);
        s.deliver(vec![grain(5, MAX_FIRST_GRAIN_BYTES + 1)]);
        assert!(!lock(&s.grains).contains_key(&ConnectionId(5)));
        assert_eq!(
            (
                bytes.load(Ordering::Relaxed),
                s.waiting.load(Ordering::Relaxed)
            ),
            (0, 0)
        );

        // Too many bytes for one connection; the first Grain may be
        // larger than what may wait after it.
        let s = shared();
        let (_rx, bytes) = queue(&s, 2, 8);
        s.deliver(vec![grain(2, MAX_WAITING_BYTES + 1)]);
        assert!(lock(&s.grains).contains_key(&ConnectionId(2)));
        s.deliver(vec![grain(2, 1)]);
        assert!(!lock(&s.grains).contains_key(&ConnectionId(2)));
        assert_eq!(bytes.load(Ordering::Relaxed), MAX_WAITING_BYTES + 1);

        // Too many bytes for all connections together.
        let s = shared();
        s.waiting
            .store(MAX_WAITING_BYTES_TOTAL - 5, Ordering::Relaxed);
        let (_rx3, _) = queue(&s, 3, 8);
        let (_rx4, _) = queue(&s, 4, 8);
        s.deliver(vec![grain(3, 5), grain(4, 1)]);
        assert!(lock(&s.grains).contains_key(&ConnectionId(3)));
        assert!(!lock(&s.grains).contains_key(&ConnectionId(4)));
        assert_eq!(s.waiting.load(Ordering::Relaxed), MAX_WAITING_BYTES_TOTAL);
        // A Grain for a connection that has gone is nobody's.
        s.deliver(vec![grain(9, 5)]);
    }

    #[test]
    fn an_address_has_its_seats_and_an_ipv6_subnet_a_larger_share() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let options = Options {
            max_per_peer: 2,
            max_per_ipv6_subnet: 5,
            ..Options::default()
        };
        let mut seats = Seats::default();
        // One address: its two, whatever the family.
        for a in ["192.0.2.7", "2001:db8:1:2::1"] {
            assert!(seats.take(ip(a), &options) && seats.take(ip(a), &options));
            assert!(!seats.take(ip(a), &options), "{a}");
        }
        // Its neighbours on the same /64 are not held to its share: a LAN
        // is one /64, link-local addresses too.
        assert!(seats.take(ip("2001:db8:1:2::2"), &options));
        assert!(seats.take(ip("2001:db8:1:2::2"), &options));
        assert!(seats.take(ip("2001:db8:1:2::3"), &options));
        // But the /64 together holds five: a host that gives itself new
        // addresses cannot take every seat.
        assert!(!seats.take(ip("2001:db8:1:2::4"), &options));
        assert!(!seats.take(ip("2001:db8:1:2:ffff:ffff:ffff:ffff"), &options));
        // Another /64 is another; IPv4 is in none, mapped or not.
        assert!(seats.take(ip("2001:db8:1:3::1"), &options));
        assert!(seats.take(ip("192.0.2.8"), &options));
        assert!(!seats.take(ip("::ffff:192.0.2.7"), &options));
        assert_eq!(subnet_of(ip("::ffff:192.0.2.7")), None);
        assert_eq!(
            subnet_of(ip("2001:db8:9:9::1")),
            subnet_of(ip("2001:db8:9:9:ffff::2"))
        );
        // A seat left is free again, and nothing is kept for nobody.
        seats.leave(ip("2001:db8:1:2::3"));
        assert!(seats.take(ip("2001:db8:1:2::4"), &options));
        for a in ["192.0.2.7", "192.0.2.7", "192.0.2.8"] {
            seats.leave(ip(a));
        }
        assert!(seats.by_address.keys().all(|k| matches!(k, IpAddr::V6(_))));
    }
}
