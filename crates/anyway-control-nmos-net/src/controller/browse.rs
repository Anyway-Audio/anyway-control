// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Finding registries and Nodes by DNS-SD (feature `browse`): registries
//! through the network's DNS server and by multicast DNS, Nodes by multicast
//! DNS only.
//!
//! **Looking announces nothing.** A browse sends questions; this module
//! registers no service, and with none registered the driver claims no
//! host name either.
//!
//! - [`Look`] browses for `_nmos-query._tcp` and gives the list to a
//!   [`Reader`], with the registries that a person named. Only while none
//!   answers does it browse for `_nmos-node._tcp` too, as IS-04 v1.3 has it ("Discovery - Peer to Peer Operation",
//!   "Client Interaction Procedure").
//! - [`ToRegister`] browses for `_nmos-register._tcp`, for a program that
//!   shows its own Node.
//!
//! What an announcement counts for, and how long something stays listed
//! whose announcement ended, is [`Registries`]' and, for Nodes,
//! [`Announced`]'s.
//!
//! # What a stranger can still do
//!
//! Anybody can announce a registry. One that answers, for 10 s without a
//! break, is read like any other, and
//! [`Sources::not_in_it`](anyway_control_nmos::controller::sources::Sources::not_in_it)
//! then says how much of what was there is not in it. And one who announces
//! a new address with a better priority every few seconds, each of them
//! dead, keeps the right one waiting for as long as that goes on: those not
//! tried yet come first, by their priority. **The remedy for both is to
//! name the registry** ([`Look::set_named`]): then nothing announced
//! counts.
//!
//! # The DNS server first
//!
//! IS-04 v1.3 ("Discovery") has unicast DNS-SD first, and multicast only
//! when that gives nothing. So [`Look::start`] asks the DNS servers
//! this computer is set up with, and browses by multicast from when they
//! have said that there is none, or after [`MULTICAST_AFTER`]. While a
//! registry that they name answers, no other is browsed for.
//!
//! **In one thing it departs from IS-04:** when the registry that the DNS
//! server names does not respond, others are looked for by multicast all the
//! same. A record that somebody forgot would otherwise leave a site without
//! its registry.
//!
//! # In another network
//!
//! **What was found is called only while the link that leads to it is the one
//! it was found by, and was there all the while**
//! ([`registries`](anyway_control_nmos::controller::registries)). When that
//! link or its address was lost, or another one leads there now, or this
//! computer slept, it has to be found anew. A program's client asks a
//! [`Door`] before each new connection. Where the registry really is there it
//! costs a second or two: it announces itself again when it is asked, or the
//! DNS server names it. **Having the same address again is no proof**: many a
//! laptop has one fixed address for every show. What happens to another link
//! (Wi-Fi beside a cable, a VPN) counts for nothing, also when it is the one
//! that leads to the DNS server: the name led to the registry, and its own
//! link is the proof of the place. One that a person named is called in every
//! network. With Nodes that announced themselves it is the same: when a link
//! that leads to one of them is lost, all are forgotten, and looked for anew.
//!
//! What it cannot see: a move with nothing of this, as when the switch it is
//! plugged into is itself carried to another network; and on other systems
//! than Linux a cable that was out for less than a second.
//!
//! # Not done
//!
//! IPv6: multicast is browsed over IPv4.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::announced::{Announced, Announcement, Key, Offer};
use anyway_control_nmos::controller::registries::{Host, Registries, Way};
use anyway_control_nmos::controller::sources::{Found, DEVELOPMENT_PRIORITY, MAX_NODES};
use anyway_control_nmos::registration::Registry;
use anyway_dns::browser::{BrowseEvent, ServiceInfo};
use anyway_dns::driver::{
    system_dns, BrowseHandle, DnsBrowse, DnsBrowseConfig, Mdns, MdnsConfig, MdnsError,
};
use anyway_dns::sd::ServiceType;
use anyway_dns::unicast::{DomainService, DomainState, UnicastEvent};
use anyway_dns::Txt;
use anyway_http::client::{Interface, Through};
use tokio::sync::watch;

use super::order::{none_is_held, Ordered, Place};
use super::reader::Reader;
use crate::peer::{canonical, Prefix};
use crate::sleep::Slept;

/// The Query API's service type.
pub const QUERY_TYPE: &str = "_nmos-query._tcp";
/// The Registration API's service type.
pub const REGISTER_TYPE: &str = "_nmos-register._tcp";
/// The Node API's service type.
pub const NODE_TYPE: &str = "_nmos-node._tcp";

/// How long no registry must have answered before Nodes are browsed for:
/// registries answer within a second or two.
pub const NODES_AFTER: Duration = Duration::from_secs(3);

/// How long the DNS servers have to say something before registries are
/// browsed for by multicast.
pub const MULTICAST_AFTER: Duration = Duration::from_secs(2);

/// How often a browse's thread looks at what came.
const PASS: Duration = Duration::from_millis(100);
/// How often it looks at what still answers.
const REVIEW: Duration = Duration::from_secs(1);
/// How long a browse that begins anew has to tell of the Nodes that the one
/// before it told of.
const TOLD_AGAIN: Duration = Duration::from_secs(10);
/// How often it asks whether the driver still runs.
const CHECK: Duration = Duration::from_secs(5);
/// The most events taken in one pass, of each browse.
const EVENTS: usize = 256;

/// Which addresses this program may call: those its client may connect to,
/// and **not its own listener**, whose announcement a browse finds too.
pub type Admits = Arc<dyn Fn(SocketAddr) -> bool + Send + Sync>;

/// A driver's configuration for these browses: room for [`MAX_NODES`]
/// announcements in each browse, and at most 4.9 MB for each
/// (`BrowseLimits`' formula), which only a hostile network takes.
pub fn config() -> MdnsConfig {
    let mut config = MdnsConfig::default();
    let limits = &mut config.browse_limits;
    limits.max_instances = MAX_NODES;
    limits.max_records_per_set = 2;
    limits.max_addresses_per_host = 4;
    limits.max_txt_len = 512;
    config
}

/// In place of a link's words, for what is on this computer.
const THIS_COMPUTER: &str = "this computer";

/// One of this computer's own addresses, on an interface that has a link.
struct Link {
    ip: IpAddr,
    prefix: u8,
    index: Option<NonZeroU32>,
    /// What tells it from another: the address with its prefix (of an IPv6
    /// one the prefix alone, since the rest changes by the day), its
    /// interface with the system's number, which one that is made anew does
    /// not get again, and on Linux how often that has lost its link, by which
    /// a cable that was out for a moment shows.
    ///
    /// **The same words are no proof that it is the same network** when
    /// nobody looked for a while: a laptop with a fixed address has the same
    /// one at every show. Other words are proof that something happened.
    words: String,
}

/// All of them.
#[derive(Default)]
struct Links(Vec<Link>);

/// What leads to an address: the link that did when it was found.
#[derive(Clone, Debug, PartialEq)]
struct Lead {
    /// [`Link::words`], or [`THIS_COMPUTER`].
    link: String,
    /// The card it was heard on: it is called through that one, whatever the
    /// routes say. `None`: by the routes, as they were.
    card: Option<Interface>,
}

