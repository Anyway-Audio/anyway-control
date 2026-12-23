// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Registration with an IS-04 v1.3 Registration API, as a state machine
//! with no I/O and no clock.
//!
//! The caller finds registries (DNS-SD), makes the HTTP calls and keeps
//! time; this module decides what to call next. It follows IS-04
//! "Behaviour: Registration":
//! - The Node first, then Devices, Sources, Flows, Senders, Receivers
//!   ("Referential Integrity"), then each change as it comes.
//! - A heartbeat every [`interval`](Registrar::set_heartbeat_interval)
//!   (5 s by default, or IS-09's `heartbeat_interval`). A registry that has
//!   forgotten the Node by the next one (`404`) keeps it for less than an
//!   interval above 5 s: it is 5 s from then on, until another is set.
//! - `200` on the first registration of the Node: the registry still
//!   holds an old record, so the Node is deleted and registered again.
//! - `400` (or another undocumented `4xx`): that request is not tried
//!   again until the resource changes ([`Event::Rejected`]), or, when the
//!   registry did not have its parent, until it takes that.
//! - `404` on a heartbeat: everything is registered again, in order.
//! - `409`: the registry holds the Node (or that resource) at another API
//!   version, which its `Location` names. It is unregistered there and
//!   registered again at v1.3, once ([`Registrar::answer_at`]). A `409`
//!   again, or one that names no other version, counts as a failure:
//! - a `5xx`, no connection or a timeout: the next registry; the
//!   first call to it is a heartbeat, to learn whether the Node is still
//!   held (a cluster). When every registry has failed, an exponential
//!   backoff (1 s doubling to 64 s; IS-04 gives no numbers) until a
//!   registry has taken everything (after a `409`, a heartbeat too). Each wait is
//!   drawn between half and all of that, from a seed (the node ID's by
//!   default, or [`Registrar::set_seed`]), so nodes that failed together
//!   do not retry in step.
//! - A resource changed while no registry holds the Node (a failover, a
//!   backoff) is posted when registration resumes, also when the next
//!   registry answers the first heartbeat with 200.
//! - Unregistration on shutdown: children before parents, the Node last.
//!   [`Registrar::restart`] registers again afterwards.
//!
//! The caller's loop:
//! ```text
//! while let Some(call) = registrar.poll(now) {
//!     let answer = do_http(call);          // with call.timeout
//!     registrar.answer_at(now, answer, location);  // the header, if any
//! }
//! sleep until registrar.wake_at(), or until something changes
//! ```

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use crate::id::Uuid;
use crate::is04::{Node, Registration, API_VERSION};

/// The default heartbeat interval (IS-04 "Heartbeating").
pub const DEFAULT_HEARTBEAT: Duration = Duration::from_secs(5);
/// The first backoff once every registry has failed.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
/// The longest backoff.
pub const BACKOFF_MAX: Duration = Duration::from_secs(64);

/// A Registration API found by DNS-SD (`_nmos-register._tcp`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    /// The caller's name for it (the DNS-SD instance), given back in each
    /// [`Call`].
    pub name: String,
    /// TXT `pri`: lower is preferred.
    pub pri: u32,
}

/// The TXT records of a service, the first of each key (RFC 6763 section
/// 6.4).
pub(crate) fn first_of_each<'a>(
    txt: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> BTreeMap<&'a str, &'a str> {
    let mut all = BTreeMap::new();
    for (k, v) in txt {
        all.entry(k).or_insert(v);
    }
    all
}

/// Why a discovered registry is not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skipped {
    /// A TXT record IS-04 requires is missing or unreadable (named).
    BadTxt(&'static str),
    /// `api_ver` does not list v1.3.
    NoVersion,
    /// `api_proto` is not `http` (this crate has no TLS).
    NotHttp,
    /// `api_auth` is `true` (no IS-10 here).
    NeedsAuthorization,
    /// `pri` is 100 or more: development only, unless allowed.
    Development,
}

