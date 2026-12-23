// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The way to a registry or a Node: an address and the card it was heard on.
//! The rule is docs/design/nmos-way-to-a-device.md; its numbers are named
//! here.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::time::Duration;

use anyway_control_nmos::controller::link::{At, Card, Via};
use anyway_http::client::Interface;

use crate::peer::{canonical, Prefix};

/// One of this computer's own addresses, on an interface that has a link.
pub(super) struct Link {
    pub(super) ip: IpAddr,
    pub(super) prefix: u8,
    /// The system's number for it, 0 where that is not known.
    pub(super) index: u32,
    /// The interface's name, as the system shows it.
    pub(super) name: String,
    /// What tells it from another: the address with its prefix (of an IPv6
    /// one the prefix alone, since the rest changes by the day), its
    /// interface with the system's number, which one that is made anew does
    /// not get again, and on Linux how often that has lost its link, by which
    /// a cable that was out for a moment shows.
    ///
    /// **The same words are no proof that it is the same network** when
    /// nobody looked for a while: a laptop with a fixed address has the same
    /// one at every show. Other words are proof that something happened.
    pub(super) words: String,
}

/// All of them.
#[derive(Default)]
pub(super) struct Links(pub(super) Vec<Link>);

/// One of this computer's cards, with its name.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Named {
    pub(super) card: Card,
    pub(super) name: String,
}

impl Named {
    /// Whether a person means this one: by its name, or its address.
    fn is_called(&self, name: &str) -> bool {
        self.name == name || self.card.own.to_string() == name
    }
}

/// What leads to an address: the link that did when it was found.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Lead {
    /// [`Link::words`]; empty for this computer.
    pub(super) link: String,
    /// The card of that link; `None` for this computer.
    pub(super) on: Option<Named>,
    /// It was heard on that card, or a person chose it; else the routes led
    /// there by it.
    pub(super) heard: bool,
}

impl Lead {
    pub(super) fn via(&self) -> Via {
        match (&self.on, self.heard) {
            (None, _) => Via::Routes,
            (Some(on), true) => Via::Heard(on.card),
            (Some(on), false) => Via::RoutesBy(on.card),
        }
    }

    fn card(&self) -> Option<Card> {
        self.on.as_ref().map(|on| on.card)
    }
}

impl Links {
    pub(super) fn now() -> Links {
        let mut all = Vec::new();
        for i in if_addrs::get_if_addrs().unwrap_or_default() {
            let (ip, name) = (i.ip(), &i.name);
            if ip.is_loopback() || !i.is_oper_up() {
                continue;
            }
            let (own, prefix) = match &i.addr {
                if_addrs::IfAddr::V4(a) => (ip, a.prefixlen),
                if_addrs::IfAddr::V6(a) if a.ip.is_unicast_link_local() => continue,
                if_addrs::IfAddr::V6(a) => {
                    let host = u32::from(128u8.saturating_sub(a.prefixlen));
                    let mask = u128::MAX.checked_shl(host).unwrap_or(0);
                    let net = Ipv6Addr::from(u128::from(a.ip) & mask);
                    (net.into(), a.prefixlen)
                }
            };
            let lost = links_lost(name).unwrap_or_default();
            let index = i.index.unwrap_or_default();
            all.push(Link {
                ip,
                prefix,
                index,
                name: name.clone(),
                words: format!("{own}/{prefix} on {name} ({index}), lost {lost} times"),
            });
        }
        Links(all)
    }

    pub(super) fn has(&self, link: &str) -> bool {
        link.is_empty() || self.0.iter().any(|l| l.words == link)
    }

    pub(super) fn is_own(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.0.iter().any(|l| l.ip == ip)
    }

    /// What leads to an address that was announced on the interface with this
    /// number. An announcement speaks of its card's network only (2): `None`
    /// for an address in no subnet of that card, unless the routes lead there
    /// by that very card (then by the routes).
    pub(super) fn heard_on(&self, ip: IpAddr, index: u32) -> Option<Lead> {
        if self.is_own(ip) {
            return Some(THIS);
        }
        let mut is_it = self.0.iter().filter(|l| l.index == index);
        match is_it.find(|l| l.reaches(ip)) {
            Some(link) => Some(link.lead(true)),
            None => self.to(ip).filter(|lead| {
                let mut is_it = self.0.iter().filter(|l| l.index == index);
                is_it.any(|l| l.words == lead.link)
            }),
        }
    }