impl Links {
    fn now() -> Links {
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
                index: NonZeroU32::new(index),
                words: format!("{own}/{prefix} on {name} ({index}), lost {lost} times"),
            });
        }
        Links(all)
    }

    fn has(&self, link: &str) -> bool {
        link == THIS_COMPUTER || self.0.iter().any(|l| l.words == link)
    }

    fn is_own(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.0.iter().any(|l| l.ip == ip)
    }

    /// By which link this address was heard of on the interface with this
    /// number.
    fn heard_on(&self, ip: IpAddr, index: u32) -> Option<Lead> {
        if self.is_own(ip) {
            return Some(Lead {
                link: THIS_COMPUTER.into(),
                card: None,
            });
        }
        let of_kind = |l: &&Link| {
            l.index.map(NonZeroU32::get) == Some(index) && l.ip.is_ipv4() == ip.is_ipv4()
        };
        // (Of two addresses on that card the one in whose subnet it is.)
        let mut all: Vec<&Link> = self.0.iter().filter(of_kind).collect();
        all.sort_by_key(|l| !l.reaches(ip));
        let link = all.first()?;
        Some(Lead {
            link: link.words.clone(),
            card: Some(Interface::new(link.index?, link.ip)),
        })
    }

    /// The link that leads to this address, by the system's routes; `None`:
    /// none does. Nothing is sent.
    fn to(&self, ip: IpAddr) -> Option<Lead> {
        let lead = |link: &str| Lead {
            link: link.into(),
            card: None,
        };
        if self.is_own(ip) {
            return Some(lead(THIS_COMPUTER));
        }
        let any: IpAddr = match ip {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = UdpSocket::bind((any, 0)).ok()?;
        // (Any port: a datagram socket's connect only looks up the route.)
        socket.connect((ip, 9)).ok()?;
        let from = socket.local_addr().ok()?.ip();
        let own = self.0.iter().find(|l| l.ip == from);
        own.map(|l| lead(&l.words))
    }

    /// Whether what led to this address still does. Of one that is called
    /// through its card that is so while the card's link is there.
    fn still_lead(&self, ip: IpAddr, lead: &Lead) -> bool {
        match lead.card {
            Some(_) => self.has(&lead.link),
            None => self.to(ip).as_ref() == Some(lead),
        }
    }
}

impl Link {
    /// Whether an address is in its subnet.
    fn reaches(&self, ip: IpAddr) -> bool {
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

/// All that a browse depends on: the links, and the DNS servers.
fn network(links: &Links, config: &DnsBrowseConfig) -> String {
    let servers = config.servers.clone().unwrap_or_else(|| {
        let system = system_dns().unwrap_or_default().into_iter();
        system.flat_map(|n| n.servers).collect()
    });
    let mut all: Vec<String> = links.0.iter().map(|l| l.words.clone()).collect();
    all.extend(servers.iter().map(|s| format!("DNS {s}")));
    all.sort_unstable();
    all.dedup();
    all.join("; ")
}

/// What a program's client asks before each new connection, beside its own
/// rules: what is known of a host. Every clone is the same one. A program
/// has one, for [`Look`] and for its own Node.
///
/// It is asked with the Reader's list locked, too
/// ([`order`](super::order)): nothing in here calls the Reader, or what
/// [`ToRegister::start`] is given as `live` or `admits`, with a lock held.
#[derive(Clone)]
pub struct Door(Arc<Searches>);

struct Searches {
    all: Ordered<Vec<Weak<Ordered<Doorway>>>>,
    /// The links as they were a moment ago: a list asks for each device.
    links: Ordered<Option<(Instant, Arc<Links>)>>,
}

/// How old what the Door knows of the links may be.
const A_MOMENT: Duration = Duration::from_millis(100);

impl Default for Door {
    fn default() -> Door {
        Door(Arc::new(Searches {
            all: Ordered::new(Place::Rules, Vec::new()),
            links: Ordered::new(Place::Rules, None),
        }))
    }
}

/// What leads to each address.
type Leads = BTreeMap<IpAddr, Vec<Lead>>;

/// Another word on what leads to an address: one for each card, and one for
/// the route.
fn add_lead(leads: &mut Leads, ip: IpAddr, lead: Option<Lead>) {
    let all = leads.entry(ip).or_default();
    if let Some(lead) = lead {
        let same = |l: &&mut Lead| match (l.card, lead.card) {
            (Some(a), Some(b)) => a == b,
            (a, b) => a.is_none() && b.is_none(),
        };
        match all.iter_mut().find(same) {
            Some(old) => *old = lead,
            None => all.push(lead),
        }
    }
}

/// What one search knows.
#[derive(Default)]
struct Doorway {
    known: Registries,
    config: DnsBrowseConfig,
    /// Those that a person named: in whatever network, that person's word
    /// counts, and nothing that was found.
    named: Vec<SocketAddr>,
    /// What leads to each registry: more than one where it was heard on two
    /// cards. The first that still does counts.
    leads: Leads,
    /// The Nodes that announced themselves, with the same.
    nodes: Leads,
    /// They are forgotten in a moment: one of them has no lead any more.
    nodes_gone: bool,
    /// The card by which a registry is read or registered with now.
    in_use: Option<Interface>,
    /// When the last pass was.
    at: Duration,
    slept: Option<Slept>,
    trouble: Option<String>,
}

/// A registry that is listed, for a screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// Where it is, its priority, whether a person named it, and why it is
    /// not used if it is not:
    /// [`AnotherNetwork`](anyway_control_nmos::controller::sources::NotUsed::AnotherNetwork)
    /// for one that was not found since the link that leads to it was lost.
    pub registry: Found,
    /// The name it is found by. Somebody else's text, with nothing hidden in
    /// it; empty for one that a person named and that is not found.
    pub label: String,
    /// How it was found; `None` for one that a person named and that is not.
    pub way: Option<Way>,
    /// How long ago it was last confirmed; `None` for one that is.
    pub unconfirmed_for: Option<Duration>,
}

/// What leads to a host, and when it was last looked whether this computer
/// slept; `None`: a person named it.
type Known = Option<(Vec<Lead>, Option<Slept>)>;

impl Doorway {
    /// What is known of a host, if anything is.
    fn known_of(&self, ip: IpAddr) -> Option<(Host, Known)> {
        if self.named.iter().any(|a| canonical(a.ip()) == ip) {
            return Some((Host::Unknown, None));
        }
        let (host, leads) = match (self.known.host(ip), self.nodes.get(&ip)) {
            (Host::Unknown, None) => return None,
            (Host::Unknown, Some(_)) if self.nodes_gone => (Host::Elsewhere, None),
            (Host::Unknown, leads) => (Host::Here, leads),
            (host, _) => (host, self.leads.get(&ip)),
        };
        let leads = leads.cloned().unwrap_or_default();
        Some((host, Some((leads, self.slept))))
    }

