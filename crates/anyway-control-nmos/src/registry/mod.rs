// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! An IS-04 registry with no I/O: the Registration API and the Query API
//! (v1.0 to v1.3) as a request handler, the store behind them, garbage
//! collection, and WebSocket subscriptions as data Grains to send.
//!
//! The caller owns the listener, the WebSocket connections and the timer.
//! It passes each HTTP request to [`Registry::handle`] with the TAI time,
//! tells the registry of each WebSocket connection
//! ([`Registry::connect`], [`Registry::disconnect`]), and calls
//! [`Registry::poll`] when [`Registry::next_deadline`] is reached (and
//! after each request) to collect expired Nodes and take the Grains to
//! send.
//!
//! What it follows: IS-04 v1.3 Registration API and Query API (RAML),
//! "Behaviour: Registration", "Behaviour: Querying", "APIs: Query
//! Parameters" and "Upgrade Path". Requests are checked as [`crate::guard`]
//! says before anything is done.
//!
//! State is in memory only; nothing is kept across a restart (Nodes
//! register again after the 404 to their next heartbeat).

mod http;
mod query;
pub mod schema_files;
mod subscription;
mod validate;
mod version;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::Value;

use crate::api::Cors;
use crate::id::Uuid;
use crate::is05::NmosError;
use crate::is09::Global;
use crate::json_memory;
use crate::tai::TaiTime;

pub use crate::api::Request;
pub use schema_files::{LICENSE as SCHEMAS_LICENSE, NOTICE as SCHEMAS_NOTICE};
pub use subscription::{ConnectionId, Outgoing};
pub use version::{view, ApiVersion, ApiVersionError, ResourceType, VERSIONS};

use version::view_ref;

use query::Query;
use subscription::{Event, Subscription};
use validate::{Schema, Validator};

/// How a registry is set up. Every bound is fixed at start.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Config {
    /// The ID of this Query API instance (the `source_id` of its Grains);
    /// subscription IDs are name-based UUIDs under it.
    pub instance: Uuid,
    /// A Node with no heartbeat for longer than this is removed with its
    /// resources. IS-04 "Heartbeating": 12 seconds by default.
    pub expiry: Duration,
    /// The most resources held; a registration past it is refused (503).
    pub max_resources: usize,
    /// The most subscriptions held; one past it is refused (503).
    pub max_subscriptions: usize,
    /// The page size when a request names none.
    pub default_limit: usize,
    /// The largest page size; a larger `paging.limit` is lowered to it.
    pub max_limit: usize,
    /// A subscription that is not persistent and has had no connection
    /// for this long is removed.
    pub idle_subscription: Duration,
    /// Which browser pages may use the APIs.
    pub cors: Cors,
    /// The host names served, besides IP addresses and `localhost`.
    pub host_names: Vec<String>,
    /// The `host[:port]` of `ws_href` when a request has no `Host`.
    pub default_host: String,
    /// The most bytes of resources held, counted as each resource's JSON
    /// text; a registration past it is refused (503).
    pub max_bytes: usize,
    /// The largest one resource may be, as JSON text; a larger one is
    /// refused (413).
    pub max_resource_bytes: usize,
    /// The most memory the resources held may take ([`Registry::held_bytes`]);
    /// a registration past it is refused (503). Ordinary resources take
    /// 5 to 14 times their JSON text, a hostile one a hundred times.
    pub max_held_bytes: usize,
    /// The most memory one resource may take, 4 MiB by default (9 with
    /// serde_json's `preserve_order`); a larger one is refused (413).
    pub max_resource_held_bytes: usize,
    /// The most bytes of changes that may wait in one subscription for
    /// its next Grain. Past it the subscription's connections are closed.
    /// A client of a persistent subscription connects again and is sent
    /// the whole state; a non-persistent subscription is removed with its
    /// last connection, so its client makes a new one.
    pub max_pending_bytes: usize,
    /// The most query parameters a subscription may hold.
    pub max_subscription_params: usize,
    /// The most resources removed in one [`Registry::poll`]; the rest go
    /// in the next, which is due at once. It bounds how long one call
    /// takes, so that the caller reads the heartbeats that are waiting
    /// between two calls.
    pub max_removed_per_poll: usize,
    /// The global resource of an IS-09 System API served beside the
    /// registry, if one is.
    pub system: Option<Global>,
}