    /// This card, if it is there with a link.
    pub(super) fn of(&self, card: Card) -> Option<&Link> {
        let mut all = self.0.iter();
        all.find(|l| l.index == card.index && l.ip == card.own)
    }

    /// The card with this name, or this address of its own.
    pub(super) fn called(&self, name: &str) -> Option<&Link> {
        self.0.iter().find(|l| l.named().is_called(name))
    }

    /// By how many cards an address is in this computer's own subnets.
    pub(super) fn cards_to(&self, ip: IpAddr) -> usize {
        let all = self.0.iter().filter(|l| l.reaches(ip)).map(|l| l.index);
        all.collect::<BTreeSet<_>>().len()
    }

    /// The link that leads to this address, by the system's routes; `None`:
    /// none does. Nothing is sent.
    pub(super) fn to(&self, ip: IpAddr) -> Option<Lead> {
        if self.is_own(ip) {
            return Some(THIS);
        }
        let any: IpAddr = match ip {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = UdpSocket::bind((any, 0)).ok()?;
        // (Any port: a datagram socket's connect only looks up the route.)
        socket.connect((ip, 9)).ok()?;
        let from = socket.local_addr().ok()?.ip();
        self.0.iter().find(|l| l.ip == from).map(|l| l.lead(false))
    }

    /// Whether what led to this address still does. Of one that is called
    /// through its card that is so while the card's link is there.
    pub(super) fn still_lead(&self, ip: IpAddr, lead: &Lead) -> bool {
        if lead.heard {
            self.has(&lead.link)
        } else {
            self.to(ip).as_ref() == Some(lead)
        }
    }
}

/// What leads to what is on this computer.
const THIS: Lead = Lead {
    link: String::new(),
    on: None,
    heard: false,
};

impl Link {
    fn named(&self) -> Named {
        Named {
            card: Card {
                index: self.index,
                own: self.ip,
            },
            name: self.name.clone(),
        }
    }

    /// For a call that goes out of it whatever the routes say.
    pub(super) fn interface(&self) -> Option<Interface> {
        Some(Interface::new(NonZeroU32::new(self.index)?, self.ip))
    }

    /// As what leads to something.
    pub(super) fn lead(&self, heard: bool) -> Lead {
        Lead {
            link: self.words.clone(),
            on: Some(self.named()),
            heard,
        }
    }

    /// Whether an address is in its subnet.
    pub(super) fn reaches(&self, ip: IpAddr) -> bool {
        Prefix::new(self.ip, self.prefix).is_some_and(|p| p.contains(ip))
    }
}

/// How often an interface has lost its link since it is there.
#[cfg(target_os = "linux")]
fn links_lost(interface: &str) -> Option<u64> {
    let file = std::path::Path::new("/sys/class/net").join(interface);
    let text = std::fs::read_to_string(file.join("carrier_down_count")).ok()?;
    text.trim().parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn links_lost(_: &str) -> Option<u64> {
    None
}

/// One word on an address.
#[derive(Clone, Debug)]
struct Told {
    /// By whom: a full name, and behind a line break the interface's number.
    name: String,
    label: String,
    /// `None`: a DNS server names it, and no route leads there.
    lead: Option<Lead>,
    /// The routes lead there by that very link.
    routed: bool,
    /// It was said since that it is not there.
    gone: bool,
}

/// The one that is or was in use, or that a person chose (5, 6).
#[derive(Clone, Debug)]
struct Kept {
    on: Named,
    /// The routes led there by that card: when they do no more, it is over.
    by_routes: bool,
    /// It is over (5): its card has another address, or the routes lead there
    /// otherwise. What is on that card now may be called without a word; what
    /// is on another one not, or a cable that was out for a moment would hand
    /// it over.
    over: bool,
    /// When it last answered, or was chosen.
    at: Duration,
}

/// How long the first that is heard waits for another at the same address,
/// where two cards' subnets hold that (6).
pub(super) const WAIT: Duration = Duration::from_secs(3);

/// What is known of one address.
#[derive(Clone, Debug, Default)]
struct Here {
    told: Vec<Told>,
    kept: Option<Kept>,
    /// Two of this computer's cards have it in their subnets.
    shared: bool,
    /// Since when something is told of it, or something else than before.
    since: Duration,
    /// It was in no list when that was looked at last.
    unlisted: bool,
}

/// Which way an address is called.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Which<'a> {
    /// Nothing is known of it, or what led there does no more.
    Nothing,
    /// A DNS server names it, and no route led there.
    Unled,
    /// This one.
    One(&'a Lead),
    /// It is seen first whether there is another (6).
    Waits,
    /// None of several: a person has to choose (6), or the one in use is
    /// away and this is another (5).
    Asks,
}

/// Those at one address that a person may choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choices {
    /// The address they share.
    pub addr: SocketAddr,
    /// Whether they are Nodes, and not registries.
    pub nodes: bool,
    /// The card of the one that was in use and is away, and how long ago it
    /// last answered.
    pub away: Option<(String, Duration)>,
    /// Those that are there.
    pub there: Vec<Choice>,
}

/// One of [`Choices`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The name of its card.
    pub card: String,
    /// The name it is found by. Somebody else's text, with nothing hidden in
    /// it.
    pub label: String,
    /// A DNS server names it, and the routes lead there by that card.
    pub by_dns: bool,
}