    /// Those a person named, and those found.
    fn registries(&self, now: Duration) -> Vec<Found> {
        let named = self.named.iter().enumerate().map(|(place, addr)| Found {
            addr: *addr,
            // In the person's order. What it announces does not count:
            // somebody else may have announced it.
            priority: u32::try_from(place).unwrap_or(u32::MAX),
            not_used: None,
            named: true,
            by_dns: false,
        });
        named.chain(self.known.list(now)).collect()
    }

    fn label(&self, addr: SocketAddr) -> Option<String> {
        let label = self.known.label(addr)?;
        Some(anyway_dns::text::shown(label).to_string())
    }

    fn found(&self, addr: SocketAddr) -> Option<(Way, Option<Duration>)> {
        let since = self.known.unconfirmed_since(addr);
        let ago = since.map(|s| self.at.saturating_sub(s));
        Some((self.known.way(addr)?, ago))
    }

    fn listed(&self) -> Vec<Listed> {
        let all = self.registries(self.at).into_iter();
        // (One that is both named and found is named.)
        let all = all.filter(|f| f.named || !self.named.contains(&f.addr));
        all.map(|registry| {
            let found = self.found(registry.addr);
            Listed {
                registry,
                label: self.label(registry.addr).unwrap_or_default(),
                way: found.map(|(way, _)| way),
                unconfirmed_for: found.and_then(|(_, ago)| ago),
            }
        })
        .collect()
    }
}

impl Door {
    /// `Some(true)`: a registry that this network's DNS server names, in a
    /// private network: it may be called though it is in no subnet of this
    /// computer (it, and no other device there). `Some(false)`: one that was
    /// not found since the link that leads to it was lost, or is another: it
    /// may not, though it is in a subnet of this computer. `None`: the
    /// program's own rules decide.
    pub fn may_call(&self, ip: IpAddr) -> Option<bool> {
        let ip = canonical(ip);
        let mut best = Host::Unknown;
        for way in self.ways() {
            let Some((mut host, leads)) = way.lock().known_of(ip) else {
                continue;
            };
            let Some(leads) = leads else {
                // (A person named it.)
                return None;
            };
            // (Asked now, and not only every second: the first connection in
            // the hotel is one too many.)
            if host > Host::Elsewhere && self.lead(ip, &leads).is_none() {
                host = Host::Elsewhere;
            }
            best = best.max(host);
        }
        match best {
            Host::Unknown | Host::Here => None,
            Host::Elsewhere => Some(false),
            Host::ByDns => Some(true),
        }
    }

    /// The first of these that still leads there, one heard on a card before
    /// a route.
    fn lead(&self, ip: IpAddr, (leads, slept): &(Vec<Lead>, Option<Slept>)) -> Option<Lead> {
        if slept.is_some_and(|before| before.before(Slept::now())) {
            return None;
        }
        let links = self.links();
        let by_card = leads.iter().filter(|l| l.card.is_some());
        let mut all = by_card.chain(leads.iter().filter(|l| l.card.is_none()));
        all.find(|l| links.still_lead(ip, l)).cloned()
    }

    /// Which way a connection to this address goes out, for
    /// [`Client::with_interfaces`](anyway_http::client::Client::with_interfaces):
    /// by the card that a registry or a Node was heard on. Two cards may be in
    /// subnets of the same numbers, a show's network and a hotel's Wi-Fi, and
    /// the routes would lead to whoever has that address on the other. To a
    /// device of which nothing was heard, at an address that two cards reach,
    /// by the card by which the registry is read. Everything else by the
    /// routes; and what [`may_call`](Self::may_call) says no to, not at all.
    pub fn through(&self, ip: IpAddr) -> Through {
        let ip = canonical(ip);
        let mut in_use = None;
        let mut elsewhere = false;
        for way in self.ways() {
            let (known, by) = {
                let way = way.lock();
                (way.known_of(ip), way.in_use)
            };
            in_use = in_use.or(by);
            let Some((_, leads)) = known else { continue };
            let Some(leads) = leads else {
                // (A person named it.)
                return Through::Routes;
            };
            match self.lead(ip, &leads) {
                Some(Lead { card: Some(by), .. }) => return Through::Interface(by),
                Some(_) => return Through::Routes,
                None => elsewhere = true,
            }
        }
        if elsewhere {
            return Through::Refuse;
        }
        let links = self.links();
        let reach = links.0.iter().filter(|l| l.reaches(ip)).count();
        match in_use {
            Some(by) if reach > 1 && !links.is_own(ip) => Through::Interface(by),
            _ => Through::Routes,
        }
    }

    fn ways(&self) -> Vec<Arc<Ordered<Doorway>>> {
        let mut all = self.0.all.lock();
        // (A search that has ended knows nothing any more.)
        all.retain(|way| way.strong_count() > 0);
        all.iter().filter_map(Weak::upgrade).collect()
    }

    fn links(&self) -> Arc<Links> {
        let known = self.0.links.lock().clone();
        match known {
            Some((at, links)) if at.elapsed() < A_MOMENT => links,
            _ => {
                let links = Arc::new(Links::now());
                *self.0.links.lock() = Some((Instant::now(), Arc::clone(&links)));
                links
            }
        }
    }
}

/// What a browse says of a registry.
enum Heard {
    /// With the number of the interface it was heard on.
    Found(String, Way, Announcement, Option<u32>),
    InDoubt(String),
    Lost(String),
}

impl Heard {
    fn by_dns(s: &DomainService) -> Heard {
        let name = lower(&s.name);
        if s.unconfirmed_since.is_some() {
            return Heard::InDoubt(name);
        }
        let all = s.addresses.iter();
        let said = Announcement {
            label: s.instance.clone(),
            addresses: all.map(|ip| SocketAddr::new(*ip, s.port)).collect(),
            offer: Offer::of_registry(|k| value(&s.txt, k)),
        };
        Heard::Found(name, Way::DnsServer(s.server), said, None)
    }
}

/// The search for registries of one kind: through the DNS servers, and by
/// multicast.
struct Search {
    kind: &'static str,
    mdns: Mdns,
    admits: Admits,
    with_dns: bool,
    door: Arc<Ordered<Doorway>>,
    by_dns: Option<DnsBrowse>,
    by_multicast: Option<BrowseHandle>,
    /// The link that each connection that is there was made from.
    from: BTreeMap<SocketAddr, Option<Lead>>,
    /// In which [`network`] the browses were begun, and when.
    begun: Option<(String, Duration)>,
    look: Every,
    slept: Option<Slept>,
}

impl Search {
    fn new(
        kind: &'static str,
        mdns: &Mdns,
        dns: Option<DnsBrowseConfig>,
        door: &Door,
        admits: Admits,
    ) -> Search {
        let with_dns = dns.is_some();
        let way = Arc::new(Ordered::new(
            Place::Rules,
            Doorway {
                config: dns.unwrap_or_default(),
                ..Doorway::default()
            },
        ));
        door.0.all.lock().push(Arc::downgrade(&way));
        Search {
            kind,
            mdns: mdns.clone(),
            admits,
            with_dns,
            door: way,
            by_dns: None,
            by_multicast: None,
            from: BTreeMap::new(),
            begun: None,
            look: Every(REVIEW, None),
            slept: None,
        }
    }

