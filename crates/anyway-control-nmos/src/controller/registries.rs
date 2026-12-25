// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The registries that are found, in whatever way: a network's DNS server
//! names them (DNS-SD over unicast DNS, which IS-04 v1.3 prefers:
//! "Discovery"), or they announce themselves by multicast DNS. No I/O and no
//! clock: a browse tells what it found and lost.
//!
//! As with everything that is found ([`announced`](super::announced)), it is
//! a candidate and proves nothing, and one that is gone takes nothing away
//! that answers.
//!
//! **In which network it was found counts.** `10.1.2.3` is the registry in
//! the studio, and somebody else's machine in the hotel. So what was found
//! stays in the list with the time it was last confirmed, and **a new
//! connection is made to it only if the link that leads to it is the one it
//! was found by, and was there all the while** ([`Registries::moved`],
//! [`Registries::host`]). Otherwise it is [`NotUsed::AnotherNetwork`]: until
//! it is found again (the same address is enough), or a person says so for
//! that one ([`Registries::let_in`]). What happens to another link counts
//! for nothing. A connection that is there goes on while its own link does;
//! then it cannot, and what it still seems to say for some seconds is not
//! believed. One that a person *named* is not in here: it is that person's
//! word, in every network.
//!
//! **Where it may be.** One that announces itself is where the caller lets
//! it be: on the local subnets. One that a DNS server names is mostly in
//! another subnet, for that is what it is for: at an address of a private
//! network it is read. One at a public address is listed, and a person has
//! to name it ([`NotUsed::NotPrivate`]), or whoever answers DNS would decide
//! where on the internet this program connects.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use super::announced::{Announcement, Offer, KEPT_FOR};
use super::link::same_host;
use super::sources::{Found, NotUsed, DEVELOPMENT_PRIORITY};

/// The most that are remembered and not confirmed; those confirmed longest
/// ago go first, and last of all the best word on an address that
/// answers or did within [`KEPT_FOR`]. (How many are confirmed is bounded by whoever browses.)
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

/// How a registry was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// This DNS server names it.
    DnsServer(SocketAddr),
    /// It announces itself by multicast DNS.
    Multicast,
}

/// What is known of a host, before a new connection is made to it. In the
/// order in which one counts more than another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Host {
    /// Nothing: the program's own rules decide.
    Unknown,
    /// A registry that was not found since the link that leads to it was
    /// lost, or is another: it is not called, though it may be in a subnet of
    /// this computer.
    Elsewhere,
    /// A registry that announces itself here: the program's own rules
    /// decide.
    Here,
    /// A registry at an address of a private network that this network's
    /// DNS server names: it is called though it is in no subnet of this
    /// computer; it, and no other device there.
    ByDns,
}

#[derive(Clone, Debug)]
struct Known {
    said: Announcement,
    /// What was said of it when it could be used and answered.
    good: Option<Offer>,
    way: Way,
    /// It is found now, where this computer is.
    confirmed: bool,
    /// When it last did.
    at: Duration,
    /// It was said since that it is not there.
    gone: bool,
    last_live: Option<Duration>,
    /// The addresses at which it answers now: those connections may go on.
    live: BTreeSet<SocketAddr>,
    /// Those whose connection went with the link it was made from.
    cut: BTreeSet<SocketAddr>,
    /// Those of its addresses that another link leads to than when it was
    /// found, or that a lost one did.
    elsewhere: BTreeSet<SocketAddr>,
}

impl Known {
    fn is_here(&self, addr: SocketAddr) -> bool {
        !self.elsewhere.contains(&addr)
    }

    fn is_anywhere_here(&self) -> bool {
        let all = &self.said.addresses;
        all.is_empty() || all.iter().any(|a| self.is_here(*a))
    }
}

/// Whether it answered within [`KEPT_FOR`].
fn kept(k: &Known, now: Duration) -> bool {
    k.last_live.is_some_and(|at| now < at + KEPT_FOR)
}

/// The registries that are found.
#[derive(Clone, Debug, Default)]
pub struct Registries {
    known: BTreeMap<String, Known>,
    /// How many were found at another address than before.
    readdressed: u64,
}

impl Registries {
    /// Something of this computer's network is another: a link, an address,
    /// the DNS servers; or it slept. The browses begin anew, and nothing that
    /// was found is confirmed until one tells of it ([`found`](Self::found)).
    /// `leads`: whether the link that leads to this address is the one that
    /// did when it was found, and was there all the while: if not, it is
    /// called no more before that. `goes_on`: whether the link that the
    /// connection to it was made from was there all the while.
    pub fn moved(
        &mut self,
        now: Duration,
        leads: &dyn Fn(SocketAddr) -> bool,
        goes_on: &dyn Fn(SocketAddr) -> bool,
    ) {
        for k in self.known.values_mut() {
            let gone = k.said.addresses.iter().filter(|a| !leads(**a));
            k.elsewhere.extend(gone);
            let ended = k.said.addresses.iter().filter(|a| !goes_on(**a));
            k.cut.extend(ended);
            k.live.retain(|a| goes_on(*a));
        }
        for k in self.known.values_mut() {
            if k.confirmed {
                (k.confirmed, k.at) = (false, now);
            }
        }
        self.bound(now);
    }

