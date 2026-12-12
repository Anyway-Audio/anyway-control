//! The subscription table, and delivering raised events to it as
//! notifications.

use crate::session::{QueueError, Session};
use crate::{RaisedEvent, SessionId};
use aes70_model::{oca_root, EventId, MethodId, OcaStatus, PropertyId};
use aes70_ocp1::{Decode, Notification1, Notification2, Pdu, Reader};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

/// The longest subscriber context an old-style subscription may carry.
pub(crate) const MAX_CONTEXT_LEN: u16 = 255;

/// An old-style notification's parameters: the context and the event.
/// Provisional.
const OLD_STYLE_PARAM_COUNT: u8 = 2;

/// How a subscription's notifications are sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    /// New style: PDU type 5.
    New,
    /// Old style: PDU type 2, addressed to the subscriber's method `method`
    /// of object `target`, carrying `context`.
    Old {
        target: u32,
        method: MethodId,
        context: Vec<u8>,
    },
}

/// One subscription of a session.
#[derive(Clone, Debug)]
pub(crate) struct Subscription {
    pub(crate) emitter: u32,
    pub(crate) event: EventId,
    /// For a property-change subscription: only changes of this property.
    pub(crate) property: Option<PropertyId>,
    pub(crate) style: Style,
}

/// A subscription as the table holds it, under its (emitter, event).
#[derive(Clone, Debug)]
struct Entry {
    session: SessionId,
    property: Option<PropertyId>,
    style: Style,
}

impl Entry {
    /// Whether `self` and `other` are the same subscription: an old-style
    /// one is told apart by its subscriber method, not its context.
    fn same(&self, other: &Entry) -> bool {
        let style = match (&self.style, &other.style) {
            (Style::New, Style::New) => true,
            (
                Style::Old { target, method, .. },
                Style::Old {
                    target: t,
                    method: m,
                    ..
                },
            ) => target == t && method == m,
            _ => false,
        };
        style && self.session == other.session && self.property == other.property
    }
}

/// Every session's subscriptions, indexed by what they listen to.
#[derive(Debug)]
pub(crate) struct Subscriptions {
    by_event: BTreeMap<(u32, EventId), Vec<Entry>>,
    counts: BTreeMap<SessionId, usize>,
    disabled: BTreeSet<SessionId>,
    max_per_session: usize,
}

impl Subscriptions {
    /// An empty table allowing `max_per_session` subscriptions a session.
    pub(crate) fn new(max_per_session: usize) -> Subscriptions {
        Subscriptions {
            by_event: BTreeMap::new(),
            counts: BTreeMap::new(),
            disabled: BTreeSet::new(),
            max_per_session,
        }
    }

    /// Adds `sub` for `session`: `Ok(true)` when it is new, `Ok(false)`
    /// when the session held it already (an old-style one then takes the new
    /// context), `BufferOverflow` when the session holds its limit.
    pub(crate) fn add(&mut self, session: SessionId, sub: Subscription) -> Result<bool, OcaStatus> {
        let entry = Entry {
            session,
            property: sub.property,
            style: sub.style,
        };
        let count = self.counts.get(&session).copied().unwrap_or(0);
        let list = self.by_event.entry((sub.emitter, sub.event)).or_default();
        if let Some(held) = list.iter_mut().find(|e| e.same(&entry)) {
            held.style = entry.style;
            return Ok(false);
        }
        if count >= self.max_per_session {
            if list.is_empty() {
                self.by_event.remove(&(sub.emitter, sub.event));
            }
            return Err(OcaStatus::BufferOverflow);
        }
        list.push(entry);
        self.counts.insert(session, count.saturating_add(1));
        Ok(true)
    }

    /// Removes `sub` from `session`, when it holds it.
    pub(crate) fn remove(&mut self, session: SessionId, sub: &Subscription) {
        let key = (sub.emitter, sub.event);
        let gone = Entry {
            session,
            property: sub.property,
            style: sub.style.clone(),
        };
        let Some(list) = self.by_event.get_mut(&key) else {
            return;
        };
        let before = list.len();
        list.retain(|e| !e.same(&gone));
        let removed = before.saturating_sub(list.len());
        if list.is_empty() {
            self.by_event.remove(&key);
        }
        if removed > 0 {
            self.uncount(session, removed);
        }
    }

    /// Turns notifications to `session` on or off.
    pub(crate) fn set_enabled(&mut self, session: SessionId, enabled: bool) {
        if enabled {
            self.disabled.remove(&session);
        } else {
            self.disabled.insert(session);
        }
    }

    /// Forgets everything `session` held.
    pub(crate) fn remove_session(&mut self, session: SessionId) {
        self.disabled.remove(&session);
        if self.counts.remove(&session).is_none() {
            return;
        }
        self.by_event.retain(|_, list| {
            list.retain(|e| e.session != session);
            !list.is_empty()
        });
    }

