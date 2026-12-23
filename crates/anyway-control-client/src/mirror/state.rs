// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The object store: adding objects within the limits, removing them with
//! their subtrees, storing values within the byte budget, and watching.

use super::sync::{Retry, Work};
use super::{Change, Mirror, MirrorState, ObjectEntry, PropertyEntry, ValueState};
use crate::{generic, resolve_class, Error};
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{PropertyId, OCA_BLOCK};
use anyway_control_ocp1::Value;
use core::mem::size_of;

/// The bytes the allocator is taken to keep for each heap block beyond the
/// block itself (its bookkeeping and rounding).
const BLOCK_OVERHEAD: usize = 2 * size_of::<usize>();

/// The bytes a heap block of `cap` items of `T` holds: none when nothing
/// is allocated.
fn block<T>(cap: usize) -> usize {
    if cap == 0 || size_of::<T>() == 0 {
        0
    } else {
        cap * size_of::<T>() + BLOCK_OVERHEAD
    }
}

/// The bytes the items of `items` hold: their block, then what each
/// holds on the heap.
fn items_bytes(items: &Vec<Value>) -> usize {
    block::<Value>(items.capacity()) + items.iter().map(held_bytes).sum::<usize>()
}

/// An estimate of the heap bytes `v` holds beyond its own
/// `size_of::<Value>()`: every heap block it owns (each item of a list,
/// struct, grid or map is a whole `Value` in its block, whatever its wire
/// size) plus the allocator's overhead per block. Scalars hold none.
fn held_bytes(v: &Value) -> usize {
    match v {
        Value::Bool(_)
        | Value::U8(_)
        | Value::U16(_)
        | Value::U32(_)
        | Value::U64(_)
        | Value::I8(_)
        | Value::I16(_)
        | Value::I32(_)
        | Value::I64(_)
        | Value::F32(_)
        | Value::F64(_)
        | Value::Enum(_)
        | Value::BitSet(_) => 0,
        Value::String(s) => block::<u8>(s.capacity()),
        Value::Bytes(b) => block::<u8>(b.capacity()),
        Value::Bits(b) => block::<bool>(b.capacity()),
        Value::ClassId(c) => block::<u16>(c.capacity()),
        Value::List(items) | Value::Struct(items) => items_bytes(items),
        Value::Grid(rows) => {
            block::<Vec<Value>>(rows.capacity()) + rows.iter().map(items_bytes).sum::<usize>()
        }
        Value::Map(entries) => {
            block::<(Value, Value)>(entries.capacity())
                + entries
                    .iter()
                    .map(|(k, v)| held_bytes(k) + held_bytes(v))
                    .sum::<usize>()
        }
        Value::Variant(_, inner) => block::<Value>(1) + held_bytes(inner),
    }
}

