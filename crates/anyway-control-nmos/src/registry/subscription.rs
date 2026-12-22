// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Query API subscriptions and their data Grains (IS-04 "Behaviour:
//! Querying", "Subscriptions" and "WebSocket Messages").

use serde_json::{json, Map, Value};

use super::query::Query;
use super::version::{view, ApiVersion, ResourceType};
use super::{json_len, Now};
use crate::id::Uuid;
use crate::tai::TaiTime;
use std::collections::BTreeMap;
use std::time::Duration;

/// One WebSocket connection to a subscription, numbered by the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionId(pub u64);

/// A WebSocket text message for one connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    /// The connection to send it on.
    pub connection: ConnectionId,
    /// The message: one data Grain, as JSON text.
    pub text: String,
}

/// One change to a resource, as a subscription sees it: `pre` only for a
/// removal, `post` only for an addition, both for a modification.
struct Event {
    id: Uuid,
    /// The bytes of `pre` and `post` as JSON text.
    bytes: usize,
    pre: Option<Value>,
    post: Option<Value>,
}

pub(crate) struct Subscription {
    pub id: Uuid,
    pub api: ApiVersion,
    pub kind: ResourceType,
    pub max_update_rate_ms: u64,
    pub persist: bool,
    pub secure: bool,
    pub authorization: bool,
    pub params: Map<String, Value>,
    pub query: Query,
    /// When it was made, by the monotonic clock.
    pub created: Duration,
    pub connections: Vec<ConnectionId>,
    /// Whether a connection was ever made.
    pub connected_once: bool,
    /// The changes waiting, in the order they were first made; a slot is
    /// emptied when its changes cancel out.
    pending: Vec<Option<Event>>,
    /// Where each resource's change is in `pending`.
    pending_at: BTreeMap<Uuid, usize>,
    /// The bytes of what is pending.
    pending_bytes: usize,
    /// When the last Grain of changes went, by the monotonic clock.
    last_sent: Option<Duration>,
}

