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
//! A registry that was found in one network, in whatever way, is not called
//! in another
//! ([`registries`](anyway_control_nmos::controller::registries)): a program's
//! client asks a [`Door`] before each new connection. The same network is:
//! this computer has the same addresses with the same prefixes, and the same
//! DNS servers. One that a person named is called in every network. Nodes
//! that announced themselves are forgotten when this computer has lost an
//! address it had, and looked for anew.
//!
//! # Not done
//!
//! IPv6: multicast is browsed over IPv4.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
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
use tokio::sync::watch;

use super::reader::Reader;
use crate::peer::canonical;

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

/// Which network this computer is in: its own addresses with their prefixes
/// (of an IPv6 one the prefix alone, since the rest changes by the day), and
/// its DNS servers.
fn network(config: &DnsBrowseConfig) -> String {
    use std::net::{IpAddr, Ipv6Addr};
    let mut all: Vec<String> = Vec::new();
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        match (i.ip(), &i.addr) {
            (ip, _) if ip.is_loopback() => {}
            (IpAddr::V6(ip), _) if ip.is_unicast_link_local() => {}
            (IpAddr::V4(ip), if_addrs::IfAddr::V4(a)) => all.push(format!("{ip}/{}", a.prefixlen)),
            (IpAddr::V6(ip), if_addrs::IfAddr::V6(a)) => {
                let host = u32::from(128u8.saturating_sub(a.prefixlen));
                let mask = u128::MAX.checked_shl(host).unwrap_or(0);
                let net = Ipv6Addr::from(u128::from(ip) & mask);
                all.push(format!("{net}/{}", a.prefixlen));
            }
            _ => {}
        }
    }
    let servers = config.servers.clone().unwrap_or_else(|| {
        let system = system_dns().unwrap_or_default().into_iter();
        system.flat_map(|n| n.servers).collect()
    });
    all.extend(servers.iter().map(|s| format!("dns {s}")));
    all.sort_unstable();
    all.dedup();
    all.join(" ")
}

/// Whether every address this computer had in one [`network`] is there in
/// the other: connections end with the address they are from.
fn connections_last(before: &str, now: &str) -> bool {
    let own = |n: &str| {
        let words = n.split(' ').filter(|w| w.contains('/'));
        words.map(str::to_owned).collect::<Vec<_>>()
    };
    let now = own(now);
    own(before).iter().all(|a| now.contains(a))
}

/// What a program's client asks before each new connection, beside its own
/// rules: what is known of a host. Every clone is the same one. A program
/// has one, for [`Look`] and for its own Node.
#[derive(Clone, Default)]
pub struct Door(Arc<Mutex<Vec<Weak<Mutex<Doorway>>>>>);

/// What one search knows.
#[derive(Default)]
struct Doorway {
    known: Registries,
    config: DnsBrowseConfig,
    /// Those that a person named: in whatever network, that person's word
    /// counts, and nothing that was found.
    named: Vec<SocketAddr>,
    /// When the last pass was.
    at: Duration,
    trouble: Option<String>,
}