    /// Looks at this computer's links. If one is another, or it slept, the
    /// browses begin anew: `true`.
    fn looks_around(&mut self, now: Duration, links: &Links, slept: bool) -> bool {
        let config = self.door.lock().config.clone();
        let network = network(links, &config);
        let (registries, nodes) = {
            let door = self.door.lock();
            // (Those that are elsewhere already stay so.)
            let here = |ip: &IpAddr| door.known.host(*ip) != Host::Elsewhere;
            let mut registries = door.leads.clone();
            registries.retain(|ip, _| here(ip));
            (registries, door.nodes.clone())
        };
        let still = |(ip, all): (&IpAddr, &Vec<Lead>)| {
            let lead = |l: &&Lead| !slept && links.still_lead(*ip, l);
            (*ip, all.iter().filter(lead).cloned().collect::<Vec<_>>())
        };
        let lead: Leads = registries.iter().map(still).collect();
        let nodes_lead: Leads = nodes.iter().map(still).collect();
        // (Another route may lead there though every link is as it was.)
        let as_before = lead == registries && nodes_lead == nodes;
        let begun = self.begun.as_ref().is_some_and(|(n, _)| *n == network);
        if !slept && begun && as_before {
            // No route led to it when a DNS server named it, and one may by
            // now.
            let unled = registries.iter().filter(|(_, all)| all.is_empty());
            let led: Vec<_> = unled.map(|(ip, _)| (*ip, links.to(*ip))).collect();
            {
                let mut door = self.door.lock();
                for (ip, lead) in led {
                    if door.known.host(ip) == Host::ByDns {
                        add_lead(&mut door.leads, ip, lead);
                    }
                }
            }
            if self.with_dns && self.by_dns.is_none() {
                // (There was no thread for it: it is tried again.)
                self.by_dns = DnsBrowse::start(self.kind, config).ok();
            }
            return false;
        }
        let goes_on = |a: SocketAddr| {
            let from = self.from.get(&a).and_then(Option::as_ref);
            !slept && from.is_some_and(|lead| links.has(&lead.link))
        };
        {
            let mut door = self.door.lock();
            // (Nothing led to it, and nothing was lost: not another place.)
            let before = |ip| registries.get(&ip).is_some_and(|all| !all.is_empty());
            let leads = |a: SocketAddr| {
                let ip = canonical(a.ip());
                lead.get(&ip)
                    .is_some_and(|all| !all.is_empty() || !slept && !before(ip))
            };
            door.known.moved(now, &leads, &goes_on);
            door.nodes_gone |= nodes_lead.values().any(Vec::is_empty);
            door.leads.extend(lead);
            door.nodes = nodes_lead;
        }
        self.by_dns = None;
        if self.with_dns {
            self.by_dns = DnsBrowse::start(self.kind, config).ok();
        }
        self.by_multicast = None;
        self.begun = Some((network, now));
        true
    }

    /// Takes in what came. `true`: the browses began anew, for a link of this
    /// computer is another. `heard_nodes`: something was heard of Nodes, too.
    fn pass(&mut self, now: Duration, heard_nodes: bool) -> bool {
        let slept_until = Some(Slept::now());
        let before = std::mem::replace(&mut self.slept, slept_until);
        let slept = matches!((before, slept_until), (Some(a), Some(b)) if a.before(b));
        // What was heard is a word on the network behind a link only if that
        // is still there: looked at after it was heard.
        let dns = self.heard_by_dns();
        let multicast = self.heard_by_multicast();
        let mut heard: Vec<Heard> = dns.into_iter().chain(multicast).collect();
        let mut anew = false;
        let mut lead = Vec::new();
        if self.look.is_due(now) || slept || heard_nodes || !heard.is_empty() {
            let links = Links::now();
            anew = self.looks_around(now, &links, slept);
            if anew {
                heard.clear();
            }
            for one in &heard {
                if let Heard::Found(_, _, said, on) = one {
                    for a in &said.addresses {
                        let ip = canonical(a.ip());
                        let by = match on {
                            Some(index) => links.heard_on(ip, *index),
                            None => links.to(ip),
                        };
                        lead.push((ip, by));
                    }
                }
            }
        }
        let trouble = self.by_dns.as_ref().and_then(|b| b.state().trouble);
        let mut door = self.door.lock();
        // (Found again: what led there before counts no more.)
        let again = lead.iter().map(|(ip, _)| *ip);
        let again = again.filter(|ip| door.known.host(*ip) == Host::Elsewhere);
        for ip in again.collect::<BTreeSet<_>>() {
            door.leads.remove(&ip);
        }
        for (ip, lead) in lead {
            add_lead(&mut door.leads, ip, lead);
        }
        for heard in heard {
            match heard {
                Heard::Found(name, way, said, _) => door.known.found(now, &name, way, said),
                Heard::InDoubt(name) => door.known.in_doubt(now, &name),
                Heard::Lost(name) => door.known.lost(now, &name),
            }
        }
        (door.at, door.trouble, door.slept) = (now, trouble, slept_until);
        anew
    }

    fn heard_by_multicast(&self) -> Vec<Heard> {
        let Some(browse) = &self.by_multicast else {
            return Vec::new();
        };
        none_is_held();
        let events = std::iter::from_fn(|| browse.next_event()).take(EVENTS);
        let heard = events.filter_map(|event| match event {
            BrowseEvent::Found(info) | BrowseEvent::Updated(info) => {
                let all = info.addresses.iter();
                let all = all.map(|ip| SocketAddr::new(*ip, info.port));
                let said = Announcement {
                    label: info.instance.clone(),
                    addresses: all.filter(|a| (self.admits)(*a)).collect(),
                    offer: Offer::of_registry(|k| txt(&info, k)),
                };
                let name = on(&info.name, info.interface.0);
                Some(Heard::Found(
                    name,
                    Way::Multicast,
                    said,
                    Some(info.interface.0),
                ))
            }
            BrowseEvent::Lost {
                name, interface, ..
            } => Some(Heard::Lost(on(&name, interface.0))),
            _ => None,
        });
        heard.collect()
    }

    fn heard_by_dns(&self) -> Vec<Heard> {
        let Some(browse) = &self.by_dns else {
            return Vec::new();
        };
        none_is_held();
        let mut heard = Vec::new();
        for event in std::iter::from_fn(|| browse.next_event()).take(EVENTS) {
            match event {
                UnicastEvent::Found(s) | UnicastEvent::Updated(s) => heard.push(Heard::by_dns(&s)),
                UnicastEvent::Lost { name, .. } => heard.push(Heard::Lost(lower(&name))),
                UnicastEvent::EventsDropped => {
                    heard.extend(browse.state().services.iter().map(Heard::by_dns));
                }
                _ => {}
            }
        }
        heard
    }

