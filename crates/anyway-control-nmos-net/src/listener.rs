// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The accept loop every NMOS listener here runs: the peer filter, the cap
//! on connections in all and from one address, and a count of what was
//! refused.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};

use crate::http;
use crate::peer::{canonical, PeerFilter};

/// Who is answered, and how many at once.
#[derive(Clone, Debug)]
pub struct Limits {
    /// The peers answered. A connection from another peer is closed
    /// unanswered.
    pub peers: PeerFilter,
    /// The most connections at once.
    pub max_connections: usize,
    /// The most connections at once from one address.
    pub max_per_peer: usize,
}

/// Connections and requests refused by a listener's rules, counted.
#[derive(Clone, Debug, Default)]
pub struct Refused(Arc<AtomicU64>);

impl Refused {
    /// How many so far.
    pub fn count(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    pub(crate) fn add(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// Accepts connections on `listener` for ever, and runs `serve` for each
/// one the limits let in. One over a cap is answered 503 and closed.
pub(crate) async fn accept<F, Fut>(
    listener: TcpListener,
    limits: Limits,
    refused: Refused,
    serve: F,
) where
    F: Fn(TcpStream, SocketAddr) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let per_peer: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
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
        if !limits.peers.admits(ip) {
            refused.add();
            continue;
        }
        let over = {
            let mut per_peer = per_peer.lock().unwrap_or_else(|e| e.into_inner());
            let n = per_peer.entry(ip).or_insert(0);
            if tasks.len() >= limits.max_connections || *n >= limits.max_per_peer {
                if *n == 0 {
                    per_peer.remove(&ip);
                }
                true
            } else {
                *n += 1;
                false
            }
        };
        if over {
            refused.add();
            // Written only if the socket takes it at once; never waited on,
            // and not a task (it would hold a place).
            let _ = stream.try_write(&http::refusal(503));
            continue;
        }
        let work = serve(stream, peer);
        let per_peer = per_peer.clone();
        tasks.spawn(async move {
            work.await;
            let mut per_peer = per_peer.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = per_peer.get_mut(&ip) {
                *n -= 1;
                if *n == 0 {
                    per_peer.remove(&ip);
                }
            }
        });
    }
}