impl Registry {
    /// Reads a registry's TXT records (IS-04 "Discovery: Registered
    /// Operation"): `pri`, `api_ver`, `api_proto` and `api_auth` are
    /// required. Kept only if it offers v1.3 over HTTP with no
    /// authorization, and has a production priority (below 100) unless
    /// `development` is set.
    pub fn from_txt<'a>(
        name: impl Into<String>,
        txt: impl IntoIterator<Item = (&'a str, &'a str)>,
        development: bool,
    ) -> Result<Registry, Skipped> {
        let txt = first_of_each(txt);
        let pri: u32 = txt
            .get("pri")
            .and_then(|v| v.trim().parse().ok())
            .ok_or(Skipped::BadTxt("pri"))?;
        let ver = txt.get("api_ver").ok_or(Skipped::BadTxt("api_ver"))?;
        let proto = txt.get("api_proto").ok_or(Skipped::BadTxt("api_proto"))?;
        let auth = txt.get("api_auth").ok_or(Skipped::BadTxt("api_auth"))?;
        if !ver.split(',').any(|v| v.trim() == API_VERSION) {
            return Err(Skipped::NoVersion);
        }
        if *proto != "http" {
            return Err(Skipped::NotHttp);
        }
        match *auth {
            "false" => {}
            "true" => return Err(Skipped::NeedsAuthorization),
            _ => return Err(Skipped::BadTxt("api_auth")),
        }
        if pri >= 100 && !development {
            return Err(Skipped::Development);
        }
        Ok(Registry {
            name: name.into(),
            pri,
        })
    }
}

/// An HTTP call to make, to the registry named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// The registry's [`Registry::name`].
    pub registry: String,
    /// `POST` or `DELETE`.
    pub method: &'static str,
    /// The path under the registry's address, from `/x-nmos/...`.
    pub path: String,
    /// The JSON body, for a `POST /resource`.
    pub body: Option<Vec<u8>>,
    /// Give up after this long and answer [`Answer::Failed`]: the
    /// heartbeat interval, so a failover fits in the registry's garbage
    /// collection window (IS-04 "Behaviour: Registration"), and never more
    /// than [`DEFAULT_HEARTBEAT`].
    pub timeout: Duration,
}

/// What came of a [`Call`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The HTTP status.
    Status(u16),
    /// No connection, a timeout, or no readable answer.
    Failed,
}