impl Config {
    /// The defaults, for the instance ID given.
    pub fn new(instance: Uuid) -> Config {
        Config {
            instance,
            expiry: Duration::from_secs(12),
            max_resources: 65_536,
            max_subscriptions: 256,
            default_limit: 10,
            max_limit: 100,
            idle_subscription: Duration::from_secs(60),
            cors: Cors::default(),
            host_names: Vec::new(),
            default_host: "localhost".into(),
            max_bytes: 64 * 1024 * 1024,
            // A Device that lists 1,700 Senders is about 70 KiB.
            max_resource_bytes: 256 * 1024,
            max_held_bytes: 512 * 1024 * 1024,
            // A Receiver of 250 kB with Constraint Sets takes 3.5 MB.
            max_resource_held_bytes: json_memory::MAX_RESOURCE_MEMORY,
            max_pending_bytes: 1024 * 1024,
            max_subscription_params: 16,
            max_removed_per_poll: 4096,
            system: None,
        }
    }
}

/// The time a call is made at, by two clocks.
///
/// `tai` stamps what is shown (paging timestamps, Grains, a heartbeat's
/// answer). `mono` measures every interval (a Node's expiry, a
/// subscription's update rate and idle time): it is the time since any
/// fixed start by a clock that never steps, so that setting the wall clock
/// removes no Node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    /// TAI time.
    pub tai: TaiTime,
    /// Monotonic time since a start the caller keeps.
    pub mono: Duration,
}

impl Now {
    /// The two readings together.
    pub const fn new(tai: TaiTime, mono: Duration) -> Now {
        Now { tai, mono }
    }
}

/// The length of a value's JSON text.
fn json_len(v: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Count(0);
    let _ = serde_json::to_writer(&mut c, v);
    c.0
}

/// The memory of a resource's places in the registry's tables.
const PLACES: usize = 640;

struct Stored {
    /// At least the memory this takes.
    held: usize,
    /// The length of `data` as JSON text.
    bytes: usize,
    kind: ResourceType,
    api: ApiVersion,
    data: Value,
    /// The Node of a Device, the Device of a Source, Flow, Sender or
    /// Receiver, the Source of a v1.0 Flow.
    parent: Option<Uuid>,
    created: TaiTime,
    updated: TaiTime,
}

/// What a registration did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Registered {
    /// A new resource (201).
    Created,
    /// A resource the registry held (200).
    Updated,
}

/// The registry. See the module's page.
pub struct Registry {
    config: Config,
    validator: Validator,
    resources: BTreeMap<Uuid, Stored>,
    /// The resources below each resource that has any.
    children: BTreeMap<Uuid, BTreeSet<Uuid>>,
    /// The bytes of all resources held.
    bytes: usize,
    /// The memory they take.
    held: usize,
    /// Each Node's last heartbeat: when by the monotonic clock, and the
    /// TAI second shown.
    health: BTreeMap<Uuid, (Duration, u64)>,
    /// The Nodes by the monotonic time of their last heartbeat.
    by_heartbeat: BTreeSet<(Duration, Uuid)>,
    last_stamp: TaiTime,
    subscriptions: Vec<Subscription>,
    made_subscriptions: u64,
    next_connection: u64,
    /// Connections whose subscription went away: the caller closes them.
    closed: Vec<ConnectionId>,
}

fn id_of(data: &Value, key: &str) -> Option<Uuid> {
    data.get(key)?.as_str()?.parse().ok()
}

impl Registry {
    /// An empty registry. The error (a schema that does not compile)
    /// cannot arise from the schemas this crate is built with.
    pub fn new(config: Config) -> Result<Registry, String> {
        Ok(Registry {
            config,
            validator: Validator::new()?,
            resources: BTreeMap::new(),
            children: BTreeMap::new(),
            bytes: 0,
            held: 0,
            health: BTreeMap::new(),
            by_heartbeat: BTreeSet::new(),
            last_stamp: TaiTime::default(),
            subscriptions: Vec::new(),
            made_subscriptions: 0,
            next_connection: 0,
            closed: Vec::new(),
        })
    }

    /// The configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// How many resources are held.
    pub fn len(&self) -> usize {
        self.resources.len()
    }

    /// The bytes of the resources held, as JSON text.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The memory the resources held take, estimated from above for a
    /// 64-bit machine: their values, keys and strings, and their places in
    /// the registry's tables.
    pub fn held_bytes(&self) -> usize {
        self.held
    }