/// The bytes counted for an entry's value and limits: what they hold on
/// the heap (the `Value`s themselves sit in the entry, which
/// `properties_bytes` counts). Charged when stored and released, the same
/// number, when replaced or dropped.
fn entry_bytes(state: &ValueState, min: &Option<Value>, max: &Option<Value>) -> usize {
    let value = match state {
        ValueState::Current(v) | ValueState::Stale(v) => held_bytes(v),
        ValueState::NotRead | ValueState::Unreadable(_) => 0,
    };
    let limit = |l: &Option<Value>| l.as_ref().map_or(0, held_bytes);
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

/// The bytes an object counts whatever it holds: its entry in the object
/// map with its number, twice over (the map's nodes can be as little as
/// half full), and its place in a list (its owner's members or the
/// managers).
const FIXED_BYTES: usize = 2 * size_of::<(u32, ObjectEntry)>() + size_of::<u32>();

/// The bytes an object with `class_id` and `role` counts before it holds
/// properties; the role, like a label, as the heap block it holds.
fn object_bytes(class_id: &[u16], role: &Option<String>) -> usize {
    FIXED_BYTES + core::mem::size_of_val(class_id) + text_bytes(role)
}

/// The bytes a role or label holds: its heap block, as a string value's
/// is counted. Charged when it is kept and released, the same number, when
/// it is replaced or its object removed.
fn text_bytes(text: &Option<String>) -> usize {
    text.as_ref().map_or(0, |s| block::<u8>(s.capacity()))
}

/// The bytes `n` property entries count, their values apart.
fn properties_bytes(n: usize) -> usize {
    n * size_of::<PropertyEntry>()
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
        let bytes = object_bytes(&class_id, &role);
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
        let has_label = generic::label_property(resolved.class).is_some();
        self.objects.insert(
            ono,
            ObjectEntry {
                ono,
                class_id,
                class: resolved.class,
                exact_class: resolved.exact,
                role,
                label: None,
                owner,
                members: block.then(Vec::new),
                members_read: false,
                watched: false,
                followed: false,
                properties: Vec::new(),
            },
        );
        self.total_bytes += bytes;
        self.tree_changed();
        if read_role {
            self.push(Work::Role(ono));
        }
        // Read once `Live`, after everything else.
        if has_label {
            self.push(Work::Label(ono));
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
        let old = text_bytes(&before);
        let new = text_bytes(&role);
        let total = self.total_bytes - old;
        let over = total.saturating_add(new) > budget;
        if over {
            self.total_bytes = total;
        } else {
            o.role = role;
            self.total_bytes = total + new;
        }
        let changed = o.role != before;
        if changed {
            self.tree_changed();
        }
        if over {
            self.truncate();
        }
        if changed && self.recovery.is_some() {
            self.entry_changed(ono);
        }
    }

    /// Sets the label of `ono` (`None`: refused or not read), within the
    /// byte budget: past it the label is `None` and the mirror truncated.
    /// True when the label changed; the caller announces it.
    pub(super) fn set_label(&mut self, ono: u32, label: Option<String>) -> bool {
        let budget = self.limits.max_total_bytes;
        let Some(o) = self.objects.get_mut(&ono) else {
            return false;
        };
        if o.label == label {
            return false;
        }
        let before = o.label.take();
        let total = self.total_bytes - text_bytes(&before);
        let new = text_bytes(&label);
        let over = total.saturating_add(new) > budget;
        if over {
            self.total_bytes = total;
        } else {
            o.label = label;
            self.total_bytes = total + new;
        }
        let changed = o.label != before;
        if over {
            self.truncate();
        }
        changed
    }

    /// A label the device gave (`None`: refused or too large), by its
    /// read, a notification or a watched read: kept and, when it changed,
    /// announced (`Change::Object` once `Live`).
    pub(super) fn label_known(&mut self, ono: u32, label: Option<String>) {
        if self.set_label(ono, label) {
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
        self.remove_detached(ono);
    }

    /// Removes object `ono` and its subtree, `ono` being already out of
    /// its owner's member list (the caller has replaced that list): the
    /// work is in the size of the subtree, not of the owner's list.
    pub(super) fn remove_detached(&mut self, ono: u32) {
        let mut todo = alloc::vec![ono];
        while let Some(x) = todo.pop() {
            let Some(entry) = self.objects.remove(&x) else {
                continue;
            };
            let bytes = object_bytes(&entry.class_id, &entry.role)
                + text_bytes(&entry.label)
                + properties_bytes(entry.properties.len())
                + entry.properties.iter().map(|p| p.bytes).sum::<usize>();
            self.total_bytes -= bytes;
            self.tree_changed();
            todo.extend(entry.members.into_iter().flatten());
            // Only the root block and the managers have no owner.
            if entry.owner.is_none() && self.managers.contains(&x) {
                self.managers.retain(|&m| m != x);
            }
            self.members_failed.remove(&x);
            self.request_unsubscribe(x);
            self.lapse_over(x);
            self.lock_forget(x);
            self.jobs.claims.remove(&x);
            self.jobs.awaiting.remove(&x);
            self.jobs.retried.remove(&(Retry::Members, x));
            self.jobs.retried.remove(&(Retry::Subscribe, x));
            self.label_forget(x);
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
        let quiet = self.is_quiet(ono);
        let state = match state {
            ValueState::Current(v) if quiet => ValueState::Stale(v),
            other => other,
        };
        let Some(p) = self
            .objects
            .get_mut(&ono)
            .and_then(|o| o.properties.iter_mut().find(|p| p.info.id == id))
        else {
            return;
        };
        let bytes = entry_bytes(&state, &min, &max);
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
        if differs || (self.recovery.is_none() && !self.checking_quietly) {
            self.feed.push(Change::Property { ono, id });
        }
    }

    /// Runs `f`, a slow re-read's answer, with [`Mirror::store`] announcing
    /// only what differs.
    pub(super) fn quietly(&mut self, f: impl FnOnce(&mut Mirror)) {
        self.checking_quietly = true;
        f(self);
        self.checking_quietly = false;
    }

    /// Watches known object `ono`: builds its property entries (within the
    /// byte budget: past it the watch is not taken and the mirror is
    /// truncated), subscribes, and reads every property with a getter once
    /// the device has answered the subscribe, so that no change made after
    /// a read can go unnotified. Of an object already watched, the
    /// subscribe is tried again when the object is not followed, and
    /// otherwise the properties a timeout or a closed connection left
    /// unreadable are read again.
    pub(super) fn watch_known(&mut self, ono: u32) {
        let Some(o) = self.objects.get(&ono) else {
            return;
        };
        if o.watched {
            if !o.followed && !self.subscribed.contains(&ono) {
                self.request_subscribe(ono);
                self.jobs.awaiting.insert(ono);
            } else if !self.jobs.awaiting.contains(&ono) {
                let again: Vec<PropertyId> = o
                    .properties
                    .iter()
                    .filter(|p| {
                        matches!(
                            p.state,
                            ValueState::Unreadable(Error::Timeout | Error::Closed(_))
                        )
                    })
                    .map(|p| p.info.id)
                    .collect();
                for id in again {
                    self.push(Work::Read(ono, id));
                }
            }
            return;
        }
        let infos = generic::properties(o.class);
        let bytes = properties_bytes(infos.len());
        if self.total_bytes.saturating_add(bytes) > self.limits.max_total_bytes {
            self.truncate();
            if self.state == MirrorState::Live {
                self.feed.push(Change::Object(ono));
            }
            return;
        }
        self.total_bytes += bytes;
        let Some(o) = self.objects.get_mut(&ono) else {
            return;
        };
        o.properties = infos
            .into_iter()
            .map(|info| PropertyEntry {
                info,
                state: ValueState::NotRead,
                min: None,
                max: None,
                bytes: 0,
            })
            .collect();
        o.watched = true;
        self.recount_checks();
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

    /// Stops watching known object `ono`: its property entries and values
    /// are dropped, and a non-block is unsubscribed.
    pub(super) fn unwatch_known(&mut self, ono: u32) {
        let Some(o) = self.objects.get_mut(&ono) else {
            return;
        };
        if !o.watched {
            return;
        }
        o.watched = false;
        self.jobs.awaiting.remove(&ono);
        let properties = core::mem::take(&mut o.properties);
        let freed =
            properties_bytes(properties.len()) + properties.iter().map(|p| p.bytes).sum::<usize>();
        let block = o.members.is_some();
        self.total_bytes -= freed;
        self.lock_forget(ono);
        if !block {
            self.lapse_over(ono);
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use anyway_control_model::{oca_switch, OCA_SWITCH};
    use anyway_control_ocp1::encode_value;

    /// A mirror holding one switch, watched.
    fn switch_watched() -> (Mirror, usize, usize) {
        let mut m = Mirror::new(super::super::MirrorLimits::default());
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, Some("S".into())));
        let adopted = m.total_bytes;
        m.watch_known(7);
        let watched = m.total_bytes;
        assert!(watched > adopted);
        (m, adopted, watched)
    }

    fn names(n: usize) -> Value {
        Value::List(
            (0..n)
                .map(|i| Value::String(alloc::format!("{}", i % 10)))
                .collect(),
        )
    }

    fn charged(m: &Mirror) -> usize {
        m.objects[&7]
            .property(oca_switch::PROP_POSITION_NAMES)
            .unwrap()
            .bytes
    }

    #[test]
    fn a_list_of_small_items_is_charged_more_than_its_wire_bytes() {
        let (mut m, _, watched) = switch_watched();
        let v = names(1000);
        let info = OCA_SWITCH
            .property(oca_switch::PROP_POSITION_NAMES)
            .unwrap();
        let mut wire = Vec::new();
        encode_value(&info.ty, &v, &mut wire).unwrap();
        m.store(
            7,
            oca_switch::PROP_POSITION_NAMES,
            ValueState::Current(v),
            None,
            None,
        );
        let c = charged(&m);
        assert_eq!(m.total_bytes, watched + c);
        // Each item holds a whole Value and a heap block, past its 3 wire bytes.
        assert!(
            c >= 1000 * size_of::<Value>(),
            "{c} charged, {} on the wire",
            wire.len()
        );
        assert!(
            c > wire.len() * 4,
            "{c} charged, {} on the wire",
            wire.len()
        );
    }

    #[test]
    fn replacing_and_dropping_values_release_what_was_charged() {
        let (mut m, adopted, watched) = switch_watched();
        let id = oca_switch::PROP_POSITION_NAMES;
        m.store(7, id, ValueState::Current(names(500)), None, None);
        let first = charged(&m);
        m.store(
            7,
            id,
            ValueState::Current(names(20)),
            Some(names(3)),
            Some(names(4)),
        );
        let second = charged(&m);
        assert!(second < first);
        assert_eq!(m.total_bytes, watched + second);
        m.store(7, id, ValueState::Unreadable(Error::Timeout), None, None);
        assert_eq!(charged(&m), 0);
        assert_eq!(m.total_bytes, watched);
        m.store(7, id, ValueState::Current(names(300)), None, None);
        m.unwatch_known(7);
        assert_eq!(m.total_bytes, adopted);
        m.watch_known(7);
        m.store(7, id, ValueState::Current(names(300)), None, None);
        m.remove_object(7);
        assert_eq!(m.total_bytes, 0);
    }

    #[test]
    fn a_value_past_the_budget_is_too_large_and_charges_nothing() {
        let (m0, _, watched) = switch_watched();
        drop(m0);
        let mut m = Mirror::new(super::super::MirrorLimits {
            max_total_bytes: watched + 2000,
            ..super::super::MirrorLimits::default()
        });
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, Some("S".into())));
        m.watch_known(7);
        // 200 items of one byte: about 600 bytes on the wire, far more held.
        m.store(
            7,
            oca_switch::PROP_POSITION_NAMES,
            ValueState::Current(names(200)),
            None,
            None,
        );
        let p = m.objects[&7]
            .property(oca_switch::PROP_POSITION_NAMES)
            .unwrap();
        assert_eq!(p.state, ValueState::Unreadable(Error::TooLarge));
        assert_eq!(m.total_bytes, watched);
        assert!(m.truncated);
    }

    /// A value past the budget in place of one already charged: the old
    /// charge is released, nothing is charged for the new one.
    #[test]
    fn a_value_past_the_budget_releases_the_one_it_replaces() {
        let (m0, _, watched) = switch_watched();
        drop(m0);
        let mut m = Mirror::new(super::super::MirrorLimits {
            max_total_bytes: watched + 2000,
            ..super::super::MirrorLimits::default()
        });
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, Some("S".into())));
        m.watch_known(7);
        let id = oca_switch::PROP_POSITION_NAMES;
        m.store(7, id, ValueState::Current(names(10)), None, None);
        assert!(m.total_bytes > watched, "the small list is charged");
        m.store(7, id, ValueState::Current(names(200)), None, None);
        let p = m.objects[&7].property(id).unwrap();
        assert_eq!(p.state, ValueState::Unreadable(Error::TooLarge));
        assert_eq!(m.total_bytes, watched);
    }

    /// A label is charged as the heap block it holds (more than its
    /// length), and the same released when it is replaced, dropped or its
    /// object removed.
    #[test]
    fn a_label_is_charged_its_heap_block() {
        let mut m = Mirror::new(super::super::MirrorLimits::default());
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, Some("S".into())));
        let adopted = m.total_bytes;
        let label = String::from("Lead vocal");
        let held = block::<u8>(label.capacity());
        assert!(held > label.len());
        assert!(m.set_label(7, Some(label)));
        assert_eq!(m.objects[&7].label.as_deref(), Some("Lead vocal"));
        assert_eq!(m.total_bytes, adopted + held);
        assert!(!m.set_label(7, Some("Lead vocal".into())), "no change");
        let short = String::from("B");
        let short_held = block::<u8>(short.capacity());
        m.set_label(7, Some(short));
        assert_eq!(m.total_bytes, adopted + short_held);
        m.set_label(7, None);
        assert_eq!(m.total_bytes, adopted);
        m.set_label(7, Some("Lead vocal".into()));
        m.remove_object(7);
        assert_eq!(m.total_bytes, 0);
    }

    /// The tree generation moves when an object comes or goes, a role
    /// changes or a block's member list changes; never for a label, a
    /// value, or a list read again unchanged.
    #[test]
    fn the_tree_generation_moves_with_roles_and_members_only() {
        use crate::generic::Member;
        use anyway_control_model::{OCA_BLOCK, ROOT_BLOCK_ONO};
        let mut m = Mirror::new(super::super::MirrorLimits::default());
        let mut last = m.tree_generation();
        let mut moved = |m: &Mirror| {
            let now = m.tree_generation();
            let moved = now != last;
            last = now;
            moved
        };
        assert!(m.adopt(
            ROOT_BLOCK_ONO,
            OCA_BLOCK.class_id.to_vec(),
            None,
            Some("R".into())
        ));
        assert!(moved(&m), "an object added");
        let list = vec![Member {
            ono: 7,
            class_id: OCA_SWITCH.class_id.to_vec(),
        }];
        m.take_members(ROOT_BLOCK_ONO, list.clone());
        assert!(moved(&m), "a member added");
        m.take_members(ROOT_BLOCK_ONO, list);
        assert!(!moved(&m), "the same list read again");
        m.set_role(7, Some("S".into()));
        assert!(moved(&m), "a role known");
        m.set_role(7, Some("S".into()));
        assert!(!moved(&m), "the same role");
        assert!(m.set_label(7, Some("Lead vocal".into())));
        m.label_known(7, Some("Backing".into()));
        assert!(!moved(&m), "a label");
        m.watch_known(7);
        assert!(!moved(&m), "watching");
        m.take_members(ROOT_BLOCK_ONO, Vec::new());
        assert!(moved(&m), "a member gone");
        assert!(m.object(7).is_none());
    }

    /// A block removed forgets the retries kept for it, so a device that
    /// churns block numbers leaves no key behind.
    #[test]
    fn a_removed_block_forgets_its_retries() {
        let mut m = Mirror::new(super::super::MirrorLimits::default());
        assert!(m.adopt(4096, OCA_BLOCK.class_id.to_vec(), None, Some("B".into())));
        m.jobs.retried.insert((Retry::Members, 4096));
        m.jobs.retried.insert((Retry::Subscribe, 4096));
        m.remove_object(4096);
        assert!(m.jobs.retried.is_empty(), "{:?}", m.jobs.retried);
    }

    /// A role is counted as its heap block, the same way as a label.
    #[test]
    fn a_role_is_charged_as_a_label_is() {
        let mut m = Mirror::new(super::super::MirrorLimits::default());
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, None));
        let bare = m.total_bytes;
        let role = String::from("Lead vocal");
        let held = block::<u8>(role.capacity());
        m.set_role(7, Some(role));
        assert_eq!(m.total_bytes, bare + held);
        m.set_label(7, Some("Lead vocal".into()));
        assert_eq!(m.total_bytes, bare + 2 * held);
        m.set_role(7, None);
        assert_eq!(m.total_bytes, bare + held);
        m.remove_object(7);
        assert_eq!(m.total_bytes, 0);
    }

    /// A label past the byte budget is not kept, and the mirror is
    /// truncated.
    #[test]
    fn a_label_past_the_budget_is_not_kept() {
        let mut m = Mirror::new(super::super::MirrorLimits::default());
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, Some("S".into())));
        let adopted = m.total_bytes;
        let mut m = Mirror::new(super::super::MirrorLimits {
            max_total_bytes: adopted + 8,
            ..super::super::MirrorLimits::default()
        });
        assert!(m.adopt(7, OCA_SWITCH.class_id.to_vec(), None, Some("S".into())));
        m.set_label(7, Some("Lead vocal".into()));
        assert_eq!(m.objects[&7].label, None);
        assert_eq!(m.total_bytes, adopted);
        assert!(m.truncated);
    }

    #[test]
    fn held_bytes_counts_nested_heap() {
        assert_eq!(held_bytes(&Value::U32(5)), 0);
        let s = held_bytes(&Value::String("abc".into()));
        assert!(s >= 3);
        let list = Value::List(vec![Value::String("abc".into()); 2]);
        assert!(held_bytes(&list) >= 2 * size_of::<Value>() + 2 * s);
        let variant = Value::Variant(0, alloc::boxed::Box::new(Value::String("abc".into())));
        assert!(held_bytes(&variant) >= size_of::<Value>() + s);
    }
}