/// Something to say in the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Registered with (or found still held by) this registry.
    Registered(String),
    /// The registry refused a resource (`4xx`); it is not tried again
    /// until it changes, or until its parent is taken, if that was refused.
    Rejected {
        /// The resource.
        id: Uuid,
        /// The status.
        status: u16,
    },
    /// The registry already held the Node (`200` on first registration, or
    /// `409`: at another API version): deleting it and registering again.
    StaleRecord(String),
    /// The registry no longer knows the Node (`404` on a heartbeat):
    /// registering everything again.
    Forgotten(String),
    /// This registry failed (the answer, or none); moving on.
    Failed {
        /// The registry.
        registry: String,
        /// Its answer.
        answer: Answer,
    },
    /// Every registry has failed; trying again after this long (the
    /// backoff, with jitter).
    AllFailed(Duration),
    /// No registry is known.
    NoRegistry,
    /// Unregistered on shutdown (or gave up trying).
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    Heartbeat,
    Post(Uuid),
    Delete(&'static str, Uuid),
    /// A delete at the API version a `409` said it is held at.
    Clear(String, &'static str, Uuid),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    /// Nothing sent to the current registry yet.
    New,
    /// The current registry held an old record of the Node: deleting it
    /// before registering again.
    Stale,
    /// The Node is held by the current registry.
    Up,
}

/// The registration state machine of one Node.
#[derive(Clone, Debug)]
pub struct Registrar {
    node_id: Uuid,
    resources: BTreeMap<Uuid, Registration>,
    registries: Vec<Registry>,
    current: Option<usize>,
    failed: BTreeSet<String>,
    link: Link,
    registered: BTreeSet<Uuid>,
    rejected: BTreeSet<Uuid>,
    /// Those of `rejected` whose parent the registry did not have: what they
    /// were refused for goes when it takes the parent.
    orphans: BTreeSet<Uuid>,
    dirty: BTreeSet<Uuid>,
    rng: u64,
    queue: VecDeque<Op>,
    in_flight: Option<Op>,
    interval: Duration,
    /// As last set: `interval` is less once a registry forgot the Node.
    interval_set: Duration,
    next_heartbeat: Option<Duration>,
    backoff: Duration,
    retry_at: Option<Duration>,
    held_before: bool,
    stale_deleted: bool,
    /// The API version an old record of the Node is held at, if not ours.
    stale_version: Option<String>,
    /// What a `409` had deleted at another version since the last failure or
    /// the last heartbeat taken: a second `409` is a failure.
    cleared: BTreeSet<Uuid>,
    stopping: bool,
    stopped: bool,
    /// To begin again when the shutdown is over.
    again: bool,
    events: Vec<Event>,
}

/// The API version, other than ours, in the `Location` of a `409`. Nothing
/// else of it is used: the call goes to the same registry and names our own
/// resource, whatever it says.
fn held_at(location: &str) -> Option<&str> {
    let path = match location.split_once("://") {
        Some((_, rest)) => &rest[rest.find('/')?..],
        None => location,
    };
    let version = path
        .strip_prefix("/x-nmos/registration/")?
        .split('/')
        .next()?;
    let (major, minor) = version.strip_prefix('v')?.split_once('.')?;
    let number = |s: &str| matches!(s.len(), 1 | 2) && s.bytes().all(|b| b.is_ascii_digit());
    (number(major) && number(minor) && version != API_VERSION).then_some(version)
}

fn seed_of(id: &Uuid) -> u64 {
    let b = id.as_bytes();
    let mut s = [0u8; 8];
    for (i, x) in b.iter().enumerate() {
        s[i % 8] ^= x;
    }
    u64::from_le_bytes(s) | 1
}

/// The resource a registry must hold before it takes this one (IS-04
/// "Referential Integrity").
fn parent(r: &Registration) -> Option<Uuid> {
    match r {
        Registration::Node(_) => None,
        Registration::Device(d) => Some(d.node_id),
        Registration::Source(s) => Some(s.device_id),
        Registration::Flow(f) => Some(f.device_id),
        Registration::Sender(s) => Some(s.device_id),
        Registration::Receiver(r) => Some(r.device_id),
    }
}

fn rank(r: &Registration) -> u8 {
    match r {
        Registration::Node(_) => 0,
        Registration::Device(_) => 1,
        Registration::Source(_) => 2,
        Registration::Flow(_) => 3,
        Registration::Sender(_) => 4,
        Registration::Receiver(_) => 5,
    }
}

impl Registrar {
    /// For this Node, with no registry yet.
    pub fn new(node: Node) -> Registrar {
        let node_id = node.core.id;
        let mut resources = BTreeMap::new();
        resources.insert(node_id, Registration::Node(node));
        Registrar {
            node_id,
            resources,
            registries: Vec::new(),
            current: None,
            failed: BTreeSet::new(),
            link: Link::New,
            registered: BTreeSet::new(),
            rejected: BTreeSet::new(),
            orphans: BTreeSet::new(),
            dirty: BTreeSet::new(),
            rng: seed_of(&node_id),
            queue: VecDeque::new(),
            in_flight: None,
            interval: DEFAULT_HEARTBEAT,
            interval_set: DEFAULT_HEARTBEAT,
            next_heartbeat: None,
            backoff: BACKOFF_FIRST,
            retry_at: None,
            held_before: false,
            stale_deleted: false,
            stale_version: None,
            cleared: BTreeSet::new(),
            stopping: false,
            stopped: false,
            again: false,
            events: Vec::new(),
        }
    }

    /// The heartbeat interval (IS-09 `is04.heartbeat_interval`). Takes
    /// effect from the next heartbeat. One above 5 s that a registry did not
    /// keep the Node for is not taken up again until another is set.
    pub fn set_heartbeat_interval(&mut self, interval: Duration) {
        let interval = interval.max(Duration::from_secs(1));
        if interval != self.interval_set {
            (self.interval, self.interval_set) = (interval, interval);
        }
    }

    /// The heartbeat interval in use.
    pub fn heartbeat_interval(&self) -> Duration {
        self.interval
    }

    /// Adds or updates a resource (a new `version`). Add parents before
    /// children. Registered at once if the Node is registered; a resource
    /// that was rejected is tried again, as it has changed.
    pub fn set(&mut self, resource: Registration) {
        let id = resource.core().id;
        self.rejected.remove(&id);
        self.orphans.remove(&id);
        self.resources.insert(id, resource);
        if self.stopping {
            return;
        }
        if self.link == Link::Up {
            self.queue_post(id);
        } else {
            // Posted when a registry holds the Node again.
            self.dirty.insert(id);
        }
    }

    /// Seeds the backoff jitter (random bytes from the caller; by default
    /// the node ID's).
    pub fn set_seed(&mut self, seed: u64) {
        // xorshift has a fixed point at zero.
        self.rng = seed | 1;
    }

    /// Removes a resource (remove children first). Deleted from the
    /// registry if it was registered there.
    pub fn remove(&mut self, id: Uuid) {
        if id == self.node_id {
            return;
        }
        let Some(r) = self.resources.remove(&id) else {
            return;
        };
        self.queue.retain(|op| *op != Op::Post(id));
        self.rejected.remove(&id);
        self.orphans.remove(&id);
        self.dirty.remove(&id);
        if self.registered.contains(&id) || self.in_flight == Some(Op::Post(id)) {
            self.queue.push_back(Op::Delete(r.plural(), id));
        }
    }

    /// The registries found, in any order: kept sorted by `pri` (equal
    /// ones in the order given; IS-04 asks for a random pick among them,
    /// so shuffle them first). The current registry is kept while it is
    /// listed, even if a better one appears.
    pub fn set_registries(&mut self, mut registries: Vec<Registry>) {
        registries.sort_by_key(|r| r.pri);
        let current = self.current.map(|i| self.registries[i].name.clone());
        self.failed
            .retain(|f| registries.iter().any(|r| &r.name == f));
        self.registries = registries;
        self.current = current
            .as_ref()
            .and_then(|c| self.registries.iter().position(|r| &r.name == c));
        if current.is_some() && self.current.is_none() {
            // The registry went away: as if it had failed.
            self.link = Link::New;
            self.next_heartbeat = None;
        }
        if self.current.is_none() && self.pick().is_some() {
            // One that has not failed: the wait was for those that have.
            self.retry_at = None;
        }
        if self.registries.is_empty() {
            self.events.push(Event::NoRegistry);
        }
    }

    /// Starts the controlled unregistration: deletes what is registered,
    /// children first, then the Node; no more heartbeats.
    pub fn shutdown(&mut self) {
        // (Also one that was to begin again: the last word counts.)
        self.again = false;
        if self.stopping {
            return;
        }
        self.stopping = true;
        self.next_heartbeat = None;
        self.cleared.clear();
        self.queue.clear();
        if self.link == Link::Up {
            let mut regs: Vec<&Registration> = self
                .resources
                .values()
                .filter(|r| self.registered.contains(&r.core().id))
                .collect();
            regs.sort_by_key(|r| std::cmp::Reverse(rank(r)));
            for r in regs {
                self.queue.push_back(Op::Delete(r.plural(), r.core().id));
            }
        }
        if self.queue.is_empty() && self.in_flight.is_none() {
            self.stop();
        }
    }

    /// Registers again after a [`shutdown`](Self::shutdown): at once if
    /// that is over, or when it is (what it has begun to unregister, it
    /// unregisters whole). The resources and registries set meanwhile
    /// count. Nothing if no shutdown was begun.
    pub fn restart(&mut self) {
        if self.stopped {
            self.begin_again();
        } else if self.stopping {
            self.again = true;
        }
    }

    fn begin_again(&mut self) {
        self.stopping = false;
        self.stopped = false;
        self.again = false;
        self.current = None;
        self.failed.clear();
        self.rejected.clear();
        self.dirty.clear();
        self.backoff = BACKOFF_FIRST;
        self.retry_at = None;
        self.in_flight = None;
        self.queue.clear();
        self.reregister();
    }

    /// True once shutdown is over.
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// True while the Node is registered with a registry (for
    /// peer-to-peer: withdraw the `ver_` TXT records while it is).
    pub fn is_registered(&self) -> bool {
        self.link == Link::Up && !self.stopped
    }

    /// The registry in use, if any.
    pub fn registry(&self) -> Option<&Registry> {
        self.current.map(|i| &self.registries[i])
    }

    /// What happened since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// When to call [`poll`](Self::poll) next, if nothing changes before:
    /// the next heartbeat or the end of a backoff. `None` while a call is
    /// out, or with nothing planned.
    pub fn wake_at(&self) -> Option<Duration> {
        if self.in_flight.is_some() || self.stopped {
            return None;
        }
        match (self.retry_at, self.next_heartbeat) {
            (Some(r), _) => Some(r),
            (None, h) => h,
        }
    }

    /// The next call to make at time `now` (the caller's monotonic clock),
    /// or none. One call is out at a time; answer it with
    /// [`answer`](Self::answer) before polling again.
    pub fn poll(&mut self, now: Duration) -> Option<Call> {
        if self.in_flight.is_some() || self.stopped {
            return None;
        }
        if let Some(r) = self.retry_at {
            if now < r {
                return None;
            }
            self.retry_at = None;
            self.failed.clear();
        }
        if self.current.is_none() {
            if self.stopping {
                self.stop();
                return None;
            }
            if self.pick().is_none() {
                // The one in use went away, and the others failed before it:
                // no wait was planned, so each is asked again. If all fail
                // now, the backoff begins.
                self.failed.clear();
            }
            self.current = self.pick();
            self.current?;
            self.link = Link::New;
        }
        let op = match self.link {
            Link::New if !self.stopping => {
                if self.held_before {
                    Op::Heartbeat
                } else if self.rejected.contains(&self.node_id) {
                    // Not again until the Node changes.
                    return None;
                } else {
                    Op::Post(self.node_id)
                }
            }
            Link::Stale => match &self.stale_version {
                Some(v) => Op::Clear(v.clone(), "nodes", self.node_id),
                None => Op::Delete("nodes", self.node_id),
            },
            _ if self.next_heartbeat.is_some_and(|h| now >= h) => Op::Heartbeat,
            _ => self.queue.pop_front()?,
        };
        let call = self.call(&op);
        self.in_flight = Some(op);
        Some(call)
    }

    /// The answer to the last [`Call`], at time `now`, for a caller that does
    /// not read headers: a `409` then counts as a failure. See
    /// [`answer_at`](Self::answer_at).
    pub fn answer(&mut self, now: Duration, answer: Answer) {
        self.answer_at(now, answer, None);
    }

    /// The answer to the last [`Call`], at time `now`, with its `Location`
    /// header if it had one: in a `409` it says at which API version the
    /// registry holds the resource, so that it can be unregistered there
    /// first (IS-04 "Node Encounters HTTP 409").
    pub fn answer_at(&mut self, now: Duration, answer: Answer, location: Option<&str>) {
        let Some(op) = self.in_flight.take() else {
            return;
        };
        let Some(name) = self.current.map(|i| self.registries[i].name.clone()) else {
            // The registry went away meanwhile: redo the call elsewhere. (The
            // Node itself is asked for there first, by a heartbeat or a post.)
            let again = match &op {
                Op::Delete(..) => true,
                Op::Post(id) => *id != self.node_id && self.resources.contains_key(id),
                _ => false,
            };
            if again && !self.queue.contains(&op) {
                self.queue.push_front(op);
            }
            return;
        };
        let status = match answer {
            Answer::Status(s) => s,
            Answer::Failed => 0,
        };
        let held = location.filter(|_| status == 409).and_then(held_at);
        if self.stopping {
            self.answer_stopping(op, status, held);
            return;
        }
        if let Some(version) = held {
            if self.clear(&op, version, &name) {
                return;
            }
        }
        match (op, status) {
            (op, 0 | 409 | 500..=599) => {
                if self.link == Link::Up && !matches!(op, Op::Heartbeat | Op::Clear(..)) {
                    self.queue.push_front(op);
                }
                self.fail_over(now, name, answer);
            }
            // The first call to a registry after another failed: 200 says
            // it still holds the Node and its resources.
            (Op::Heartbeat, 200) if self.link == Link::New => self.up(now, name, false),
            (Op::Heartbeat, 200) => {
                self.next_heartbeat = Some(now + self.interval);
                self.cleared.clear();
            }
            (Op::Heartbeat, 404) => {
                if self.link == Link::Up {
                    self.interval = self.interval.min(DEFAULT_HEARTBEAT);
                }
                self.events.push(Event::Forgotten(name));
                self.reregister();
            }
            // A heartbeat has no other documented answer.
            (Op::Heartbeat, _) => self.fail_over(now, name, answer),
            (Op::Post(id), 200)
                if id == self.node_id && self.link == Link::New && !self.stale_deleted =>
            {
                self.stale_deleted = true;
                self.stale_version = None;
                self.link = Link::Stale;
                self.events.push(Event::StaleRecord(name));
            }
            (Op::Post(id), 200 | 201) if id == self.node_id && self.link == Link::New => {
                self.registered.insert(id);
                self.up(now, name, true);
            }
            (Op::Post(id), 200 | 201) => {
                self.registered.insert(id);
                self.adopt(id);
            }
            (Op::Delete(_, id) | Op::Clear(_, _, id), _) if self.link == Link::Stale => {
                // Gone (or as gone as this registry will make it): register
                // again, which should now answer 201.
                self.registered.remove(&id);
                self.stale_version = None;
                self.link = Link::New;
            }
            (Op::Delete(_, id) | Op::Clear(_, _, id), s) => {
                self.registered.remove(&id);
                if !matches!(s, 200..=299 | 404) {
                    self.events.push(Event::Rejected { id, status: s });
                }
            }
            (Op::Post(id), s) => {
                self.rejected.insert(id);
                let parent = self.resources.get(&id).and_then(parent);
                if parent.is_some_and(|p| !self.registered.contains(&p)) {
                    self.orphans.insert(id);
                }
                // Refused: not sent again until it changes. A refused
                // update of a registered resource leaves the old record.
                self.events.push(Event::Rejected { id, status: s });
            }
        }
        // Everything is registered: the next trouble starts from the first
        // wait. Not before, or a registry that takes the Node and never what
        // follows it would be asked again and again after the shortest one;
        // and after a `409` not before a heartbeat is taken too, for one that
        // takes everything and answers `409` to each heartbeat.
        if self.link == Link::Up && self.queue.is_empty() && self.cleared.is_empty() {
            self.backoff = BACKOFF_FIRST;
        }
    }

    /// The registry took `id`: what it refused for want of it is sent, parents
    /// before children.
    fn adopt(&mut self, id: Uuid) {
        let mut below: Vec<&Registration> = self
            .orphans
            .iter()
            .filter_map(|o| self.resources.get(o))
            .filter(|r| parent(r) == Some(id))
            .collect();
        below.sort_by_key(|r| rank(r));
        let below: Vec<Uuid> = below.into_iter().map(|r| r.core().id).collect();
        for id in below {
            self.orphans.remove(&id);
            self.rejected.remove(&id);
            self.queue_post(id);
        }
    }

    /// After a `409`: `op`'s resource is held at `version`. Plans its delete
    /// there and `op` again after it. False if that was done already.
    fn clear(&mut self, op: &Op, version: &str, registry: &str) -> bool {
        let (plural, id) = match op {
            Op::Heartbeat => ("nodes", self.node_id),
            Op::Post(id) => match self.resources.get(id) {
                Some(r) => (r.plural(), *id),
                None => return false,
            },
            Op::Delete(plural, id) => (*plural, *id),
            Op::Clear(..) => return false,
        };
        if !self.cleared.insert(id) {
            return false;
        }
        if id == self.node_id {
            // With it goes all below it: everything is registered again.
            self.events.push(Event::StaleRecord(registry.to_string()));
            self.reregister();
            self.link = Link::Stale;
            self.stale_version = Some(version.to_string());
            return true;
        }
        if matches!(op, Op::Post(_)) {
            self.queue.push_front(op.clone());
        }
        self.queue
            .push_front(Op::Clear(version.to_string(), plural, id));
        true
    }

    fn answer_stopping(&mut self, op: Op, status: u16, held: Option<&str>) {
        match (op, status) {
            (Op::Delete(plural, id), 409) if held.is_some() && self.cleared.insert(id) => {
                let version = held.unwrap_or_default().to_string();
                self.queue.push_front(Op::Clear(version, plural, id));
            }
            (Op::Delete(_, id) | Op::Clear(_, _, id), 200..=299 | 404) => {
                self.registered.remove(&id);
            }
            // A registration that was out when shutdown began: delete it.
            (Op::Post(id), 200..=299) => {
                self.registered.insert(id);
                let plural = self.resources.get(&id).map_or("nodes", |r| r.plural());
                self.queue.push_front(Op::Delete(plural, id));
                if id != self.node_id && !self.queue.contains(&Op::Delete("nodes", self.node_id)) {
                    self.queue.push_back(Op::Delete("nodes", self.node_id));
                }
            }
            // Best effort: the registry's garbage collection removes the
            // rest.
            (_, 0 | 500..=599) => self.queue.clear(),
            _ => {}
        }
        if self.queue.is_empty() {
            self.stop();
        }
    }

    fn up(&mut self, now: Duration, name: String, post_all: bool) {
        self.link = Link::Up;
        self.held_before = true;
        self.next_heartbeat = Some(now + self.interval);
        self.events.push(Event::Registered(name));
        if post_all {
            // Everything else, in order, before any queued change.
            let mut regs: Vec<&Registration> = self.resources.values().collect();
            regs.sort_by_key(|r| rank(r));
            let posts: Vec<Uuid> = regs
                .into_iter()
                .map(|r| r.core().id)
                .filter(|id| *id != self.node_id && !self.rejected.contains(id))
                .collect();
            self.queue.retain(|op| !matches!(op, Op::Post(_)));
            for id in posts.into_iter().rev() {
                self.queue.push_front(Op::Post(id));
            }
        } else {
            // Still held: post what changed meanwhile, parents first.
            let mut dirty: Vec<&Registration> = self
                .dirty
                .iter()
                .filter_map(|id| self.resources.get(id))
                .collect();
            dirty.sort_by_key(|r| rank(r));
            let ids: Vec<Uuid> = dirty.into_iter().map(|r| r.core().id).collect();
            for id in ids {
                if !self.rejected.contains(&id) {
                    self.queue_post(id);
                }
            }
        }
        self.dirty.clear();
    }

    fn reregister(&mut self) {
        self.link = Link::New;
        self.held_before = false;
        self.stale_deleted = false;
        self.registered.clear();
        // Refused, perhaps, since what it belongs to was gone: all of it is
        // sent again (IS-04 "Node Encounters HTTP 404 On Heartbeat").
        self.rejected.clear();
        self.orphans.clear();
        self.next_heartbeat = None;
        self.queue
            .retain(|op| !matches!(op, Op::Post(_) | Op::Delete(..) | Op::Clear(..)));
    }

    fn fail_over(&mut self, now: Duration, name: String, answer: Answer) {
        self.events.push(Event::Failed {
            registry: name.clone(),
            answer,
        });
        self.failed.insert(name);
        self.link = Link::New;
        self.stale_deleted = false;
        // What another version held was this registry's.
        self.stale_version = None;
        self.cleared.clear();
        self.queue.retain(|op| !matches!(op, Op::Clear(..)));
        self.next_heartbeat = None;
        self.current = self.pick();
        if self.current.is_none() && !self.registries.is_empty() {
            let wait = self.jittered(self.backoff);
            self.retry_at = Some(now + wait);
            self.events.push(Event::AllFailed(wait));
            self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
        }
    }

    /// Between half and all of `d`.
    fn jittered(&mut self, d: Duration) -> Duration {
        // xorshift64.
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        let half = d / 2;
        let span = u64::try_from(half.as_nanos()).unwrap_or(u64::MAX);
        half + Duration::from_nanos(x % span.saturating_add(1))
    }

    fn pick(&self) -> Option<usize> {
        self.registries
            .iter()
            .position(|r| !self.failed.contains(&r.name))
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.link = Link::New;
        self.queue.clear();
        self.events.push(Event::Stopped);
        if self.again {
            self.begin_again();
        }
    }

    fn queue_post(&mut self, id: Uuid) {
        if !self.queue.contains(&Op::Post(id)) {
            self.queue.push_back(Op::Post(id));
        }
    }

    fn call(&self, op: &Op) -> Call {
        let base = format!("/x-nmos/registration/{API_VERSION}");
        let registry = self
            .current
            .map(|i| self.registries[i].name.clone())
            .unwrap_or_default();
        let (method, path, body) = match op {
            Op::Heartbeat => (
                "POST",
                format!("{base}/health/nodes/{}", self.node_id),
                None,
            ),
            Op::Post(id) => (
                "POST",
                format!("{base}/resource"),
                self.resources
                    .get(id)
                    .and_then(|r| serde_json::to_vec(r).ok()),
            ),
            Op::Delete(plural, id) => ("DELETE", format!("{base}/resource/{plural}/{id}"), None),
            Op::Clear(version, plural, id) => (
                "DELETE",
                format!("/x-nmos/registration/{version}/resource/{plural}/{id}"),
                None,
            ),
        };
        Call {
            registry,
            method,
            path,
            body,
            timeout: self.interval.min(DEFAULT_HEARTBEAT),
        }
    }
}