    /// Whether no resource is held.
    pub fn is_empty(&self) -> bool {
        self.resources.is_empty()
    }

    /// A resource as registered, with its kind and the API version it was
    /// registered at.
    pub fn get(&self, id: Uuid) -> Option<(ResourceType, ApiVersion, &Value)> {
        self.resources.get(&id).map(|s| (s.kind, s.api, &s.data))
    }

    /// A paging timestamp: unique and increasing ("Pagination": no two
    /// resources may share one).
    fn stamp(&mut self, now: TaiTime) -> TaiTime {
        self.last_stamp = self.last_stamp.next_version(now);
        self.last_stamp
    }

    fn notify(
        &mut self,
        kind: ResourceType,
        id: Uuid,
        pre: Option<(&Value, ApiVersion)>,
        post: Option<(&Value, ApiVersion)>,
    ) {
        let max = self.config.max_pending_bytes;
        for s in self.subscriptions.iter_mut().filter(|s| s.kind == kind) {
            if s.record(id, pre, post) > max {
                self.closed.extend(s.overflow());
            }
        }
        // A subscription that lost its connections this way goes as one
        // whose last connection closed.
        self.subscriptions
            .retain(|s| s.persist || !s.connections.is_empty() || !s.connected_once);
    }

    /// The parent a resource names, and the kind it must be.
    fn parent_of(
        kind: ResourceType,
        api: ApiVersion,
        data: &Value,
    ) -> Option<(Uuid, ResourceType)> {
        match kind {
            ResourceType::Node => None,
            ResourceType::Device => id_of(data, "node_id").map(|p| (p, ResourceType::Node)),
            // v1.0 Flows have no device_id ("Referential Integrity").
            ResourceType::Flow if api == ApiVersion::V1_0 => {
                id_of(data, "source_id").map(|p| (p, ResourceType::Source))
            }
            _ => id_of(data, "device_id").map(|p| (p, ResourceType::Device)),
        }
    }

    /// Registers or updates a resource sent to the Registration API of
    /// version `api` (IS-04 "Behaviour: Registration"). Errors: 400 (the
    /// schema, another kind's `id`, an older `version`, a changed, absent
    /// or wrong parent), 409 (held at another API version; the error's
    /// `debug` is that version), 503 (full).
    pub fn register(
        &mut self,
        api: ApiVersion,
        kind: ResourceType,
        data: &Value,
        now: Now,
    ) -> Result<Registered, NmosError> {
        let bytes = json_len(data);
        if bytes > self.config.max_resource_bytes {
            return Err(NmosError::new(
                413,
                format!(
                    "the {} is larger than {} bytes",
                    kind.singular(),
                    self.config.max_resource_bytes
                ),
            ));
        }
        let memory = PLACES + json_memory::held(data);
        if memory > self.config.max_resource_held_bytes {
            return Err(NmosError::new(
                413,
                format!("the {} has too many values", kind.singular()),
            ));
        }
        self.validator
            .check(api, Schema::Resource(kind), data)
            .map_err(|e| {
                NmosError::bad_request(format!(
                    "the {} does not meet the {api} schema",
                    kind.singular()
                ))
                .with_debug(e)
            })?;
        let id = id_of(data, "id").ok_or_else(|| NmosError::bad_request("no id"))?;
        let parent = Registry::parent_of(kind, api, data);
        if kind != ResourceType::Node && parent.is_none() {
            return Err(NmosError::bad_request("the resource names no parent"));
        }
        if let Some(held) = self.resources.get(&id) {
            if held.kind != kind {
                return Err(NmosError::bad_request(format!(
                    "this id is held by a {}",
                    held.kind.singular()
                )));
            }
            if held.api != api {
                return Err(NmosError::new(
                    409,
                    format!("the {} is registered at {}", kind.singular(), held.api),
                )
                .with_debug(held.api.to_string()));
            }
            let older = |a: &Value, b: &Value| match (
                a.get("version")
                    .and_then(Value::as_str)
                    .map(str::parse::<TaiTime>),
                b.get("version")
                    .and_then(Value::as_str)
                    .map(str::parse::<TaiTime>),
            ) {
                (Some(Ok(new)), Some(Ok(held))) => new < held,
                _ => false,
            };
            if older(data, &held.data) {
                return Err(NmosError::bad_request(
                    "the version is earlier than the one held",
                ));
            }
            if held.parent != parent.map(|(p, _)| p) {
                return Err(NmosError::bad_request(
                    "the parent of a resource cannot change",
                ));
            }
        } else if self.resources.len() >= self.config.max_resources {
            return Err(NmosError::new(503, "the registry is full"));
        }
        let (was, was_held) = (self.resources.get(&id)).map_or((0, 0), |h| (h.bytes, h.held));
        if self.bytes - was + bytes > self.config.max_bytes
            || self.held - was_held + memory > self.config.max_held_bytes
        {
            return Err(NmosError::new(503, "the registry is full"));
        }
        if let Some((p, want)) = parent {
            match self.resources.get(&p) {
                Some(found) if found.kind == want => {}
                Some(_) => {
                    return Err(NmosError::bad_request(format!(
                        "the parent is not a {}",
                        want.singular()
                    )))
                }
                None => {
                    return Err(NmosError::bad_request(format!(
                        "the parent {} is not registered",
                        want.singular()
                    )))
                }
            }
        }
        let stamp = self.stamp(now.tai);
        let parent = parent.map(|(p, _)| p);
        self.bytes = self.bytes - was + bytes;
        self.held = self.held - was_held + memory;
        match self.resources.remove(&id) {
            Some(mut held) => {
                let pre = std::mem::replace(&mut held.data, data.clone());
                held.updated = stamp;
                held.bytes = bytes;
                held.held = memory;
                self.notify(kind, id, Some((&pre, api)), Some((data, api)));
                self.resources.insert(id, held);
                Ok(Registered::Updated)
            }
            None => {
                self.notify(kind, id, None, Some((data, api)));
                self.resources.insert(
                    id,
                    Stored {
                        held: memory,
                        bytes,
                        kind,
                        api,
                        data: data.clone(),
                        parent,
                        created: stamp,
                        updated: stamp,
                    },
                );
                if let Some(p) = parent {
                    self.children.entry(p).or_default().insert(id);
                }
                if kind == ResourceType::Node {
                    self.beat(id, now);
                }
                Ok(Registered::Created)
            }
        }
    }

