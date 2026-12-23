// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What announces itself by DNS-SD: the registries for
//! [`Sources::set_registries`](super::sources::Sources::set_registries)
//! or the Nodes for
//! [`Sources::set_nodes`](super::sources::Sources::set_nodes). No I/O and
//! no clock: a browse tells what it found and lost.
//!
//! An announcement is anybody's word and proves nothing, neither that
//! something is there nor that it is gone. **What a device answers on its
//! own connection counts more than anything announced: an announcement may
//! add a candidate, and never takes away what works.** So:
//!
//! - One that ended (a goodbye that anyone can send, packets lost, a
//!   registry that is started again) takes nothing away that still
//!   answers, and what did answer is kept for [`KEPT_FOR`] after its last
//!   answer: its devices stay in the list, not confirmed.
//! - Of what answers, or did within that time, no announcement says that
//!   it cannot be used (a sign-in, HTTPS only, a priority for
//!   development): if that is so, it stops answering.
//! - Two that announce one address: the one that says it can be used
//!   counts, and the better priority.
//! - What the TXT record says decides only whether it is asked at all.
//!
//! How many announcements there are is bounded by whoever browses.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use super::sources::{Found, NotUsed, DEVELOPMENT_PRIORITY};
use crate::is04::API_VERSION;

/// How long something stays listed after its announcement ended and it
/// last answered: a registry that is started again is back by then.
pub const KEPT_FOR: Duration = Duration::from_secs(120);

/// How long a Node is tried at one of its addresses before the next.
pub const TRIED_FOR: Duration = Duration::from_secs(30);

/// The most that are kept without an announcement.
pub const MAX_KEPT: usize = super::sources::MAX_NODES;

/// What a TXT record says of an API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    /// `pri`; 0 for a Node, which has none.
    pub priority: u32,
    /// Why it cannot be used.
    pub not_used: Option<NotUsed>,
}

impl Offer {
    /// Whether it is used without a person's word.
    fn is_usable(&self) -> bool {
        self.not_used.is_none() && self.priority < DEVELOPMENT_PRIORITY
    }

    /// A registry's TXT record (IS-04 v1.3 "Discovery - Registered
    /// Operation", "DNS-SD TXT Records"): `txt` gives the value of a key.
    pub fn of_registry<'a>(txt: impl Fn(&str) -> Option<&'a str>) -> Offer {
        let priority = txt("pri").and_then(|v| v.trim().parse().ok());
        Offer {
            priority: priority.unwrap_or(u32::MAX),
            not_used: not_used(&txt)
                .or_else(|| priority.is_none().then_some(NotUsed::Announcement)),
        }
    }

    /// A Node's (IS-04 v1.3 "Discovery - Peer to Peer Operation").
    pub fn of_node<'a>(txt: impl Fn(&str) -> Option<&'a str>) -> Offer {
        Offer {
            priority: 0,
            not_used: not_used(&txt),
        }
    }
}

fn not_used<'a>(txt: &impl Fn(&str) -> Option<&'a str>) -> Option<NotUsed> {
    let (Some(proto), Some(versions), Some(auth)) =
        (txt("api_proto"), txt("api_ver"), txt("api_auth"))
    else {
        return Some(NotUsed::Announcement);
    };
    if proto != "http" || !versions.split(',').any(|v| v.trim() == API_VERSION) {
        return Some(NotUsed::Protocol);
    }
    match auth {
        "false" => None,
        "true" => Some(NotUsed::SignIn),
        _ => Some(NotUsed::Announcement),
    }
}

/// One announcement, as it is seen on one interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    /// Its name, to show. Somebody else's text.
    pub label: String,
    /// Where it is, only what this program may call.
    pub addresses: Vec<SocketAddr>,
    /// What its TXT record says.
    pub offer: Offer,
}

/// The full name of an announcement and the number of the interface.
pub type Key = (String, u32);

#[derive(Clone, Debug)]
struct Seen {
    said: Announcement,
    /// Of a Node: which of its addresses is read, and since when that one
    /// has not answered.
    at: usize,
    since: Duration,
}

#[derive(Clone, Debug)]
struct Known {
    offer: Offer,
    label: String,
    announced: bool,
    last_live: Option<Duration>,
}

/// The registries, or the Nodes, that announce themselves.
#[derive(Clone, Debug)]
pub struct Announced {
    /// A Node is read at one of its addresses; a registry is listed with
    /// all.
    one_address: bool,
    seen: BTreeMap<Key, Seen>,
    known: BTreeMap<SocketAddr, Known>,
}

impl Announced {
    /// For `_nmos-query._tcp` or `_nmos-register._tcp`.
    pub fn registries() -> Announced {
        Announced {
            one_address: false,
            seen: BTreeMap::new(),
            known: BTreeMap::new(),
        }
    }

    /// For `_nmos-node._tcp`.
    pub fn nodes() -> Announced {
        Announced {
            one_address: true,
            ..Announced::registries()
        }
    }

