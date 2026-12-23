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
//! whose announcement ended, is [`Announced`]'s.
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
//! when that gives nothing. So [`Look::start_with_dns`] asks the DNS servers
//! this computer is set up with, and browses by multicast from when they
//! have said that there is none, or after [`MULTICAST_AFTER`]. While a
//! registry that they name answers, no other is browsed for.
//!
//! **In one thing it departs from IS-04:** when the registry that the DNS
//! server names does not respond, others are looked for by multicast all the
//! same. A record that somebody forgot would otherwise leave a site without
//! its registry.
//!
//! What was found in another network is not called here
//! ([`by_dns`](anyway_control_nmos::controller::by_dns)): a program's client
//! asks a [`Door`] before each new connection.
//!
//! # Not done
//!
//! [`ToRegister`] looks by multicast DNS only. IPv6: multicast is browsed
//! over IPv4.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::announced::{Announced, Announcement, Key, Offer};
use anyway_control_nmos::controller::by_dns::ByDns;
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
/// rules: whether a host is a registry that a DNS server names, and whether
/// that was here. Every clone is the same one.
#[derive(Clone, Default)]
pub struct Door(Arc<Mutex<Doorway>>);

#[derive(Default)]
struct Doorway {
    known: ByDns,
    config: DnsBrowseConfig,
}

impl Door {
    /// `Some(true)`: a registry that this network's DNS server names, in a
    /// private network: it may be called though it is in no subnet of this
    /// computer (it, and no other device there). `Some(false)`: one that was
    /// found in another network: it may not, though the address is in a
    /// subnet of this computer. `None`: the program's own rules decide.
    pub fn may_call(&self, ip: std::net::IpAddr) -> Option<bool> {
        let door = lock(&self.0);
        let may = door.known.may_call(ip)?;
        // (Asked now, and not only every second: the first connection in the
        // hotel is one too many.)
        Some(may && network(&door.config) == door.known.network())
    }
}

/// The browse through DNS servers.
struct ByServer {
    door: Door,
    config: DnsBrowseConfig,
    browse: Option<DnsBrowse>,
    /// In which network it was begun, and when.
    begun: Option<(String, Duration)>,
    look: Every,
}

