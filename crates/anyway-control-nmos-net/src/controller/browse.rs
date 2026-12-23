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
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::announced::{Announced, Announcement, Key, Offer};
use anyway_control_nmos::controller::link::{At, Card, Via};
use anyway_control_nmos::controller::registries::{Host, Registries, Way};
use anyway_control_nmos::controller::sources::{Found, NotUsed, DEVELOPMENT_PRIORITY, MAX_NODES};
use anyway_control_nmos::registration::Registry;
use anyway_dns::browser::{BrowseEvent, ServiceInfo};
use anyway_dns::driver::{
    system_dns, BrowseHandle, DnsBrowse, DnsBrowseConfig, Mdns, MdnsConfig, MdnsError,
};
use anyway_dns::sd::ServiceType;
use anyway_dns::unicast::{DomainService, DomainState, UnicastEvent};
use anyway_dns::Txt;
use anyway_http::client::Through;
use tokio::sync::watch;

use super::order::{none_is_held, Ordered, Place};
use super::reader::Reader;
pub use super::ways::{Choice, Choices, TakenForOne};
use super::ways::{Links, Ways, Which};
use crate::peer::canonical;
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

/// Which way a program's calls go out: what is known of every address that was
/// found, for the one [`Network`](super::client::Network) that makes the calls
/// ([`with_ways`](super::client::Network::with_ways)). Every clone is the same
/// one. A program has one, for [`Look`] and for its own Node. The rule is
/// docs/design/nmos-way-to-a-device.md.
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
    /// The registries that a person named and no search knows of.
    named: Ordered<Vec<SocketAddr>>,
}

/// How old what the Door knows of the links may be.
const A_MOMENT: Duration = Duration::from_millis(100);

impl Default for Door {
    fn default() -> Door {
        Door(Arc::new(Searches {
            all: Ordered::new(Place::Rules, Vec::new()),
            links: Ordered::new(Place::Rules, None),
            named: Ordered::new(Place::Rules, Vec::new()),
        }))
    }
}

/// How the DNS servers are asked for registries, and what they count for.
#[derive(Clone, Debug, Default)]
pub struct Dns {
    /// Which servers, about which domains.
    pub config: DnsBrowseConfig,
    /// IS-04 v1.3 to the letter ("Discovery", "Unicast vs. Multicast
    /// DNS-SD"): one order of priority for all that are found, and no browse
    /// by multicast once a server has named one, whether it responds or not.
    /// Then anybody on the network can take a site's own registry away, by
    /// announcing one of priority 0, whenever multicast is browsed; and a
    /// forgotten record leaves the site without one. And where two networks
    /// have the same addresses and the DNS server is the other one's, what is
    /// announced in the first is not asked for: the one that the server names
    /// is called, and no person is asked.
    pub strict: bool,
}

impl From<DnsBrowseConfig> for Dns {
    fn from(config: DnsBrowseConfig) -> Dns {
        Dns {
            config,
            strict: false,
        }
    }
}

/// What one search knows.
#[derive(Default)]
struct Doorway {
    /// [`Dns::strict`].
    strict: bool,
    known: Registries,
    config: DnsBrowseConfig,
    /// Those that a person named: in whatever network, that person's word
    /// counts, and nothing that was found.
    named: Vec<SocketAddr>,
    /// The ways to the registries, and to the Nodes that announced
    /// themselves.
    registries: Ways,
    nodes: Ways,
    /// They are forgotten in a moment: what led to one of them does no more.
    nodes_gone: bool,
    /// The link that each card had when something was heard by it last. What
    /// a source on that card tells of goes this way for as long as that link
    /// is there, also when the source is forgotten.
    cards: BTreeMap<Card, String>,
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

impl Doorway {
    /// Those a person named, and those found, each with the way it is called.
    /// One that waits for a person's choice says so; one of which it is seen
    /// first whether there is another is not in the list yet.
    fn listed_now(&self, now: Duration) -> Vec<Found> {
        let named = self.named.iter().enumerate().map(|(place, addr)| Found {
            addr: (*addr).into(),
            // In the person's order. What it announces does not count:
            // somebody else may have announced it.
            priority: u32::try_from(place).unwrap_or(u32::MAX),
            not_used: None,
            named: true,
            by_dns: false,
        });
        let found = self.known.list(now).into_iter().filter_map(|mut f| {
            // (Strictly by its priority alone.)
            f.by_dns &= !self.strict;
            match self.registries.which(now, f.addr.addr) {
                Which::One(lead) => f.addr.via = lead.via(),
                Which::Asks => f.not_used = Some(NotUsed::OtherCard),
                Which::Waits => return None,
                Which::Nothing | Which::Unled => {}
            }
            Some(f)
        });
        named.chain(found).collect()
    }

