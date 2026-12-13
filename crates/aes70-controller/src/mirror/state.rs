//! The object store: adding objects within the limits, removing them with
//! their subtrees, storing values within the byte budget, and watching.

use super::sync::Work;
use super::{Change, Mirror, MirrorState, ObjectEntry, PropertyEntry, ValueState};
use crate::{generic, resolve_class, Error};
use aes70_model::{PropertyId, PropertyInfo, OCA_BLOCK};
use aes70_ocp1::{encode_value, Value};
use alloc::string::String;
use alloc::vec::Vec;

/// The bytes `v` takes on the wire as a value of property `info`, or the
/// size of a `Value` when it does not encode as that type (a limit typed
/// otherwise).
fn value_bytes(info: &PropertyInfo, v: &Value) -> usize {
    let mut bytes = Vec::new();
    match encode_value(&info.ty, v, &mut bytes) {
        Ok(()) => bytes.len(),
        Err(_) => core::mem::size_of::<Value>(),
    }
}

/// The bytes counted for an entry's value and limits.
fn entry_bytes(
    info: &PropertyInfo,
    state: &ValueState,
    min: &Option<Value>,
    max: &Option<Value>,
) -> usize {
    let value = match state {
        ValueState::Current(v) | ValueState::Stale(v) => value_bytes(info, v),
        ValueState::NotRead | ValueState::Unreadable(_) => 0,
    };
    let limit = |l: &Option<Value>| l.as_ref().map_or(0, |v| value_bytes(info, v));
    value + limit(min) + limit(max)
}

/// Whether `new` shows the reader what `old` did: a stale value made
/// current again counts as the same.
fn same_value(old: &ValueState, new: &ValueState) -> bool {
    match (old, new) {
        (ValueState::Stale(a) | ValueState::Current(a), ValueState::Current(b)) => a == b,
        (a, b) => a == b,
    }
}

/// The bytes an object's class ID and role count.
fn object_bytes(class_id: &[u16], role: Option<&str>) -> usize {
    class_id.len() * 2 + role.map_or(0, str::len)
}

impl Mirror {
    /// How deep `owner`'s members sit: 0 for the root block and the
    /// managers (no owner), one more per block above.
    pub(super) fn depth_below(&self, owner: Option<u32>) -> usize {
        let mut depth = 0;
        let mut at = owner;
        while let Some(o) = at {
            depth += 1;
            // Owners form no cycle (an object is added once, under a block
            // already held), so this ends.
            at = self.objects.get(&o).and_then(|e| e.owner);
        }
        depth
    }

    /// Adds object `ono` of class `class_id` under `owner`, with `role` when
    /// it is known already (a manager's name); otherwise its role is read.
    /// A block gets its members read and its changes subscribed to. False,
    /// and `Truncated`, when a limit stops it.
    pub(super) fn adopt(
        &mut self,
        ono: u32,
        class_id: Vec<u16>,
        owner: Option<u32>,
        role: Option<String>,
    ) -> bool {
        let bytes = object_bytes(&class_id, role.as_deref());
        if self.objects.len() >= self.limits.max_objects
            || self.depth_below(owner) > self.limits.max_depth
            || self.total_bytes.saturating_add(bytes) > self.limits.max_total_bytes
        {
            self.truncate();
            return false;
        }
        let resolved = resolve_class(&class_id);
        let block = resolved.class.is_a(&OCA_BLOCK);
        let read_role = role.is_none();
        let properties = generic::properties(resolved.class)
            .into_iter()
            .map(|info| PropertyEntry {
                info,
                state: ValueState::NotRead,
                min: None,
                max: None,
                bytes: 0,
            })
            .collect();
        self.objects.insert(
            ono,
            ObjectEntry {
                ono,
                class_id,
                class: resolved.class,
                exact_class: resolved.exact,
                role,
                owner,
                members: block.then(Vec::new),
                watched: false,
                followed: false,
                properties,
            },
        );
        self.total_bytes += bytes;
        if read_role {
            self.push(Work::Role(ono));
        }
        if block {
            self.push(Work::Members(ono));
            self.request_subscribe(ono);
        }
        if self.announces_objects() {
            self.feed.push(Change::ObjectAdded(ono));
        }
        if self.want_watch.remove(&ono) || self.watch_all {
            self.watch_known(ono);
        }
        true
    }

    /// Sets the role of `ono` (`None`: refused), within the byte budget.
    pub(super) fn set_role(&mut self, ono: u32, role: Option<String>) {
        let budget = self.limits.max_total_bytes;
        let Some(o) = self.objects.get_mut(&ono) else {
            return;
        };
        let before = o.role.take();
        let old = before.as_ref().map_or(0, String::len);
        let new = role.as_ref().map_or(0, String::len);
        let total = self.total_bytes - old;
        let over = total.saturating_add(new) > budget;
        if over {
            self.total_bytes = total;
        } else {
            o.role = role;
            self.total_bytes = total + new;
        }
        let changed = o.role != before;
        if over {
            self.truncate();
        }
        if changed && self.recovery.is_some() {
            self.entry_changed(ono);
        }
    }

