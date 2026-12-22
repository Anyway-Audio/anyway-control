// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! An IS-04 registry on a TCP listener: the Registration API and the Query
//! API of [`Registry`], the WebSocket connections of its subscriptions, and
//! the timer behind garbage collection and data Grains.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyway_control_nmos::api::Request as ApiRequest;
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
use crate::tai_now;

/// The Grains that may wait for one WebSocket connection; one more and the
/// connection is closed.
pub const MAX_WAITING_GRAINS: usize = 64;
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
    /// The most connections at once from one address.
    pub max_per_peer: usize,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            peers: PeerFilter::default(),
            max_connections: 512,
            max_per_peer: 64,
        }
    }
}

/// What the tasks share.
struct Shared {
    registry: Mutex<Registry>,
    /// Where each WebSocket connection's Grains go.
    grains: Mutex<HashMap<ConnectionId, mpsc::Sender<String>>>,
    /// Woken after each request: there may be Grains to send.
    changed: Notify,
    per_peer: Mutex<HashMap<IpAddr, usize>>,
    options: Options,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere does not stop the registry: the data is a store
    // of values, each replaced whole.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// Hands Grains to their connections; one that cannot take its Grain
    /// is dropped (its task then closes it).
    fn deliver(&self, out: Vec<Outgoing>) {
        let mut grains = lock(&self.grains);
        for o in out {
            let full = grains
                .get(&o.connection)
                .is_some_and(|tx| tx.try_send(o.text).is_err());
            if full {
                grains.remove(&o.connection);
            }
        }
    }

    /// Garbage collection and due Grains, then when to come back.
    fn pump(&self) -> Option<Duration> {
        let now = tai_now();
        let (out, closed, next) = {
            let mut r = lock(&self.registry);
            let out = r.poll(now);
            (out, r.take_closed(), r.next_deadline())
        };
        self.deliver(out);
        if !closed.is_empty() {
            let mut grains = lock(&self.grains);
            for c in closed {
                grains.remove(&c);
            }
        }
        next.map(|t| {
            t.checked_sub(now)
                .map_or(Duration::ZERO, |d| d.as_duration())
        })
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
                let wait = shared.pump();
                match wait {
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
            let ip = canonical(peer.ip());
            if !shared.options.peers.admits(ip) {
                // Closed unanswered.
                continue;
            }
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
        let answer = {
            let mut req =
                ApiRequest::new(&request.method, &request.target).with_body(&request.body);
            req.host = request.host.as_deref();
            req.origin = request.origin.as_deref();
            req.content_type = request.content_type.as_deref();
            req.request_headers = request.request_headers.as_deref();
            lock(&shared.registry).handle(&req, tai_now())
        };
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
    let connection = {
        let mut r = lock(&shared.registry);
        let Some(subscription) = r.websocket_target(&request.target) else {
            return;
        };
        let Some((connection, out)) = r.connect(subscription, tai_now()) else {
            return;
        };
        // Under the registry's lock, so no Grain for this connection can
        // be made before its channel is known.
        lock(&shared.grains).insert(connection, tx);
        drop(r);
        shared.deliver(out);
        connection
    };
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.tick().await;
    loop {
        tokio::select! {
            grain = rx.recv() => match grain {
                Some(text) => {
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
                // client says is ignored.
                Some(Ok(_)) => {}
            },
            _ = ping.tick() => {
                let sent = tokio::time::timeout(http::WRITE_TIMEOUT, ws.send(Message::Ping(Vec::new().into()))).await;
                if !matches!(sent, Ok(Ok(()))) {
                    break;
                }
            }
        }
    }
    lock(&shared.grains).remove(&connection);
    lock(&shared.registry).disconnect(connection);
}