/// One name at one address, heard on several cards and taken for one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenForOne {
    /// The address.
    pub addr: SocketAddr,
    /// The names of the cards.
    pub cards: Vec<String>,
    /// The card it is called through.
    pub using: String,
}

/// The ways to the registries, or to the Nodes.
#[derive(Clone, Debug, Default)]
pub(super) struct Ways {
    here: BTreeMap<SocketAddr, Here>,
    /// Which addresses each name was heard at.
    names: BTreeMap<String, Vec<SocketAddr>>,
    /// The one card that counts, by a setting: its name or its address.
    pub(super) only: Option<String>,
}

fn plain(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(canonical(addr.ip()), addr.port())
}

fn is_routed(links: &Links, addr: SocketAddr, lead: Option<&Lead>) -> bool {
    let by = lead.filter(|_| links.cards_to(addr.ip()) > 1);
    by.is_some_and(|by| {
        links
            .to(addr.ip())
            .is_some_and(|route| route.link == by.link)
    })
}

/// Without the interface's number.
fn full_name(name: &str) -> &str {
    name.split('\n').next().unwrap_or_default()
}

impl Here {
    /// Every word that counts now: of one that said goodbye only while there
    /// is no other; those the routes lead to first.
    fn counts(&self, only: Option<&str>) -> Vec<(&Told, &Lead)> {
        let of = |gone| {
            let all = self.told.iter().filter(move |t| t.gone == gone);
            let all = all.filter_map(|t| Some((t, t.lead.as_ref()?)));
            all.filter(move |(_, lead)| match (only, &lead.on) {
                (Some(only), Some(on)) => on.is_called(only),
                _ => true,
            })
        };
        let mut there: Vec<_> = of(false).collect();
        if there.is_empty() {
            there = of(true).collect();
        }
        there.sort_by_key(|(_, lead)| lead.heard);
        there
    }

    fn which(&self, now: Duration, only: Option<&str>) -> Which<'_> {
        let all = self.counts(only);
        let Some((_, first)) = all.first() else {
            let unled = self.told.iter().any(|t| !t.gone && t.lead.is_none());
            return if unled { Which::Unled } else { Which::Nothing };
        };
        if let Some(kept) = self.kept.as_ref().filter(|_| only.is_none()) {
            if kept.over {
                let of_card =
                    |lead: &Lead| lead.card().is_some_and(|c| c.index == kept.on.card.index);
                let waits = self.shared && now < self.since + WAIT;
                return match all.iter().all(|(_, lead)| of_card(lead)) {
                    _ if waits => Which::Waits,
                    true => Which::One(first),
                    false => Which::Asks,
                };
            }
            // (Also one that said goodbye, which anybody can say for it.)
            let own = all.iter().map(|(_, lead)| *lead);
            let own = own.chain(self.told.iter().filter_map(|t| t.lead.as_ref()));
            let mut own = own.filter(|lead| lead.card() == Some(kept.on.card));
            return own.next().map_or(Which::Asks, Which::One);
        }
        let of_one_card = all.iter().all(|(_, lead)| lead.card() == first.card());
        // (A computer with a cable and Wi-Fi in one network hears the same
        // one twice.)
        let name = full_name(&all[0].0.name);
        let of_one_name = all
            .iter()
            .all(|(t, l)| l.heard && full_name(&t.name) == name);
        if only.is_none() && self.shared && now < self.since + WAIT {
            Which::Waits
        } else if of_one_card {
            Which::One(first)
        } else if of_one_name {
            // (By the card that the routes lead out of, and if that is
            // neither a person has to say it. Which one is heard first is a
            // race that anybody can win.)
            let routed = all.iter().find(|(t, _)| t.routed);
            routed.map_or(Which::Asks, |(_, lead)| Which::One(lead))
        } else {
            Which::Asks
        }
    }
}