    fn uncount(&mut self, session: SessionId, removed: usize) {
        let left = self
            .counts
            .get(&session)
            .copied()
            .unwrap_or(0)
            .saturating_sub(removed);
        if left == 0 {
            self.counts.remove(&session);
        } else {
            self.counts.insert(session, left);
        }
    }

    /// Queues a notification of each of `events`, in order, for every
    /// matching subscription of a session with notifications on. Returns the
    /// sessions whose queue would pass `max_queued_bytes` (to be closed;
    /// nothing more is queued for them) and the number of notifications that
    /// did not encode.
    pub(crate) fn deliver(
        &self,
        events: &[RaisedEvent],
        sessions: &mut BTreeMap<SessionId, Session>,
        max_queued_bytes: usize,
    ) -> (Vec<SessionId>, u32) {
        let mut full = Vec::new();
        let mut dropped: u32 = 0;
        for raised in events {
            let Some(list) = self.by_event.get(&(raised.emitter, raised.event)) else {
                continue;
            };
            let changed = changed_property(raised);
            for entry in list {
                if self.disabled.contains(&entry.session) || full.contains(&entry.session) {
                    continue;
                }
                if entry.property.is_some() && entry.property != changed {
                    continue;
                }
                let Some(session) = sessions.get_mut(&entry.session) else {
                    continue;
                };
                match session.queue(&notification(raised, &entry.style), max_queued_bytes) {
                    Ok(()) => {}
                    Err(QueueError::Full) => full.push(entry.session),
                    Err(QueueError::Encode) => dropped = dropped.saturating_add(1),
                }
            }
        }
        (full, dropped)
    }
}

/// The property a `PropertyChanged` event is about; `None` for any other
/// event, or data too short to name one.
fn changed_property(raised: &RaisedEvent) -> Option<PropertyId> {
    if raised.event != oca_root::EVENT_PROPERTY_CHANGED {
        return None;
    }
    PropertyId::decode(&mut Reader::new(&raised.data)).ok()
}

/// The one-message notification PDU of `raised` in `style`.
fn notification<'a>(raised: &'a RaisedEvent, style: &'a Style) -> Pdu<'a> {
    match style {
        Style::New => Pdu::Notifications2(alloc::vec![Notification2 {
            emitter: raised.emitter,
            event: raised.event,
            exception: false,
            data: &raised.data,
        }]),
        Style::Old {
            target,
            method,
            context,
        } => Pdu::Notifications1(alloc::vec![Notification1 {
            target: *target,
            method: *method,
            param_count: OLD_STYLE_PARAM_COUNT,
            context,
            emitter: raised.emitter,
            event: raised.event,
            data: &raised.data,
        }]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(emitter: u32, style: Style) -> Subscription {
        Subscription {
            emitter,
            event: oca_root::EVENT_PROPERTY_CHANGED,
            property: None,
            style,
        }
    }

    #[test]
    fn remove_session_forgets_everything() {
        let (a, b) = (SessionId(1), SessionId(2));
        let mut t = Subscriptions::new(2);
        t.add(a, sub(10, Style::New)).unwrap();
        t.add(a, sub(11, Style::New)).unwrap();
        t.add(b, sub(10, Style::New)).unwrap();
        t.set_enabled(a, false);
        t.remove_session(a);
        assert!(!t.counts.contains_key(&a) && !t.disabled.contains(&a));
        assert_eq!(t.by_event.len(), 1, "only b's subscription to 10 is left");
        assert_eq!(t.counts.get(&b), Some(&1));
        // a starts again from nothing: its limit is free.
        t.add(a, sub(12, Style::New)).unwrap();
        t.add(a, sub(13, Style::New)).unwrap();
        assert_eq!(
            t.add(a, sub(14, Style::New)),
            Err(OcaStatus::BufferOverflow)
        );
        assert_eq!(t.by_event.len(), 3, "a refused add leaves no empty list");
    }

    #[test]
    fn remove_frees_the_count() {
        let a = SessionId(1);
        let old = |context: Vec<u8>| Style::Old {
            target: 55,
            method: MethodId { level: 1, index: 1 },
            context,
        };
        let mut t = Subscriptions::new(1);
        assert_eq!(t.add(a, sub(10, old(alloc::vec![1]))), Ok(true));
        assert_eq!(t.add(a, sub(10, old(alloc::vec![2]))), Ok(false));
        t.remove(a, &sub(10, old(Vec::new())));
        assert!(t.by_event.is_empty() && t.counts.is_empty());
        assert_eq!(t.add(a, sub(11, Style::New)), Ok(true));
    }
}
