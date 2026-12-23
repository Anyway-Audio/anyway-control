// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Query API subscriptions and their data Grains (IS-04 "Behaviour:
//! Querying", "Subscriptions" and "WebSocket Messages").

use serde::{Serialize, Serializer};
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Map, Value};

use super::query::Query;
use super::version::{view_ref, ApiVersion, ResourceType};
use super::Now;
use crate::id::Uuid;
use crate::tai::TaiTime;
use std::collections::BTreeMap;
use std::sync::Arc;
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
///
/// Each is kept as its JSON text, which takes the bytes it is counted with;
/// as values it would take many times as many.
#[derive(Serialize)]
pub(crate) struct Event {
    #[serde(rename = "path")]
    id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "text")]
    post: Option<Arc<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "text")]
    pre: Option<Arc<RawValue>>,
}

fn text<S: Serializer>(v: &Option<Arc<RawValue>>, s: S) -> Result<S::Ok, S::Error> {
    v.as_deref().serialize(s)
}

impl Event {
    /// A resource that has not changed, for a first Grain.
    pub(crate) fn same(id: Uuid, seen: Arc<RawValue>) -> Event {
        Event {
            id,
            post: Some(seen.clone()),
            pre: Some(seen),
        }
    }

    /// The bytes held.
    fn bytes(&self) -> usize {
        let size = |v: &Option<Arc<RawValue>>| v.as_ref().map_or(0, |v| v.get().len());
        EVENT_PLACES + size(&self.pre) + size(&self.post)
    }
}

/// The memory of a change's places in the tables, beside its texts.
const EVENT_PLACES: usize = 256;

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
    pub(crate) fn sees(&self, data: &Value, held: ApiVersion) -> Option<Arc<RawValue>> {
        let v = view_ref(self.kind, data, held, self.api, self.query.downgrade)?;
        if !self.query.matches(&v) {
            return None;
        }
        // Writing a value as text does not fail.
        to_raw_value(&*v).ok().map(Arc::from)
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
        match self.pending_at.get(&id).copied() {
            Some(i) => {
                let Some(e) = self.pending[i].as_mut() else {
                    return self.pending_bytes;
                };
                self.pending_bytes -= e.bytes();
                e.post = post;
                if e.pre.is_none() && e.post.is_none() {
                    self.pending[i] = None;
                    self.pending_at.remove(&id);
                    self.compact();
                } else {
                    self.pending_bytes += e.bytes();
                }
            }
            None => {
                let e = Event { id, post, pre };
                self.pending_bytes += e.bytes();
                self.pending_at.insert(id, self.pending.len());
                self.pending.push(Some(e));
            }
        }
        self.pending_bytes
    }

    /// Frees the places of changes that cancelled out: all of them when
    /// nothing is pending, and otherwise once they outnumber the changes
    /// held, so that the list is never more than twice what it holds
    /// (and a removal costs a pass only that often).
    fn compact(&mut self) {
        if self.pending_at.is_empty() {
            self.pending.clear();
        } else if self.pending.len() > 2 * self.pending_at.len() {
            self.pending.retain(Option::is_some);
            for (i, e) in self.pending.iter().enumerate() {
                if let Some(e) = e {
                    self.pending_at.insert(e.id, i);
                }
            }
        }
        // A list that was long once does not keep its room for ever.
        if self.pending.capacity() > 64 && self.pending.capacity() > 4 * self.pending.len() {
            self.pending.shrink_to(2 * self.pending.len());
        }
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
        let data: Vec<Event> = self.pending.drain(..).flatten().collect();
        self.last_sent = Some(now.mono);
        let text = self.grain(instance, now.tai, &data);
        for c in &self.connections {
            out.push(Outgoing {
                connection: *c,
                text: text.clone(),
            });
        }
    }

    /// A data Grain (`queryapi-subscriptions-websocket.json`): `source_id`
    /// is the Query API instance, `flow_id` the subscription; the three
    /// timestamps are the same.
    pub(crate) fn grain(&self, instance: Uuid, now: TaiTime, data: &[Event]) -> String {
        #[derive(Serialize)]
        struct Changes<'a> {
            data: &'a [Event],
            topic: String,
            r#type: &'a str,
        }
        #[derive(Serialize)]
        struct Rate {
            denominator: u32,
            numerator: u32,
        }
        #[derive(Serialize)]
        struct Grain<'a> {
            creation_timestamp: TaiTime,
            duration: Rate,
            flow_id: Uuid,
            grain: Changes<'a>,
            grain_type: &'a str,
            origin_timestamp: TaiTime,
            rate: Rate,
            source_id: Uuid,
            sync_timestamp: TaiTime,
        }
        let none = || Rate {
            denominator: 1,
            numerator: 0,
        };
        let grain = Grain {
            creation_timestamp: now,
            duration: none(),
            flow_id: self.id,
            grain: Changes {
                data,
                topic: format!("/{}/", self.kind.plural()),
                r#type: "urn:x-nmos:format:data.event",
            },
            grain_type: "event",
            origin_timestamp: now,
            rate: none(),
            source_id: instance,
            sync_timestamp: now,
        };
        // Text, numbers and maps with text keys: writing them does not fail.
        serde_json::to_string(&grain).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> Uuid {
        format!("5a5a5a5a-0000-4000-8000-{n:012x}").parse().unwrap()
    }

    #[test]
    fn changes_that_cancel_out_leave_nothing_behind() {
        // A subscription whose next Grain is far off, while resources are
        // added and removed: each pair cancels out, and must not leave a
        // place in the list that is freed only at the next Grain.
        let mut s = Subscription::new(
            id(0),
            ApiVersion::V1_3,
            ResourceType::Source,
            u64::MAX / 2,
            true,
            Map::new(),
            Query::default(),
            Duration::ZERO,
        );
        s.connections.push(ConnectionId(1));
        let v = json!({"id": "x", "label": "a source"});
        for n in 1..=10_000 {
            assert!(s.record(id(n), None, Some((&v, ApiVersion::V1_3))) > 0);
            assert_eq!(s.record(id(n), Some((&v, ApiVersion::V1_3)), None), 0);
            assert!(
                s.pending.is_empty(),
                "{} slots after {n} pairs",
                s.pending.len()
            );
        }
        // With one change that stays, the empty places are still bounded:
        // no more of them than changes held, and their order is kept.
        s.record(id(1), None, Some((&v, ApiVersion::V1_3)));
        for n in 2..=10_000 {
            s.record(id(n), None, Some((&v, ApiVersion::V1_3)));
            s.record(id(n), Some((&v, ApiVersion::V1_3)), None);
        }
        s.record(id(20_000), None, Some((&v, ApiVersion::V1_3)));
        assert!(
            s.pending.len() <= 4,
            "{} slots for 2 changes",
            s.pending.len()
        );
        let held: Vec<Uuid> = s.pending.iter().flatten().map(|e| e.id).collect();
        assert_eq!(held, vec![id(1), id(20_000)]);
        for (i, e) in s.pending.iter().enumerate() {
            if let Some(e) = e {
                assert_eq!(s.pending_at[&e.id], i);
            }
        }
        assert_eq!(s.pending_at.len(), 2);
    }
}
