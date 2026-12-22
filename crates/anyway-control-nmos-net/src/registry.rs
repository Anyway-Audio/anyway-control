// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! An IS-04 registry on a TCP listener: the Registration API and the Query
//! API of [`Registry`], the WebSocket connections of its subscriptions, and
//! the timer behind garbage collection and data Grains.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyway_control_nmos::guard;
use anyway_control_nmos::registry::{ConnectionId, Outgoing, Registry};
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
/// Grain is the whole state, whatever its size).
pub const MAX_WAITING_BYTES: usize = 4 * 1024 * 1024;
/// The bytes of Grains that may wait for all connections together. A
/// connection whose next Grain would pass it is closed.
pub const MAX_WAITING_BYTES_TOTAL: usize = 256 * 1024 * 1024;
/// The longest message read from a WebSocket client (it has nothing to
/// say; this bounds what it can make the server hold).
pub const MAX_CLIENT_MESSAGE: usize = 4096;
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
    /// The most connections at once from one address (IPv4) or one /64
    /// (IPv6: a host has a whole /64 of addresses to connect from).
    pub max_per_peer: usize,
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
    per_peer: Mutex<HashMap<IpAddr, usize>>,
    options: Options,
}

/// One connection's queue of Grains.
struct Queue {
    tx: mpsc::Sender<String>,
    /// The bytes waiting in it.
    bytes: Arc<AtomicUsize>,
}

/// The address a peer is counted under: an IPv4 address, or the /64 of an
/// IPv6 address.
fn counted_as(ip: IpAddr) -> IpAddr {
    match canonical(ip) {
        IpAddr::V6(v6) => {
            let mut s = v6.segments();
            s[4..].fill(0);
            IpAddr::V6(s.into())
        }
        v4 => v4,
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
    /// for the whole state.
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
            let fits = (mine == 0 || mine + len <= MAX_WAITING_BYTES)
                && self.waiting.load(Ordering::Relaxed) + len <= MAX_WAITING_BYTES_TOTAL;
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
        per_peer: Mutex::new(HashMap::new()),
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
                // Requests that are waiting go first: after a stall (the
                // machine was busy, the process stopped) the heartbeats
                // that arrived meanwhile are read before any Node is
                // judged by them.
                tokio::task::yield_now().await;
                let wait = shared.pump();
                match wait {
                    // More is due at once (a large Node is being removed
                    // in parts): let the requests that are waiting, the
                    // heartbeats of live Nodes among them, go first.
                    Some(Duration::ZERO) => tokio::task::yield_now().await,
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
            let ip = counted_as(peer.ip());
            let over = {
                let mut per_peer = lock(&shared.per_peer);
                let n = per_peer.entry(ip).or_insert(0);
                if tasks.len() >= shared.options.max_connections
                    || *n >= shared.options.max_per_peer
                {
                    true
                } else {
                    *n += 1;
                    false
                }
            };
            if over {
                let mut stream = stream;
                tasks.spawn(async move {
                    let _ = http::write_all(&mut stream, &http::refusal(503)).await;
                });
                continue;
            }
            let shared = shared.clone();
            tasks.spawn(async move {
                connection(stream, peer, &shared).await;
                let mut per_peer = lock(&shared.per_peer);
                if let Some(n) = per_peer.get_mut(&ip) {
                    *n -= 1;
                    if *n == 0 {
                        per_peer.remove(&ip);
                    }
                }
            });
        }
    };
    tokio::select! {
        _ = timer => {}
        _ = accept => {}
    }
}

async fn connection(mut stream: TcpStream, _peer: SocketAddr, shared: &Arc<Shared>) {
    let mut carry = Vec::new();
    loop {
        let request = match http::read_request(&mut stream, &mut carry).await {
            Ok(r) => r,
            Err(ReadError::Closed) => return,
            Err(ReadError::Refused(status)) => {
                let _ = http::write_all(&mut stream, &http::refusal(status)).await;
                return;
            }
        };
        if let Some(key) = &request.websocket_key {
            websocket(stream, &request, key, shared).await;
            return;
        }
        let answer = lock(&shared.registry).handle(&request.as_api(), shared.clock.now());
        shared.changed.notify_one();
        if !http::write_all(&mut stream, &http::encode(&answer, request.close)).await
            || request.close
        {
            return;
        }
    }
}

/// A WebSocket request: checked as any request is (the Host; an Origin
/// must be one that may read), then upgraded and fed its subscription's
/// Grains until either side closes.
async fn websocket(
    mut stream: TcpStream,
    request: &http::Request,
    key: &str,
    shared: &Arc<Shared>,
) {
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
        let _ = http::write_all(&mut stream, &http::refusal(status)).await;
        return;
    }
    let accept = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        derive_accept_key(key.as_bytes())
    );
    if !http::write_all(&mut stream, accept.as_bytes()).await {
        return;
    }
    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(MAX_CLIENT_MESSAGE);
    config.max_frame_size = Some(MAX_CLIENT_MESSAGE);
    let mut ws = WebSocketStream::from_raw_socket(stream, Role::Server, Some(config)).await;

    // The subscription may have gone between the check and here.
    let (tx, mut rx) = mpsc::channel::<String>(MAX_WAITING_GRAINS);
    let waiting = Arc::new(AtomicUsize::new(0));
    let connection = {
        let mut r = lock(&shared.registry);
        let Some(subscription) = r.websocket_target(&request.target) else {
            return;
        };
        let Some((connection, out)) = r.connect(subscription, shared.clock.now()) else {
            return;
        };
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
    loop {
        tokio::select! {
            grain = rx.recv() => match grain {
                Some(text) => {
                    waiting.fetch_sub(text.len(), Ordering::Relaxed);
                    shared.waiting.fetch_sub(text.len(), Ordering::Relaxed);
                    let sent = tokio::time::timeout(http::WRITE_TIMEOUT, ws.send(Message::text(text))).await;
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
                // Dropped by the registry (the subscription was deleted)
                // or for falling behind.
                None => {
                    let _ = tokio::time::timeout(http::WRITE_TIMEOUT, ws.close(None)).await;
                    break;
                }
            },
            message = ws.next() => match message {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                // Pings are answered by the library; anything else a
                // client says is ignored, but shows that it is there.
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
            per_peer: Mutex::new(HashMap::new()),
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

        // Too many bytes for one connection; the first Grain may be of
        // any size (the whole state).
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
    fn ipv6_peers_are_counted_by_their_64() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(
            counted_as(ip("2001:db8:1:2:aaaa:bbbb:cccc:dddd")),
            ip("2001:db8:1:2::")
        );
        assert_eq!(
            counted_as(ip("2001:db8:1:2::1")),
            counted_as(ip("2001:db8:1:2:ffff:ffff:ffff:ffff"))
        );
        assert_ne!(
            counted_as(ip("2001:db8:1:2::1")),
            counted_as(ip("2001:db8:1:3::1"))
        );
        assert_eq!(counted_as(ip("192.0.2.7")), ip("192.0.2.7"));
        // An IPv4 peer on a dual-stack socket is its IPv4 address.
        assert_eq!(counted_as(ip("::ffff:192.0.2.7")), ip("192.0.2.7"));
    }
}