/// A registry that is listed, for a screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// Where it is, its priority, whether a person named it, and why it is
    /// not used if it is not:
    /// [`AnotherNetwork`](anyway_control_nmos::controller::sources::NotUsed::AnotherNetwork)
    /// for one that was found where this computer was before.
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
    /// found in another network: it may not, though the address is in a
    /// subnet of this computer. `None`: the program's own rules decide.
    pub fn may_call(&self, ip: std::net::IpAddr) -> Option<bool> {
        let mut best = Host::Unknown;
        let mut all = lock(&self.0);
        // (A search that has ended knows nothing any more.)
        all.retain(|way| way.strong_count() > 0);
        for way in all.iter().filter_map(Weak::upgrade) {
            let way = lock(&way);
            if way.named.iter().any(|a| canonical(a.ip()) == canonical(ip)) {
                return None;
            }
            let mut host = way.known.host(ip);
            // (Asked now, and not only every second: the first connection in
            // the hotel is one too many.)
            if host != Host::Unknown && network(&way.config) != way.known.network() {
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
}

/// The search for registries of one kind: through the DNS servers, and by
/// multicast.
struct Search {
    kind: &'static str,
    mdns: Mdns,
    admits: Admits,
    with_dns: bool,
    door: Arc<Mutex<Doorway>>,
    by_dns: Option<DnsBrowse>,
    by_multicast: Option<BrowseHandle>,
    /// In which network the browses were begun, and when.
    begun: Option<(String, Duration)>,
    look: Every,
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
        let way = Arc::new(Mutex::new(Doorway {
            config: dns.unwrap_or_default(),
            ..Doorway::default()
        }));
        lock(&door.0).push(Arc::downgrade(&way));
        Search {
            kind,
            mdns: mdns.clone(),
            admits,
            with_dns,
            door: way,
            by_dns: None,
            by_multicast: None,
            begun: None,
            look: Every(REVIEW, None),
        }
    }

    /// Looks where this computer is. In another network than before the
    /// browses begin anew: what they say is this network's word. `true`: and
    /// it has lost an address that it had.
    fn where_is_it(&mut self, now: Duration) -> bool {
        let mut door = lock(&self.door);
        let network = network(&door.config);
        if self.begun.as_ref().is_some_and(|(n, _)| *n == network) {
            return false;
        }
        let last = connections_last(door.known.network(), &network);
        door.known.is_in(now, &network, last);
        let config = door.config.clone();
        drop(door);
        self.by_dns = None;
        if self.with_dns {
            self.by_dns = DnsBrowse::start(self.kind, config).ok();
        }
        self.by_multicast = None;
        self.begun = Some((network, now));
        !last
    }

    /// Takes in what came. `true`: as [`where_is_it`](Self::where_is_it).
    fn pass(&mut self, now: Duration) -> bool {
        let moved = self.take_in(now);
        let trouble = self.by_dns.as_ref().and_then(|b| b.state().trouble);
        let mut door = lock(&self.door);
        (door.at, door.trouble) = (now, trouble);
        moved
    }

    fn take_in(&mut self, now: Duration) -> bool {
        let mut moved = self.look.is_due(now) && self.where_is_it(now);
        if self.with_dns && self.by_dns.is_none() {
            // (With no thread for it now, it is tried again.)
            self.begun = None;
        }
        self.take_dns(now);
        for _ in 0..EVENTS {
            let event = self
                .by_multicast
                .as_ref()
                .and_then(BrowseHandle::next_event);
            match event {
                Some(BrowseEvent::Found(info) | BrowseEvent::Updated(info)) => {
                    let all = info.addresses.iter();
                    let all = all.map(|ip| SocketAddr::new(*ip, info.port));
                    let said = Announcement {
                        label: info.instance.clone(),
                        addresses: all.filter(|a| (self.admits)(*a)).collect(),
                        offer: Offer::of_registry(|k| txt(&info, k)),
                    };
                    let name = on(&info.name, info.interface.0);
                    lock(&self.door)
                        .known
                        .found(now, &name, Way::Multicast, said);
                }
                Some(BrowseEvent::Lost {
                    name, interface, ..
                }) => {
                    // (An interface that went takes all with it that was
                    // found there, and this computer is somewhere else.)
                    moved |= self.where_is_it(now);
                    let name = on(&name, interface.0);
                    lock(&self.door).known.lost(now, &name);
                }
                Some(_) => {}
                None => break,
            }
        }
        moved
    }

    fn take_dns(&mut self, now: Duration) {
        let Some(browse) = &self.by_dns else { return };
        let mut door = lock(&self.door);
        for _ in 0..EVENTS {
            match browse.next_event() {
                Some(UnicastEvent::Found(s) | UnicastEvent::Updated(s)) => {
                    Self::found(&mut door.known, now, &s);
                }
                Some(UnicastEvent::Lost { name, .. }) => door.known.lost(now, &lower(&name)),
                Some(UnicastEvent::EventsDropped) => {
                    for s in &browse.state().services {
                        Self::found(&mut door.known, now, s);
                    }
                }
                Some(_) => {}
                None => return,
            }
        }
    }

    fn found(known: &mut Registries, now: Duration, s: &DomainService) {
        let name = lower(&s.name);
        if s.unconfirmed_since.is_some() {
            known.in_doubt(now, &name);
            return;
        }
        let all = s.addresses.iter();
        let said = Announcement {
            label: s.instance.clone(),
            addresses: all.map(|ip| SocketAddr::new(*ip, s.port)).collect(),
            offer: Offer::of_registry(|k| value(&s.txt, k)),
        };
        known.found(now, &name, Way::DnsServer(s.server), said);
    }

    /// To be called every second or so: which answer, and whether multicast
    /// is to be asked.
    fn review(&mut self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) {
        lock(&self.door).known.review(now, live);
        if self.wants_multicast(now, live) {
            if self.by_multicast.is_none() {
                // (With no room for it now, it is tried again.)
                self.by_multicast = browse(&self.mdns, self.kind).ok();
            }
        } else if self.by_multicast.take().is_some() {
            let multicast = |way| way == Way::Multicast;
            lock(&self.door).known.lost_all(now, multicast);
        }
    }

    /// Whether multicast is to be asked: no registry that a DNS server names
    /// answers, and the servers have said what they have to say.
    fn wants_multicast(&self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) -> bool {
        if !self.with_dns {
            return true;
        }
        let all = lock(&self.door).known.list(now);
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
            announced: Announced::nodes(),
            offer: |info| Offer::of_node(|k| txt(info, k)),
        })
    }

    /// Takes in what came.
    fn take_in(&mut self, now: Duration, admits: &Admits) {
        for _ in 0..EVENTS {
            match self.handle.next_event() {
                Some(BrowseEvent::Found(info) | BrowseEvent::Updated(info)) => {
                    let all = info.addresses.iter();
                    let addresses = all.map(|ip| SocketAddr::new(*ip, info.port));
                    let said = Announcement {
                        label: info.instance.clone(),
                        addresses: addresses.filter(|a| admits(*a)).collect(),
                        offer: (self.offer)(&info),
                    };
                    self.announced
                        .found(now, key(&info.name, info.interface.0), said);
                }
                Some(BrowseEvent::Lost {
                    name, interface, ..
                }) => self.announced.lost(now, &key(&name, interface.0)),
                Some(_) => {}
                None => return,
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
    format!("{} on {interface}", lower(name))
}

fn browse(mdns: &Mdns, kind: &str) -> Result<BrowseHandle, MdnsError> {
    let kind = ServiceType::new(kind, "local").expect("two labels that start with _");
    mdns.browse(vec![kind])
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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
    door: Arc<Mutex<Doorway>>,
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
        lock(&self.door).found(addr)
    }

    /// The registries, for a screen: those a person named, then those found.
    pub fn listed(&self) -> Vec<Listed> {
        lock(&self.door).listed()
    }

    /// A person says that the registry at this address, which was found in
    /// another network, is the one here too. For as long as this computer
    /// is in this network. `false`: none such is listed.
    pub fn let_in(&self, addr: SocketAddr) -> bool {
        let any = lock(&self.door).known.let_in(addr);
        self.worker.wake();
        any
    }

    /// Why the DNS servers cannot all be asked, in words.
    pub fn dns_trouble(&self) -> Option<String> {
        lock(&self.door).trouble.clone()
    }

    /// The registries that a person named, in the person's order: they are
    /// read, in whatever network, and none that is found is.
    pub fn set_named(&self, named: &[SocketAddr]) {
        lock(&self.door).named = named.to_vec();
        self.worker.wake();
    }

    /// The name that the registry at this address announces, to show.
    /// Somebody else's text, with nothing hidden in it.
    pub fn label(&self, addr: SocketAddr) -> Option<String> {
        lock(&self.door).label(addr)
    }

    /// Other registries of the same priority as the one that is read, for
    /// one warning: a registry with two addresses is not two.
    pub fn others_like_it(&self) -> Vec<SocketAddr> {
        let (reading, others) = self.reader.with(|s| (s.reading(), s.others_like_it()));
        let Some(reading) = reading else {
            return Vec::new();
        };
        let door = lock(&self.door);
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
        if self.search.pass(now) {
            // The Nodes that were found are in the network it was in.
            (self.nodes, self.none_since) = (None, None);
        }
        if let Some(nodes) = &mut self.nodes {
            nodes.take_in(now, &self.admits);
        }
        if self.review.is_due(now) {
            let live = |addr| self.reader.with(|s| s.is_live(addr));
            self.search.review(now, &live);
            if let Some(nodes) = &mut self.nodes {
                nodes.announced.review(now, &live);
            }
        }
        let registries = lock(&self.search.door).registries(now);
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
/// from when this computer has lost the address it was registered from, and
/// the program's [`Door`] lets no new connection through to it: not even a
/// heartbeat, which would tell a stranger the Node's ID. It is registered
/// with again when it is found there, this computer is back, or a person
/// says so. One that a person named is contacted in every network.
pub struct ToRegister {
    door: Arc<Mutex<Doorway>>,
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
            search.pass(now);
            if review.is_due(now) {
                search.review(now, &live);
            }
            let registries = to_register(lock(&search.door).registries(now), seed);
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
        lock(&self.door).named = named.to_vec();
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
        lock(&self.door).listed()
    }

    /// As [`Look::let_in`].
    pub fn let_in(&self, addr: SocketAddr) -> bool {
        let any = lock(&self.door).known.let_in(addr);
        self.worker.wake();
        any
    }

    /// As [`Look::dns_trouble`].
    pub fn dns_trouble(&self) -> Option<String> {
        lock(&self.door).trouble.clone()
    }

    /// As [`Look::is_running`].
    pub fn is_running(&self) -> bool {
        self.worker.is_running()
    }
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
    fn a_connection_lasts_while_this_computer_has_its_address() {
        let studio = "192.0.2.1/24 dns 192.0.2.10:53";
        let vpn = "192.0.2.1/24 198.51.100.9/32 dns 192.0.2.10:53 dns 198.51.100.1:53";
        let hotel = "203.0.113.7/24 dns 203.0.113.1:53";
        assert!(connections_last(studio, vpn) && connections_last("", studio));
        assert!(!connections_last(vpn, studio) && !connections_last(studio, hotel));
    }

    #[test]
    fn a_door_asks_where_this_computer_is_each_time() {
        // (Nothing is asked of a server: one is given, and none browsed.)
        let mut config = DnsBrowseConfig::default();
        config.servers = Some(vec![SocketAddr::from(([192, 0, 2, 53], 53))]);
        let at = SocketAddr::from(([100, 64, 0, 7], 80));
        let door = Door::default();
        assert_eq!(door.may_call(at.ip()), None);
        let ways: Vec<Arc<Mutex<Doorway>>> = (0..2).map(|_| Arc::default()).collect();
        lock(&door.0).extend(ways.iter().map(Arc::downgrade));
        let find = |n: usize, way| {
            let mut inner = lock(&ways[n]);
            inner.config = config.clone();
            let network = network(&config);
            inner.known.is_in(Duration::ZERO, &network, true);
            let offer = Offer {
                priority: 1,
                not_used: None,
            };
            let said = Announcement {
                label: String::new(),
                addresses: vec![at],
                offer,
            };
            inner.known.found(Duration::ZERO, "hall", way, said);
        };
        find(0, Way::Multicast);
        assert_eq!(door.may_call(at.ip()), None);
        find(1, Way::DnsServer(at));
        assert_eq!(door.may_call(at.ip()), Some(true));
        // It has moved, and nobody has looked yet.
        let moved = |n: usize| lock(&ways[n]).config.servers = Some(Vec::new());
        moved(0);
        assert_eq!(
            door.may_call(at.ip()),
            Some(true),
            "the other one knows it here"
        );
        moved(1);
        assert_eq!(door.may_call(at.ip()), Some(false));
        // A person's word counts everywhere.
        lock(&ways[0]).named = vec![at];
        assert_eq!(door.may_call(at.ip()), None);
        lock(&ways[0]).named.clear();
        assert_eq!(door.may_call(at.ip()), Some(false));
        drop(ways);
        assert_eq!(door.may_call(at.ip()), None, "nobody looks any more");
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