    /// Looks a resource up for the Registration API of version `api`: 404
    /// if it is not held as this kind, 409 if at another version.
    fn held(&self, api: ApiVersion, kind: ResourceType, id: Uuid) -> Result<&Stored, NmosError> {
        match self.resources.get(&id) {
            Some(s) if s.kind == kind && s.api == api => Ok(s),
            Some(s) if s.kind == kind => Err(NmosError::new(
                409,
                format!("the {} is registered at {}", kind.singular(), s.api),
            )
            .with_debug(s.api.to_string())),
            _ => Err(NmosError::not_found(format!("no such {}", kind.singular()))),
        }
    }

    /// Notes a Node's heartbeat.
    fn beat(&mut self, node: Uuid, now: Now) {
        if let Some((was, _)) = self.health.insert(node, (now.mono, now.tai.secs())) {
            self.by_heartbeat.remove(&(was, node));
        }
        self.by_heartbeat.insert((now.mono, node));
    }

    /// Removes a resource and, at once, everything below it ("Referential
    /// Integrity"), children first. Returns how many were removed.
    fn remove_tree(&mut self, id: Uuid) -> usize {
        // Every resource below, parents before children; then removed
        // from the end, so children go first.
        let mut order = vec![id];
        let mut i = 0;
        while i < order.len() {
            if let Some(below) = self.children.remove(&order[i]) {
                order.extend(below);
            }
            i += 1;
        }
        let mut removed = 0;
        for id in order.into_iter().rev() {
            let Some(s) = self.resources.remove(&id) else {
                continue;
            };
            removed += 1;
            self.bytes -= s.bytes;
            self.held -= s.held;
            if let Some((was, _)) = self.health.remove(&id) {
                self.by_heartbeat.remove(&(was, id));
            }
            self.notify(s.kind, id, Some((&s.data, s.api)), None);
        }
        removed
    }

    /// Takes a resource out of its parent's list of children.
    fn orphan(&mut self, id: Uuid) {
        let Some(parent) = self.resources.get(&id).and_then(|s| s.parent) else {
            return;
        };
        if let Some(list) = self.children.get_mut(&parent) {
            list.remove(&id);
            if list.is_empty() {
                self.children.remove(&parent);
            }
        }
    }

