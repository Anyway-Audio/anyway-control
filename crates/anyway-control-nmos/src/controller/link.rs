// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Every link a registry or a Node gives is read here, whatever it is
//! for: a subscription's `ws_href`, a Node's `href` and
//! `api.endpoints`, a Device's `controls[].href`, a Sender's
//! `manifest_href`.
//!
//! A link is somebody else's text that tells this program where to
//! connect, so a hostile source could aim it at a third party, or at
//! this machine itself. A link is used only when:
//!
//! - its scheme is the one expected (`http` or `ws`; this crate has no
//!   TLS);
//! - it has no userinfo (`user@host`);
//! - it has no control character, space or backslash anywhere;
//! - its host is an IP address literal, written the plain way: no name
//!   is ever looked up for a link. One host: no group, no broadcast, no
//!   IPv4 address in an old IPv6 form;
//! - it has only ASCII characters, as a URL does;
//! - an IPv6 link-local address is on the link its source was reached
//!   on: the source's own zone is taken, and none that a link names;
//! - its host is not a loopback address, unless the source it came from
//!   was itself reached on loopback, and is never the unspecified
//!   address.
//!
//! Two rules are the caller's, because they need what this crate does
//! not have: the address must be one its peer filter admits (the local
//! subnets and what a person allowed), and no redirect is followed. And
//! nothing is fetched on sight: a `manifest_href` or a `controls[].href`
//! is called only when a person acts on that resource.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use serde::{Deserialize, Serialize};

/// The scheme a link must have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// `http://`.
    Http,
    /// `ws://`.
    Ws,
}

/// Why a link is not used.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkFault {
    /// A control character, a space or a backslash in it.
    Character,
    /// Not the scheme expected.
    Scheme,
    /// It has userinfo (`user@`).
    Userinfo,
    /// Its host is not an IP address literal with an optional port, or
    /// is the unspecified address.
    NotAnAddress,
    /// It points at a loopback address, and its source was not reached
    /// on loopback.
    Loopback,
    /// It must point at its source's own address, and points elsewhere.
    Elsewhere,
    /// Its path is too long or has a fragment, or it has none where one
    /// is needed.
    BadPath,
    /// Its address is not one the caller's peer filter admits.
    NotAdmitted,
}

impl core::fmt::Display for LinkFault {
    /// For a person: "link refused: ...".
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            LinkFault::Character => "link refused: a character that has no place in a link",
            LinkFault::Scheme => "link refused: not http or ws",
            LinkFault::Userinfo => "link refused: userinfo",
            LinkFault::NotAnAddress => "link refused: not an address",
            LinkFault::Loopback => "link refused: loopback",
            LinkFault::Elsewhere => "link refused: not at its registry's address",
            LinkFault::BadPath => "link refused: its path",
            LinkFault::NotAdmitted => "link refused: not an address that is allowed here",
        })
    }
}

/// A link that may be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Where to connect (port 80 when the link names none).
    pub addr: At,
    /// The request target: the link's path and query, `/` when it has
    /// none.
    pub target: String,
}

/// The caller's peer filter: the addresses this program may call (the
/// local subnets, and what a person allowed). This crate has no such
/// list of its own, so whatever calls a device's link takes one of
/// these, and gets an [`Admitted`] link only through it.
pub trait PeerFilter {
    /// Whether `addr` may be called.
    fn admits(&self, addr: IpAddr) -> bool;
}

impl<F: Fn(IpAddr) -> bool> PeerFilter for F {
    fn admits(&self, addr: IpAddr) -> bool {
        self(addr)
    }
}

/// One of this computer's network cards: the system's number for it, and the
/// address of its own that it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Card {
    /// The interface's index.
    pub index: u32,
    /// Its own address.
    pub own: IpAddr,
}

/// The way to an address, as it was found. Two cards of one computer may be in
/// subnets of the same numbers, and then an address alone does not say who
/// answers there.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Via {
    /// By the system's routes: nobody said more.
    #[default]
    Routes,
    /// By the routes, which led out of this card when a DNS server named it.
    RoutesBy(Card),
    /// It was heard on this card.
    Heard(Card),
    /// By this card: a person's word.
    Named(Card),
}

/// An address, and the way to it. It goes with every call to a source, and to
/// a device that the source tells of: so no later word on the same address
/// changes where that call goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct At {
    /// The address.
    pub addr: SocketAddr,
    /// The way.
    pub via: Via,
}

