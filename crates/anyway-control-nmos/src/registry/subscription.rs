// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Query API subscriptions and their data Grains (IS-04 "Behaviour:
//! Querying", "Subscriptions" and "WebSocket Messages").

use serde_json::{json, Map, Value};

use super::query::Query;
use super::version::{view, ApiVersion, ResourceType};
use crate::id::Uuid;
use crate::tai::TaiTime;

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
    pub ws_href: String,
    pub query: Query,
    pub created: TaiTime,
    pub connections: Vec<ConnectionId>,
    /// Whether a connection was ever made.
    pub connected_once: bool,
    pending: Vec<Event>,
    last_sent: Option<TaiTime>,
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
        ws_href: String,
        created: TaiTime,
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
            ws_href,
            query,
            created,
            connections: Vec::new(),
            connected_once: false,
            pending: Vec::new(),
            last_sent: None,
        }
    }

    /// The subscription as the Query API of its version shows it (`secure`
    /// from v1.1, `authorization` from v1.3).
    pub(crate) fn json(&self) -> Value {
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("ws_href".into(), json!(self.ws_href));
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
    /// the last `post`.
    pub(crate) fn record(
        &mut self,
        id: Uuid,
        pre: Option<(&Value, ApiVersion)>,
        post: Option<(&Value, ApiVersion)>,
    ) {
        if self.connections.is_empty() {
            return;
        }
        let pre = pre.and_then(|(v, held)| self.sees(v, held));
        let post = post.and_then(|(v, held)| self.sees(v, held));
        if pre.is_none() && post.is_none() {
            return;
        }
        match self.pending.iter().position(|e| e.id == id) {
            Some(i) => {
                self.pending[i].post = post;
                if self.pending[i].pre.is_none() && self.pending[i].post.is_none() {
                    self.pending.remove(i);
                }
            }
            None => self.pending.push(Event { id, pre, post }),
        }
    }

    /// When the pending changes may be sent: now if none was sent before,
    /// else `max_update_rate_ms` after the last Grain.
    pub(crate) fn due(&self) -> Option<TaiTime> {
        if self.pending.is_empty() {
            return None;
        }
        Some(match self.last_sent {
            None => TaiTime::default(),
            Some(last) => last
                .checked_add(TaiTime::from_duration(std::time::Duration::from_millis(
                    self.max_update_rate_ms,
                )))
                .unwrap_or(last),
        })
    }

    /// The Grain of the pending changes, for every connection. `force`:
    /// whatever the rate (before a new connection is given its sync).
    pub(crate) fn flush(
        &mut self,
        instance: Uuid,
        now: TaiTime,
        force: bool,
        out: &mut Vec<Outgoing>,
    ) {
        let Some(due) = self.due() else { return };
        if !force && due > now {
            return;
        }
        let data: Vec<Value> = self
            .pending
            .drain(..)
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
        self.last_sent = Some(now);
        let text = grain(instance, self.id, self.kind, now, data);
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