impl Ways {
    /// It is said to be at these addresses, each with what leads there.
    pub(super) fn heard(
        &mut self,
        now: Duration,
        name: &str,
        label: &str,
        at: Vec<(SocketAddr, Option<Lead>)>,
        links: &Links,
    ) {
        let all: Vec<SocketAddr> = at.iter().map(|(a, _)| plain(*a)).collect();
        for before in self
            .names
            .insert(name.into(), all.clone())
            .unwrap_or_default()
        {
            if let Some(h) = self
                .here
                .get_mut(&before)
                .filter(|_| !all.contains(&before))
            {
                h.told.retain(|t| t.name != name);
            }
        }
        for (addr, lead) in at {
            let addr = plain(addr);
            let h = self.here.entry(addr).or_default();
            if h.told.is_empty() {
                h.since = now;
            }
            h.unlisted = false;
            h.shared = links.cards_to(addr.ip()) > 1;
            let told = Told {
                name: name.into(),
                label: label.into(),
                routed: is_routed(links, addr, lead.as_ref()),
                lead,
                gone: false,
            };
            // (In its place: the first that was heard stays the first.)
            match h.told.iter_mut().find(|t| t.name == name) {
                Some(old) => *old = told,
                None => h.told.push(told),
            }
        }
    }

    /// It is said that it is not there.
    pub(super) fn lost(&mut self, name: &str) {
        for addr in self.names.get(name).into_iter().flatten() {
            if let Some(h) = self.here.get_mut(addr) {
                let told = h.told.iter_mut().filter(|t| t.name == name);
                told.for_each(|t| t.gone = true);
            }
        }
    }

    /// Nobody listens for announcements any more.
    pub(super) fn lost_all_heard(&mut self) {
        for h in self.here.values_mut() {
            let heard = |t: &&mut Told| t.lead.as_ref().is_some_and(|lead| lead.heard);
            h.told.iter_mut().filter(heard).for_each(|t| t.gone = true);
        }
    }

    /// Whether it is still to be seen, or chosen, which of several is called.
    pub(super) fn is_open(&self, now: Duration) -> bool {
        let only = self.only.as_deref();
        let mut all = self.here.values();
        all.any(|h| matches!(h.which(now, only), Which::Waits | Which::Asks))
    }

    /// Those heard under one full name on several cards, which are taken for
    /// one: the address, the cards' names, and the one that is used.
    pub(super) fn taken_for_one(&self, now: Duration) -> Vec<TakenForOne> {
        let of = |(addr, h): (&SocketAddr, &Here)| {
            let Which::One(lead) = h.which(now, self.only.as_deref()) else {
                return None;
            };
            let by = h.told.iter().find(|t| t.lead.as_ref() == Some(lead))?;
            let same = h.counts(self.only.as_deref()).into_iter();
            let same = same.filter(|(t, l)| l.heard && full_name(&t.name) == full_name(&by.name));
            let cards = same.filter_map(|(_, l)| Some(l.on.as_ref()?.name.clone()));
            let cards: BTreeSet<String> = cards.collect();
            (lead.heard && cards.len() > 1).then(|| TakenForOne {
                addr: *addr,
                cards: cards.into_iter().collect(),
                using: lead
                    .on
                    .as_ref()
                    .map(|on| on.name.clone())
                    .unwrap_or_default(),
            })
        };
        self.here.iter().filter_map(of).collect()
    }