impl From<SocketAddr> for At {
    /// By the routes.
    fn from(addr: SocketAddr) -> At {
        At {
            addr,
            via: Via::Routes,
        }
    }
}

impl At {
    /// In words, for whoever knows a registry by its name (a
    /// [`Registrar`](crate::registration::Registrar)): the address, and behind
    /// a space the way, if more is known than the routes.
    pub fn name(&self) -> String {
        let (word, card) = match self.via {
            Via::Routes => return self.addr.to_string(),
            Via::RoutesBy(card) => ("by-routes", card),
            Via::Heard(card) => ("heard-on", card),
            Via::Named(card) => ("named-on", card),
        };
        format!("{} {word} {} {}", self.addr, card.index, card.own)
    }

    /// What [`name`](Self::name) says.
    pub fn from_name(name: &str) -> Option<At> {
        let mut words = name.split(' ');
        let addr: SocketAddr = words.next()?.parse().ok()?;
        let Some(word) = words.next() else {
            return Some(addr.into());
        };
        let card = Card {
            index: words.next()?.parse().ok()?,
            own: words.next()?.parse().ok()?,
        };
        let via = match word {
            "by-routes" => Via::RoutesBy(card),
            "heard-on" => Via::Heard(card),
            "named-on" => Via::Named(card),
            _ => return None,
        };
        words.next().is_none().then_some(At { addr, via })
    }
}

impl core::ops::Deref for At {
    type Target = SocketAddr;

    fn deref(&self) -> &SocketAddr {
        &self.addr
    }
}

impl core::fmt::Display for At {
    /// The address.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.addr.fmt(f)
    }
}

impl core::str::FromStr for At {
    type Err = std::net::AddrParseError;

    /// An address, by the routes.
    fn from_str(text: &str) -> Result<At, Self::Err> {
        text.parse::<SocketAddr>().map(At::from)
    }
}

impl PartialEq<At> for SocketAddr {
    fn eq(&self, other: &At) -> bool {
        *self == other.addr
    }
}

impl PartialEq<SocketAddr> for At {
    /// The address, whatever the way.
    fn eq(&self, other: &SocketAddr) -> bool {
        self.addr == *other
    }
}

/// A [`Link`] whose address the caller's [`PeerFilter`] admits: the only
/// kind a call to a device is made from. There is no way to one but
/// [`admit`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Admitted {
    addr: At,
    target: String,
}

impl Admitted {
    /// Where to connect.
    pub fn addr(&self) -> At {
        self.addr
    }

    /// The request target.
    pub fn target(&self) -> &str {
        &self.target
    }
}

/// Lets a checked link through the caller's peer filter.
pub fn admit(link: Link, peers: &dyn PeerFilter) -> Result<Admitted, LinkFault> {
    if !peers.admits(plain(link.addr.ip())) {
        return Err(LinkFault::NotAdmitted);
    }
    Ok(Admitted {
        addr: link.addr,
        target: link.target,
    })
}

/// An IPv4-mapped IPv6 address as the IPv4 address it is.
fn plain(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Whether two addresses are the same host.
pub(crate) fn same_host(a: IpAddr, b: IpAddr) -> bool {
    plain(a) == plain(b)
}

/// The address at which the source of a link was reached: from a
/// `SocketAddr`, with the zone of an IPv6 link-local one; from an
/// `IpAddr`, without; from an [`At`], with the way there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reached {
    ip: IpAddr,
    zone: u32,
    via: Via,
}

impl From<IpAddr> for Reached {
    fn from(ip: IpAddr) -> Reached {
        Reached {
            ip,
            zone: 0,
            via: Via::Routes,
        }
    }
}

impl From<SocketAddr> for Reached {
    fn from(addr: SocketAddr) -> Reached {
        let zone = match addr {
            SocketAddr::V6(v6) => v6.scope_id(),
            SocketAddr::V4(_) => 0,
        };
        Reached {
            ip: addr.ip(),
            zone,
            via: Via::Routes,
        }
    }
}

impl From<At> for Reached {
    /// What it tells of is called the same way.
    fn from(at: At) -> Reached {
        Reached {
            via: at.via,
            ..at.addr.into()
        }
    }
}

