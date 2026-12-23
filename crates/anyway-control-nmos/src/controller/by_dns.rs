// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The registries that a network's DNS server names (DNS-SD over unicast
//! DNS, which IS-04 v1.3 prefers: "Discovery"). No I/O and no clock: a
//! browse tells what the server says.
//!
//! As with what announces itself ([`announced`](super::announced)), a name
//! is a candidate and proves nothing, and one that is gone takes nothing
//! away that answers. Two things are different:
//!
//! - **Where it may be.** Mostly in another subnet: that is what it is for.
//!   One at an address of a private network is read. One at a public
//!   address is listed, and a person has to name it
//!   ([`NotUsed::NotPrivate`]), or whoever answers DNS would decide where
//!   on the internet this program connects.
//! - **In which network it was found.** `10.1.2.3` is the registry in the
//!   studio, and somebody else's machine in the hotel. So what was found
//!   stays in the list with the time it was last confirmed, and **a new
//!   connection is made to it only in the network it was found in**
//!   ([`ByDns::may_call`]). After a change it is
//!   [`NotUsed::AnotherNetwork`] until the server of the new network names
//!   it too, this computer is back, or a person says so for that one
//!   ([`ByDns::let_in`]). A connection that is there goes on, unless this
//!   computer has lost an address it had: then it cannot, and what it still
//!   seems to say for some seconds is not believed.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use super::announced::{Announcement, KEPT_FOR};
use super::link::same_host;
use super::sources::{Found, NotUsed};

/// The most that are remembered; those confirmed longest ago go first.
pub const MAX_REMEMBERED: usize = 64;

/// Whether an address is one of a private network (RFC 1918, RFC 6598's
/// 100.64/10, IPv6 ULA; an IPv4-mapped one as its IPv4 address): where a
/// registry may be read because a DNS server names it.
pub fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_private() || (a == 100 && b & 0xc0 == 64)
        }
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

/// Which network this computer is in: any text that is another when it is
/// in another (its own addresses with their prefixes, its DNS servers).
pub type NetworkId = String;

#[derive(Clone, Debug)]
struct Known {
    said: Announcement,
    /// The server that names it.
    server: SocketAddr,
    /// Where it was found.
    network: NetworkId,
    /// The server names it now, in the network this computer is in.
    confirmed: bool,
    /// When it last did.
    at: Duration,
    /// The server has said since that it is not there.
    gone: bool,
    last_live: Option<Duration>,
    /// It answers now: the connection may go on.
    live: bool,
    /// Its connection went with an address of this computer.
    cut: bool,
    /// A person said that it is this one here, too.
    let_in: Option<NetworkId>,
}

/// The registries that DNS servers name.
#[derive(Clone, Debug, Default)]
pub struct ByDns {
    network: NetworkId,
    known: BTreeMap<String, Known>,
}

impl ByDns {
    /// This computer is in this network now. Nothing that was found is
    /// confirmed until the browse, begun anew, tells of it
    /// ([`found`](Self::found)). `connections_last`: this computer still has
    /// every address it had (a VPN came, or the DNS server is another).
    pub fn is_in(&mut self, now: Duration, network: &str, connections_last: bool) {
        if self.network == network {
            return;
        }
        if !connections_last {
            for k in self.known.values_mut() {
                (k.live, k.cut) = (false, true);
            }
        }
        self.network = network.to_owned();
        for k in self.known.values_mut() {
            if k.confirmed {
                (k.confirmed, k.at) = (false, now);
            }
        }
    }

    /// `server` names it (by its full name), or something else of it now.
    pub fn found(&mut self, now: Duration, name: &str, server: SocketAddr, said: Announcement) {
        let before = self.known.remove(name);
        let same = before
            .as_ref()
            .is_some_and(|k| k.said.addresses == said.addresses);
        let (last_live, live) = match before {
            Some(k) if same => (k.last_live, k.live),
            _ => (None, false),
        };
        self.known.insert(
            name.to_owned(),
            Known {
                said,
                server,
                network: self.network.clone(),
                confirmed: true,
                at: now,
                gone: false,
                last_live,
                live,
                cut: false,
                let_in: None,
            },
        );
        while self.known.len() > MAX_REMEMBERED {
            let oldest = self
                .known
                .iter()
                .min_by_key(|(_, k)| (k.confirmed, k.live, k.at));
            let Some(name) = oldest.map(|(name, _)| name.clone()) else {
                return;
            };
            self.known.remove(&name);
        }
    }

    /// No server confirms it any more: none answers, or there is none.
    pub fn in_doubt(&mut self, now: Duration, name: &str) {
        if let Some(k) = self.known.get_mut(name).filter(|k| k.confirmed) {
            (k.confirmed, k.at) = (false, now);
        }
    }

    /// The server says that it is not there. The word of one network's
    /// server counts for what was found in that network.
    pub fn lost(&mut self, now: Duration, name: &str) {
        let network = &self.network;
        if let Some(k) = self.known.get_mut(name).filter(|k| k.network == *network) {
            if k.confirmed {
                (k.confirmed, k.at) = (false, now);
            }
            k.gone = true;
        }
    }

