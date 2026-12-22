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

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::api::Cors;
use crate::id::Uuid;
use crate::is05::NmosError;
use crate::tai::TaiTime;

pub use crate::api::Request;
pub use subscription::{ConnectionId, Outgoing};
pub use version::{view, ApiVersion, ApiVersionError, ResourceType, VERSIONS};

use query::Query;
use subscription::Subscription;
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
        }
    }
}

struct Stored {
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
    /// Each Node's last heartbeat.
    health: BTreeMap<Uuid, TaiTime>,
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
            health: BTreeMap::new(),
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
        for s in self.subscriptions.iter_mut().filter(|s| s.kind == kind) {
            s.record(id, pre, post);
        }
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
        now: TaiTime,
    ) -> Result<Registered, NmosError> {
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
        let stamp = self.stamp(now);
        let parent = parent.map(|(p, _)| p);
        match self.resources.remove(&id) {
            Some(mut held) => {
                let pre = std::mem::replace(&mut held.data, data.clone());
                held.updated = stamp;
                self.notify(kind, id, Some((&pre, api)), Some((data, api)));
                self.resources.insert(id, held);
                Ok(Registered::Updated)
            }
            None => {
                self.notify(kind, id, None, Some((data, api)));
                self.resources.insert(
                    id,
                    Stored {
                        kind,
                        api,
                        data: data.clone(),
                        parent,
                        created: stamp,
                        updated: stamp,
                    },
                );
                if kind == ResourceType::Node {
                    self.health.insert(id, now);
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

    /// Removes a resource and, at once, everything below it ("Referential
    /// Integrity"), children first.
    fn remove_tree(&mut self, id: Uuid) {
        let children: Vec<Uuid> = self
            .resources
            .iter()
            .filter(|(_, s)| s.parent == Some(id))
            .map(|(k, _)| *k)
            .collect();
        for c in children {
            self.remove_tree(c);
        }
        if let Some(s) = self.resources.remove(&id) {
            self.health.remove(&id);
            self.notify(s.kind, id, Some((&s.data, s.api)), None);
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
        self.remove_tree(id);
        Ok(())
    }

    /// A Node's heartbeat: the time recorded, in seconds. 404 for a Node
    /// that is not held (it registers again), 409 at another version.
    pub fn heartbeat(
        &mut self,
        api: ApiVersion,
        node: Uuid,
        now: TaiTime,
    ) -> Result<u64, NmosError> {
        self.held(api, ResourceType::Node, node)?;
        self.health.insert(node, now);
        Ok(now.secs())
    }

    /// The time of a Node's last heartbeat, in seconds.
    pub fn health(&self, api: ApiVersion, node: Uuid) -> Result<u64, NmosError> {
        self.held(api, ResourceType::Node, node)?;
        Ok(self.health.get(&node).map_or(0, |t| t.secs()))
    }

    /// Removes every Node whose last heartbeat is older than
    /// [`Config::expiry`], with its resources. Returns the Nodes removed.
    pub fn collect(&mut self, now: TaiTime) -> Vec<Uuid> {
        let expiry = TaiTime::from_duration(self.config.expiry);
        let dead: Vec<Uuid> = self
            .health
            .iter()
            .filter(|(_, last)| now.checked_sub(**last).is_some_and(|age| age > expiry))
            .map(|(id, _)| *id)
            .collect();
        for id in &dead {
            self.remove_tree(*id);
        }
        dead
    }

    /// When the next Node expires, if no heartbeat comes.
    fn next_expiry(&self) -> Option<TaiTime> {
        let expiry = TaiTime::from_duration(self.config.expiry);
        self.health
            .values()
            .min()
            .and_then(|oldest| oldest.checked_add(expiry))
            .and_then(|t| t.checked_add(TaiTime::from_duration(Duration::from_nanos(1))))
    }

    /// The resources of a kind that a query sees, oldest first by the
    /// paging timestamp of `order`, and the newest such timestamp of the
    /// whole kind (before the query's filters).
    fn select(
        &self,
        kind: ResourceType,
        asked: ApiVersion,
        q: &Query,
        by_creation: bool,
    ) -> (Vec<(TaiTime, Value)>, TaiTime) {
        let family = q.ancestry.as_ref().map(|a| self.family(kind, a));
        let mut latest = TaiTime::default();
        let mut out = Vec::new();
        for (id, s) in self.resources.iter().filter(|(_, s)| s.kind == kind) {
            let stamp = if by_creation { s.created } else { s.updated };
            latest = latest.max(stamp);
            if family.as_ref().is_some_and(|f| !f.contains(id)) {
                continue;
            }
            if let Some(v) = view(kind, &s.data, s.api, asked, q.downgrade) {
                if q.matches(&v) {
                    out.push((stamp, v));
                }
            }
        }
        out.sort_by_key(|(t, _)| *t);
        (out, latest)
    }

    /// The parents or children of a Source or Flow, to the generations
    /// asked, without the resource itself ("Ancestry Queries").
    fn family(&self, kind: ResourceType, a: &query::Ancestry) -> Vec<Uuid> {
        let parents = |id: &Uuid| -> Vec<Uuid> {
            self.resources
                .get(id)
                .filter(|s| s.kind == kind)
                .and_then(|s| s.data.get("parents"))
                .and_then(Value::as_array)
                .map(|p| p.iter().filter_map(|v| v.as_str()?.parse().ok()).collect())
                .unwrap_or_default()
        };
        let mut found: Vec<Uuid> = Vec::new();
        let mut frontier = vec![a.id];
        for _ in 0..a.generations {
            let next: Vec<Uuid> = if a.children {
                self.resources
                    .iter()
                    .filter(|(_, s)| s.kind == kind)
                    .filter(|(id, _)| parents(id).iter().any(|p| frontier.contains(p)))
                    .map(|(id, _)| *id)
                    .collect()
            } else {
                frontier.iter().flat_map(&parents).collect()
            };
            let fresh: Vec<Uuid> = next
                .into_iter()
                .filter(|id| *id != a.id && !found.contains(id))
                .collect();
            if fresh.is_empty() {
                break;
            }
            let mut fresh_unique: Vec<Uuid> = Vec::new();
            for id in fresh {
                if !fresh_unique.contains(&id) {
                    fresh_unique.push(id);
                }
            }
            found.extend(fresh_unique.iter().copied());
            frontier = fresh_unique;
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
        now: TaiTime,
    ) -> Option<(ConnectionId, Vec<Outgoing>)> {
        let instance = self.config.instance;
        let i = self
            .subscriptions
            .iter()
            .position(|s| s.id == subscription)?;
        let mut out = Vec::new();
        self.subscriptions[i].flush(instance, now, true, &mut out);
        let s = &self.subscriptions[i];
        let seen: Vec<(Uuid, Value)> = self
            .resources
            .iter()
            .filter(|(_, r)| r.kind == s.kind)
            .filter_map(|(id, r)| s.sees(&r.data, r.api).map(|v| (*id, v)))
            .collect();
        let connection = ConnectionId(self.next_connection);
        self.next_connection += 1;
        out.push(Outgoing {
            connection,
            text: s.sync(instance, now, seen),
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
    pub fn poll(&mut self, now: TaiTime) -> Vec<Outgoing> {
        self.collect(now);
        let idle = TaiTime::from_duration(self.config.idle_subscription);
        self.subscriptions.retain(|s| {
            s.persist
                || !s.connections.is_empty()
                || now.checked_sub(s.created).is_none_or(|age| age <= idle)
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

    /// When [`poll`](Self::poll) next has something to do, if nothing
    /// else happens: a Node expiring, or Grains held back by a
    /// subscription's `max_update_rate_ms`.
    pub fn next_deadline(&self) -> Option<TaiTime> {
        self.subscriptions
            .iter()
            .filter_map(Subscription::due)
            .chain(self.next_expiry())
            .min()
    }
}