/// Whether an address (an IPv4-mapped one as IPv4) is one host's.
fn is_a_host(ip: IpAddr) -> bool {
    match ip {
        // 0.0.0.0/8 is "this network"; 240.0.0.0/4 holds the broadcast.
        IpAddr::V4(v4) => !v4.is_multicast() && !matches!(v4.octets()[0], 0 | 240..),
        // `::/96`: IPv4 addresses in a form no longer used, `::` and
        // `::1`. The last alone is a host.
        IpAddr::V6(v6) => !v6.is_multicast() && (v6.is_loopback() || v6.segments()[..6] != [0; 6]),
    }
}

/// The longest request target taken from a link.
pub const MAX_TARGET_BYTES: usize = 1_024;

/// Reads `href`, which came from the source reached at `from`, and lets
/// it through only by the rules of this module.
pub fn check(href: &str, scheme: Scheme, from: impl Into<Reached>) -> Result<Link, LinkFault> {
    let from = from.into();
    if href.chars().any(|c| !c.is_ascii_graphic() || c == '\\') {
        return Err(LinkFault::Character);
    }
    let prefix = match scheme {
        Scheme::Http => "http://",
        Scheme::Ws => "ws://",
    };
    let rest = href
        .get(..prefix.len())
        .filter(|s| s.eq_ignore_ascii_case(prefix))
        .map(|_| &href[prefix.len()..])
        .ok_or(LinkFault::Scheme)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains('@') {
        return Err(LinkFault::Userinfo);
    }
    // An address literal with an optional port, as `std` reads them:
    // four decimal parts, or brackets around IPv6. No other spelling of
    // an address (hex, one number, a zone) is taken.
    // (`std` does read a zone that is a number, with a port.)
    if authority.contains('%') {
        return Err(LinkFault::NotAnAddress);
    }
    let mut addr: SocketAddr = match authority.parse::<SocketAddr>() {
        Ok(addr) => addr,
        Err(_) => {
            let bracketed = authority
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'));
            let ip: IpAddr = bracketed
                .unwrap_or(authority)
                .parse()
                .map_err(|_| LinkFault::NotAnAddress)?;
            if ip.is_ipv6() != bracketed.is_some() {
                return Err(LinkFault::NotAnAddress);
            }
            SocketAddr::new(ip, 80)
        }
    };
    let ip = plain(addr.ip());
    if !is_a_host(ip) || addr.port() == 0 {
        return Err(LinkFault::NotAnAddress);
    }
    if ip.is_loopback() && !plain(from.ip).is_loopback() {
        return Err(LinkFault::Loopback);
    }
    if let SocketAddr::V6(v6) = &mut addr {
        let link_local = |ip: &Ipv6Addr| ip.is_unicast_link_local();
        if link_local(v6.ip()) {
            match from.ip {
                IpAddr::V6(own) if link_local(&own) && from.zone != 0 => {
                    v6.set_scope_id(from.zone);
                }
                // Not known which link it is on.
                _ => return Err(LinkFault::NotAnAddress),
            }
        }
    }
    if tail.len() > MAX_TARGET_BYTES || tail.contains('#') {
        return Err(LinkFault::BadPath);
    }
    let target = match tail.chars().next() {
        None => "/".to_string(),
        Some('/') => tail.to_string(),
        // A query with no path.
        Some(_) => format!("/{tail}"),
    };
    let addr = At {
        addr,
        via: from.via,
    };
    Ok(Link { addr, target })
}

