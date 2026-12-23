// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The connections with a secure session to be that are not sessions yet, in
//! the server's task and under bounds: those of its secure listeners, and
//! the WebSockets of a page that asked for one
//! ([`SECURE_SUBPROTOCOL`](crate::ws::SECURE_SUBPROTOCOL)). They share every
//! place and every turn, so that a second way in is no second budget for a
//! flood.
//!
//! A connection first waits until its whole first message (the ClientHello)
//! is there, which costs the device next to nothing, then runs its TLS
//! handshake, which costs it a signature. Each step has its own places, and
//! nobody waits for one: when all are taken, the oldest connection of the
//! address with the most of them goes. An honest one is through within two
//! round trips, so it is lost only when as many others as there are places
//! arrive in that time.
//!
//! This machine, and the addresses approved controllers were last seen at,
//! have places of their own in both steps, which strangers elsewhere cannot
//! take. Strangers at the same address (behind one NAT) can: who a
//! connection is from is known only at its handshake's end.

use super::trust::Channel;
use super::{channel, Security};
use crate::bad_data::BadData;
use crate::device::{Bound, ByteStream};
use std::cmp::Reverse;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
#[cfg(feature = "web")]
use tokio::io::AsyncRead;
use tokio::io::ReadBuf;
use tokio::net::TcpStream;
use tokio::time::{sleep_until, Instant, Sleep};
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

/// The places of one step: in all, and for one address.
type Places = (usize, usize);

/// For strangers, and for the addresses known: fewer than the 256 files some
/// systems let a program open, together.
const WAITING: [Places; 2] = [(80, 40), (40, 24)];
const RUNNING: [Places; 2] = [(32, 16), (16, 12)];

/// How long the first message may take to be there.
const FIRST_MESSAGE: Duration = Duration::from_secs(1);
/// How often a first message begun is looked at again.
const LOOK: Duration = Duration::from_millis(10);
/// How long a handshake may take when nobody wants its place.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// The longest first record taken; a ClientHello with a post-quantum key is
/// under 2 KiB.
const MAX_FIRST_RECORD: usize = 4096;
/// Handshakes begun in one turn of the server, at most: each costs a
/// signature, and the sessions open are served between them.
const BEGUN_PER_TURN: usize = 1;

type Done = Option<(Secured, Channel)>;

/// A connection whose handshake is done.
pub(crate) type Secured = TlsStream<Box<dyn ByteStream>>;

/// How a connection came.
pub(crate) struct Way {
    /// The listener.
    pub(crate) bound: Bound,
    /// The `Origin` of the page that opened it, for a WebSocket with one.
    pub(crate) origin: Option<String>,
    /// Tells a WebSocket how to close.
    pub(crate) close: Option<BadData>,
}

/// A connection in one of the two steps.
struct Slot<T> {
    peer: SocketAddr,
    way: Way,
    /// Holds one of the places of the addresses known.
    known: bool,
    /// Ends the step, or looks again.
    timer: Pin<Box<Sleep>>,
    step: T,
}

/// A connection that waits for its first message.
enum Stream {
    /// Looked at, and left with the system.
    Tcp(TcpStream),
    /// Read, as a WebSocket's frames cannot be looked at; given to the
    /// handshake again. Never more than the longest first record, with what
    /// may follow a shorter one.
    #[cfg(feature = "web")]
    Ws(Box<dyn ByteStream>, Vec<u8>),
}

/// Reads of a WebSocket in one turn, at most: a message can be a byte long.
#[cfg(feature = "web")]
const READS_PER_TURN: usize = 16;