    /// An announcement is there, or says something else than before.
    pub fn found(&mut self, now: Duration, key: Key, said: Announcement) {
        let before = self.seen.get(&key);
        // The address that was read stays so if it still is one.
        let read = before.and_then(|s| Some((*s.said.addresses.get(s.at)?, s.since)));
        let at = read.and_then(|(a, since)| {
            let at = said.addresses.iter().position(|b| *b == a)?;
            Some((at, since))
        });
        let (at, since) = at.unwrap_or((0, now));
        self.seen.insert(key, Seen { said, at, since });
        self.list(now);
    }

    /// It ended.
    pub fn lost(&mut self, now: Duration, key: &Key) {
        self.seen.remove(key);
        self.list(now);
    }

    /// The browse ended: nothing is announced as far as is known.
    pub fn lost_all(&mut self, now: Duration) {
        self.seen.clear();
        self.list(now);
    }

    /// To be called every second or so. `live`: whether what is at an
    /// address is read and answers
    /// ([`Sources::is_live`](super::sources::Sources::is_live)).
    pub fn review(&mut self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) {
        for (addr, k) in &mut self.known {
            if live(*addr) {
                k.last_live = Some(now);
            }
        }
        if self.one_address {
            for s in self.seen.values_mut() {
                let addresses = &s.said.addresses;
                if addresses.get(s.at).is_none_or(|a| live(*a)) {
                    s.since = now;
                } else if addresses.len() > 1 && now.saturating_sub(s.since) >= TRIED_FOR {
                    s.at = (s.at + 1) % addresses.len();
                    s.since = now;
                }
            }
        }
        self.list(now);
    }

    /// Brings what is known in line with what is announced.
    fn list(&mut self, now: Duration) {
        let answers = |k: &Known| k.last_live.is_some_and(|at| now < at + KEPT_FOR);
        // What was said of those that answer.
        let mut said_before = BTreeMap::new();
        for (addr, k) in &mut self.known {
            k.announced = false;
            if answers(k) && k.offer.is_usable() {
                said_before.insert(*addr, k.offer);
            }
        }
        let one = self.one_address;
        for s in self.seen.values() {
            let all = s.said.addresses.iter().enumerate();
            for (_, addr) in all.filter(|(n, _)| !one || *n == s.at) {
                let known = self.known.entry(*addr).or_insert_with(|| Known {
                    offer: s.said.offer,
                    label: String::new(),
                    announced: false,
                    last_live: None,
                });
                let rank = |o: &Offer| (o.not_used.is_some(), o.priority);
                if !known.announced || rank(&s.said.offer) < rank(&known.offer) {
                    known.offer = s.said.offer;
                    known.label.clone_from(&s.said.label);
                }
                known.announced = true;
            }
        }
        for (addr, offer) in said_before {
            if let Some(k) = self.known.get_mut(&addr).filter(|k| !k.offer.is_usable()) {
                k.offer = offer;
            }
        }
        self.known.retain(|_, k| k.announced || answers(k));
        let mut kept: Vec<(Duration, SocketAddr)> = self
            .known
            .iter()
            .filter(|(_, k)| !k.announced)
            .filter_map(|(a, k)| Some((k.last_live?, *a)))
            .collect();
        if kept.len() > MAX_KEPT {
            kept.sort_unstable();
            for (_, a) in &kept[..kept.len() - MAX_KEPT] {
                self.known.remove(a);
            }
        }
    }

    /// The registries, for a list that a person's named ones join.
    pub fn found_registries(&self) -> Vec<Found> {
        let known = self.known.iter();
        known
            .map(|(addr, k)| Found {
                addr: *addr,
                priority: k.offer.priority,
                not_used: k.offer.not_used,
                named: false,
                by_dns: false,
            })
            .collect()
    }

    /// The Nodes that can be read, those first that answered last.
    pub fn found_nodes(&self) -> Vec<SocketAddr> {
        let usable = self
            .known
            .iter()
            .filter(|(_, k)| k.offer.not_used.is_none());
        let mut nodes: Vec<_> = usable.map(|(a, k)| (k.last_live.is_none(), *a)).collect();
        nodes.sort_unstable();
        nodes.into_iter().map(|(_, a)| a).collect()
    }

    /// How many are announced that cannot be read.
    pub fn not_usable(&self) -> usize {
        let known = self.known.values();
        known.filter(|k| k.offer.not_used.is_some()).count()
    }

    /// The name that what is at an address announces, to show.
    pub fn label(&self, addr: SocketAddr) -> Option<&str> {
        self.known.get(&addr).map(|k| k.label.as_str())
    }

    /// Of `others`, those that are not the registry at `reading` at
    /// another of its addresses: for the warning of
    /// [`Sources::others_like_it`](super::sources::Sources::others_like_it).
    pub fn not_the_same(&self, reading: SocketAddr, others: &[SocketAddr]) -> Vec<SocketAddr> {
        let of = |addr: SocketAddr| {
            let seen = self.seen.iter();
            seen.filter(move |(_, s)| s.said.addresses.contains(&addr))
                .map(|((name, _), _)| name)
        };
        let others = others.iter().copied();
        others
            .filter(|o| !of(*o).any(|name| of(reading).any(|r| r == name)))
            .collect()
    }
}