impl ByServer {
    fn take_in(&mut self, now: Duration) {
        if self.look.is_due(now) {
            let network = network(&self.config);
            if self.begun.as_ref().is_none_or(|(n, _)| *n != network) || self.browse.is_none() {
                // Begun anew: what it says is this network's word.
                let mut door = lock(&self.door.0);
                let last = connections_last(door.known.network(), &network);
                door.known.is_in(now, &network, last);
                drop(door);
                self.browse = DnsBrowse::start(QUERY_TYPE, self.config.clone()).ok();
                self.begun = Some((network, now));
            }
        }
        let Some(browse) = &self.browse else { return };
        let mut door = lock(&self.door.0);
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

    fn found(known: &mut ByDns, now: Duration, s: &DomainService) {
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
        known.found(now, &name, s.server, said);
    }

    /// Whether multicast is to be asked too: one that is named does not
    /// answer, and the servers have said what they have to say.
    fn wants_multicast(&self, now: Duration, live: &dyn Fn(SocketAddr) -> bool) -> bool {
        let named = lock(&self.door.0).known.registries();
        if named.iter().any(|f| f.not_used.is_none() && live(f.addr)) {
            return false;
        }
        let since = self.begun.as_ref().map_or(now, |(_, at)| *at);
        let nothing = self.browse.as_ref().is_none_or(|b| {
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
    fn registries(mdns: &Mdns, kind: &str) -> Result<One, MdnsError> {
        One::registries_again(mdns, kind, Announced::registries())
    }

    /// With what is known from a browse before.
    fn registries_again(mdns: &Mdns, kind: &str, known: Announced) -> Result<One, MdnsError> {
        Ok(One {
            handle: browse(mdns, kind)?,
            announced: known,
            offer: |info| Offer::of_registry(|k| txt(info, k)),
        })
    }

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
    door: Door,
    named: Arc<Mutex<Vec<SocketAddr>>>,
    seen: Arc<Mutex<Seen>>,
    reader: Reader,
    worker: Worker,
}

/// What a screen shows beside the Reader's list.
struct Seen {
    registries: Announced,
    nodes_not_usable: usize,
    /// When the last pass was.
    at: Duration,
    trouble: Option<String>,
}

impl Look {
    /// Starts browsing with `mdns`, which may do other things too. No DNS
    /// server is asked: see [`start_with_dns`](Self::start_with_dns).
    ///
    /// # Errors
    ///
    /// The driver has stopped, or has no room for another browse.
    pub fn start(mdns: &Mdns, reader: Reader, admits: Admits) -> Result<Look, MdnsError> {
        let query = One::registries(mdns, QUERY_TYPE)?;
        Ok(Look::with(mdns, reader, admits, Some(query), None))
    }

    /// As [`start`](Self::start), and the DNS servers are asked first (by
    /// default the system's own, about its own search domains). `door`: the
    /// one that the program's client asks before each connection.
    ///
    /// # Errors
    ///
    /// The driver has stopped, or has no room for another browse.
    pub fn start_with_dns(
        mdns: &Mdns,
        config: DnsBrowseConfig,
        door: Door,
        reader: Reader,
        admits: Admits,
    ) -> Result<Look, MdnsError> {
        mdns.stats()?;
        lock(&door.0).config = config.clone();
        let by_server = ByServer {
            door,
            config,
            browse: None,
            begun: None,
            look: Every(REVIEW, None),
        };
        Ok(Look::with(mdns, reader, admits, None, Some(by_server)))
    }

    fn with(
        mdns: &Mdns,
        reader: Reader,
        admits: Admits,
        query: Option<One>,
        by_server: Option<ByServer>,
    ) -> Look {
        let named: Arc<Mutex<Vec<SocketAddr>>> = Arc::default();
        let seen = Arc::new(Mutex::new(Seen {
            registries: Announced::registries(),
            nodes_not_usable: 0,
            at: Duration::ZERO,
            trouble: None,
        }));
        let door = by_server
            .as_ref()
            .map(|b| b.door.clone())
            .unwrap_or_default();
        let mut looking = Looking {
            mdns: mdns.clone(),
            by_server,
            announced: Announced::registries(),
            query,
            nodes: None,
            none_since: Some(Duration::ZERO),
            reader: reader.clone(),
            admits,
            named: Arc::clone(&named),
            seen: Arc::clone(&seen),
            told: (Vec::new(), Vec::new()),
            review: Every(REVIEW, None),
            check: Every(CHECK, None),
        };
        Look {
            door,
            named,
            seen,
            reader,
            worker: Worker::start("nmos-look", move |now| looking.pass(now)),
        }
    }

    /// The DNS server that named the registry at this address, and how long
    /// ago one last confirmed it (`None`: it is confirmed). For a screen:
    /// "found by DNS server X", "not confirmed for 5 min".
    pub fn by_dns(&self, addr: SocketAddr) -> Option<(SocketAddr, Option<Duration>)> {
        let at = lock(&self.seen).at;
        let door = lock(&self.door.0);
        let since = door.known.unconfirmed_since(addr);
        Some((
            door.known.server(addr)?,
            since.map(|s| at.saturating_sub(s)),
        ))
    }

    /// A person says that the registry at this address, which was found in
    /// another network, is the one here too. For as long as this computer
    /// is in this network. `false`: none such is listed.
    pub fn let_in(&self, addr: SocketAddr) -> bool {
        let any = lock(&self.door.0).known.let_in(addr);
        self.worker.wake();
        any
    }

    /// Why the DNS servers cannot all be asked, in words.
    pub fn dns_trouble(&self) -> Option<String> {
        lock(&self.seen).trouble.clone()
    }

    /// The registries that a person named, in the person's order: they are
    /// read, and none that is found is.
    pub fn set_named(&self, named: &[SocketAddr]) {
        *lock(&self.named) = named.to_vec();
        self.worker.wake();
    }

    /// The name that the registry at this address announces, to show.
    /// Somebody else's text, with nothing hidden in it.
    pub fn label(&self, addr: SocketAddr) -> Option<String> {
        let clean = |label: &str| anyway_dns::text::shown(label).to_string();
        let by_dns = lock(&self.door.0).known.label(addr).map(clean);
        by_dns.or_else(|| lock(&self.seen).registries.label(addr).map(clean))
    }

    /// Other registries of the same priority as the one that is read, for
    /// one warning: a registry with two addresses is not two.
    pub fn others_like_it(&self) -> Vec<SocketAddr> {
        let (reading, others) = self.reader.with(|s| (s.reading(), s.others_like_it()));
        let Some(reading) = reading else {
            return Vec::new();
        };
        if reading.by_dns {
            let door = lock(&self.door.0);
            return door.known.not_the_same(reading.addr, &others);
        }
        let seen = lock(&self.seen);
        seen.registries.not_the_same(reading.addr, &others)
    }

    /// How many Nodes announce themselves that cannot be read (HTTPS only,
    /// no v1.3, or a sign-in).
    pub fn nodes_not_usable(&self) -> usize {
        lock(&self.seen).nodes_not_usable
    }

    /// Whether it still browses. When the driver has stopped it does not:
    /// start another.
    pub fn is_running(&self) -> bool {
        self.worker.is_running()
    }
}

struct Looking {
    mdns: Mdns,
    by_server: Option<ByServer>,
    /// What announced itself, while no browse for it runs.
    announced: Announced,
    query: Option<One>,
    nodes: Option<One>,
    /// Since when no registry has answered.
    none_since: Option<Duration>,
    reader: Reader,
    admits: Admits,
    named: Arc<Mutex<Vec<SocketAddr>>>,
    seen: Arc<Mutex<Seen>>,
    told: (Vec<Found>, Vec<SocketAddr>),
    review: Every,
    check: Every,
}

impl Looking {
    fn pass(&mut self, now: Duration) -> bool {
        if self.check.is_due(now) && self.mdns.stats().is_err() {
            return false;
        }
        if let Some(by_server) = &mut self.by_server {
            by_server.take_in(now);
        }
        if let Some(query) = &mut self.query {
            query.take_in(now, &self.admits);
        }
        if let Some(nodes) = &mut self.nodes {
            nodes.take_in(now, &self.admits);
        }
        if self.review.is_due(now) {
            let live = |addr| self.reader.with(|s| s.is_live(addr));
            match &mut self.query {
                Some(query) => query.announced.review(now, &live),
                None => self.announced.review(now, &live),
            }
            if let Some(by_server) = &self.by_server {
                lock(&by_server.door.0).known.review(now, &live);
            }
            if let Some(nodes) = &mut self.nodes {
                nodes.announced.review(now, &live);
            }
            self.multicast(now);
        }
        let registries = self.registries();
        // (By what answers, not by what is announced.)
        if !self.reader.wants_nodes() {
            self.none_since = None;
            self.nodes = None;
        } else {
            let since = *self.none_since.get_or_insert(now);
            if self.nodes.is_none() && now >= since + NODES_AFTER {
                // (With no room for it now, it is tried again.)
                self.nodes = One::nodes(&self.mdns).ok();
            }
        }
        let nodes = self.nodes.as_ref().map(|n| &n.announced);
        let found = nodes.map(Announced::found_nodes).unwrap_or_default();
        {
            let mut seen = lock(&self.seen);
            seen.registries.clone_from(self.known());
            seen.at = now;
            let by_server = self.by_server.as_ref().and_then(|b| b.browse.as_ref());
            seen.trouble = by_server.and_then(|b| b.state().trouble);
            seen.nodes_not_usable = nodes.map_or(0, Announced::not_usable);
        }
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

    /// What announced itself by multicast.
    fn known(&self) -> &Announced {
        self.query
            .as_ref()
            .map_or(&self.announced, |q| &q.announced)
    }

    /// Begins to browse for registries by multicast, or ends it.
    fn multicast(&mut self, now: Duration) {
        let Some(by_server) = &self.by_server else {
            return;
        };
        let live = |addr| self.reader.with(|s| s.is_live(addr));
        let wants = by_server.wants_multicast(now, &live);
        if wants && self.query.is_none() {
            // (With no room for it now, it is tried again.)
            let known = self.announced.clone();
            self.query = One::registries_again(&self.mdns, QUERY_TYPE, known).ok();
        } else if !wants {
            if let Some(query) = self.query.take() {
                self.announced = query.announced;
                self.announced.lost_all(now);
            }
        }
    }

    /// Those a person named, and those found.
    fn registries(&self) -> Vec<Found> {
        let mut found = self.known().found_registries();
        if let Some(by_server) = &self.by_server {
            found.extend(lock(&by_server.door.0).known.registries());
        }
        let mut all: Vec<Found> = lock(&self.named)
            .iter()
            .enumerate()
            .map(|(place, addr)| Found {
                addr: *addr,
                // In the person's order. What it announces does not count:
                // somebody else may have announced it.
                priority: u32::try_from(place).unwrap_or(u32::MAX),
                not_used: None,
                named: true,
                by_dns: false,
            })
            .collect();
        all.extend(found);
        all
    }
}

/// Finds the registries to register one's own Node with, for a
/// [`Registrar`](anyway_control_nmos::registration::Registrar). Stops when
/// dropped, as [`Look`].
pub struct ToRegister {
    named: Arc<Mutex<Vec<SocketAddr>>>,
    list: watch::Receiver<Vec<Registry>>,
    worker: Worker,
}

impl ToRegister {
    /// Starts browsing. `live`: whether this program is registered with the
    /// registry at an address and is answered there: that one stays listed
    /// though its announcement ended. `seed`: any number, by which equals
    /// are put in an order (IS-04 asks for one at random).
    ///
    /// # Errors
    ///
    /// The driver has stopped, or has no room for another browse.
    pub fn start(
        mdns: &Mdns,
        admits: Admits,
        live: impl Fn(SocketAddr) -> bool + Send + 'static,
        seed: u64,
    ) -> Result<ToRegister, MdnsError> {
        let mut one = One::registries(mdns, REGISTER_TYPE)?;
        let mdns = mdns.clone();
        let named: Arc<Mutex<Vec<SocketAddr>>> = Arc::default();
        let from = Arc::clone(&named);
        let (tell, list) = watch::channel(Vec::new());
        let (mut review, mut check) = (Every(REVIEW, None), Every(CHECK, None));
        let worker = Worker::start("nmos-to-register", move |now| {
            if check.is_due(now) && mdns.stats().is_err() {
                return false;
            }
            one.take_in(now, &admits);
            if review.is_due(now) {
                one.announced.review(now, &live);
            }
            let registries = to_register(&lock(&from), &one.announced, seed);
            tell.send_if_modified(|told| {
                let new = *told != registries;
                if new {
                    *told = registries;
                }
                new
            });
            true
        });
        Ok(ToRegister {
            named,
            list,
            worker,
        })
    }

    /// The Registration APIs that a person named: with any, no other is
    /// listed.
    pub fn set_named(&self, named: &[SocketAddr]) {
        *lock(&self.named) = named.to_vec();
        self.worker.wake();
    }

    /// The list, for
    /// [`Registrar::set_registries`](anyway_control_nmos::registration::Registrar::set_registries).
    /// Each one's name is its address.
    pub fn list(&self) -> watch::Receiver<Vec<Registry>> {
        self.list.clone()
    }

    /// As [`Look::is_running`].
    pub fn is_running(&self) -> bool {
        self.worker.is_running()
    }
}

fn to_register(named: &[SocketAddr], announced: &Announced, seed: u64) -> Vec<Registry> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    if !named.is_empty() {
        return (0..)
            .zip(named)
            .map(|(pri, addr)| Registry {
                name: addr.to_string(),
                pri,
            })
            .collect();
    }
    let mut found = announced.found_registries();
    found.retain(|f| f.not_used.is_none() && f.priority < DEVELOPMENT_PRIORITY);
    let chance = BuildHasherDefault::<DefaultHasher>::default();
    found.sort_by_key(|f| (f.priority, chance.hash_one((seed, f.addr))));
    found
        .into_iter()
        .map(|f| Registry {
            name: f.addr.to_string(),
            pri: f.priority,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let said = Announcement {
            label: String::new(),
            addresses: vec![at],
            offer: Offer {
                priority: 1,
                not_used: None,
            },
        };
        {
            let mut inner = lock(&door.0);
            inner.config = config.clone();
            inner.known.is_in(Duration::ZERO, &network(&config), true);
            inner.known.found(Duration::ZERO, "hall", at, said);
        }
        assert_eq!(door.may_call(at.ip()), Some(true));
        // It has moved, and nobody has looked yet.
        config.servers = Some(Vec::new());
        lock(&door.0).config = config;
        assert_eq!(door.may_call(at.ip()), Some(false));
    }

    #[test]
    fn the_registries_to_register_with() {
        let at = |n: u8| SocketAddr::from(([192, 0, 2, n], 80));
        let mut a = Announced::registries();
        for (n, priority) in [(1, 20), (2, 10), (3, 10), (4, 100)] {
            let offer = Offer {
                priority,
                not_used: None,
            };
            let said = Announcement {
                label: String::new(),
                addresses: vec![at(n)],
                offer,
            };
            a.found(Duration::ZERO, (n.to_string(), 1), said);
        }
        let of = |named: &[SocketAddr], seed| -> Vec<(String, u32)> {
            let all = to_register(named, &a, seed).into_iter();
            all.map(|r| (r.name, r.pri)).collect()
        };
        let name = |n| at(n).to_string();
        let firsts: std::collections::BTreeSet<String> = (0..20)
            .map(|seed| {
                let all = of(&[], seed);
                assert_eq!(all, of(&[], seed));
                assert_eq!((all.len(), &all[2]), (3, &(name(1), 20)));
                all[0].0.clone()
            })
            .collect();
        assert_eq!(firsts, [name(2), name(3)].into());
        assert_eq!(of(&[at(9), at(8)], 1), [(name(9), 0), (name(8), 1)]);
    }
}