    /// To be called every second or so. `live`: as
    /// [`Announced::review`](super::announced::Announced::review)'s.
    pub fn review(&mut self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) {
        let network = &self.network;
        for k in self.known.values_mut() {
            // (Of one that is called again here, what it says counts.)
            k.cut &= k.network != *network && k.let_in.as_ref() != Some(network);
            k.live = !k.cut && k.said.addresses.iter().any(|a| live(*a));
            if k.live {
                k.last_live = Some(now);
            }
        }
        let kept = |k: &Known| k.last_live.is_some_and(|at| now < at + KEPT_FOR);
        self.known.retain(|_, k| !k.gone || kept(k));
    }

    /// A person says that the one at this address is the one that was found
    /// elsewhere, for as long as this computer is in this network. `false`:
    /// none such is listed.
    pub fn let_in(&mut self, addr: SocketAddr) -> bool {
        let network = &self.network;
        let mut any = false;
        for k in self.known.values_mut() {
            if k.said.addresses.contains(&addr) {
                k.let_in = Some(network.clone());
                any = true;
            }
        }
        any
    }

    fn is_here(&self, k: &Known) -> bool {
        k.network == self.network || k.let_in.as_ref() == Some(&self.network)
    }

    /// Whether a new connection may be made to this host, by what is known
    /// of it here: `Some(true)`, though it is in no subnet of this computer;
    /// `Some(false)`, though it is in one; `None`: nothing is known of it.
    pub fn may_call(&self, ip: IpAddr) -> Option<bool> {
        let of = |k: &&Known| k.said.addresses.iter().any(|a| same_host(a.ip(), ip));
        let known: Vec<&Known> = self.known.values().filter(of).collect();
        if known.is_empty() {
            return None;
        }
        // (One that is here counts more than one from elsewhere.)
        match known.iter().any(|k| self.is_here(k)) {
            true => is_private(ip).then_some(true),
            false => Some(false),
        }
    }

    /// The registries, for the list.
    pub fn registries(&self) -> Vec<Found> {
        let mut best: BTreeMap<SocketAddr, (bool, Found)> = BTreeMap::new();
        for k in self.known.values() {
            let here = self.is_here(k);
            for addr in &k.said.addresses {
                let elsewhere = (!here && !k.live).then_some(NotUsed::AnotherNetwork);
                let public = (!is_private(addr.ip())).then_some(NotUsed::NotPrivate);
                let found = Found {
                    addr: *addr,
                    priority: k.said.offer.priority,
                    // (Of what answers nobody says that it cannot be used.)
                    not_used: elsewhere
                        .or(public)
                        .or(k.said.offer.not_used.filter(|_| !k.live)),
                    named: false,
                    by_dns: true,
                };
                let rank = |here: bool, f: &Found| (!here, f.not_used.is_some(), f.priority);
                let old = best.get(addr).map(|(here, f)| rank(*here, f));
                if old.is_none_or(|old| rank(here, &found) < old) {
                    best.insert(*addr, (here, found));
                }
            }
        }
        best.into_values().map(|(_, f)| f).collect()
    }

    /// The name of the registry at an address, to show. Somebody else's
    /// text.
    pub fn label(&self, addr: SocketAddr) -> Option<&str> {
        let mut at = self
            .known
            .values()
            .filter(|k| k.said.addresses.contains(&addr));
        at.next().map(|k| k.said.label.as_str())
    }

    /// The DNS server that named the registry at an address.
    pub fn server(&self, addr: SocketAddr) -> Option<SocketAddr> {
        let mut at = self
            .known
            .values()
            .filter(|k| k.said.addresses.contains(&addr));
        at.next().map(|k| k.server)
    }

    /// The network this computer is in, as [`is_in`](Self::is_in) was told.
    pub fn network(&self) -> &str {
        &self.network
    }

    /// Since when the registry at an address is not confirmed; `None` for
    /// one that is, or that is not known.
    pub fn unconfirmed_since(&self, addr: SocketAddr) -> Option<Duration> {
        let at = self
            .known
            .values()
            .filter(|k| k.said.addresses.contains(&addr));
        let all: Vec<&Known> = at.collect();
        if all.iter().any(|k| k.confirmed) {
            return None;
        }
        all.iter().map(|k| k.at).max()
    }

    /// Of `others`, those that are not the registry at `reading` at another
    /// of its addresses.
    pub fn not_the_same(&self, reading: SocketAddr, others: &[SocketAddr]) -> Vec<SocketAddr> {
        let same: BTreeSet<SocketAddr> = self
            .known
            .values()
            .filter(|k| k.said.addresses.contains(&reading))
            .flat_map(|k| k.said.addresses.iter().copied())
            .collect();
        others
            .iter()
            .copied()
            .filter(|o| !same.contains(o))
            .collect()
    }
}