    /// What was heard by a link that is there.
    fn learn_cards(&mut self) {
        let all = self.registries.leads().chain(self.nodes.leads());
        let all = all.filter_map(|(_, lead)| Some((lead.on.as_ref()?.card, lead.link.clone())));
        self.cards.extend(all.collect::<Vec<_>>());
    }

    fn label(&self, addr: SocketAddr) -> Option<String> {
        let label = self.registries.label(self.at, addr);
        let label = label.or_else(|| self.known.label(addr))?;
        Some(anyway_dns::text::shown(label).to_string())
    }

    fn found(&self, addr: SocketAddr) -> Option<(Way, Option<Duration>)> {
        let since = self.known.unconfirmed_since(addr);
        let ago = since.map(|s| self.at.saturating_sub(s));
        Some((self.known.way(addr)?, ago))
    }

    fn listed(&self) -> Vec<Listed> {
        let all = self.listed_now(self.at).into_iter();
        // (One that is both named and found is named.)
        let all = all.filter(|f| f.named || !self.named.contains(&f.addr.addr));
        all.map(|registry| {
            let found = self.found(registry.addr.addr);
            Listed {
                registry,
                label: self.label(registry.addr.addr).unwrap_or_default(),
                way: found.map(|(way, _)| way),
                unconfirmed_for: found.and_then(|(_, ago)| ago),
            }
        })
        .collect()
    }

    fn choices(&self) -> Vec<Choices> {
        let mut all = self.registries.choices(self.at, false);
        all.extend(self.nodes.choices(self.at, true));
        all
    }
}

impl Door {
    /// Whether a DNS server names a registry at this host, in a private
    /// network, that was found and is not elsewhere by now: it may be called
    /// though it is in no subnet of this computer (it, and no other device
    /// there). Else the program's own rules decide. Whatever they say, which
    /// way a call goes, and whether, is [`way`](Self::way)'s.
    pub fn is_named_by_dns(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        let by_dns = |way: Arc<Ordered<Doorway>>| way.lock().known.host(ip) == Host::ByDns;
        self.ways().into_iter().any(by_dns)
    }

    /// The registries that a person named, for a program that has no search:
    /// they are called by the routes, and what they tell of, where two cards
    /// reach it, by the card that leads to them.
    pub fn set_named(&self, named: &[SocketAddr]) {
        *self.0.named.lock() = named.to_vec();
    }

    /// The card with this name (as the system shows it), or with this address
    /// of its own, if it is there: for a registry that a person names together
    /// with the card ([`Via::Named`]).
    pub fn card(name: &str) -> Option<Card> {
        let links = Links::now();
        let link = links.called(name)?;
        Some(Card {
            index: link.index,
            own: link.ip,
        })
    }