impl Stream {
    /// What is there of the first message; an error when it is closed.
    fn poll_first(&mut self, cx: &mut Context<'_>) -> Poll<Option<First>> {
        let mut buffer = [0; 5 + MAX_FIRST_RECORD];
        match self {
            Stream::Tcp(stream) => {
                let mut seen = ReadBuf::new(&mut buffer);
                stream.poll_peek(cx, &mut seen).map(|n| match n {
                    Ok(1..) => Some(first(seen.filled())),
                    // Closed, or failed.
                    _ => None,
                })
            }
            #[cfg(feature = "web")]
            Stream::Ws(ws, had) => {
                for _ in 0..READS_PER_TURN {
                    // A part is always shorter than the longest record.
                    let room = buffer.len().saturating_sub(had.len());
                    let mut read = ReadBuf::new(&mut buffer[..room]);
                    match Pin::new(&mut *ws).poll_read(cx, &mut read) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Ok(())) if !read.filled().is_empty() => {
                            had.extend_from_slice(read.filled());
                        }
                        Poll::Ready(_) => return Poll::Ready(None),
                    }
                    match first(had) {
                        First::Part => {}
                        is => return Poll::Ready(Some(is)),
                    }
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    /// The stream with all that came, for the handshake.
    fn whole(self) -> Box<dyn ByteStream> {
        match self {
            Stream::Tcp(stream) => Box::new(stream),
            #[cfg(feature = "web")]
            Stream::Ws(ws, had) => Box::new(crate::web::Replay::new(had, ws)),
        }
    }
}

struct Waiting {
    stream: Stream,
    until: Instant,
    /// The whole first message is there: only its turn is missing.
    ready: bool,
}

type Running = Pin<Box<dyn Future<Output = Done> + Send>>;

/// Makes room for one more from `peer`: past its address's share, a
/// connection of that address goes; with every place taken, one of the
/// address with the most (on a tie, of the one with the oldest). The oldest
/// of them goes, one that is `idle` before any other.
fn make_room<T>(
    slots: &mut Vec<Slot<T>>,
    places: [Places; 2],
    peer: IpAddr,
    known: bool,
    idle: impl Fn(&T) -> bool,
) {
    let (all, each) = places[usize::from(known)];
    let of = |a: IpAddr| {
        let same = |s: &&Slot<T>| s.known == known && s.peer.ip() == a;
        slots.iter().filter(same).count()
    };
    let alike = || slots.iter().filter(|s| s.known == known);
    let crowd = if of(peer) >= each {
        peer
    } else if alike().count() >= all {
        // min_by_key keeps the first of equals: the oldest's.
        match alike().map(|s| s.peer.ip()).min_by_key(|&a| Reverse(of(a))) {
            Some(crowd) => crowd,
            None => return,
        }
    } else {
        return;
    };
    let goes = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.known == known && s.peer.ip() == crowd)
        .min_by_key(|(_, s)| !idle(&s.step))
        .map(|(i, _)| i);
    if let Some(i) = goes {
        slots.remove(i);
    }
}

/// What is there of a first message.
#[derive(Debug, PartialEq, Eq)]
enum First {
    Whole,
    Part,
    /// Not the start of a TLS handshake, or too long.
    Wrong,
}

/// Looks at the start of what a connection sent: a TLS record (RFC 8446
/// 5.1) of a handshake, its length in bytes 3 and 4.
fn first(bytes: &[u8]) -> First {
    if bytes.first().is_some_and(|&kind| kind != 0x16) {
        return First::Wrong;
    }
    let Some(&[_, _, _, high, low]) = bytes.first_chunk::<5>() else {
        return First::Part;
    };
    match usize::from(u16::from_be_bytes([high, low])) {
        0 => First::Wrong,
        n if n > MAX_FIRST_RECORD => First::Wrong,
        n if bytes.len() < 5 + n => First::Part,
        _ => First::Whole,
    }
}

/// The connections of one server not yet sessions, oldest first.
#[derive(Default)]
pub(crate) struct Handshakes {
    waiting: Vec<Slot<Waiting>>,
    running: Vec<Slot<Running>>,
}

impl Handshakes {
    /// Takes a connection just accepted by a secure listener.
    pub(crate) fn offer(
        &mut self,
        stream: TcpStream,
        peer: SocketAddr,
        bound: Bound,
        security: &Security,
    ) {
        let way = Way {
            bound,
            origin: None,
            close: None,
        };
        self.place(Stream::Tcp(stream), peer, way, security);
    }

