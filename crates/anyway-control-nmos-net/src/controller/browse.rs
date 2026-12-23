// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Finding registries and Nodes by multicast DNS (feature `browse`).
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
//! # Not done
//!
//! DNS-SD over unicast DNS, which IS-04 v1.3 prefers for registries
//! ("Discovery", "Unicast vs. Multicast DNS-SD"): `anyway-dns` has no
//! unicast resolver. A registry in another subnet is named by a person.
//! IPv6: the driver browses over IPv4.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::announced::{Announced, Announcement, Key, Offer};
use anyway_control_nmos::controller::sources::{Found, DEVELOPMENT_PRIORITY, MAX_NODES};
use anyway_control_nmos::registration::Registry;
use anyway_dns::browser::{BrowseEvent, ServiceInfo};
use anyway_dns::driver::{BrowseHandle, Mdns, MdnsConfig, MdnsError};
use anyway_dns::sd::ServiceType;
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

/// A browse of one type, and what it found.
struct One {
    handle: BrowseHandle,
    announced: Announced,
    offer: fn(&ServiceInfo) -> Offer,
}

fn txt<'a>(info: &'a ServiceInfo, key: &str) -> Option<&'a str> {
    std::str::from_utf8(info.txt.get(key)??).ok()
}

impl One {
    fn registries(mdns: &Mdns, kind: &str) -> Result<One, MdnsError> {
        Ok(One {
            handle: browse(mdns, kind)?,
            announced: Announced::registries(),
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

fn key(name: &anyway_dns::Name, interface: u32) -> Key {
    (name.to_string().to_ascii_lowercase(), interface)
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
    named: Arc<Mutex<Vec<SocketAddr>>>,
    seen: Arc<Mutex<Seen>>,
    reader: Reader,
    worker: Worker,
}

/// What a screen shows beside the Reader's list.
struct Seen {
    registries: Announced,
    nodes_not_usable: usize,
}

impl Look {
    /// Starts browsing with `mdns`, which may do other things too.
    ///
    /// # Errors
    ///
    /// The driver has stopped, or has no room for another browse.
    pub fn start(mdns: &Mdns, reader: Reader, admits: Admits) -> Result<Look, MdnsError> {
        let named: Arc<Mutex<Vec<SocketAddr>>> = Arc::default();
        let seen = Arc::new(Mutex::new(Seen {
            registries: Announced::registries(),
            nodes_not_usable: 0,
        }));
        let mut looking = Looking {
            mdns: mdns.clone(),
            query: One::registries(mdns, QUERY_TYPE)?,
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
        Ok(Look {
            named,
            seen,
            reader,
            worker: Worker::start("nmos-look", move |now| looking.pass(now)),
        })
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
        let seen = lock(&self.seen);
        let label = seen.registries.label(addr)?;
        Some(anyway_dns::text::shown(label).to_string())
    }

    /// Other registries of the same priority as the one that is read, for
    /// one warning: a registry with two addresses is not two.
    pub fn others_like_it(&self) -> Vec<SocketAddr> {
        let (reading, others) = self.reader.with(|s| (s.reading(), s.others_like_it()));
        let Some(reading) = reading else {
            return Vec::new();
        };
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
    query: One,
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
        self.query.take_in(now, &self.admits);
        if let Some(nodes) = &mut self.nodes {
            nodes.take_in(now, &self.admits);
        }
        if self.review.is_due(now) {
            let live = |addr| self.reader.with(|s| s.is_live(addr));
            self.query.announced.review(now, &live);
            if let Some(nodes) = &mut self.nodes {
                nodes.announced.review(now, &live);
            }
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
            seen.registries.clone_from(&self.query.announced);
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

    /// Those a person named, and those found.
    fn registries(&self) -> Vec<Found> {
        let found = self.query.announced.found_registries();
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