    /// To be called every second or so: which answer, and whether multicast
    /// is to be asked.
    fn review(&mut self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) {
        let listed = self.door.lock().known.list(now);
        none_is_held();
        let live: Vec<SocketAddr> = (listed.iter().map(|f| f.addr))
            .filter(|addr| live(*addr))
            .collect();
        self.from.retain(|addr, _| live.contains(addr));
        let new = live.iter().filter(|addr| !self.from.contains_key(addr));
        let new: Vec<SocketAddr> = new.copied().collect();
        if !new.is_empty() {
            // (The way it was called: `Door::card`.)
            let links = Links::now();
            let leads = self.door.lock().leads.clone();
            for addr in new {
                let ip = canonical(addr.ip());
                let known = leads.get(&ip).into_iter().flatten();
                let mut by_card = known.filter(|l| l.card.is_some() && links.still_lead(ip, l));
                let lead = by_card.next().cloned().or_else(|| links.to(ip));
                self.from.insert(addr, lead);
            }
        }
        let in_use = self.from.values().flatten().find_map(|lead| lead.card);
        let live = |addr| live.contains(&addr);
        {
            let mut door = self.door.lock();
            door.known.review(now, &live);
            let listed = listed.iter().map(|f| canonical(f.addr.ip()));
            let listed: BTreeSet<IpAddr> = listed.collect();
            door.leads.retain(|ip, _| listed.contains(ip));
            door.in_use = in_use;
        }
        if self.wants_multicast(now, &live) {
            if self.by_multicast.is_none() {
                // (With no room for it now, it is tried again.)
                self.by_multicast = browse(&self.mdns, self.kind).ok();
            }
        } else if self.by_multicast.take().is_some() {
            let multicast = |way| way == Way::Multicast;
            self.door.lock().known.lost_all(now, multicast);
        }
    }

    /// Whether multicast is to be asked: no registry that a DNS server names
    /// answers, and the servers have said what they have to say.
    fn wants_multicast(&self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) -> bool {
        if !self.with_dns {
            return true;
        }
        let all = self.door.lock().known.list(now);
        let named = all.iter().filter(|f| f.by_dns && f.not_used.is_none());
        if named.map(|f| f.addr).any(live) {
            return false;
        }
        let since = self.begun.as_ref().map_or(now, |(_, at)| *at);
        let nothing = self.by_dns.as_ref().is_none_or(|b| {
            let domains = b.state().domains;
            domains.iter().all(|(_, s)| {
                matches!(
                    s,
                    DomainState::Nothing | DomainState::NotAsked | DomainState::Incomplete(_)
                )
            }) && (!domains.is_empty() || now >= since + PASS * 2)
        });
        nothing || now >= since + MULTICAST_AFTER
    }
}

/// A browse of one type by multicast, and what it found.
struct One {
    handle: BrowseHandle,
    /// What leads to each: the card it was heard on.
    leads: Leads,
    /// The announcements it told of.
    keys: BTreeSet<Key>,
    /// Those that the browse before it told of and it has not yet, and until
    /// when it has time.
    before: Option<(Duration, BTreeSet<Key>)>,
    announced: Announced,
    offer: fn(&ServiceInfo) -> Offer,
}

fn txt<'a>(info: &'a ServiceInfo, key: &str) -> Option<&'a str> {
    value(&info.txt, key)
}

fn value<'a>(txt: &'a Txt, key: &str) -> Option<&'a str> {
    std::str::from_utf8(txt.get(key)??).ok()
}

impl One {
    fn nodes(mdns: &Mdns) -> Result<One, MdnsError> {
        Ok(One {
            handle: browse(mdns, NODE_TYPE)?,
            leads: Leads::new(),
            keys: BTreeSet::new(),
            before: None,
            announced: Announced::nodes(),
            offer: |info| Offer::of_node(|k| txt(info, k)),
        })
    }

    /// Another link than those that lead to these Nodes came or went: it
    /// browses anew, and they stay while it does.
    fn begin_anew(&mut self, mdns: &Mdns, now: Duration) -> Result<(), MdnsError> {
        self.handle = browse(mdns, NODE_TYPE)?;
        let before = self.before.take().map(|(_, keys)| keys);
        let mut keys = std::mem::take(&mut self.keys);
        keys.extend(before.unwrap_or_default());
        self.before = Some((now + TOLD_AGAIN, keys));
        Ok(())
    }

    /// What came.
    fn heard(&self) -> Vec<BrowseEvent> {
        none_is_held();
        let events = std::iter::from_fn(|| self.handle.next_event());
        events.take(EVENTS).collect()
    }

    /// Takes it in, on these links: looked at after it was heard.
    fn take_in(&mut self, now: Duration, heard: Vec<BrowseEvent>, admits: &Admits) {
        none_is_held();
        if let Some((_, before)) = self.before.take_if(|(until, _)| now >= *until) {
            for key in before.difference(&self.keys) {
                self.announced.lost(now, key);
            }
        }
        if heard.is_empty() {
            return;
        }
        let links = Links::now();
        for event in heard {
            match event {
                BrowseEvent::Found(info) | BrowseEvent::Updated(info) => {
                    let all = info.addresses.iter();
                    let all = all.map(|ip| SocketAddr::new(*ip, info.port));
                    let addresses: Vec<_> = all.filter(|a| admits(*a)).collect();
                    for a in &addresses {
                        let ip = canonical(a.ip());
                        let lead = links.heard_on(ip, info.interface.0);
                        add_lead(&mut self.leads, ip, lead);
                    }
                    let said = Announcement {
                        label: info.instance.clone(),
                        addresses,
                        offer: (self.offer)(&info),
                    };
                    let key = key(&info.name, info.interface.0);
                    self.keys.insert(key.clone());
                    self.announced.found(now, key, said);
                }
                BrowseEvent::Lost {
                    name, interface, ..
                } => {
                    let key = key(&name, interface.0);
                    self.keys.remove(&key);
                    self.announced.lost(now, &key);
                }
                _ => {}
            }
        }
    }
}

fn lower(name: &anyway_dns::Name) -> String {
    name.to_string().to_ascii_lowercase()
}

fn key(name: &anyway_dns::Name, interface: u32) -> Key {
    (lower(name), interface)
}

/// An announcement on one interface.
fn on(name: &anyway_dns::Name, interface: u32) -> String {
    format!("{}\n{interface}", lower(name))
}

fn browse(mdns: &Mdns, kind: &str) -> Result<BrowseHandle, MdnsError> {
    let kind = ServiceType::new(kind, "local").expect("two labels that start with _");
    mdns.browse(vec![kind])
}