    pub(super) fn which(&self, now: Duration, addr: SocketAddr) -> Which<'_> {
        let here = self.here.get(&plain(addr));
        here.map_or(Which::Nothing, |h| h.which(now, self.only.as_deref()))
    }

    /// The address with the way it is called, if it is called.
    pub(super) fn at(&self, now: Duration, addr: SocketAddr) -> Option<At> {
        match self.which(now, addr) {
            Which::One(lead) => Some(At {
                addr,
                via: lead.via(),
            }),
            Which::Unled => Some(addr.into()),
            _ => None,
        }
    }

    /// Whether something is told of it, and what led there still does.
    pub(super) fn is_led(&self, addr: SocketAddr) -> bool {
        self.here
            .get(&plain(addr))
            .is_some_and(|h| !h.told.is_empty())
    }

    /// Every address that something leads to.
    pub(super) fn led_to(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        let all = self.here.iter().filter(|(_, h)| !h.told.is_empty());
        all.map(|(addr, _)| *addr)
    }

    /// The links by which something was heard or named.
    pub(super) fn leads(&self) -> impl Iterator<Item = (IpAddr, &Lead)> {
        self.here.iter().flat_map(|(addr, h)| {
            let all = h.told.iter().filter_map(|t| t.lead.as_ref());
            all.map(|lead| (addr.ip(), lead))
        })
    }

    /// Whether every link that led somewhere still does (3).
    pub(super) fn all_lead(&self, links: &Links) -> bool {
        self.leads().all(|(ip, lead)| links.still_lead(ip, lead))
    }

    /// Forgets the words that came by a link that does not lead there any
    /// more (3); with `slept` all.
    pub(super) fn moved(&mut self, now: Duration, links: &Links, slept: bool) {
        for (addr, h) in &mut self.here {
            h.told.retain(|t| {
                let still = |lead| links.still_lead(addr.ip(), lead);
                !slept && t.lead.as_ref().is_none_or(still)
            });
            h.shared = links.cards_to(addr.ip()) > 1;
            let is_over = |k: &Kept| {
                let card = k.on.card;
                let led = |t: &Told| t.lead.as_ref().and_then(Lead::card) == Some(card);
                // (Its card has a link, and another address: this computer
                // is elsewhere with it, and the one that was in use is not
                // here.)
                let mut of_card = links
                    .0
                    .iter()
                    .filter(|l| l.index == card.index && l.ip.is_ipv4() == card.own.is_ipv4());
                let elsewhere =
                    of_card.clone().next().is_some() && of_card.all(|l| l.ip != card.own);
                elsewhere || k.by_routes && !h.told.iter().any(led)
            };
            let is_over = h.kept.as_ref().is_some_and(|k| !k.over && is_over(k));
            if let Some(kept) = h.kept.as_mut().filter(|_| is_over) {
                (kept.over, h.since) = (true, now);
            }
        }
    }

    /// A route may lead by now to what a DNS server names.
    pub(super) fn led(&mut self, links: &Links) {
        for (addr, h) in &mut self.here {
            for t in h.told.iter_mut().filter(|t| t.lead.is_none()) {
                t.lead = links.to(addr.ip());
            }
            // (Only where it counts: a route is looked up.)
            if h.shared {
                for t in &mut h.told {
                    t.routed = is_routed(links, *addr, t.lead.as_ref());
                }
            }
        }
    }

    /// This one answers (5).
    pub(super) fn is_in_use(&mut self, now: Duration, addr: SocketAddr) {
        let Some(h) = self.here.get_mut(&plain(addr)) else {
            return;
        };
        if let Which::One(lead) = h.which(now, self.only.as_deref()) {
            let by_routes = !lead.heard;
            h.kept = lead.on.clone().map(|on| Kept {
                on,
                by_routes,
                over: false,
                at: now,
            });
        }
    }

    /// A person chooses the one on this card. `false`: none is there.
    pub(super) fn choose(&mut self, now: Duration, addr: SocketAddr, card: &str) -> bool {
        let Some(h) = self.here.get_mut(&plain(addr)) else {
            return false;
        };
        let chosen = h.counts(None).into_iter().find_map(|(_, lead)| {
            let on = lead.on.as_ref().filter(|on| on.is_called(card))?;
            Some(Kept {
                on: on.clone(),
                by_routes: !lead.heard,
                over: false,
                at: now,
            })
        });
        let any = chosen.is_some();
        h.kept = chosen.or(h.kept.take());
        any
    }

    /// The name of the one that is called, or of the first.
    pub(super) fn label(&self, now: Duration, addr: SocketAddr) -> Option<&str> {
        let h = self.here.get(&plain(addr))?;
        let one = match h.which(now, self.only.as_deref()) {
            Which::One(lead) => h.told.iter().find(|t| t.lead.as_ref() == Some(lead)),
            _ => None,
        };
        one.or(h.told.first()).map(|t| t.label.as_str())
    }

    /// The name of the card it is called through, where two hold the address.
    pub(super) fn card(&self, now: Duration, addr: SocketAddr) -> Option<&str> {
        let h = self.here.get(&plain(addr)).filter(|h| h.shared)?;
        match h.which(now, self.only.as_deref()) {
            Which::One(lead) => Some(lead.on.as_ref()?.name.as_str()),
            _ => None,
        }
    }

    /// Those that a person has to choose from.
    pub(super) fn choices(&self, now: Duration, nodes: bool) -> Vec<Choices> {
        let only = self.only.as_deref();
        let asks = |h: &&Here| h.which(now, only) == Which::Asks;
        let all = self.here.iter().filter(|(_, h)| asks(h));
        let of = |(addr, h): (&SocketAddr, &Here)| {
            let mut there: Vec<Choice> = Vec::new();
            for (t, lead) in h.counts(None) {
                let Some(on) = &lead.on else { continue };
                if there.iter().all(|c| c.card != on.name) {
                    there.push(Choice {
                        card: on.name.clone(),
                        label: anyway_dns::text::shown(&t.label).to_string(),
                        by_dns: !lead.heard,
                    });
                }
            }
            let away = h.kept.as_ref();
            Choices {
                addr: *addr,
                nodes,
                away: away.map(|k| (k.on.name.clone(), now.saturating_sub(k.at))),
                there,
            }
        };
        all.map(of).collect()
    }

    /// Forgets those that were in no list twice (10: whoever has them is told
    /// in between).
    pub(super) fn keep(&mut self, listed: &BTreeSet<SocketAddr>) {
        self.here.retain(|addr, h| {
            let was = std::mem::replace(&mut h.unlisted, !listed.contains(addr));
            !(was && h.unlisted)
        });
        let here = &self.here;
        self.names
            .retain(|_, all| all.iter().any(|addr| here.contains_key(addr)));
    }

    /// Nothing is there as far as is known; what was in use stays so.
    pub(super) fn forget(&mut self) {
        self.names.clear();
        self.here.values_mut().for_each(|h| h.told.clear());
        self.here.retain(|_, h| h.kept.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, n])
    }

    fn at(n: u8) -> SocketAddr {
        SocketAddr::new(ip(n), 80)
    }

    /// The studio's cable is 1, the hotel's Wi-Fi 2, by default in subnets of
    /// the same numbers.
    fn link(index: u32, own: IpAddr, lost: u32) -> Link {
        Link {
            ip: own,
            prefix: 24,
            index,
            name: ["", "Ethernet", "Wi-Fi"][index as usize].into(),
            words: format!("{own} on {index}, lost {lost} times"),
        }
    }

    fn both(lost: u32) -> Links {
        Links(vec![link(1, ip(101), lost), link(2, ip(102), 0)])
    }

    fn wifi() -> Links {
        Links(vec![link(2, ip(102), 0)])
    }

    fn hear(w: &mut Ways, now: u64, name: &str, n: u8, index: u32, links: &Links) {
        let name = format!("{name}\n{index}");
        let lead = links.heard_on(ip(n), index);
        let all = lead.map(|lead| (at(n), Some(lead))).into_iter().collect();
        w.heard(s(now), &name, &name, all, links);
    }

    /// The card that is called: 0 for none that is known, 9 when a person has
    /// to choose, 8 while it is waited.
    fn which(w: &Ways, now: u64, n: u8) -> u32 {
        match w.which(s(now), at(n)) {
            Which::One(lead) => lead.card().unwrap().index,
            Which::Asks => 9,
            Which::Waits => 8,
            Which::Nothing | Which::Unled => 0,
        }
    }

    #[test]
    fn where_one_card_is_or_one_registry_nobody_is_asked() {
        let one = Links(vec![link(1, ip(101), 0)]);
        let mut w = Ways::default();
        hear(&mut w, 1, "hall", 5, 1, &one);
        assert_eq!(which(&w, 1, 5), 1, "at once");
        // Two cards, and one registry: after it was seen that there is no
        // other.
        let mut w = Ways::default();
        hear(&mut w, 1, "hall", 5, 1, &both(0));
        assert_eq!((which(&w, 1, 5), which(&w, 4, 5)), (8, 1));
        assert!(w.choices(s(4), false).is_empty());
        // The same one heard on both, which are in one network.
        let mut w = Ways::default();
        hear(&mut w, 1, "hall", 5, 2, &both(0));
        hear(&mut w, 2, "hall", 5, 1, &both(0));
        assert_eq!(which(&w, 9, 5), 9, "the routes lead there by neither");
        // By the card that the routes lead out of, whichever is heard first.
        w.here.get_mut(&at(5)).unwrap().told[1].routed = true;
        assert_eq!(which(&w, 9, 5), 1);
        let one = &w.taken_for_one(s(9))[0];
        assert_eq!((one.using.as_str(), one.cards.len()), ("Ethernet", 2));
    }

    #[test]
    fn a_name_that_is_at_another_address_is_not_at_the_one_before() {
        let one = Links(vec![link(1, ip(101), 0)]);
        let mut w = Ways::default();
        hear(&mut w, 1, "hall", 5, 1, &one);
        hear(&mut w, 1, "room", 5, 1, &one);
        hear(&mut w, 2, "hall", 6, 1, &one);
        assert_eq!((which(&w, 2, 5), which(&w, 2, 6)), (1, 1));
        w.lost("room\n1");
        hear(&mut w, 3, "room", 7, 1, &one);
        assert_eq!((which(&w, 3, 5), which(&w, 3, 7)), (0, 1));
    }

    #[test]
    fn an_announcement_speaks_of_its_cards_network_only() {
        let elsewhere = IpAddr::from([198, 51, 100, 7]);
        let links = Links(vec![link(1, ip(101), 0), link(2, elsewhere, 0)]);
        assert!(links.heard_on(ip(5), 1).is_some());
        assert_eq!(links.heard_on(ip(5), 2), None);
        assert_eq!(links.heard_on(ip(5), 3), None);
        assert_eq!(links.heard_on(ip(101), 2).unwrap().via(), Via::Routes);
    }

    #[test]
    fn of_two_none_is_called_before_a_person_chooses() {
        let mut w = Ways::default();
        hear(&mut w, 1, "evil", 5, 2, &both(0));
        hear(&mut w, 2, "hall", 5, 1, &both(0));
        assert_eq!(which(&w, 9, 5), 9);
        assert_eq!(w.at(s(9), at(5)), None);
        let asked = &w.choices(s(9), false)[0];
        assert_eq!((asked.addr, &asked.away), (at(5), &None));
        let cards: Vec<&str> = asked.there.iter().map(|c| c.card.as_str()).collect();
        assert_eq!(cards, ["Wi-Fi", "Ethernet"]);
        assert!(!w.choose(s(9), at(5), "eth7") && !w.choose(s(9), at(6), "Wi-Fi"));
        assert!(w.choose(s(9), at(5), "Ethernet"));
        assert_eq!(which(&w, 9, 5), 1);
        assert!(w.choose(s(9), at(5), "192.0.2.102"));
        assert_eq!(which(&w, 9, 5), 2);
        // A goodbye that anybody can say for it does not hand it over.
        assert!(w.choose(s(9), at(5), "Ethernet"));
        w.lost("hall\n1");
        assert_eq!(which(&w, 9, 5), 1);
    }

    #[test]
    fn the_one_in_use_stays_so_while_it_is_away() {
        let mut w = Ways::default();
        hear(&mut w, 1, "hall", 5, 1, &both(0));
        w.is_in_use(s(10), at(5));
        hear(&mut w, 11, "evil", 5, 2, &both(0));
        assert_eq!(which(&w, 20, 5), 1);
        w.is_in_use(s(20), at(5));
        // The cable is out: the other is not called by itself, and it is said
        // which is away since when.
        w.moved(s(21), &wifi(), false);
        assert_eq!(which(&w, 80, 5), 9);
        let asked = &w.choices(s(80), false)[0];
        assert_eq!(asked.away, Some(("Ethernet".into(), s(60))));
        assert_eq!(asked.there.len(), 1);
        // Also where it is the same one by its name (a cable and Wi-Fi in one
        // network): nothing goes on by itself.
        hear(&mut w, 81, "hall", 5, 2, &wifi());
        assert_eq!(which(&w, 90, 5), 9);
        // The cable is back, and it is heard on it again: as before.
        w.moved(s(91), &both(1), false);
        assert_eq!(which(&w, 91, 5), 9);
        hear(&mut w, 92, "hall", 5, 1, &both(1));
        assert_eq!(which(&w, 92, 5), 1);
        // A person says yes to the other while it is out.
        w.moved(s(100), &wifi(), false);
        assert!(w.choose(s(101), at(5), "Wi-Fi"));
        assert_eq!(which(&w, 101, 5), 2);
    }

    #[test]
    fn it_is_over_when_its_card_has_another_address() {
        let mut w = Ways::default();
        hear(&mut w, 1, "hall", 5, 1, &both(0));
        w.is_in_use(s(10), at(5));
        hear(&mut w, 11, "evil", 5, 2, &both(0));
        // At the next show, where the cable's network gives it another one of
        // the same numbers: what is there is heard first, and then asked.
        let next = Links(vec![link(1, ip(77), 1), link(2, ip(102), 0)]);
        w.moved(s(20), &next, false);
        assert_eq!(which(&w, 20, 5), 8);
        hear(&mut w, 21, "room", 5, 1, &next);
        assert_eq!(which(&w, 24, 5), 9);
        // With the next show's alone nobody is asked.
        w.lost("evil\n2");
        assert_eq!(which(&w, 25, 5), 1);
    }

    #[test]
    fn a_dns_servers_word_goes_before_an_announcement_of_its_card() {
        // (The routes are given here, not asked for.)
        let by_routes = |index: usize, links: &Links| links.0[index].lead(false);
        let links = both(0);
        let mut w = Ways::default();
        let dns = vec![(at(5), Some(by_routes(0, &links)))];
        w.heard(s(1), "hall.example.com", "Hall", dns.clone(), &links);
        hear(&mut w, 1, "other", 5, 1, &links);
        let one = Some(At {
            addr: at(5),
            via: by_routes(0, &links).via(),
        });
        assert_eq!(w.at(s(9), at(5)), one);
        // Announced on another card, too: both are shown.
        hear(&mut w, 9, "evil", 5, 2, &links);
        assert_eq!(which(&w, 9, 5), 9);
        assert!(w.choices(s(9), false)[0].there[0].by_dns);
        // One in use by the routes stays so, for as long as they lead there.
        let mut w = Ways::default();
        w.heard(s(1), "hall.example.com", "Hall", dns, &links);
        w.is_in_use(s(9), at(5));
        hear(&mut w, 9, "evil", 5, 2, &links);
        assert_eq!(which(&w, 9, 5), 1);
        w.moved(s(10), &both(1), false);
        assert_eq!(which(&w, 20, 5), 9, "and nobody steps in for it");
    }

    #[test]
    fn a_setting_names_the_card() {
        let mut w = Ways {
            only: Some("Ethernet".into()),
            ..Ways::default()
        };
        hear(&mut w, 1, "evil", 5, 2, &both(0));
        assert_eq!(which(&w, 9, 5), 0);
        hear(&mut w, 9, "hall", 5, 1, &both(0));
        assert_eq!(which(&w, 9, 5), 1);
        w.moved(s(10), &wifi(), false);
        assert_eq!(which(&w, 20, 5), 0);
        assert!(w.choices(s(20), false).is_empty());
    }

    #[test]
    fn what_is_forgotten_keeps_its_way_until_the_list_was_told() {
        let mut w = Ways::default();
        let one = Links(vec![link(1, ip(101), 0)]);
        hear(&mut w, 1, "hall", 5, 1, &one);
        w.lost("hall\n1");
        w.keep(&BTreeSet::new());
        assert_eq!(which(&w, 1, 5), 1);
        w.keep(&BTreeSet::new());
        assert_eq!(which(&w, 1, 5), 0);
    }
}