    /// Unregisters a resource and everything below it: 404, 409 as
    /// [`register`](Self::register).
    pub fn unregister(
        &mut self,
        api: ApiVersion,
        kind: ResourceType,
        id: Uuid,
    ) -> Result<(), NmosError> {
        self.held(api, kind, id)?;
        self.orphan(id);
        self.remove_tree(id);
        Ok(())
    }

    /// A Node's heartbeat: the TAI second recorded. 404 for a Node that
    /// is not held (it registers again), 409 at another version.
    pub fn heartbeat(&mut self, api: ApiVersion, node: Uuid, now: Now) -> Result<u64, NmosError> {
        self.held(api, ResourceType::Node, node)?;
        self.beat(node, now);
        Ok(now.tai.secs())
    }

    /// The time of a Node's last heartbeat, in TAI seconds.
    pub fn health(&self, api: ApiVersion, node: Uuid) -> Result<u64, NmosError> {
        self.held(api, ResourceType::Node, node)?;
        Ok(self.health.get(&node).map_or(0, |(_, secs)| *secs))
    }

    /// Removes Nodes whose last heartbeat is older than [`Config::expiry`]
    /// by the monotonic clock, with their resources, oldest first, until
    /// [`Config::max_removed_per_poll`] resources have gone (the Node that
    /// passes it is still removed whole). Returns the Nodes removed; more
    /// may be due, as [`next_deadline`](Self::next_deadline) then says.
    pub fn collect(&mut self, now: Now) -> Vec<Uuid> {
        let mut dead = Vec::new();
        let mut removed = 0;
        while removed < self.config.max_removed_per_poll {
            let Some(&(last, id)) = self.by_heartbeat.first() else {
                break;
            };
            if now.mono.saturating_sub(last) <= self.config.expiry {
                break;
            }
            removed += self.remove_tree(id);
            dead.push(id);
        }
        dead
    }

    /// When the next Node expires, if no heartbeat comes.
    fn next_expiry(&self) -> Option<Duration> {
        self.by_heartbeat
            .first()
            .map(|(oldest, _)| *oldest + self.config.expiry + Duration::from_nanos(1))
    }

    /// The resources of a kind that a query sees, oldest first by the
    /// paging timestamp of `order`, and the newest such timestamp of the
    /// whole kind (before the query's filters). What is found is borrowed:
    /// one that is shown at another version is made again for the page, so
    /// that only a page is ever copied.
    fn select(
        &self,
        kind: ResourceType,
        asked: ApiVersion,
        q: &Query,
        by_creation: bool,
    ) -> (Vec<(TaiTime, &Stored)>, TaiTime) {
        let family = q.ancestry.as_ref().map(|a| self.family(kind, a));
        let mut latest = TaiTime::default();
        let mut out = Vec::new();
        for (id, s) in self.resources.iter().filter(|(_, s)| s.kind == kind) {
            let stamp = if by_creation { s.created } else { s.updated };
            latest = latest.max(stamp);
            if family.as_ref().is_some_and(|f| !f.contains(id)) {
                continue;
            }
            if let Some(v) = view_ref(kind, &s.data, s.api, asked, q.downgrade) {
                if q.matches(&v) {
                    out.push((stamp, s));
                }
            }
        }
        out.sort_by_key(|(t, _)| *t);
        (out, latest)
    }

    /// The parents or children of a Source or Flow, to the generations
    /// asked, without the resource itself ("Ancestry Queries"). One pass
    /// over the kind, then a walk of what is found.
    fn family(&self, kind: ResourceType, a: &query::Ancestry) -> BTreeSet<Uuid> {
        let parents = |s: &Stored| -> Vec<Uuid> {
            s.data
                .get("parents")
                .and_then(Value::as_array)
                .map(|p| p.iter().filter_map(|v| v.as_str()?.parse().ok()).collect())
                .unwrap_or_default()
        };
        // Who is next to whom, in the direction asked.
        let mut next: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for (id, s) in self.resources.iter().filter(|(_, s)| s.kind == kind) {
            for p in parents(s) {
                if a.children {
                    next.entry(p).or_default().push(*id);
                } else {
                    next.entry(*id).or_default().push(p);
                }
            }
        }
        let mut found = BTreeSet::new();
        let mut frontier = vec![a.id];
        for _ in 0..a.generations {
            let mut fresh = Vec::new();
            for id in &frontier {
                for n in next.get(id).into_iter().flatten() {
                    // Only what is registered as this kind is shown.
                    let held = self.resources.get(n).is_some_and(|s| s.kind == kind);
                    if *n != a.id && held && found.insert(*n) {
                        fresh.push(*n);
                    }
                }
            }
            if fresh.is_empty() {
                break;
            }
            frontier = fresh;
        }
        found
    }