impl Subscription {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: Uuid,
        api: ApiVersion,
        kind: ResourceType,
        max_update_rate_ms: u64,
        persist: bool,
        params: Map<String, Value>,
        query: Query,
        created: Duration,
    ) -> Subscription {
        Subscription {
            id,
            api,
            kind,
            max_update_rate_ms,
            persist,
            secure: false,
            authorization: false,
            params,
            query,
            created,
            connections: Vec::new(),
            connected_once: false,
            pending: Vec::new(),
            pending_at: BTreeMap::new(),
            pending_bytes: 0,
            last_sent: None,
        }
    }

    /// The subscription as the Query API of its version shows it (`secure`
    /// from v1.1, `authorization` from v1.3) to a client that reached the
    /// API at `host` (`host[:port]`): the `ws_href` is at the address the
    /// asker itself used, never at one another client gave.
    pub(crate) fn json(&self, host: &str) -> Value {
        let ws_href = format!(
            "ws://{host}/x-nmos/query/{}/subscriptions/{}/ws",
            self.api, self.id
        );
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("ws_href".into(), json!(ws_href));
        o.insert("max_update_rate_ms".into(), json!(self.max_update_rate_ms));
        o.insert("persist".into(), json!(self.persist));
        if self.api >= ApiVersion::V1_1 {
            o.insert("secure".into(), json!(self.secure));
        }
        o.insert(
            "resource_path".into(),
            json!(format!("/{}", self.kind.plural())),
        );
        o.insert("params".into(), Value::Object(self.params.clone()));
        if self.api >= ApiVersion::V1_3 {
            o.insert("authorization".into(), json!(self.authorization));
        }
        Value::Object(o)
    }

    /// A resource as this subscription sees it, if it does.
    pub(crate) fn sees(&self, data: &Value, held: ApiVersion) -> Option<Value> {
        view(self.kind, data, held, self.api, self.query.downgrade)
            .filter(|v| self.query.matches(v))
    }

    /// Notes a change to a resource of this subscription's kind. Changes
    /// to one resource between two Grains are merged: the first `pre` and
    /// the last `post`. Returns the bytes now pending.
    pub(crate) fn record(
        &mut self,
        id: Uuid,
        pre: Option<(&Value, ApiVersion)>,
        post: Option<(&Value, ApiVersion)>,
    ) -> usize {
        if self.connections.is_empty() {
            return 0;
        }
        let pre = pre.and_then(|(v, held)| self.sees(v, held));
        let post = post.and_then(|(v, held)| self.sees(v, held));
        if pre.is_none() && post.is_none() {
            return self.pending_bytes;
        }
        let size = |v: &Option<Value>| v.as_ref().map_or(0, json_len);
        match self.pending_at.get(&id).copied() {
            Some(i) => {
                let Some(e) = self.pending[i].as_mut() else {
                    return self.pending_bytes;
                };
                self.pending_bytes -= e.bytes;
                e.post = post;
                e.bytes = size(&e.pre) + size(&e.post);
                self.pending_bytes += e.bytes;
                if e.pre.is_none() && e.post.is_none() {
                    self.pending[i] = None;
                    self.pending_at.remove(&id);
                }
            }
            None => {
                let bytes = size(&pre) + size(&post);
                self.pending_bytes += bytes;
                self.pending_at.insert(id, self.pending.len());
                self.pending.push(Some(Event {
                    id,
                    bytes,
                    pre,
                    post,
                }));
            }
        }
        self.pending_bytes
    }

    /// Drops what is pending and the connections (the registry closes
    /// them): the changes waiting were more than may be held.
    pub(crate) fn overflow(&mut self) -> Vec<ConnectionId> {
        self.pending.clear();
        self.pending_at.clear();
        self.pending_bytes = 0;
        std::mem::take(&mut self.connections)
    }

    /// When the pending changes may be sent, by the monotonic clock: at
    /// once if none was sent before, else `max_update_rate_ms` after the
    /// last Grain.
    pub(crate) fn due(&self) -> Option<Duration> {
        if self.pending_at.is_empty() {
            return None;
        }
        Some(match self.last_sent {
            None => Duration::ZERO,
            Some(last) => last.saturating_add(Duration::from_millis(self.max_update_rate_ms)),
        })
    }

    /// The Grain of the pending changes, for every connection. `force`:
    /// whatever the rate (before a new connection is given its sync).
    pub(crate) fn flush(&mut self, instance: Uuid, now: Now, force: bool, out: &mut Vec<Outgoing>) {
        let Some(due) = self.due() else { return };
        if !force && due > now.mono {
            return;
        }
        self.pending_bytes = 0;
        self.pending_at.clear();
        let data: Vec<Value> = self
            .pending
            .drain(..)
            .flatten()
            .map(|e| {
                let mut o = Map::new();
                o.insert("path".into(), json!(e.id));
                if let Some(pre) = e.pre {
                    o.insert("pre".into(), pre);
                }
                if let Some(post) = e.post {
                    o.insert("post".into(), post);
                }
                Value::Object(o)
            })
            .collect();
        self.last_sent = Some(now.mono);
        let text = grain(instance, self.id, self.kind, now.tai, data);
        for c in &self.connections {
            out.push(Outgoing {
                connection: *c,
                text: text.clone(),
            });
        }
    }

    /// The first Grain of a connection: every resource given, as an
    /// unchanged (sync) event.
    pub(crate) fn sync(&self, instance: Uuid, now: TaiTime, seen: Vec<(Uuid, Value)>) -> String {
        let data = seen
            .into_iter()
            .map(|(id, v)| json!({"path": id, "pre": v, "post": v}))
            .collect();
        grain(instance, self.id, self.kind, now, data)
    }
}

/// A data Grain (`queryapi-subscriptions-websocket.json`): `source_id` is
/// the Query API instance, `flow_id` the subscription; the three
/// timestamps are the same.
fn grain(
    instance: Uuid,
    subscription: Uuid,
    kind: ResourceType,
    now: TaiTime,
    data: Vec<Value>,
) -> String {
    json!({
        "grain_type": "event",
        "source_id": instance,
        "flow_id": subscription,
        "origin_timestamp": now,
        "sync_timestamp": now,
        "creation_timestamp": now,
        "rate": {"numerator": 0, "denominator": 1},
        "duration": {"numerator": 0, "denominator": 1},
        "grain": {
            "type": "urn:x-nmos:format:data.event",
            "topic": format!("/{}/", kind.plural()),
            "data": data,
        },
    })
    .to_string()
}