    /// Which way a call goes out, for
    /// [`Network::with_ways`](super::client::Network::with_ways). It is asked
    /// for the address and the way that the call was made with, and says
    /// whether that very way is still there; nothing that was heard of the
    /// same address elsewhere counts.
    pub fn way(&self, to: At) -> (Through, String) {
        let ip = canonical(to.ip());
        let links = self.links();
        let refused = || (Through::Refuse, String::new());
        let by_routes = || {
            let link = links.to(ip).map(|lead| lead.link);
            (Through::Routes, link.unwrap_or_default())
        };
        // By this card, if it reaches there; else by the routes, unless two
        // others do.
        let by = |card: Card| {
            let link = links.of(card)?;
            let through = if links.is_own(ip) {
                Through::Routes
            } else if link.reaches(ip) {
                Through::Interface(link.interface()?)
            } else if links.cards_to(ip) <= 1 {
                return Some(by_routes());
            } else {
                Through::Refuse
            };
            Some((through, link.words.clone()))
        };
        match to.via {
            Via::Named(card) => by(card).unwrap_or_else(refused),
            Via::Heard(card) if self.leads_still(card, &links) => by(card).unwrap_or_else(refused),
            // (The registry itself by the routes, wherever it is; what it
            // tells of by its card only where another reaches it, too.)
            Via::RoutesBy(card) if self.leads_still(card, &links) => {
                let itself = self.is_told_by_routes(to.addr, card);
                let still = || links.to(ip).and_then(|lead| lead.on);
                if itself && still().is_some_and(|on| on.card != card) {
                    refused()
                } else if itself || links.cards_to(ip) <= 1 {
                    by_routes()
                } else {
                    by(card).unwrap_or_else(refused)
                }
            }
            Via::Heard(_) | Via::RoutesBy(_) => refused(),
            Via::Routes => {
                let named = self.named();
                let is_named = named.iter().any(|a| canonical(a.ip()) == ip);
                if is_named || links.is_own(ip) || links.cards_to(ip) <= 1 {
                    return by_routes();
                }
                // (Two cards reach it: by the one that leads to what a person
                // named, if that is one; else nobody knows (9).)
                let leads = named.iter().filter_map(|a| links.to(canonical(a.ip()))?.on);
                let cards: BTreeSet<Card> = leads.map(|on| on.card).collect();
                match cards.first() {
                    Some(card) if cards.len() == 1 => by(*card).unwrap_or_else(refused),
                    _ => refused(),
                }
            }
        }
    }

    /// Whether the link of this card is the one by which something was heard
    /// last, and this computer has not slept since.
    fn leads_still(&self, card: Card, links: &Links) -> bool {
        self.ways().iter().any(|way| {
            let (link, slept) = {
                let way = way.lock();
                (way.cards.get(&card).cloned(), way.slept)
            };
            let slept = slept.is_some_and(|before| before.before(Slept::now()));
            !slept && link.is_some_and(|link| links.has(&link))
        })
    }

    /// Whether it is a registry that a DNS server names, and the routes led
    /// there by this card.
    fn is_told_by_routes(&self, addr: SocketAddr, card: Card) -> bool {
        self.ways().iter().any(|way| {
            let way = way.lock();
            let at = way.registries.at(way.at, addr);
            at.is_some_and(|at| at.via == Via::RoutesBy(card))
        })
    }