    /// Takes a WebSocket that asked for a secure session.
    #[cfg(feature = "web")]
    pub(crate) fn offer_ws(
        &mut self,
        ws: Box<dyn ByteStream>,
        close: BadData,
        peer: SocketAddr,
        bound: Bound,
        origin: Option<&str>,
        security: &Security,
    ) {
        let way = Way {
            bound,
            origin: origin.map(String::from),
            close: Some(close),
        };
        self.place(Stream::Ws(ws, Vec::new()), peer, way, security);
    }

    fn place(&mut self, stream: Stream, peer: SocketAddr, way: Way, security: &Security) {
        let known = security.keeps_a_place(peer.ip());
        make_room(&mut self.waiting, WAITING, peer.ip(), known, |w| !w.ready);
        let until = Instant::now() + FIRST_MESSAGE;
        self.waiting.push(Slot {
            peer,
            way,
            known,
            timer: Box::pin(sleep_until(until)),
            step: Waiting {
                stream,
                until,
                ready: false,
            },
        });
    }

    /// Polls every connection, giving each finished handshake to `done`.
    /// Whether any moved on or ended.
    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        security: &Security,
        mut done: impl FnMut(Secured, SocketAddr, Way, Channel),
    ) -> bool {
        let waited = self.waiting.len();
        // A mode turned strict since they came: closed as a plain one is,
        // and as one that comes now.
        let goes = |peer: SocketAddr, way: &Way| {
            way.close.is_some() && security.drops_plain(peer.ip().to_canonical().is_loopback())
        };
        let ran = self.running.len();
        self.running.retain(|s| !goes(s.peer, &s.way));
        self.waiting.retain_mut(|slot| {
            if goes(slot.peer, &slot.way) {
                return false;
            }
            if slot.step.ready {
                return true;
            }
            match slot.step.stream.poll_first(cx) {
                Poll::Pending => {}
                Poll::Ready(Some(First::Whole)) => {
                    slot.step.ready = true;
                    return true;
                }
                // The stream says nothing when more of it comes, as what
                // is there was not taken.
                Poll::Ready(Some(First::Part)) => {
                    let again = (Instant::now() + LOOK).min(slot.step.until);
                    slot.timer.as_mut().reset(again);
                }
                Poll::Ready(Some(First::Wrong) | None) => return false,
            }
            let _ = slot.timer.as_mut().poll(cx);
            Instant::now() < slot.step.until
        });
        let mut progressed = self.waiting.len() < waited || self.running.len() < ran;
        for _ in 0..BEGUN_PER_TURN {
            // One of the addresses known first.
            let ready = self
                .waiting
                .iter()
                .enumerate()
                .filter(|(_, s)| s.step.ready);
            let Some((i, _)) = ready.min_by_key(|(_, s)| !s.known) else {
                break;
            };
            let Slot {
                peer,
                way,
                known,
                step,
                ..
            } = self.waiting.remove(i);
            make_room(&mut self.running, RUNNING, peer.ip(), known, |_| false);
            self.running.push(Slot {
                peer,
                way,
                known,
                timer: Box::pin(sleep_until(Instant::now() + HANDSHAKE)),
                step: handshake(step.stream.whole(), security),
            });
            // Another turn, for the next.
            progressed = true;
        }
        // After the first step, so that a new one registers its wakers now.
        let mut i = 0;
        while let Some(slot) = self.running.get_mut(i) {
            let ended = match slot.step.as_mut().poll(cx) {
                Poll::Ready(ended) => ended,
                Poll::Pending if slot.timer.as_mut().poll(cx).is_pending() => {
                    i += 1;
                    continue;
                }
                Poll::Pending => None,
            };
            progressed = true;
            let Slot { peer, way, .. } = self.running.remove(i);
            if let Some((stream, channel)) = ended {
                done(stream, peer, way, channel);
            }
        }
        progressed
    }
}