    // ---- Subscriptions and WebSocket connections. ----

    fn subscription(&self, id: Uuid) -> Option<&Subscription> {
        self.subscriptions.iter().find(|s| s.id == id)
    }

    /// The subscription a WebSocket request target names (the path of a
    /// `ws_href`), if it exists.
    pub fn websocket_target(&self, target: &str) -> Option<Uuid> {
        let (path, _) = query::split_target(target);
        let seg: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        match seg[..] {
            ["x-nmos", "query", v, "subscriptions", id, "ws"] => {
                let api: ApiVersion = v.parse().ok()?;
                let id: Uuid = id.parse().ok()?;
                self.subscription(id).filter(|s| s.api == api).map(|s| s.id)
            }
            _ => None,
        }
    }

    /// A new WebSocket connection to a subscription: its number, and the
    /// messages to send (to it, its first Grain with every resource the
    /// subscription sees; to the subscription's other connections, what
    /// was pending). `None` if the subscription does not exist.
    pub fn connect(
        &mut self,
        subscription: Uuid,
        now: Now,
    ) -> Option<(ConnectionId, Vec<Outgoing>)> {
        let instance = self.config.instance;
        let i = self
            .subscriptions
            .iter()
            .position(|s| s.id == subscription)?;
        let mut out = Vec::new();
        self.subscriptions[i].flush(instance, now, true, &mut out);
        let s = &self.subscriptions[i];
        let seen: Vec<Event> = self
            .resources
            .iter()
            .filter(|(_, r)| r.kind == s.kind)
            .filter_map(|(id, r)| s.sees(&r.data, r.api).map(|v| Event::same(*id, v)))
            .collect();
        let connection = ConnectionId(self.next_connection);
        self.next_connection += 1;
        out.push(Outgoing {
            connection,
            text: s.grain(instance, now.tai, &seen),
        });
        self.subscriptions[i].connections.push(connection);
        self.subscriptions[i].connected_once = true;
        Some((connection, out))
    }

    /// A WebSocket connection has closed. A subscription that is not
    /// persistent is removed with its last connection ("Subscriptions":
    /// `persist`).
    pub fn disconnect(&mut self, connection: ConnectionId) {
        for s in &mut self.subscriptions {
            s.connections.retain(|c| *c != connection);
        }
        self.subscriptions
            .retain(|s| s.persist || !s.connections.is_empty() || !s.connected_once);
    }

    /// Collects expired Nodes and idle subscriptions, and returns the
    /// Grains that are due.
    pub fn poll(&mut self, now: Now) -> Vec<Outgoing> {
        self.collect(now);
        let idle = self.config.idle_subscription;
        self.subscriptions.retain(|s| {
            s.persist || !s.connections.is_empty() || now.mono.saturating_sub(s.created) <= idle
        });
        let instance = self.config.instance;
        let mut out = Vec::new();
        for s in &mut self.subscriptions {
            s.flush(instance, now, false, &mut out);
        }
        out
    }

    /// The connections to close: those of a subscription that was
    /// deleted. Each is given once.
    pub fn take_closed(&mut self) -> Vec<ConnectionId> {
        std::mem::take(&mut self.closed)
    }

    /// When [`poll`](Self::poll) next has something to do, by the
    /// monotonic clock, if nothing else happens: a Node expiring, Grains
    /// held back by a subscription's `max_update_rate_ms`, or a
    /// subscription that was never connected to going.
    pub fn next_deadline(&self) -> Option<Duration> {
        let idle = self.config.idle_subscription;
        let unused = self
            .subscriptions
            .iter()
            .filter(|s| !s.persist && s.connections.is_empty())
            .map(|s| s.created + idle + Duration::from_nanos(1));
        self.subscriptions
            .iter()
            .filter_map(Subscription::due)
            .chain(self.next_expiry())
            .chain(unused)
            .min()
    }
}