    /// It is there, or something of it is another now. `name`: its full name,
    /// and behind a line break where it was found (an interface), if it may
    /// be found in several places.
    pub fn found(&mut self, now: Duration, name: &str, way: Way, said: Announcement) {
        let before = self.known.remove(name);
        let before = match before {
            // At another address now, by somebody's word: one that answers at
            // the old one stays for as long as that is so.
            Some(mut k) if k.said.addresses != said.addresses => {
                if k.last_live.is_some() {
                    k.gone = true;
                    if k.confirmed {
                        (k.confirmed, k.at) = (false, now);
                    }
                    self.readdressed += 1;
                    let was = format!("{name}\n\n{}", self.readdressed);
                    self.known.insert(was, k);
                }
                None
            }
            before => before,
        };
        let same = before.as_ref();
        self.known.insert(
            name.to_owned(),
            Known {
                good: same.and_then(|k| k.good),
                last_live: same.and_then(|k| k.last_live),
                live: same.map(|k| k.live.clone()).unwrap_or_default(),
                said,
                way,
                confirmed: true,
                at: now,
                gone: false,
                cut: BTreeSet::new(),
                elsewhere: BTreeSet::new(),
            },
        );
        self.bound(now);
    }

    fn bound(&mut self, now: Duration) {
        let unconfirmed = self.known.values().filter(|k| !k.confirmed).count();
        if unconfirmed <= MAX_REMEMBERED {
            return;
        }
        // The best word on each address, of what answers or did a moment
        // ago: one for each, however many say that they are there or were.
        // (Not the better word of one that has not answered itself: it can
        // be gone the next moment.)
        let best = self.best(now, |k| kept(k, now));
        let counts: BTreeSet<&str> = best.values().map(|(name, _, _)| *name).collect();
        let mut old: Vec<(bool, bool, Duration, String)> = (self.known.iter())
            .filter(|(_, k)| !k.confirmed)
            .map(|(name, k)| {
                let counts = counts.contains(name.as_str());
                (counts, !k.live.is_empty(), k.at, name.clone())
            })
            .collect();
        old.sort_unstable();
        for (_, _, _, name) in &old[..old.len() - MAX_REMEMBERED] {
            self.known.remove(name);
        }
    }

    /// Nobody confirms it any more: no DNS server answers, or there is none.
    pub fn in_doubt(&mut self, now: Duration, name: &str) {
        if let Some(k) = self.known.get_mut(name).filter(|k| k.confirmed) {
            (k.confirmed, k.at) = (false, now);
        }
        self.bound(now);
    }

    /// It is said that it is not there: by the server, by its goodbye. What
    /// is said in another network is no word on it.
    pub fn lost(&mut self, now: Duration, name: &str) {
        let k = self.known.get_mut(name);
        if let Some(k) = k.filter(|k| k.is_anywhere_here()) {
            if k.confirmed {
                (k.confirmed, k.at) = (false, now);
            }
            k.gone = true;
        }
        self.known
            .retain(|_, k| !k.gone || !k.live.is_empty() || kept(k, now));
    }

