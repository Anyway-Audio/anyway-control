// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The connections of a secure listener that are not sessions yet, in the
//! server's task and under bounds.
//!
//! A connection first waits for its first byte, which costs the device next
//! to nothing, then runs its TLS handshake, which costs it a signature. Each
//! step has its own places. This machine and the addresses approved
//! controllers were last seen at have places of their own in both, so that
//! strangers, however many, cannot take them. An address shared with a
//! stranger (one NAT) is shared: there a connection that dawdles makes way
//! for a new one.

use super::trust::Channel;
use super::{channel, Security};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::ReadBuf;
use tokio::net::TcpStream;
use tokio::time::{sleep_until, Instant, Sleep};
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

/// Places for strangers and for the addresses kept, each.
struct Places {
    /// Before the first byte, or for a handshake's place.
    waiting: usize,
    waiting_per_address: usize,
    /// In the handshake.
    running: usize,
    running_per_address: usize,
}

const STRANGERS: Places = Places {
    waiting: 64,
    waiting_per_address: 16,
    running: 16,
    running_per_address: 4,
};
const KEPT: Places = Places {
    waiting: 32,
    waiting_per_address: 16,
    running: 8,
    running_per_address: 4,
};

/// How long a connection may say nothing.
const FIRST_BYTE: Duration = Duration::from_secs(1);
/// How long one that spoke may wait for a handshake's place.
const PLACE: Duration = Duration::from_secs(3);
/// How often it looks for one.
const LOOK: Duration = Duration::from_millis(50);
/// How long a handshake may take.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// How long it may take when another waits for its place.
const DAWDLE: Duration = Duration::from_millis(500);

type Done = Option<(TlsStream<TcpStream>, Channel)>;

/// A connection in one of the two steps.
struct Slot<T> {
    peer: SocketAddr,
    /// Holds one of the places kept for addresses known.
    kept: bool,
    since: Instant,
    /// Wakes the server when this step's time is up, or to look again.
    timer: Pin<Box<Sleep>>,
    step: T,
}

impl<T> Slot<T> {
    fn new(peer: SocketAddr, kept: bool, time: Duration, step: T) -> Slot<T> {
        let since = Instant::now();
        Slot {
            peer,
            kept,
            since,
            timer: Box::pin(sleep_until(since + time)),
            step,
        }
    }
}

struct Waiting {
    stream: TcpStream,
    /// Its first byte is there: it waits for a handshake's place.
    spoke: bool,
}

type Running = Pin<Box<dyn Future<Output = Done> + Send>>;

/// Makes room for one more from `peer`: past its address's share (`each`),
/// the oldest of that address goes; with every place (`all`) taken, the
/// oldest of the address with the most. Only one older than `grace` goes.
/// Whether there is room now.
fn room<T>(
    slots: &mut Vec<Slot<T>>,
    (all, each): (usize, usize),
    (peer, kept): (IpAddr, bool),
    grace: Duration,
) -> bool {
    let of = |a: IpAddr| {
        let same = |s: &&Slot<T>| s.kept == kept && s.peer.ip() == a;
        slots.iter().filter(same).count()
    };
    let alike = || slots.iter().filter(|s| s.kept == kept);
    let crowd = if of(peer) >= each {
        Some(peer)
    } else if alike().count() >= all {
        alike().map(|s| s.peer.ip()).max_by_key(|&a| of(a))
    } else {
        None
    };
    let Some(crowd) = crowd else {
        return true;
    };
    let goes = slots
        .iter()
        .position(|s| s.kept == kept && s.peer.ip() == crowd && s.since.elapsed() >= grace);
    goes.map(|i| slots.remove(i)).is_some()
}

/// The connections of one listener not yet sessions, oldest first.
#[derive(Default)]
pub(crate) struct Handshakes {
    waiting: Vec<Slot<Waiting>>,
    running: Vec<Slot<Running>>,
}

impl Handshakes {
    /// Takes a connection just accepted.
    pub(crate) fn offer(&mut self, stream: TcpStream, peer: SocketAddr, security: &Security) {
        let kept = security.keeps_a_place(peer.ip());
        let places = if kept { KEPT } else { STRANGERS };
        let places = (places.waiting, places.waiting_per_address);
        // The oldest goes at once: an honest one speaks within a round
        // trip, and is not here long.
        if room(&mut self.waiting, places, (peer.ip(), kept), Duration::ZERO) {
            let step = Waiting {
                stream,
                spoke: false,
            };
            self.waiting.push(Slot::new(peer, kept, FIRST_BYTE, step));
        }
    }

    /// Polls every connection, giving each finished handshake to `done`.
    /// Whether any moved on or ended.
    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        security: &Security,
        mut done: impl FnMut(TlsStream<TcpStream>, SocketAddr, Channel),
    ) -> bool {
        let mut progressed = false;
        let mut i = 0;
        while let Some(slot) = self.waiting.get_mut(i) {
            let late = slot.timer.as_mut().poll(cx).is_ready();
            if !slot.step.spoke {
                let mut byte = [0];
                match slot.step.stream.poll_peek(cx, &mut ReadBuf::new(&mut byte)) {
                    Poll::Ready(Ok(1..)) => {
                        slot.step.spoke = true;
                        slot.since = Instant::now();
                    }
                    Poll::Pending if !late => {
                        i += 1;
                        continue;
                    }
                    // Closed, failed, or silent too long.
                    _ => {
                        self.waiting.remove(i);
                        progressed = true;
                        continue;
                    }
                }
            }
            let (peer, kept) = (slot.peer, slot.kept);
            let places = if kept { KEPT } else { STRANGERS };
            let places = (places.running, places.running_per_address);
            if room(&mut self.running, places, (peer.ip(), kept), DAWDLE) {
                let slot = self.waiting.remove(i);
                let running = handshake(slot.step.stream, security);
                self.running.push(Slot::new(peer, kept, HANDSHAKE, running));
                progressed = true;
            } else if slot.since.elapsed() >= PLACE {
                self.waiting.remove(i);
                progressed = true;
            } else {
                slot.timer.as_mut().reset(Instant::now() + LOOK);
                // Asked again, so that it wakes the server.
                let _ = slot.timer.as_mut().poll(cx);
                i += 1;
            }
        }
        // After the first step, so that a new one registers its wakers now.
        self.running.retain_mut(|slot| {
            let ended = match slot.step.as_mut().poll(cx) {
                Poll::Ready(ended) => ended,
                Poll::Pending if slot.timer.as_mut().poll(cx).is_pending() => return true,
                Poll::Pending => None,
            };
            progressed = true;
            if let Some((stream, channel)) = ended {
                done(stream, slot.peer, channel);
            }
            false
        });
        progressed
    }
}

fn handshake(stream: TcpStream, security: &Security) -> Running {
    let (config, own) = security.tls();
    Box::pin(async move {
        let tls = TlsAcceptor::from(config).accept(stream).await.ok()?;
        let channel = channel(own, tls.get_ref().1)?;
        Some((tls, channel))
    })
}
