// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The accept loop every NMOS listener here runs: the peer filter, the cap
//! on connections in all and from one address, and a count of what was
//! refused.
//!
//! # When every place is taken
//!
//! Kept-alive connections that say nothing would hold the places against
//! everybody else until they time out (two addresses with four each held
//! all eight). So a newcomer whose address holds fewer connections than
//! the address that holds the most is given a place all the same: of the
//! addresses that hold the most, the connection that has waited longest
//! for a request (none begun, or its head not yet whole) is closed. A
//! connection whose request has been read is never closed for another. A
//! newcomer at its own address's cap, or with nothing idle to take, is
//! answered 503.
//!
//! This is this crate's own table. `anyway-http` has the same rule with
//! IPv6 addresses counted by their /64, and this listener moves onto it
//! when the release that carries it (anyway-base 0.1.0-beta.10) is out.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::Instant;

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

/// One connection's place.
struct Entry {
    id: u64,
    ip: IpAddr,
    /// Since when it has waited for a request; `None` while one is
    /// answered.
    idle: Option<Instant>,
    /// Asked to go: no longer counted.
    leaving: bool,
    leave: Arc<Notify>,
}

/// The places taken.
#[derive(Default)]
struct Table {
    entries: Vec<Entry>,
    next: u64,
}

impl Table {
    fn held(&self, ip: IpAddr) -> usize {
        let counted = |e: &&Entry| !e.leaving && e.ip == ip;
        self.entries.iter().filter(counted).count()
    }

    /// A place for a newcomer from `ip`, or `None` (see the module). The
    /// connection that gives up its place, if one must, is told.
    fn admit(&mut self, ip: IpAddr, limits: &Limits, now: Instant) -> Option<(u64, Arc<Notify>)> {
        let mine = self.held(ip);
        if mine >= limits.max_per_peer {
            return None;
        }
        let total = self.entries.iter().filter(|e| !e.leaving).count();
        if total >= limits.max_connections {
            let most = self
                .entries
                .iter()
                .filter(|e| !e.leaving)
                .map(|e| self.held(e.ip))
                .max()
                .unwrap_or(0);
            if most <= mine {
                return None;
            }
            let longest_idle = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| !e.leaving && e.idle.is_some() && self.held(e.ip) == most)
                .min_by_key(|(_, e)| e.idle)
                .map(|(i, _)| i)?;
            let gone = &mut self.entries[longest_idle];
            gone.leaving = true;
            // Kept if the connection is not listening for it just now.
            gone.leave.notify_one();
        }
        let id = self.next;
        self.next += 1;
        let leave = Arc::new(Notify::new());
        self.entries.push(Entry {
            id,
            ip,
            idle: Some(now),
            leaving: false,
            leave: leave.clone(),
        });
        Some((id, leave))
    }
}

/// A connection's place: given up when this is dropped.
pub(crate) struct Seat {
    table: Arc<Mutex<Table>>,
    id: u64,
    leave: Arc<Notify>,
}

impl Seat {
    fn set(&self, idle: Option<Instant>) {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = table.entries.iter_mut().find(|e| e.id == self.id) {
            e.idle = idle;
        }
    }

    /// The connection waits for a request from now.
    pub(crate) fn idle(&self) {
        self.set(Some(Instant::now()));
    }

    /// A request has been read, and is being answered.
    pub(crate) fn busy(&self) {
        self.set(None);
    }

    /// Resolves when the place is wanted for another (only ever asked of
    /// a connection that was idle).
    pub(crate) async fn wanted(&self) {
        self.leave.notified().await;
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        table.entries.retain(|e| e.id != self.id);
    }
}

/// Accepts connections on `listener` for ever, and runs `serve` for each
/// one the limits let in, with its place. One that gets no place is
/// answered 503 and closed.
pub(crate) async fn accept<F, Fut>(
    listener: TcpListener,
    limits: Limits,
    refused: Refused,
    serve: F,
) where
    F: Fn(TcpStream, SocketAddr, Seat) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let table: Arc<Mutex<Table>> = Arc::default();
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
        let place =
            table
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .admit(ip, &limits, Instant::now());
        let Some((id, leave)) = place else {
            refused.add();
            // Written only if the socket takes it at once; never waited on,
            // and not a task (it would hold a place).
            let _ = stream.try_write(&http::refusal(503));
            continue;
        };
        let seat = Seat {
            table: table.clone(),
            id,
            leave,
        };
        tasks.spawn(serve(stream, peer, seat));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, last])
    }

    fn limits() -> Limits {
        Limits {
            peers: PeerFilter::default(),
            max_connections: 4,
            max_per_peer: 2,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_place_is_taken_from_the_longest_idle_of_those_who_hold_most() {
        let mut t = Table::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (a1, _) = t.admit(ip(1), &limits(), at(0)).unwrap();
        let (a2, _) = t.admit(ip(1), &limits(), at(1)).unwrap();
        // Its own cap: refused, with room to spare.
        assert!(t.admit(ip(1), &limits(), at(2)).is_none());
        let (b1, _) = t.admit(ip(2), &limits(), at(3)).unwrap();
        let (_c1, _) = t.admit(ip(3), &limits(), at(4)).unwrap();
        assert_eq!(t.held(ip(1)), 2);
        // Full. A fourth address: the address holding most is .1, and its
        // longest idle connection goes.
        let (_d1, _) = t.admit(ip(4), &limits(), at(5)).unwrap();
        let leaving: Vec<u64> = t
            .entries
            .iter()
            .filter(|e| e.leaving)
            .map(|e| e.id)
            .collect();
        assert_eq!(leaving, [a1]);
        assert_eq!(t.held(ip(1)), 1);
        // Now every address holds one. A newcomer with none still gets
        // in: the longest idle of them all goes (.1's second).
        t.entries.retain(|e| !e.leaving);
        let (_e1, _) = t.admit(ip(5), &limits(), at(6)).unwrap();
        let leaving: Vec<u64> = t
            .entries
            .iter()
            .filter(|e| e.leaving)
            .map(|e| e.id)
            .collect();
        assert_eq!(leaving, [a2]);
        t.entries.retain(|e| !e.leaving);
        // An address that holds as many as anybody takes nobody's place.
        assert!(t.admit(ip(2), &limits(), at(7)).is_none());
        assert!(t.entries.iter().all(|e| !e.leaving));
        // A connection answering a request is never the one to go.
        for e in &mut t.entries {
            e.idle = None;
        }
        assert!(t.admit(ip(6), &limits(), at(8)).is_none());
        // One idle again: that one.
        t.entries.iter_mut().find(|e| e.id == b1).unwrap().idle = Some(at(9));
        assert!(t.admit(ip(6), &limits(), at(10)).is_some());
        assert!(t.entries.iter().find(|e| e.id == b1).unwrap().leaving);
        // What is leaving is not counted, and is not asked twice.
        assert_eq!(t.entries.iter().filter(|e| !e.leaving).count(), 4);
    }
}