    /// The browse of one way ended: as far as is known none is found so any
    /// more ([`lost`](Self::lost)). `is`: whether a way is that one.
    pub fn lost_all(&mut self, now: Duration, is: impl Fn(Way) -> bool) {
        let names: Vec<String> = (self.known.iter())
            .filter(|(_, k)| is(k.way))
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            self.lost(now, &name);
        }
    }

    /// To be called every second or so. `live`: as
    /// [`Announced::review`](super::announced::Announced::review)'s.
    pub fn review(&mut self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) {
        for k in self.known.values_mut() {
            // (Of one that is called again here, what it says counts.)
            let elsewhere = &k.elsewhere;
            k.cut.retain(|a| elsewhere.contains(a));
            let all = k.said.addresses.iter().copied();
            k.live = all.filter(|a| !k.cut.contains(a) && live(*a)).collect();
            if !k.live.is_empty() {
                k.last_live = Some(now);
                if k.said.offer.is_usable() {
                    k.good = Some(k.said.offer);
                }
            }
        }
        self.known.retain(|_, k| !k.gone || kept(k, now));
    }

    /// A person says that the one at this address is the one that was found
    /// before, until the link that leads to it is lost. It counts for this
    /// address alone, and not for another one of the same registry. `false`: none
    /// such is listed.
    pub fn let_in(&mut self, addr: SocketAddr) -> bool {
        let mut any = false;
        for k in self.known.values_mut() {
            if k.said.addresses.contains(&addr) {
                k.elsewhere.remove(&addr);
                any = true;
            }
        }
        any
    }

    /// What is known of the host at an address.
    pub fn host(&self, ip: IpAddr) -> Host {
        let of = |k: &Known| {
            let at = k.said.addresses.iter();
            at.filter(|a| same_host(a.ip(), ip))
                .map(|a| match k.way {
                    _ if !k.is_here(*a) => Host::Elsewhere,
                    Way::DnsServer(_) if is_private(ip) => Host::ByDns,
                    _ => Host::Here,
                })
                .max()
        };
        let known = self.known.values().filter_map(of);
        known.max().unwrap_or(Host::Unknown)
    }

    /// The registries, for the list.
    /// `now` as in [`review`](Self::review).
    pub fn list(&self, now: Duration) -> Vec<Found> {
        self.best(now, |_| true)
            .into_values()
            .map(|(_, _, f)| f)
            .collect()
    }

    /// For each address the best that is said of it by those that `count`, by
    /// the name of whom, and whether that one is here.
    fn best(
        &self,
        now: Duration,
        count: impl Fn(&Known) -> bool,
    ) -> BTreeMap<SocketAddr, (&str, bool, Found)> {
        let mut best: BTreeMap<SocketAddr, (&str, bool, Found)> = BTreeMap::new();
        for (name, k) in self.known.iter().filter(|(_, k)| count(k)) {
            // Of what answers, or did a moment ago, nobody says that it
            // cannot be used: if that is so, it stops answering.
            let offer = match k.good {
                Some(good) if kept(k, now) && !k.said.offer.is_usable() => good,
                _ => k.said.offer,
            };
            for addr in &k.said.addresses {
                let here = k.is_here(*addr);
                let elsewhere =
                    (!here && !k.live.contains(addr)).then_some(NotUsed::AnotherNetwork);
                let by_dns = matches!(k.way, Way::DnsServer(_));
                let public = by_dns && !is_private(addr.ip());
                let public = public.then_some(NotUsed::NotPrivate);
                let found = Found {
                    addr: (*addr).into(),
                    priority: offer.priority,
                    not_used: elsewhere.or(public).or(offer.not_used),
                    named: false,
                    by_dns,
                };
                // (One that can be used before one that cannot, and then the
                // server's word before a stranger's.)
                let rank = |here: bool, f: &Found| {
                    let not = f.not_used.is_some() || f.priority >= DEVELOPMENT_PRIORITY;
                    (!here, not, !f.by_dns, f.priority)
                };
                let old = best.get(addr).map(|(_, here, f)| rank(*here, f));
                if old.is_none_or(|old| rank(here, &found) < old) {
                    best.insert(*addr, (name, here, found));
                }
            }
        }
        best
    }

    /// The name of the registry at an address, to show: of several that are
    /// said to be there, the one that [`list`](Self::list) goes by. Somebody
    /// else's text.
    pub fn label(&self, addr: SocketAddr) -> Option<&str> {
        let at = self
            .known
            .values()
            .filter(|k| k.said.addresses.contains(&addr));
        let best = at.min_by_key(|k| {
            let offer = &k.said.offer;
            let by_dns = matches!(k.way, Way::DnsServer(_));
            (
                !k.is_here(addr),
                offer.not_used.is_some() || offer.priority >= DEVELOPMENT_PRIORITY,
                !by_dns,
                offer.priority,
            )
        });
        best.map(|k| k.said.label.as_str())
    }

    /// How the registry at an address was found: by the DNS server, if by
    /// that too.
    pub fn way(&self, addr: SocketAddr) -> Option<Way> {
        let at = self
            .known
            .values()
            .filter(|k| k.said.addresses.contains(&addr));
        at.map(|k| k.way).min_by_key(|way| *way == Way::Multicast)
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
    /// of its addresses, for the warning of
    /// [`Sources::others_like_it`](super::sources::Sources::others_like_it).
    pub fn not_the_same(&self, reading: SocketAddr, others: &[SocketAddr]) -> Vec<SocketAddr> {
        // (Of one name, on whatever interface it was found.)
        let of = |name: &str| name.split('\n').next().unwrap_or_default().to_owned();
        let at = |addr: SocketAddr| {
            let all = self.known.iter();
            all.filter(move |(_, k)| k.said.addresses.contains(&addr))
        };
        let names: BTreeSet<String> = at(reading).map(|(name, _)| of(name)).collect();
        let is_it = |addr: SocketAddr| at(addr).any(|(name, _)| names.contains(&of(name)));
        others.iter().copied().filter(|o| !is_it(*o)).collect()
    }
}