/// For the fuzz target (feature `fuzzing`; no stability promise): `stream`,
/// whose WebSocket handshake is done, as the web listener hands it to the
/// secure transport, polled until it is a session or gone. Whether it was
/// one.
#[cfg(all(feature = "fuzzing", feature = "web"))]
#[doc(hidden)]
pub async fn fuzz_ws<S>(stream: S, security: &Security) -> bool
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let here = SocketAddr::from(([127, 0, 0, 1], 1));
    let bound = Bound {
        kind: crate::device::ListenerKind::WebSocket,
        addr: here,
        private: true,
    };
    let mut ws = crate::ws::WsStream::from_raw(stream);
    ws.waits();
    let close = ws.bad_data();
    let mut all = Handshakes::default();
    all.offer_ws(Box::new(ws), close, here, bound, None, security);
    let mut sessions = 0;
    std::future::poll_fn(|cx| {
        while all.poll(cx, security, |_, _, _, _| sessions += 1) {}
        match all.waiting.is_empty() && all.running.is_empty() {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    })
    .await;
    sessions > 0
}

fn handshake(stream: Box<dyn ByteStream>, security: &Security) -> Running {
    let (config, own) = security.tls();
    Box::pin(async move {
        let tls = TlsAcceptor::from(config).accept(stream).await.ok()?;
        let channel = channel(own, tls.get_ref().1)?;
        Some((tls, channel))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(of: &[(u8, bool)]) -> Vec<Slot<bool>> {
        let slot = |&(host, idle): &(u8, bool)| Slot {
            peer: SocketAddr::from(([192, 0, 2, host], 1)),
            way: Way {
                bound: Bound {
                    kind: crate::device::ListenerKind::Tls,
                    addr: SocketAddr::from(([192, 0, 2, 1], 1)),
                    private: false,
                },
                origin: None,
                close: None,
            },
            known: false,
            timer: Box::pin(sleep_until(Instant::now())),
            step: idle,
        };
        of.iter().map(slot).collect()
    }

    /// Who is left, by address, after one from 192.0.2.`from` came, with
    /// room for 4 in all and 2 of an address.
    fn left(of: &[(u8, bool)], from: u8) -> Vec<u8> {
        let mut s = slots(of);
        let peer = IpAddr::from([192, 0, 2, from]);
        make_room(&mut s, [(4, 2), (0, 0)], peer, false, |&idle| idle);
        let last = |s: &Slot<bool>| match s.peer.ip() {
            IpAddr::V4(ip) => ip.octets()[3],
            IpAddr::V6(_) => 0,
        };
        s.iter().map(last).collect()
    }

    #[tokio::test]
    async fn the_oldest_makes_room() {
        let (busy, idle) = (false, true);
        assert_eq!(left(&[(1, busy), (2, busy), (3, busy)], 4), [1, 2, 3]);
        // One each: the oldest goes, not the newest.
        let one_each = [(1, busy), (2, busy), (3, busy), (4, busy)];
        assert_eq!(left(&one_each, 5), [2, 3, 4]);
        // The address with the most pays, whoever is older.
        let crowd = [(1, busy), (2, busy), (2, busy), (3, busy)];
        assert_eq!(left(&crowd, 5), [1, 2, 3]);
        // Past its share, its own.
        assert_eq!(left(&[(1, busy), (2, busy), (2, busy)], 2), [1, 2]);
        // An idle one of them before an older one that is not.
        let mut s = slots(&[(2, busy), (2, idle)]);
        let peer = IpAddr::from([192, 0, 2, 2]);
        make_room(&mut s, [(4, 2), (0, 0)], peer, false, |&idle| idle);
        assert!(s.len() == 1 && !s[0].step);
    }

    #[test]
    fn a_first_message_is_whole_or_waits() {
        assert_eq!(first(&[]), First::Part);
        assert_eq!(first(&[0x16, 3, 1, 1]), First::Part);
        assert_eq!(first(&[0x16, 3, 1, 0, 2, 9]), First::Part);
        assert_eq!(first(&[0x16, 3, 1, 0, 2, 9, 9]), First::Whole);
        for wrong in [
            &b"GET /"[..],
            &[0x3b],
            &[0x16, 3, 1, 0, 0],
            &[0x16, 3, 1, 0xff, 0],
        ] {
            assert_eq!(first(wrong), First::Wrong, "{wrong:?}");
        }
    }
}