/// Reads a subscription's `ws_href`: by [`check`], and at the address of
/// the registry that gave it (`own`), whatever the port. It must have a
/// path.
pub fn check_ws(href: &str, own: impl Into<Reached>) -> Result<Link, LinkFault> {
    let own = own.into();
    let link = check(href, Scheme::Ws, own)?;
    if !same_host(link.addr.ip(), own.ip) {
        return Err(LinkFault::Elsewhere);
    }
    if link.target == "/" && !href.ends_with('/') {
        return Err(LinkFault::BadPath);
    }
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_is_the_same_when_it_is_read_again() {
        let addr: SocketAddr = "192.0.2.5:8010".parse().unwrap();
        let card = Card {
            index: 7,
            own: "192.0.2.1".parse().unwrap(),
        };
        let all = [
            Via::Routes,
            Via::RoutesBy(card),
            Via::Heard(card),
            Via::Named(card),
        ];
        for via in all {
            let at = At { addr, via };
            assert_eq!(At::from_name(&at.name()), Some(at));
            // What is found by it goes the same way.
            let link = check("http://192.0.2.9/x", Scheme::Http, at).unwrap();
            assert_eq!((link.addr.addr.port(), link.addr.via), (80, via));
        }
        for not in [
            "",
            "x",
            "192.0.2.5",
            "192.0.2.5:80 heard-on 7",
            "192.0.2.5:80 heard-on 7 192.0.2.1 x",
        ] {
            assert_eq!(At::from_name(not), None, "{not}");
        }
    }

    fn own() -> IpAddr {
        "192.0.2.5".parse().unwrap()
    }

    #[test]
    fn a_ws_href_is_used_only_at_the_sources_own_address() {
        let ok = |href: &str| check_ws(href, own());
        assert_eq!(
            ok("ws://192.0.2.5:8010/x-nmos/query/v1.3/subscriptions/a/ws"),
            Ok(Link {
                addr: "192.0.2.5:8010".parse::<SocketAddr>().unwrap().into(),
                target: "/x-nmos/query/v1.3/subscriptions/a/ws".into()
            })
        );
        // Another port of the same host (other makers' registries serve
        // their WebSockets on one), no port, any case of scheme.
        assert_eq!(ok("WS://192.0.2.5/ws").unwrap().addr.port(), 80);
        assert_eq!(ok("ws://192.0.2.5:9/ws").unwrap().addr.port(), 9);
        for (href, fault) in [
            ("wss://192.0.2.5/ws", LinkFault::Scheme),
            ("http://192.0.2.5/ws", LinkFault::Scheme),
            ("ws:/192.0.2.5/ws", LinkFault::Scheme),
            ("", LinkFault::Scheme),
            ("ws://registry.example/ws", LinkFault::NotAnAddress),
            ("ws://192.0.2.5@198.51.100.7/ws", LinkFault::Userinfo),
            ("ws://user:pw@192.0.2.5/ws", LinkFault::Userinfo),
            ("ws://@192.0.2.5/ws", LinkFault::Userinfo),
            ("ws://192.0.2.5:99999/ws", LinkFault::NotAnAddress),
            ("ws://192.0.2.5:0/ws", LinkFault::NotAnAddress),
            ("ws://0xc0.0.2.5/ws", LinkFault::NotAnAddress),
            ("ws://3221225989/ws", LinkFault::NotAnAddress),
            ("ws://192.0.2.05/ws", LinkFault::NotAnAddress),
            ("ws://2001:db8::1/ws", LinkFault::NotAnAddress),
            ("ws://[192.0.2.5]/ws", LinkFault::NotAnAddress),
            ("ws://[2001:db8::1%eth0]/ws", LinkFault::NotAnAddress),
            ("ws://0.0.0.0/ws", LinkFault::NotAnAddress),
            ("ws://0.0.0.1/ws", LinkFault::NotAnAddress),
            ("ws://255.255.255.255/ws", LinkFault::NotAnAddress),
            ("ws://239.1.1.1/ws", LinkFault::NotAnAddress),
            ("ws://[ff02::1]/ws", LinkFault::NotAnAddress),
            ("ws://[::ffff:239.1.1.1]/ws", LinkFault::NotAnAddress),
            ("ws://[::127.0.0.1]/ws", LinkFault::NotAnAddress),
            ("ws://[::192.0.2.5]/ws", LinkFault::NotAnAddress),
            ("ws://[2001:db8::1%5]:80/ws", LinkFault::NotAnAddress),
            ("ws://192.0.2.5/\u{e9}", LinkFault::Character),
            ("ws://192.0.2.5/\u{202e}", LinkFault::Character),
            ("ws://[::]/ws", LinkFault::NotAnAddress),
            ("ws://198.51.100.7/ws", LinkFault::Elsewhere),
            ("ws://[2001:db8::1]:80/ws", LinkFault::Elsewhere),
            ("ws://127.0.0.1/ws", LinkFault::Loopback),
            ("ws://[::1]/ws", LinkFault::Loopback),
            ("ws://[::ffff:127.0.0.1]/ws", LinkFault::Loopback),
            ("ws://127.8.9.10/ws", LinkFault::Loopback),
            ("ws://192.0.2.5", LinkFault::BadPath),
            ("ws://192.0.2.5/a#b", LinkFault::BadPath),
            ("ws://192.0.2.5/a b", LinkFault::Character),
            ("ws://192.0.2.5/a\r\nX: y", LinkFault::Character),
            ("ws://192.0.2.5/a\u{85}", LinkFault::Character),
            ("ws://192.0.2.5\\@198.51.100.7/ws", LinkFault::Character),
            ("ws://192.0.2.5/\u{a0}", LinkFault::Character),
            (" ws://192.0.2.5/ws", LinkFault::Character),
        ] {
            assert_eq!(ok(href), Err(fault), "{href:?}");
        }
        let long = format!("ws://192.0.2.5/{}", "a".repeat(MAX_TARGET_BYTES));
        assert_eq!(ok(&long), Err(LinkFault::BadPath));
        // An IPv6 source, and an IPv4 source seen as mapped.
        let v6: IpAddr = "2001:db8::1".parse().unwrap();
        assert!(check_ws("ws://[2001:db8::1]:8010/ws", v6).is_ok());
        let mapped: IpAddr = "::ffff:192.0.2.5".parse().unwrap();
        assert!(check_ws("ws://192.0.2.5/ws", mapped).is_ok());
    }

    #[test]
    fn a_link_local_address_is_on_the_link_of_its_source() {
        let own: SocketAddr = "[fe80::5%3]:8010".parse().unwrap();
        let link = check_ws("ws://[fe80::5]:8011/ws", own).unwrap();
        assert_eq!(link.addr, "[fe80::5%3]:8011".parse::<At>().unwrap());
        // A device on the same link, and one that is not link-local.
        let link = check("http://[fe80::9]/", Scheme::Http, own).unwrap();
        assert_eq!(link.addr, "[fe80::9%3]:80".parse::<At>().unwrap());
        assert!(check("http://192.0.2.9/", Scheme::Http, own).is_ok());
        // A link's own zone is never taken, nor is one guessed.
        for (href, from) in [
            ("http://[fe80::9%4]:80/", own),
            ("http://[fe80::9]/", "192.0.2.5:80".parse().unwrap()),
            ("http://[fe80::9]/", "[2001:db8::1]:80".parse().unwrap()),
            ("http://[fe80::9]/", "[fe80::5]:80".parse().unwrap()),
        ] {
            assert_eq!(
                check(href, Scheme::Http, from),
                Err(LinkFault::NotAnAddress),
                "{href} from {from}"
            );
        }
    }

    #[test]
    fn loopback_is_taken_only_from_a_source_on_loopback() {
        // The review of 12-22, finding 6: a registry on the network could
        // send this program to its own machine.
        let lan = own();
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let local6: IpAddr = "::1".parse().unwrap();
        for href in [
            "http://127.0.0.1:8080/x-nmos/connection/v1.1/",
            "http://[::1]:8080/sdp",
            "http://127.0.0.2/",
        ] {
            assert_eq!(check(href, Scheme::Http, lan), Err(LinkFault::Loopback));
            assert!(check(href, Scheme::Http, local).is_ok(), "{href}");
            assert!(check(href, Scheme::Http, local6).is_ok(), "{href}");
        }
        // A registry on loopback may name a device on the network: the
        // caller's peer filter decides that.
        assert!(check("http://192.0.2.9/sdp", Scheme::Http, local).is_ok());
        // An `http` link may point at another host than its source (a
        // Device's controls are on its Node, not on the registry).
        let link = check("http://198.51.100.7:3212/x?y=1", Scheme::Http, lan).unwrap();
        assert_eq!(link.addr, "198.51.100.7:3212".parse::<At>().unwrap());
        assert_eq!(link.target, "/x?y=1");
        // No path is `/`; a query alone keeps its place.
        assert_eq!(
            check("http://192.0.2.9", Scheme::Http, lan).unwrap().target,
            "/"
        );
        assert_eq!(
            check("http://192.0.2.9?a=b", Scheme::Http, lan)
                .unwrap()
                .target,
            "/?a=b"
        );
        assert_eq!(
            check("http://u@192.0.2.9/", Scheme::Http, lan),
            Err(LinkFault::Userinfo)
        );
        assert_eq!(
            check("https://192.0.2.9/", Scheme::Http, lan),
            Err(LinkFault::Scheme)
        );
        assert_eq!(
            check("ws://192.0.2.9/", Scheme::Http, lan),
            Err(LinkFault::Scheme)
        );
        // What a person reads.
        assert_eq!(LinkFault::Loopback.to_string(), "link refused: loopback");
    }
}