    /// Removes object `ono` and, for a block, everything inside it.
    pub(super) fn remove_object(&mut self, ono: u32) {
        let Some(owner) = self.objects.get(&ono).map(|o| o.owner) else {
            return;
        };
        if let Some(members) = owner
            .and_then(|b| self.objects.get_mut(&b))
            .and_then(|b| b.members.as_mut())
        {
            members.retain(|&m| m != ono);
        }
        let mut todo = alloc::vec![ono];
        while let Some(x) = todo.pop() {
            let Some(entry) = self.objects.remove(&x) else {
                continue;
            };
            let bytes = object_bytes(&entry.class_id, entry.role.as_deref())
                + entry.properties.iter().map(|p| p.bytes).sum::<usize>();
            self.total_bytes -= bytes;
            todo.extend(entry.members.into_iter().flatten());
            if self.managers.contains(&x) {
                self.managers.retain(|&m| m != x);
            }
            self.request_unsubscribe(x);
            self.jobs.claims.remove(&x);
            self.jobs.awaiting.remove(&x);
            self.fail_writes_of(x, &Error::UnknownObject);
            if self.announces_objects() {
                self.feed.push(Change::ObjectRemoved(x));
            }
            self.recovery_forget(x);
        }
    }

    /// Stores what is known of property `id` of `ono` and announces it
    /// (during a recovery only when it differs from what was known); past
    /// the byte budget the property is `Unreadable(TooLarge)` and the mirror
    /// truncated.
    pub(super) fn store(
        &mut self,
        ono: u32,
        id: PropertyId,
        state: ValueState,
        min: Option<Value>,
        max: Option<Value>,
    ) {
        let budget = self.limits.max_total_bytes;
        let Some(p) = self
            .objects
            .get_mut(&ono)
            .and_then(|o| o.properties.iter_mut().find(|p| p.info.id == id))
        else {
            return;
        };
        let bytes = entry_bytes(p.info, &state, &min, &max);
        let total = self.total_bytes - p.bytes;
        let over = total.saturating_add(bytes) > budget;
        let (state, min, max, bytes) = if over {
            (ValueState::Unreadable(Error::TooLarge), None, None, 0)
        } else {
            (state, min, max, bytes)
        };
        let differs = !same_value(&p.state, &state) || p.min != min || p.max != max;
        p.state = state;
        p.min = min;
        p.max = max;
        p.bytes = bytes;
        self.total_bytes = total + bytes;
        if over {
            self.truncate();
        }
        if differs || self.recovery.is_none() {
            self.feed.push(Change::Property { ono, id });
        }
    }

    /// Watches known object `ono`: subscribes, and reads every property
    /// with a getter once the device has answered the subscribe, so that no
    /// change made after a read can go unnotified.
    pub(super) fn watch_known(&mut self, ono: u32) {
        let Some(o) = self.objects.get_mut(&ono) else {
            return;
        };
        if o.watched {
            if !o.followed && !self.subscribed.contains(&ono) {
                self.request_subscribe(ono);
                self.jobs.awaiting.insert(ono);
            }
            return;
        }
        o.watched = true;
        self.request_subscribe(ono);
        if self.jobs.confirmed.contains(&ono) {
            self.queue_reads(ono);
        } else {
            self.jobs.awaiting.insert(ono);
        }
    }

    /// Queues a read of every property of watched object `ono` that has a
    /// getter.
    pub(super) fn queue_reads(&mut self, ono: u32) {
        let Some(o) = self.objects.get(&ono).filter(|o| o.watched) else {
            return;
        };
        let ids: Vec<PropertyId> = o
            .properties
            .iter()
            .filter(|p| p.info.getter.is_some())
            .map(|p| p.info.id)
            .collect();
        for id in ids {
            self.push(Work::Read(ono, id));
        }
    }

    /// Stops watching known object `ono`: its values are forgotten, and a
    /// non-block is unsubscribed.
    pub(super) fn unwatch_known(&mut self, ono: u32) {
        let Some(o) = self.objects.get_mut(&ono) else {
            return;
        };
        if !o.watched {
            return;
        }
        o.watched = false;
        self.jobs.awaiting.remove(&ono);
        let mut freed = 0;
        for p in &mut o.properties {
            p.state = ValueState::NotRead;
            p.min = None;
            p.max = None;
            freed += core::mem::take(&mut p.bytes);
        }
        let block = o.members.is_some();
        self.total_bytes -= freed;
        if !block {
            self.request_unsubscribe(ono);
        }
        self.set_followed(ono);
    }

    /// Sets `followed` from what is known: a confirmed subscription, and
    /// the object a block or watched; a change once `Live` is announced.
    pub(super) fn set_followed(&mut self, ono: u32) {
        let confirmed = self.jobs.confirmed.contains(&ono);
        let Some(o) = self.objects.get_mut(&ono) else {
            return;
        };
        let followed = confirmed && (o.members.is_some() || o.watched);
        if o.followed != followed {
            o.followed = followed;
            if self.state == MirrorState::Live {
                self.feed.push(Change::Object(ono));
            }
        }
    }

    /// Queues a subscription to event 1.1 of `ono` unless the mirror holds
    /// or has asked for one.
    pub(super) fn request_subscribe(&mut self, ono: u32) {
        if self.subscribed.insert(ono) {
            self.push(Work::Subscribe(ono));
        }
    }

    /// Queues the removal of the mirror's subscription to `ono`, if any.
    pub(super) fn request_unsubscribe(&mut self, ono: u32) {
        self.jobs.confirmed.remove(&ono);
        if self.subscribed.remove(&ono) {
            self.push(Work::Unsubscribe(ono));
        }
    }
}