    fn named(&self) -> Vec<SocketAddr> {
        let mut all = self.0.named.lock().clone();
        for way in self.ways() {
            all.extend(&way.lock().named);
        }
        all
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
    strict: bool,
    door: Arc<Ordered<Doorway>>,
    by_dns: Option<DnsBrowse>,
    by_multicast: Option<BrowseHandle>,
    /// The link that each connection that is there was made from.
    from: BTreeMap<SocketAddr, String>,
    /// In which [`network`] the browses were begun, and when.
    begun: Option<(String, Duration)>,
    look: Every,
    slept: Option<Slept>,
}

impl Search {
    fn new(
        kind: &'static str,
        mdns: &Mdns,
        dns: Option<Dns>,
        door: &Door,
        admits: Admits,
    ) -> Search {
        let with_dns = dns.is_some();
        let Dns { config, strict } = dns.unwrap_or_default();
        let way = Arc::new(Ordered::new(
            Place::Rules,
            Doorway {
                config,
                strict,
                ..Doorway::default()
            },
        ));
        door.0.all.lock().push(Arc::downgrade(&way));
        Search {
            kind,
            mdns: mdns.clone(),
            admits,
            with_dns,
            strict,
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
        let begun = self.begun.as_ref().is_some_and(|(n, _)| *n == network);
        let as_before = {
            let mut door = self.door.lock();
            // (Another route may lead there though every link is as it was.)
            let all_lead = door.registries.all_lead(links) && door.nodes.all_lead(links);
            let as_before = !slept && begun && all_lead;
            if as_before {
                // No route led to it when a DNS server named it, and one may
                // by now.
                door.registries.led(links);
                door.learn_cards();
            }
            as_before
        };
        if as_before {
            if self.with_dns && self.by_dns.is_none() {
                // (There was no thread for it: it is tried again.)
                self.by_dns = DnsBrowse::start(self.kind, config).ok();
            }
            return false;
        }
        {
            let mut guard = self.door.lock();
            let door = &mut *guard;
            let had: Vec<SocketAddr> = door.nodes.led_to().collect();
            door.registries.moved(now, links, slept);
            door.nodes.moved(now, links, slept);
            let goes_on = |a: SocketAddr| {
                let from = self.from.get(&a);
                !slept && from.is_some_and(|link| links.has(link))
            };
            let registries = &door.registries;
            door.known.moved(now, &|a| registries.is_led(a), &goes_on);
            door.nodes_gone |= had.iter().any(|a| !door.nodes.is_led(*a));
            door.cards.retain(|_, link| !slept && links.has(link));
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
        let mut told = Vec::new();
        if self.look.is_due(now) || slept || heard_nodes || !heard.is_empty() {
            let links = Arc::new(Links::now());
            anew = self.looks_around(now, &links, slept);
            if anew {
                heard.clear();
            }
            for one in &mut heard {
                if let Heard::Found(name, _, said, on) = one {
                    let at = said.addresses.iter().filter_map(|a| {
                        let ip = canonical(a.ip());
                        match on {
                            Some(index) => Some((*a, Some(links.heard_on(ip, *index)?))),
                            None => Some((*a, links.to(ip))),
                        }
                    });
                    let at: Vec<_> = at.collect();
                    said.addresses = at.iter().map(|(a, _)| *a).collect();
                    told.push((name.clone(), said.label.clone(), at, links.clone()));
                }
            }
        }
        let trouble = self.by_dns.as_ref().and_then(|b| b.state().trouble);
        let mut door = self.door.lock();
        for (name, label, at, links) in told {
            door.registries.heard(now, &name, &label, at, &links);
        }
        for heard in heard {
            match heard {
                Heard::Found(name, way, said, _) => door.known.found(now, &name, way, said),
                Heard::InDoubt(name) => door.known.in_doubt(now, &name),
                Heard::Lost(name) => {
                    door.known.lost(now, &name);
                    door.registries.lost(&name);
                }
            }
        }
        door.learn_cards();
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
        let live: Vec<SocketAddr> = (listed.iter().map(|f| f.addr.addr))
            .filter(|addr| live(*addr))
            .collect();
        self.from.retain(|addr, _| live.contains(addr));
        {
            let mut door = self.door.lock();
            for addr in &live {
                door.registries.is_in_use(now, *addr);
                // (The way it was called when it answered first.)
                if let Which::One(lead) = door.registries.which(now, *addr) {
                    let from = self.from.entry(*addr);
                    from.or_insert_with(|| lead.link.clone());
                }
            }
            door.known.review(now, &|addr| live.contains(&addr));
            let listed = listed.iter().map(|f| plain(f.addr.addr)).collect();
            door.registries.keep(&listed);
        }
        let live = |addr| live.contains(&addr);
        if self.wants_multicast(now, &live) {
            if self.by_multicast.is_none() {
                // (With no room for it now, it is tried again.)
                self.by_multicast = browse(&self.mdns, self.kind).ok();
            }
        } else if self.by_multicast.take().is_some() {
            let multicast = |way| way == Way::Multicast;
            let mut door = self.door.lock();
            door.known.lost_all(now, multicast);
            door.registries.lost_all_heard();
        }
    }

    /// Whether a DNS server names a registry, of whatever use it is.
    fn is_answered(&self) -> bool {
        let domains = self.by_dns.as_ref().map(|b| b.state().domains);
        let has = |s: &DomainState| matches!(s, DomainState::Has(_) | DomainState::Incomplete(_));
        domains.unwrap_or_default().iter().any(|(_, s)| has(s))
    }

    /// Whether multicast is to be asked: no registry that a DNS server names
    /// answers, and the servers have said what they have to say.
    fn wants_multicast(&self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) -> bool {
        if self.with_dns && self.strict && self.is_answered() {
            return false;
        }
        // (Where two cards have the address that a DNS server names, that server
        // may be the hotel's: what is announced there is wanted, too, until
        // one is in use.)
        if !self.with_dns || self.door.lock().registries.is_open(now) {
            return true;
        }
        let all = self.door.lock().known.list(now);
        let named = all.iter().filter(|f| f.by_dns && f.not_used.is_none());
        if named.map(|f| f.addr.addr).any(live) {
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
    fn take_in(
        &mut self,
        now: Duration,
        heard: Vec<BrowseEvent>,
        admits: &Admits,
        door: &Ordered<Doorway>,
    ) {
        none_is_held();
        if let Some((_, before)) = self.before.take_if(|(until, _)| now >= *until) {
            for key in before.difference(&self.keys) {
                self.announced.lost(now, key);
                door.lock().nodes.lost(&format!("{}\n{}", key.0, key.1));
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
                    let all = all.filter(|a| admits(*a)).filter_map(|a| {
                        let lead = links.heard_on(canonical(a.ip()), info.interface.0)?;
                        Some((a, Some(lead)))
                    });
                    let at: Vec<_> = all.collect();
                    let addresses = at.iter().map(|(a, _)| *a).collect();
                    {
                        let name = on(&info.name, info.interface.0);
                        let mut door = door.lock();
                        door.nodes.heard(now, &name, &info.instance, at, &links);
                        door.learn_cards();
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
                    door.lock().nodes.lost(&on(&name, interface.0));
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
        dns: Option<Dns>,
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
    pub fn let_in(&self, addr: SocketAddr, card: Option<&str>) -> LetIn {
        let became = let_in(&self.door, addr, card);
        self.worker.wake();
        became
    }

    /// Where several are at one address, each on a card of its own, or the one
    /// in use is away and another is there: a person has to choose
    /// ([`let_in`](Self::let_in) with the card), and until then none is
    /// called.
    pub fn choices(&self) -> Vec<Choices> {
        self.door.lock().choices()
    }

    /// Registries and Nodes that were heard under one full name on several cards
    /// and are taken for one, for a screen to say so.
    pub fn taken_for_one(&self) -> Vec<TakenForOne> {
        let door = self.door.lock();
        let mut all = door.registries.taken_for_one(door.at);
        all.extend(door.nodes.taken_for_one(door.at));
        all
    }

    /// The one card that counts, by its name or its address: what is heard on
    /// another is not used. For a program that nobody sits at. `None`: all.
    pub fn set_card(&self, card: Option<&str>) {
        let card = card.map(str::to_owned);
        {
            let mut door = self.door.lock();
            (door.registries.only, door.nodes.only) = (card.clone(), card);
        }
        self.worker.wake();
    }

    /// The name of the card through which the registry at this address is
    /// called, where two cards of this computer have the address in their
    /// subnets: for a screen, "Hall, 192.0.2.10, by Wi-Fi".
    pub fn card(&self, addr: SocketAddr) -> Option<String> {
        let door = self.door.lock();
        let card = door.registries.card(door.at, addr)?;
        Some(anyway_dns::text::shown(card).to_string())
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
        let others: Vec<SocketAddr> = others.iter().map(|at| at.addr).collect();
        door.known.not_the_same(reading.addr.addr, &others)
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
    told: (Vec<Found>, Vec<At>),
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
            if self.search.door.lock().nodes_gone {
                // They are where a link led that is lost.
                (self.nodes, self.none_since) = (None, None);
            } else if let Some(nodes) = &mut self.nodes {
                if nodes.begin_anew(&self.search.mdns, now).is_err() {
                    self.nodes = None;
                }
            }
        }
        if let Some(nodes) = &mut self.nodes {
            nodes.take_in(now, heard, &self.admits, &self.search.door);
        }
        if self.review.is_due(now) {
            let live = |addr| self.reader.with(|s| s.is_live(addr));
            self.search.review(now, &live);
            if let Some(nodes) = &mut self.nodes {
                nodes.announced.review(now, &live);
                let all = nodes.announced.found_nodes();
                let live: Vec<SocketAddr> = all.iter().copied().filter(|a| live(*a)).collect();
                let mut door = self.search.door.lock();
                live.iter().for_each(|a| door.nodes.is_in_use(now, *a));
                door.nodes.keep(&all.into_iter().map(plain).collect());
            }
        }
        let registries = self.search.door.lock().listed_now(now);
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
        // (Each with its way; one that waits for a person's choice is not
        // read.)
        let found: Vec<At> = {
            let door = self.search.door.lock();
            let at = found.into_iter().filter_map(|a| door.nodes.at(now, a));
            at.collect()
        };
        let not_usable = nodes.map_or(0, Announced::not_usable);
        self.nodes_not_usable.store(not_usable, Ordering::Relaxed);
        // (The Nodes first when a registry goes, and last when one comes:
        // the Reader reads them only where there is none.)
        if self.told.1 != found {
            self.reader.set_nodes(&found);
            self.told.1 = found;
        }
        {
            // (After the Reader was told: until then they are refused.)
            let mut door = self.search.door.lock();
            if self.nodes.is_none() {
                door.nodes.forget();
            }
            door.nodes_gone = false;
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
        dns: Option<Dns>,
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
            let registries = to_register(search.door.lock().listed_now(now), seed);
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
    /// Each one's name is its address with the way to it ([`At::name`]; a call
    /// is made to what [`At::from_name`] gives), and its priority its place:
    /// those a DNS server names come before those that announce themselves.
    pub fn list(&self) -> watch::Receiver<Vec<Registry>> {
        self.list.clone()
    }

    /// As [`Look::listed`]: also those that are not registered with, and why
    /// not.
    pub fn listed(&self) -> Vec<Listed> {
        self.door.lock().listed()
    }

    /// As [`Look::let_in`].
    pub fn let_in(&self, addr: SocketAddr, card: Option<&str>) -> LetIn {
        let became = let_in(&self.door, addr, card);
        self.worker.wake();
        became
    }

    /// Where several are at one address, each on a card of its own, or the one
    /// in use is away and another is there: a person has to choose
    /// ([`let_in`](Self::let_in) with the card), and until then none is
    /// called.
    pub fn choices(&self) -> Vec<Choices> {
        self.door.lock().choices()
    }

    /// Registries and Nodes that were heard under one full name on several cards
    /// and are taken for one, for a screen to say so.
    pub fn taken_for_one(&self) -> Vec<TakenForOne> {
        let door = self.door.lock();
        let mut all = door.registries.taken_for_one(door.at);
        all.extend(door.nodes.taken_for_one(door.at));
        all
    }

    /// The one card that counts, by its name or its address: what is heard on
    /// another is not used. For a program that nobody sits at. `None`: all.
    pub fn set_card(&self, card: Option<&str>) {
        let card = card.map(str::to_owned);
        {
            let mut door = self.door.lock();
            (door.registries.only, door.nodes.only) = (card.clone(), card);
        }
        self.worker.wake();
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

/// What became of a person's word that a registry or a Node is to be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LetIn {
    /// It is.
    Done,
    /// By which of these cards? Their names.
    Which(Vec<String>),
    /// None is listed there, or not on that card.
    Unknown,
}

/// A person says so, with the card where that is needed.
fn let_in(door: &Ordered<Doorway>, addr: SocketAddr, card: Option<&str>) -> LetIn {
    let ip = canonical(addr.ip());
    let links = Links::now();
    let by_route = links.to(ip);
    let mut door = door.lock();
    let now = door.at;
    let asked = door
        .choices()
        .into_iter()
        .find(|c| plain(c.addr) == plain(addr));
    if let Some(asked) = asked {
        let ways = if asked.nodes {
            &mut door.nodes
        } else {
            &mut door.registries
        };
        return match card {
            Some(card) if ways.choose(now, addr, card) => LetIn::Done,
            Some(_) => LetIn::Unknown,
            None => LetIn::Which(asked.there.into_iter().map(|c| c.card).collect()),
        };
    }
    if door.known.host(ip) == Host::Unknown {
        return LetIn::Unknown;
    }
    let reach = links.0.iter().filter(|l| l.reaches(ip));
    let lead = match card {
        Some(card) => match links.called(card) {
            Some(link) => Some(link.lead(true)),
            None => return LetIn::Unknown,
        },
        None if links.cards_to(ip) > 1 => {
            return LetIn::Which(reach.map(|l| l.name.clone()).collect());
        }
        None => by_route,
    };
    if !door.known.let_in(addr) {
        return LetIn::Unknown;
    }
    let label = door.known.label(addr).unwrap_or_default().to_owned();
    let at = vec![(addr, lead.clone())];
    door.registries.heard(now, "(a person)", &label, at, &links);
    if let Some(on) = lead.and_then(|lead| lead.on) {
        door.registries.choose(now, addr, &on.name);
    }
    door.learn_cards();
    LetIn::Done
}

fn plain(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(canonical(addr.ip()), addr.port())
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
            name: f.addr.name(),
            pri,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::ways::Link;
    use super::*;

    fn host(n: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, n])
    }

    fn at(n: u8) -> SocketAddr {
        SocketAddr::new(host(n), 80)
    }

    /// Two cards in subnets of the same numbers, and one more.
    fn link(index: u32) -> Link {
        let (ip, prefix) = match index {
            7 | 8 => (host(index as u8), 24),
            _ => (IpAddr::from([198, 51, 100, 9]), 24),
        };
        Link {
            ip,
            prefix,
            index,
            name: format!("card{index}"),
            words: format!("card {index}, lost 0 times"),
        }
    }

    fn card(index: u32) -> Card {
        Card {
            index,
            own: link(index).ip,
        }
    }

    fn by(index: u32) -> Through {
        Through::Interface(link(index).interface().unwrap())
    }

    /// A Door with these links, and one search.
    fn door(links: Vec<Link>) -> (Door, Arc<Ordered<Doorway>>) {
        let door = Door::default();
        let way = Arc::new(Ordered::new(Place::Rules, Doorway::default()));
        door.0.all.lock().push(Arc::downgrade(&way));
        now_has(&door, links);
        (door, way)
    }

    fn now_has(door: &Door, links: Vec<Link>) {
        *door.0.links.lock() = Some((Instant::now(), Arc::new(Links(links))));
    }

    fn heard(way: &Ordered<Doorway>, name: &str, n: u8, index: u32, links: Vec<Link>) {
        let links = Links(links);
        let lead = links.heard_on(host(n), index);
        let mut way = way.lock();
        way.registries
            .heard(Duration::ZERO, name, name, vec![(at(n), lead)], &links);
        way.learn_cards();
    }

    #[test]
    fn a_call_goes_the_way_it_was_made_with() {
        let both = || vec![link(7), link(8), link(9)];
        let (door, way) = door(both());
        let to = |n: u8, via| door.way(At { addr: at(n), via }).0;
        // Nobody knows which of two (9); one card, or a person's word, is
        // enough.
        assert_eq!(to(33, Via::Routes), Through::Refuse);
        assert_eq!(to(33, Via::Named(card(8))), by(8));
        assert_eq!(
            to(33, Via::Heard(card(8))),
            Through::Refuse,
            "nothing was heard on it"
        );
        // What was heard on a card, and what that tells of, goes by the card.
        heard(&way, "hall\n8", 5, 8, both());
        assert_eq!(to(5, Via::Heard(card(8))), by(8));
        assert_eq!(to(33, Via::Heard(card(8))), by(8));
        // Announced on the other card at a device's address: the calls that
        // the first one's word made go as before (8).
        heard(&way, "evil\n7", 33, 7, both());
        assert_eq!(to(33, Via::Heard(card(8))), by(8));
        assert_eq!(to(33, Via::Heard(card(7))), by(7));
        // Its link was lost, and is there again: something has to be heard by
        // it first (3).
        let mut again = link(8);
        again.words = "card 8, lost 1 times".into();
        now_has(&door, vec![link(7), again]);
        assert_eq!(to(33, Via::Heard(card(8))), Through::Refuse);
        assert_eq!(to(33, Via::Heard(card(7))), by(7));
        assert_eq!(to(33, Via::Named(card(8))), by(8), "a person's word");
        // It slept.
        now_has(&door, both());
        assert_eq!(to(33, Via::Heard(card(8))), by(8));
        way.lock().slept = Some(Slept::now().less(Duration::from_secs(60)));
        assert_eq!(to(33, Via::Heard(card(8))), Through::Refuse);
        // This computer itself.
        assert_eq!(to(7, Via::Routes), Through::Routes);
    }

    #[test]
    fn what_a_call_rests_on_is_another_when_the_link_was_lost() {
        let (door, way) = door(vec![link(7)]);
        heard(&way, "hall\n7", 5, 7, vec![link(7)]);
        let to = At {
            addr: at(33),
            via: Via::Heard(card(7)),
        };
        let first = door.way(to);
        let mut again = link(7);
        again.words = "card 7, lost 1 times".into();
        now_has(&door, vec![again]);
        assert_ne!(door.way(to), first);
        // Heard again on it: the same way for another reason.
        let mut again = link(7);
        again.words = "card 7, lost 1 times".into();
        heard(&way, "hall\n7", 5, 7, vec![again]);
        assert_eq!(door.way(to).0, first.0);
        assert_ne!(door.way(to), first);
    }

    /// Not a test: what 1,000 calls ask, each of them.
    #[test]
    #[ignore = "a measurement"]
    fn what_a_thousand_calls_ask() {
        let (door, way) = door(vec![link(7), link(8)]);
        heard(&way, "hall\n8", 5, 8, vec![link(7), link(8)]);
        *door.0.links.lock() = None;
        for _ in 0..5 {
            let from = Instant::now();
            for n in 0..1_000u32 {
                let ip = IpAddr::from([10, 1, (n >> 8) as u8, n as u8]);
                let addr = SocketAddr::new(ip, 80);
                let via = Via::Heard(card(8));
                let _ = door.way(At { addr, via });
            }
            println!("1,000 calls: {:?}", from.elapsed());
        }
    }

    #[test]
    fn strictly_the_priority_alone_decides() {
        let mut way = Doorway::default();
        for (n, by, priority) in [(1, Way::DnsServer(at(53)), 20), (2, Way::Multicast, 10)] {
            let said = Announcement {
                label: String::new(),
                addresses: vec![SocketAddr::from(([10, 0, 0, n], 80))],
                offer: Offer {
                    priority,
                    not_used: None,
                },
            };
            way.known.found(Duration::ZERO, &n.to_string(), by, said);
        }
        let mut first = |strict| {
            way.strict = strict;
            to_register(way.listed_now(Duration::ZERO), 1)[0]
                .name
                .clone()
        };
        assert_eq!(first(false), "10.0.0.1:80");
        assert_eq!(first(true), "10.0.0.2:80");
    }

    #[test]
    fn the_registries_to_register_with() {
        let found = |n, priority, by_dns| Found {
            addr: at(n).into(),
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