/// A thread that is told to end, and is waited for, when this is dropped.
/// It ends within a few milliseconds, and holds the driver until then.
struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// `pass` is called every [`PASS`], or sooner after
    /// [`wake`](Self::wake); the time is since the start. It ends the
    /// thread by `false`.
    fn start(name: &str, mut pass: impl FnMut(Duration) -> bool + Send + 'static) -> Worker {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let start = Instant::now();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while !stopped.load(Ordering::Acquire) && pass(start.elapsed()) {
                    std::thread::park_timeout(PASS);
                }
            })
            .ok();
        Worker { stop, thread }
    }

    fn wake(&self) {
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Whether something is due again, and when it was last.
struct Every(Duration, Option<Duration>);

impl Every {
    fn is_due(&mut self, now: Duration) -> bool {
        let due = self.1.is_none_or(|last| now >= last + self.0);
        if due {
            self.1 = Some(now);
        }
        due
    }
}

/// Finds registries, and Nodes where there is none, and gives them to a
/// [`Reader`]. Stops browsing when dropped, and leaves the Reader's list as
/// it is. Dropping it waits a few milliseconds; the last handle of the
/// driver waits longer (`anyway_dns::driver`), so it is better dropped off
/// an async runtime.
pub struct Look {
    /// What the search knows.
    door: Arc<Ordered<Doorway>>,
    nodes_not_usable: Arc<AtomicUsize>,
    reader: Reader,
    worker: Worker,
}

impl Look {
    /// Starts browsing with `mdns`, which may do other things too. With `dns`
    /// the DNS servers are asked first: its default is the system's own
    /// servers, about its own search domains. `door`: the one that the
    /// program's client asks before each connection.
    ///
    /// # Errors
    ///
    /// The driver has stopped.
    pub fn start(
        mdns: &Mdns,
        dns: Option<DnsBrowseConfig>,
        door: &Door,
        reader: Reader,
        admits: Admits,
    ) -> Result<Look, MdnsError> {
        mdns.stats()?;
        let search = Search::new(QUERY_TYPE, mdns, dns, door, Arc::clone(&admits));
        let door = Arc::clone(&search.door);
        let nodes_not_usable: Arc<AtomicUsize> = Arc::default();
        let mut looking = Looking {
            search,
            nodes: None,
            none_since: Some(Duration::ZERO),
            reader: reader.clone(),
            admits,
            nodes_not_usable: Arc::clone(&nodes_not_usable),
            told: (Vec::new(), Vec::new()),
            review: Every(REVIEW, None),
            check: Every(CHECK, None),
        };
        Ok(Look {
            door,
            nodes_not_usable,
            reader,
            worker: Worker::start("nmos-look", move |now| looking.pass(now)),
        })
    }

    /// How the registry at this address was found, and how long ago it was
    /// last confirmed (`None`: it is confirmed). For a screen: "found by DNS
    /// server X, last confirmed 5 min ago".
    pub fn found(&self, addr: SocketAddr) -> Option<(Way, Option<Duration>)> {
        self.door.lock().found(addr)
    }

    /// The registries, for a screen: those a person named, then those found.
    pub fn listed(&self) -> Vec<Listed> {
        self.door.lock().listed()
    }

    /// A person says that the registry at this address, is the one
    /// that was found before. It counts for this address alone, until the
    /// link that leads to it is lost. `false`: none such is listed.
    pub fn let_in(&self, addr: SocketAddr) -> bool {
        let_in(&self.door, addr) && {
            self.worker.wake();
            true
        }
    }

    /// Why the DNS servers cannot all be asked, in words.
    pub fn dns_trouble(&self) -> Option<String> {
        self.door.lock().trouble.clone()
    }

    /// The registries that a person named, in the person's order: they are
    /// read, in whatever network, and none that is found is.
    pub fn set_named(&self, named: &[SocketAddr]) {
        self.door.lock().named = named.to_vec();
        self.worker.wake();
    }

    /// The name that the registry at this address announces, to show.
    /// Somebody else's text, with nothing hidden in it.
    pub fn label(&self, addr: SocketAddr) -> Option<String> {
        self.door.lock().label(addr)
    }

    /// Other registries of the same priority as the one that is read, for
    /// one warning: a registry with two addresses is not two.
    pub fn others_like_it(&self) -> Vec<SocketAddr> {
        let (reading, others) = self.reader.with(|s| (s.reading(), s.others_like_it()));
        let Some(reading) = reading else {
            return Vec::new();
        };
        let door = self.door.lock();
        door.known.not_the_same(reading.addr, &others)
    }

    /// How many Nodes announce themselves that cannot be read (HTTPS only,
    /// no v1.3, or a sign-in).
    pub fn nodes_not_usable(&self) -> usize {
        self.nodes_not_usable.load(Ordering::Relaxed)
    }

    /// Whether it still browses. When the driver has stopped it does not:
    /// start another.
    pub fn is_running(&self) -> bool {
        self.worker.is_running()
    }
}

struct Looking {
    search: Search,
    nodes: Option<One>,
    /// Since when no registry has answered.
    none_since: Option<Duration>,
    reader: Reader,
    admits: Admits,
    nodes_not_usable: Arc<AtomicUsize>,
    told: (Vec<Found>, Vec<SocketAddr>),
    review: Every,
    check: Every,
}

impl Looking {
    fn pass(&mut self, now: Duration) -> bool {
        if self.check.is_due(now) && self.search.mdns.stats().is_err() {
            return false;
        }
        // (What was heard before the links were looked at is a word on the
        // network behind them only if they are as they were.)
        let mut heard = self.nodes.as_ref().map(One::heard).unwrap_or_default();
        if self.search.pass(now, !heard.is_empty()) {
            heard.clear();
            let (gone, leads) = {
                let door = self.search.door.lock();
                (door.nodes_gone, door.nodes.clone())
            };
            if gone {
                // They are where a link led that is lost.
                (self.nodes, self.none_since) = (None, None);
            } else if let Some(nodes) = &mut self.nodes {
                nodes.leads = leads;
                if nodes.begin_anew(&self.search.mdns, now).is_err() {
                    self.nodes = None;
                }
            }
        }
        if let Some(nodes) = &mut self.nodes {
            nodes.take_in(now, heard, &self.admits);
        }
        if self.review.is_due(now) {
            let live = |addr| self.reader.with(|s| s.is_live(addr));
            self.search.review(now, &live);
            if let Some(nodes) = &mut self.nodes {
                nodes.announced.review(now, &live);
            }
        }
        let registries = self.search.door.lock().registries(now);
        // (By what answers, not by what is announced.)
        if !self.reader.wants_nodes() {
            self.none_since = None;
            self.nodes = None;
        } else {
            let since = *self.none_since.get_or_insert(now);
            if self.nodes.is_none() && now >= since + NODES_AFTER {
                // (With no room for it now, it is tried again.)
                self.nodes = One::nodes(&self.search.mdns).ok();
            }
        }
        let nodes = self.nodes.as_ref().map(|n| &n.announced);
        let found = nodes.map(Announced::found_nodes).unwrap_or_default();
        let not_usable = nodes.map_or(0, Announced::not_usable);
        self.nodes_not_usable.store(not_usable, Ordering::Relaxed);
        // (The Nodes first when a registry goes, and last when one comes:
        // the Reader reads them only where there is none.)
        if self.told.1 != found {
            self.reader.set_nodes(&found);
            self.told.1 = found;
        }
        // (What leads to those the Reader has now; after it was told, so that
        // none is unknown to the Door while it is still called.)
        let leads = self.nodes.as_ref().map(|n| &n.leads);
        let hosts = self.told.1.iter().map(|a| canonical(a.ip()));
        let lead = |ip| {
            (
                ip,
                leads.and_then(|l| l.get(&ip)).cloned().unwrap_or_default(),
            )
        };
        let hosts: Leads = hosts.map(lead).collect();
        {
            let mut door = self.search.door.lock();
            (door.nodes, door.nodes_gone) = (hosts, false);
        }
        if self.told.0 != registries {
            self.reader.set_registries(&registries);
            self.told.0 = registries;
        }
        true
    }
}

/// Finds the registries to register one's own Node with, for a
/// [`Registrar`](anyway_control_nmos::registration::Registrar), as [`Look`]
/// finds those to read. Stops when dropped, as [`Look`].
///
/// **In another network** a registry that was found is in the list no more
/// from when the link that leads to it is lost, and the program's [`Door`] lets no new connection through to it: not even a
/// heartbeat, which would tell a stranger the Node's ID. It is registered
/// with again when it is found again, or a person says so. One that a person named is contacted in every network.
pub struct ToRegister {
    door: Arc<Ordered<Doorway>>,
    list: watch::Receiver<Vec<Registry>>,
    worker: Worker,
}

impl ToRegister {
    /// Starts looking; `dns` and `door` as for [`Look::start`]. `live`:
    /// whether this program is registered with the registry at an address
    /// and is answered there: that one stays listed though its announcement
    /// ended. `seed`: any number, by which equals are put in an order (IS-04
    /// asks for one at random).
    ///
    /// # Errors
    ///
    /// The driver has stopped.
    pub fn start(
        mdns: &Mdns,
        dns: Option<DnsBrowseConfig>,
        door: &Door,
        admits: Admits,
        live: impl Fn(SocketAddr) -> bool + Send + 'static,
        seed: u64,
    ) -> Result<ToRegister, MdnsError> {
        mdns.stats()?;
        let mut search = Search::new(REGISTER_TYPE, mdns, dns, door, admits);
        let door = Arc::clone(&search.door);
        let (tell, list) = watch::channel(Vec::new());
        let (mut review, mut check) = (Every(REVIEW, None), Every(CHECK, None));
        let worker = Worker::start("nmos-to-register", move |now| {
            if check.is_due(now) && search.mdns.stats().is_err() {
                return false;
            }
            search.pass(now, false);
            if review.is_due(now) {
                search.review(now, &live);
            }
            let registries = to_register(search.door.lock().registries(now), seed);
            tell.send_if_modified(|told| {
                let new = *told != registries;
                if new {
                    *told = registries;
                }
                new
            });
            true
        });
        Ok(ToRegister { door, list, worker })
    }

    /// The Registration APIs that a person named: with any, no other is
    /// used. They are contacted in whatever network this computer is.
    pub fn set_named(&self, named: &[SocketAddr]) {
        self.door.lock().named = named.to_vec();
        self.worker.wake();
    }

    /// The list, for
    /// [`Registrar::set_registries`](anyway_control_nmos::registration::Registrar::set_registries).
    /// Each one's name is its address, and its priority its place: those a
    /// DNS server names come before those that announce themselves.
    pub fn list(&self) -> watch::Receiver<Vec<Registry>> {
        self.list.clone()
    }

    /// As [`Look::listed`]: also those that are not registered with, and why
    /// not.
    pub fn listed(&self) -> Vec<Listed> {
        self.door.lock().listed()
    }

    /// As [`Look::let_in`].
    pub fn let_in(&self, addr: SocketAddr) -> bool {
        let_in(&self.door, addr) && {
            self.worker.wake();
            true
        }
    }

    /// As [`Look::dns_trouble`].
    pub fn dns_trouble(&self) -> Option<String> {
        self.door.lock().trouble.clone()
    }

    /// As [`Look::is_running`].
    pub fn is_running(&self) -> bool {
        self.worker.is_running()
    }
}

/// A person says so, now that a route leads there.
fn let_in(door: &Ordered<Doorway>, addr: SocketAddr) -> bool {
    let ip = canonical(addr.ip());
    let lead = Links::now().to(ip);
    let mut door = door.lock();
    let any = door.known.let_in(addr);
    if any {
        door.leads.insert(ip, lead.into_iter().collect());
    }
    any
}

/// Those to register with, in the order in which they are tried.
fn to_register(mut all: Vec<Found>, seed: u64) -> Vec<Registry> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    if all.iter().any(|f| f.named) {
        all.retain(|f| f.named);
    }
    all.retain(|f| f.named || (f.not_used.is_none() && f.priority < DEVELOPMENT_PRIORITY));
    let chance = BuildHasherDefault::<DefaultHasher>::default();
    all.sort_by_key(|f| (!f.by_dns, f.priority, chance.hash_one((seed, f.addr))));
    (0..)
        .zip(all)
        .map(|(pri, f)| Registry {
            name: f.addr.to_string(),
            pri,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyway_control_nmos::controller::sources::NotUsed;

    #[test]
    fn a_door_asks_which_link_leads_there_each_time() {
        // (Loopback leads to it on every computer; nothing is sent.)
        let at = SocketAddr::from(([127, 0, 0, 7], 80));
        let door = Door::default();
        assert_eq!(door.may_call(at.ip()), None);
        let new = |_| Arc::new(Ordered::new(Place::Rules, Doorway::default()));
        let ways: Vec<Arc<Ordered<Doorway>>> = (0..2).map(new).collect();
        door.0.all.lock().extend(ways.iter().map(Arc::downgrade));
        let by_route = |link: &str| Lead {
            link: link.into(),
            card: None,
        };
        let found_by = |n: usize, way, link: &str| {
            let offer = Offer {
                priority: 1,
                not_used: None,
            };
            let said = Announcement {
                label: String::new(),
                addresses: vec![at],
                offer,
            };
            let mut inner = ways[n].lock();
            inner.leads.insert(at.ip(), vec![by_route(link)]);
            inner.known.found(Duration::ZERO, "hall", way, said);
        };
        let by_dns = Way::DnsServer(at);
        found_by(0, Way::Multicast, THIS_COMPUTER);
        assert_eq!(door.may_call(at.ip()), None);
        // Another link led there, and nobody has looked yet.
        found_by(0, by_dns, "192.0.2.1/24 on eth0, lost 3 times");
        assert_eq!(door.may_call(at.ip()), Some(false));
        found_by(1, Way::Multicast, THIS_COMPUTER);
        assert_eq!(door.may_call(at.ip()), None, "the other one knows it here");
        // It has slept, and nobody has looked yet.
        ways[1].lock().slept = Some(Slept::now());
        assert_eq!(door.may_call(at.ip()), None);
        let sleep = Duration::from_secs(60);
        ways[1].lock().slept = Some(Slept::now().and(sleep));
        assert_eq!(door.may_call(at.ip()), None, "less than before is no sleep");
        ways[1].lock().slept = Some(Slept::now().less(sleep));
        assert_eq!(door.may_call(at.ip()), Some(false));
        // A person says that it is this one.
        ways[1].lock().slept = None;
        found_by(1, Way::Multicast, "192.0.2.1/24 on eth0, lost 3 times");
        assert!(let_in(&ways[1], at));
        assert_eq!(door.may_call(at.ip()), None);
        // A Node that announced itself is the program's to decide on, while
        // the same link leads to it.
        let node = IpAddr::from([127, 0, 0, 77]);
        let known_by = |link: &str| {
            ways[1].lock().nodes = [(node, vec![by_route(link)])].into();
        };
        known_by(THIS_COMPUTER);
        assert_eq!(door.may_call(node), None);
        known_by("192.0.2.1/24 on eth0, lost 3 times");
        assert_eq!(door.may_call(node), Some(false));
        known_by(THIS_COMPUTER);
        ways[1].lock().nodes_gone = true;
        assert_eq!(door.may_call(node), Some(false));
        // A person's word counts everywhere.
        found_by(1, by_dns, "gone");
        assert_eq!(door.may_call(at.ip()), Some(false));
        ways[0].lock().named = vec![at];
        assert_eq!(door.may_call(at.ip()), None);
        ways[0].lock().named.clear();
        assert_eq!(door.may_call(at.ip()), Some(false));
        drop(ways);
        assert_eq!(door.may_call(at.ip()), None, "nobody looks any more");
    }

    #[test]
    fn what_was_heard_on_a_card_is_called_through_that_one() {
        // Two cards in subnets of the same numbers, and one more.
        let link = |n: u8, index: u32| Link {
            ip: IpAddr::from([192, 0, 2, n]),
            prefix: 24,
            index: NonZeroU32::new(index),
            words: format!("card {index}"),
        };
        let links = || Links(vec![link(1, 7), link(2, 8)]);
        let card = |n: u8, index| {
            let index = NonZeroU32::new(index).unwrap();
            Interface::new(index, IpAddr::from([192, 0, 2, n]))
        };
        let by = |n: u8, index| Through::Interface(card(n, index));
        let door = Door::default();
        let now = |links| *door.0.links.lock() = Some((Instant::now(), Arc::new(links)));
        now(links());
        let way = Arc::new(Ordered::new(Place::Rules, Doorway::default()));
        door.0.all.lock().push(Arc::downgrade(&way));
        let host = |n: u8| IpAddr::from([192, 0, 2, n]);
        let found = |name: &str, n: u8, index| {
            let said = Announcement {
                label: String::new(),
                addresses: vec![SocketAddr::new(host(n), 80)],
                offer: Offer {
                    priority: 1,
                    not_used: None,
                },
            };
            let mut way = way.lock();
            add_lead(&mut way.leads, host(n), links().heard_on(host(n), index));
            way.known.found(Duration::ZERO, name, Way::Multicast, said);
        };
        assert_eq!(door.through(host(9)), Through::Routes);
        found("hall", 9, 8);
        assert_eq!(
            (door.may_call(host(9)), door.through(host(9))),
            (None, by(2, 8))
        );
        // Heard on the other one, too: the first goes on, until its link is
        // lost.
        found("hall", 9, 7);
        assert_eq!(door.through(host(9)), by(2, 8));
        now(Links(vec![link(1, 7)]));
        assert_eq!(
            (door.may_call(host(9)), door.through(host(9))),
            (None, by(1, 7))
        );
        now(Links(Vec::new()));
        assert_eq!(door.may_call(host(9)), Some(false));
        assert_eq!(door.through(host(9)), Through::Refuse, "and by no route");
        // A device that nobody announced, where both reach: by the card of
        // the registry that is read.
        now(links());
        way.lock().in_use = Some(card(2, 8));
        assert_eq!(door.through(host(33)), by(2, 8));
        assert_eq!(
            door.through(IpAddr::from([198, 51, 100, 1])),
            Through::Routes
        );
        assert_eq!(door.through(host(1)), Through::Routes, "this computer");
        now(Links(vec![link(1, 7)]));
        assert_eq!(door.through(host(33)), Through::Routes, "one card, one way");
        // One that a person named: by the routes.
        way.lock().named = vec![SocketAddr::new(host(9), 80)];
        assert_eq!(door.through(host(9)), Through::Routes);
    }

    /// Not a test: what a list of 1,000 devices costs, each of them asked for.
    #[test]
    #[ignore = "a measurement"]
    fn what_a_list_of_a_thousand_asks() {
        let door = Door::default();
        let way = Arc::new(Ordered::new(Place::Rules, Doorway::default()));
        door.0.all.lock().push(Arc::downgrade(&way));
        let links = Links::now();
        let nodes: Vec<IpAddr> = (0..1_000u32)
            .map(|n| IpAddr::from([127, 1, (n >> 8) as u8, n as u8]))
            .collect();
        let lead = |ip: &IpAddr| (*ip, links.to(*ip).into_iter().collect());
        way.lock().nodes = nodes.iter().map(lead).collect();
        for _ in 0..5 {
            let from = Instant::now();
            for ip in &nodes {
                assert_eq!(door.may_call(*ip), None);
            }
            let all = from.elapsed();
            let from = Instant::now();
            let links = Links::now();
            println!(
                "1,000 devices: {all:?}; the links once: {:?}, {} of them",
                from.elapsed(),
                links.0.len()
            );
        }
    }

    #[test]
    fn the_registries_to_register_with() {
        let at = |n: u8| SocketAddr::from(([192, 0, 2, n], 80));
        let found = |n, priority, by_dns| Found {
            addr: at(n),
            priority,
            not_used: None,
            named: false,
            by_dns,
        };
        let mut all = vec![
            found(1, 20, false),
            found(2, 10, false),
            found(3, 10, false),
            found(4, 100, false),
        ];
        let of = |all: &[Found], seed| -> Vec<(String, u32)> {
            let all = to_register(all.to_vec(), seed).into_iter();
            all.map(|r| (r.name, r.pri)).collect()
        };
        let name = |n| at(n).to_string();
        let firsts: std::collections::BTreeSet<String> = (0..20)
            .map(|seed| {
                let list = of(&all, seed);
                assert_eq!(list, of(&all, seed));
                assert_eq!((list.len(), &list[2]), (3, &(name(1), 2)));
                list[0].0.clone()
            })
            .collect();
        assert_eq!(firsts, [name(2), name(3)].into());
        // The DNS server's before all; but not one of another network, nor
        // at a public address.
        all.push(found(5, 90, true));
        for why in [NotUsed::AnotherNetwork, NotUsed::NotPrivate] {
            all.push(Found {
                not_used: Some(why),
                ..found(6, 0, true)
            });
        }
        assert_eq!(of(&all, 1)[0], (name(5), 0));
        assert_eq!(of(&all, 1).len(), 4);
        // A person's word, in the person's order, and no other.
        for (n, place) in [(9, 0), (8, 1)] {
            all.push(Found {
                named: true,
                ..found(n, place, false)
            });
        }
        assert_eq!(of(&all, 1), [(name(9), 0), (name(8), 1)]);
    }
}
