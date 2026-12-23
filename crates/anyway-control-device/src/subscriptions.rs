// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The subscription table, and delivering raised events to it as
//! notifications.

use crate::locks::{Locks, Readers};
use crate::session::{QueueError, Session};
use crate::{RaisedEvent, SessionId};
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use anyway_control_model::{object_numbers, oca_root, EventId, MethodId, OcaStatus, PropertyId};
use anyway_control_ocp1::{encode_pdu, Decode, Notification1, Notification2, Pdu, Reader};
use core::cmp::Ordering;
use core::net::SocketAddr;

/// The largest datagram a Lightweight notification may take: the most
/// UDP carries over IPv4. A notification that encodes longer is dropped
/// and counted. Provisional.
pub(crate) const MAX_DATAGRAM_LEN: usize = 65_507;

/// One Lightweight notification to send (AES70-3-2024 8.4.3.1.3,
/// 8.4.3.4.3): a whole OCP.1 PDU, to go as one UDP datagram to `to`,
/// outside every session's queue. Taken with
/// [`Device::take_datagrams`](crate::Device::take_datagrams).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Datagram {
    /// The session whose subscription it is.
    pub session: SessionId,
    /// Where it goes: the address the subscription gave, or the
    /// subscriber's own address when it gave none.
    pub to: SocketAddr,
    /// The PDU, sync byte first.
    pub bytes: Vec<u8>,
}

/// A Lightweight destination's address and port, from the
/// `OcaNetworkAddress` blob holding an `Ocp1IPNetworkAddress`
/// (AES70-3-2024 8.1.1): the address, an `OcaString` (the model makes
/// `OcaIP4Address` and `OcaIP6Address` strings), then the port, an
/// `OcaUint16`, and nothing after. `Some((None, port))` for the null
/// string, which means the subscriber (8.4.3.1.3); `None` when the blob
/// does not decode or the address is not an IPv4 or IPv6 address in
/// text form.
pub(crate) fn decode_destination(blob: &[u8]) -> Option<(Option<core::net::IpAddr>, u16)> {
    let mut r = Reader::new(blob);
    let address = alloc::string::String::decode(&mut r).ok()?;
    let port = u16::decode(&mut r).ok()?;
    if r.remaining() != 0 {
        return None;
    }
    if address.is_empty() {
        return Some((None, port));
    }
    // An IPv6 address may come in brackets, as in a URL.
    let bare = address
        .strip_prefix('[')
        .and_then(|a| a.strip_suffix(']'))
        .unwrap_or(&address);
    let ip: core::net::IpAddr = bare.parse().ok()?;
    if ip.is_unspecified() {
        return None;
    }
    Some((Some(ip), port))
}

/// Where a subscription's notifications go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Normal mode: over the subscribing session.
    Session,
    /// Lightweight mode: as UDP datagrams to this address.
    Datagram(SocketAddr),
}

/// What a holder keeps: the old-style context (empty for the new style)
/// and where its notifications go.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    context: Vec<u8>,
    delivery: Delivery,
}

/// The longest subscriber context an old-style subscription may carry:
/// the model (OcaSubscriptionManager, AddSubscription and
/// AddPropertyChangeSubscription) allows none or at most four bytes.
pub(crate) const MAX_CONTEXT_LEN: u16 = 4;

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
    pub(crate) delivery: Delivery,
}

/// What a subscription is filed under: emitter, event and, for a
/// property-change subscription, the property it is filtered to.
type Key = (u32, EventId, Option<PropertyId>);

/// The key of `sub`.
fn key_of(sub: &Subscription) -> Key {
    (sub.emitter, sub.event, sub.property)
}

/// What tells subscriptions under one key apart: the session, and the
/// style, an old-style one by its subscriber method (not its context).
/// Ordered by session first, so that one session's holders are together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Holder {
    session: SessionId,
    /// `None`: new style; `Some((target, method))`: old style.
    subscriber: Option<(u32, MethodId)>,
}

impl Holder {
    fn of(session: SessionId, sub: &Subscription) -> (Holder, Held) {
        let (subscriber, context) = match &sub.style {
            Style::New => (None, Vec::new()),
            Style::Old {
                target,
                method,
                context,
            } => (Some((*target, *method)), context.clone()),
        };
        (
            Holder {
                session,
                subscriber,
            },
            Held {
                context,
                delivery: sub.delivery,
            },
        )
    }

    /// The first holder `session` can have.
    fn first_of(session: SessionId) -> Holder {
        Holder {
            session,
            subscriber: None,
        }
    }
}

impl Ord for Holder {
    fn cmp(&self, other: &Holder) -> Ordering {
        #[cfg(test)]
        tests::count_comparison();
        (self.session, self.subscriber).cmp(&(other.session, other.subscriber))
    }
}

impl PartialOrd for Holder {
    fn partial_cmp(&self, other: &Holder) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Every session's subscriptions: per key (emitter, event, property
/// filter), the holders and the context of each (empty for the new style)
/// and where its notifications go.
/// Finding, adding and removing a subscription are lookups, never scans;
/// delivering an event looks up its key without a filter and, for a
/// property change, its key with the property changed.
#[derive(Debug)]
pub(crate) struct Subscriptions {
    by_key: BTreeMap<Key, BTreeMap<Holder, Held>>,
    counts: BTreeMap<SessionId, usize>,
    /// Lightweight notifications waiting to be sent, oldest first.
    datagrams: VecDeque<Datagram>,
    /// The bytes `datagrams` hold.
    datagram_bytes: usize,
    /// Whether the transport sends datagrams: Lightweight subscriptions
    /// are refused without.
    lightweight: bool,
    /// Lightweight notifications dropped: the waiting ones held their
    /// limit, or one would not fit in a datagram.
    dropped_datagrams: u64,
    /// The session that turned notifications off, while they are off.
    disabler: Option<SessionId>,
    /// The objects that raised events while they were off.
    changed: BTreeSet<u32>,
    /// The last change of each property that a LockNoReadWrite kept from
    /// some session, to be sent when the lock lets it read again.
    withheld: BTreeMap<(u32, PropertyId), Withheld>,
    withheld_bytes: usize,
    max_per_session: usize,
}

/// A property change kept from the sessions a lock did not let read.
#[derive(Debug)]
struct Withheld {
    event: RaisedEvent,
    /// The one session that was sent it (the lockholder), if any.
    seen: Option<SessionId>,
}

/// The most bytes of withheld property changes kept, and the most of them.
/// Past either the change is not kept (and one kept for that property is
/// dropped, never left to be sent as if it were the latest): the
/// controllers then learn the value by reading.
const WITHHELD_MAX_BYTES: usize = 64 * 1024;
const WITHHELD_MAX: usize = 1024;

/// Which of an event's subscribers it is queued for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    All,
    Only(SessionId),
    Except(Option<SessionId>),
}

impl Subscriptions {
    /// An empty table allowing `max_per_session` subscriptions a session.
    pub(crate) fn new(max_per_session: usize) -> Subscriptions {
        Subscriptions {
            by_key: BTreeMap::new(),
            counts: BTreeMap::new(),
            disabler: None,
            changed: BTreeSet::new(),
            withheld: BTreeMap::new(),
            withheld_bytes: 0,
            max_per_session,
            datagrams: VecDeque::new(),
            datagram_bytes: 0,
            lightweight: false,
            dropped_datagrams: 0,
        }
    }

    /// Whether Lightweight subscriptions are taken (the transport sends
    /// datagrams).
    pub(crate) fn lightweight(&self) -> bool {
        self.lightweight
    }

    /// Takes Lightweight subscriptions from now on, or not; turned off,
    /// those held stay, and their notifications are still made.
    pub(crate) fn set_lightweight(&mut self, on: bool) {
        self.lightweight = on;
    }

    /// Moves the waiting Lightweight notifications, oldest first, to the
    /// end of `out`.
    pub(crate) fn take_datagrams(&mut self, out: &mut Vec<Datagram>) {
        out.extend(self.datagrams.drain(..));
        self.datagram_bytes = 0;
    }

    /// Lightweight notifications dropped so far.
    pub(crate) fn dropped_datagrams(&self) -> u64 {
        self.dropped_datagrams
    }

    /// Adds `sub` for `session`: `Ok(true)` when it is new, `Ok(false)`
    /// when the session held it already (it then takes the new context and
    /// delivery), `BufferOverflow` when the session holds its limit.
    pub(crate) fn add(&mut self, session: SessionId, sub: Subscription) -> Result<bool, OcaStatus> {
        let key = key_of(&sub);
        let (holder, context) = Holder::of(session, &sub);
        if let Some(held) = self
            .by_key
            .get_mut(&key)
            .and_then(|holders| holders.get_mut(&holder))
        {
            *held = context;
            return Ok(false);
        }
        let count = self.counts.get(&session).copied().unwrap_or(0);
        if count >= self.max_per_session {
            return Err(OcaStatus::BufferOverflow);
        }
        self.by_key.entry(key).or_default().insert(holder, context);
        self.counts.insert(session, count.saturating_add(1));
        Ok(true)
    }

    /// Removes `sub` from `session`, when it holds it.
    pub(crate) fn remove(&mut self, session: SessionId, sub: &Subscription) {
        let key = key_of(sub);
        let (holder, _) = Holder::of(session, sub);
        let Some(holders) = self.by_key.get_mut(&key) else {
            return;
        };
        if holders.remove(&holder).is_none() {
            return;
        }
        if holders.is_empty() {
            self.by_key.remove(&key);
        }
        match self.counts.get(&session).copied().unwrap_or(0) {
            0 | 1 => self.counts.remove(&session),
            n => self.counts.insert(session, n - 1),
        };
    }

    /// Turns notifications off for every subscriber, on behalf of
    /// `session`; whether they were on. The manager's own events still go
    /// out.
    pub(crate) fn disable(&mut self, session: SessionId) -> bool {
        if self.disabler.is_some() {
            return false;
        }
        self.disabler = Some(session);
        self.changed.clear();
        true
    }

    /// Turns notifications back on; the objects that raised events while
    /// they were off, ascending, or `None` when they were on.
    pub(crate) fn enable(&mut self) -> Option<Vec<u32>> {
        self.disabler.take()?;
        Some(core::mem::take(&mut self.changed).into_iter().collect())
    }

    /// The session that turned notifications off, if they are off.
    pub(crate) fn disabler(&self) -> Option<SessionId> {
        self.disabler
    }

    /// Whether an event of `emitter` is held back: notifications are off
    /// and it is not the subscription manager's own.
    fn held_back(&self, emitter: u32) -> bool {
        self.disabler.is_some() && emitter != object_numbers::SUBSCRIPTION_MANAGER
    }

    /// How many subscriptions `session` holds.
    #[cfg(feature = "test-support")]
    pub(crate) fn held(&self, session: SessionId) -> usize {
        self.counts.get(&session).copied().unwrap_or(0)
    }

    /// Forgets everything `session` held (one pass over the table, once per
    /// closed session), and announces the end of each new-style
    /// subscription with an Exception notification (AES70-3-2024 6.2.4.7;
    /// AES70-1-2024 9.2.3) wherever one can still be delivered:
    ///
    /// - a Lightweight subscription's goes as a datagram to its
    ///   destination, however the session ended;
    /// - a Normal one's is returned, as whole PDUs for the session's
    ///   stream, when `last_words` is set: the device ended the session
    ///   itself, so its transport may still carry them. Otherwise the
    ///   session is gone and nothing is returned.
    ///
    /// Several subscriptions to one event (property filters) are announced
    /// once. An old-style subscription has no Exception form (AES70-3-2024
    /// Annex C) and ends unannounced. `limit` bounds the datagrams
    /// waiting, as in [`Subscriptions::deliver`], and the bytes returned.
    pub(crate) fn remove_session(
        &mut self,
        session: SessionId,
        last_words: bool,
        limit: usize,
    ) -> Vec<u8> {
        if self.counts.remove(&session).is_none() {
            return Vec::new();
        }
        let mut stream: Vec<(u32, EventId)> = Vec::new();
        let mut datagram: BTreeMap<SocketAddr, Vec<(u32, EventId)>> = BTreeMap::new();
        self.by_key.retain(|&(emitter, event, _), holders| {
            holders.retain(|h, held| {
                if h.session != session {
                    return true;
                }
                if h.subscriber.is_none() {
                    // Keys come in order, so the filters of one event are
                    // next to each other.
                    let ended = match held.delivery {
                        Delivery::Session => &mut stream,
                        Delivery::Datagram(to) => datagram.entry(to).or_default(),
                    };
                    if ended.last() != Some(&(emitter, event)) {
                        ended.push((emitter, event));
                    }
                }
                false
            });
            !holders.is_empty()
        });
        let mut outbox = Outbox {
            datagrams: core::mem::take(&mut self.datagrams),
            bytes: self.datagram_bytes,
            limit,
            dropped: 0,
        };
        for (to, ended) in &datagram {
            for chunk in ended.chunks(EXCEPTIONS_PER_PDU) {
                outbox.push(session, *to, &exceptions(chunk));
            }
        }
        self.datagrams = outbox.datagrams;
        self.datagram_bytes = outbox.bytes;
        self.dropped_datagrams = self.dropped_datagrams.saturating_add(outbox.dropped);
        let mut bytes = Vec::new();
        if last_words {
            for chunk in stream.chunks(EXCEPTIONS_PER_PDU) {
                let start = bytes.len();
                if encode_pdu(&exceptions(chunk), &mut bytes).is_err() || bytes.len() > limit {
                    bytes.truncate(start);
                    break;
                }
            }
        }
        bytes
    }

    /// Whether any subscription, of any session, matches an event
    /// `event` of `emitter` with data `data`, or a lock withheld an earlier
    /// change of the same property (three lookups).
    pub(crate) fn wants(&self, emitter: u32, event: EventId, data: &[u8]) -> bool {
        self.held_back(emitter)
            || self.by_key.contains_key(&(emitter, event, None))
            || changed_property(event, data).is_some_and(|p| {
                self.by_key.contains_key(&(emitter, event, Some(p)))
                    || self.withheld.contains_key(&(emitter, p))
            })
    }

    /// Whether a change of property `property` of `emitter` must be
    /// raised: a subscription matches it, or a lock withheld an earlier
    /// change of it, which this one replaces even when nobody is subscribed
    /// now (three lookups).
    pub(crate) fn wants_change(&self, emitter: u32, property: PropertyId) -> bool {
        let event = oca_root::EVENT_PROPERTY_CHANGED;
        self.held_back(emitter)
            || self.by_key.contains_key(&(emitter, event, None))
            || self.by_key.contains_key(&(emitter, event, Some(property)))
            || self.withheld.contains_key(&(emitter, property))
    }

    /// Property `property` of `emitter` changed and the change could not
    /// be raised (its value did not encode): what a lock withheld of it is
    /// no longer its latest change.
    pub(crate) fn change_lost(&mut self, emitter: u32, property: PropertyId) {
        self.forget_withheld((emitter, property));
    }

    /// Whether any session holds a subscription to any event of `emitter`
    /// (one lookup).
    pub(crate) fn any_of(&self, emitter: u32) -> bool {
        let first = EventId { level: 0, index: 0 };
        self.by_key
            .range((emitter, first, None)..)
            .next()
            .is_some_and(|((e, _, _), _)| *e == emitter)
    }

    /// Whether event `event` of `emitter`, raised now, would be sent to
    /// anybody: a subscription matches it, and notifications are on.
    pub(crate) fn would_tell(&self, emitter: u32, event: EventId) -> bool {
        !self.held_back(emitter) && self.by_key.contains_key(&(emitter, event, None))
    }

    /// Queues a notification of each of `events`, in order, for every
    /// matching subscription, unless notifications are off (then the emitter
    /// is only noted for `enable`). Returns the
    /// sessions whose queue would pass `max_queued_bytes` (to be closed;
    /// nothing more is queued for them) and the number of notifications that
    /// did not encode.
    pub(crate) fn deliver(
        &mut self,
        events: &[RaisedEvent],
        sessions: &mut BTreeMap<SessionId, Session>,
        locks: &Locks,
        max_queued_bytes: usize,
        now: u64,
    ) -> (Vec<SessionId>, u32) {
        let mut outbox = Outbox {
            datagrams: core::mem::take(&mut self.datagrams),
            bytes: self.datagram_bytes,
            limit: max_queued_bytes,
            dropped: 0,
        };
        let mut full = BTreeSet::new();
        let mut dropped: u32 = 0;
        let mut lock_changed = false;
        for raised in events {
            if self.held_back(raised.emitter) {
                // Notifications are off: the event is not sent, only noted.
                // What a lock withheld of that property is no longer its
                // latest change, and is not to be sent at the lock's end.
                self.changed.insert(raised.emitter);
                if let Some(p) = changed_property(raised.event, &raised.data) {
                    self.forget_withheld((raised.emitter, p));
                }
                continue;
            }
            let property = changed_property(raised.event, &raised.data);
            // Under another session's LockNoReadWrite only the lockholder
            // reads the object, and so only it is sent what the object
            // raises; but for the lock state, which any session may read
            // (GetLockState), and whose change says when to read again.
            let readers = if property == Some(oca_root::PROP_LOCK_STATE) {
                Readers::All
            } else {
                locks.readers(raised.emitter)
            };
            match property {
                Some(oca_root::PROP_LOCK_STATE) => lock_changed = true,
                // The latest change of the property, for those not sent it.
                Some(p) => self.keep_withheld(raised, p, readers),
                // An event that is not a property change is not kept.
                None => {}
            }
            let scope = match readers {
                Readers::All => Scope::All,
                Readers::Only(s) => Scope::Only(s),
                Readers::Nobody => continue,
            };
            let target = Target {
                sessions: &mut *sessions,
                full: &mut full,
                outbox: &mut outbox,
                max_queued_bytes,
                now,
            };
            dropped = dropped.saturating_add(self.deliver_to(raised, property, scope, target));
        }
        if lock_changed {
            // A lock began or ended: what it kept from a session that may
            // read the object now is sent, after the lock state itself.
            let keys: Vec<(u32, PropertyId)> = self.withheld.keys().copied().collect();
            for key in keys {
                let scope = match (locks.readers(key.0), self.withheld[&key].seen) {
                    (Readers::All, seen) => Scope::Except(seen),
                    (Readers::Only(s), seen) if seen != Some(s) => Scope::Only(s),
                    _ => continue,
                };
                if self.held_back(key.0) {
                    // Notifications are off: noted, and read after.
                    self.changed.insert(key.0);
                    self.forget_withheld(key);
                    continue;
                }
                let target = Target {
                    sessions: &mut *sessions,
                    full: &mut full,
                    outbox: &mut outbox,
                    max_queued_bytes,
                    now,
                };
                let kept = &self.withheld[&key];
                dropped = dropped.saturating_add(self.deliver_to(
                    &kept.event,
                    Some(key.1),
                    scope,
                    target,
                ));
                match scope {
                    Scope::Only(s) => {
                        if let Some(kept) = self.withheld.get_mut(&key) {
                            kept.seen = Some(s);
                        }
                    }
                    _ => self.forget_withheld(key),
                }
            }
        }
        self.datagrams = outbox.datagrams;
        self.datagram_bytes = outbox.bytes;
        self.dropped_datagrams = self.dropped_datagrams.saturating_add(outbox.dropped);
        (full.into_iter().collect(), dropped)
    }

    /// Queues `raised` (a change of `property`, if it is one) for its
    /// subscribers in `scope`; the number that did not encode.
    fn deliver_to(
        &self,
        raised: &RaisedEvent,
        property: Option<PropertyId>,
        scope: Scope,
        target: Target<'_>,
    ) -> u32 {
        let Target {
            sessions,
            full,
            outbox,
            max_queued_bytes,
            now,
        } = target;
        let plain = Some((raised.emitter, raised.event, None));
        let filtered = property.map(|p| (raised.emitter, raised.event, Some(p)));
        let mut dropped: u32 = 0;
        for key in [plain, filtered].into_iter().flatten() {
            if let Some(holders) = self.by_key.get(&key) {
                let target = Target {
                    sessions: &mut *sessions,
                    full: &mut *full,
                    outbox: &mut *outbox,
                    max_queued_bytes,
                    now,
                };
                dropped =
                    dropped.saturating_add(Self::deliver_one(raised, (holders, scope), target));
            }
        }
        dropped
    }

    /// Keeps `raised`, a change of `property`, when `readers` kept it from
    /// some session; a change every session is sent supersedes what was
    /// kept.
    fn keep_withheld(&mut self, raised: &RaisedEvent, property: PropertyId, readers: Readers) {
        let key = (raised.emitter, property);
        self.forget_withheld(key);
        let seen = match readers {
            Readers::All => return,
            Readers::Only(s) => Some(s),
            Readers::Nobody => None,
        };
        if self.withheld.len() >= WITHHELD_MAX
            || self.withheld_bytes.saturating_add(raised.data.len()) > WITHHELD_MAX_BYTES
        {
            return;
        }
        self.withheld_bytes += raised.data.len();
        self.withheld.insert(
            key,
            Withheld {
                event: raised.clone(),
                seen,
            },
        );
    }

    fn forget_withheld(&mut self, key: (u32, PropertyId)) {
        if let Some(old) = self.withheld.remove(&key) {
            self.withheld_bytes -= old.event.data.len();
        }
    }

    /// Queues `raised` for `holders` (all under one key); the number of
    /// notifications that did not encode. A session that is gone or is full is passed over with one jump past its
    /// holders, not a walk through them.
    fn deliver_one(
        raised: &RaisedEvent,
        (holders, scope): (&BTreeMap<Holder, Held>, Scope),
        target: Target<'_>,
    ) -> u32 {
        let mut dropped: u32 = 0;
        // One session's holders are side by side: only they are walked.
        let only = match scope {
            Scope::Only(s) => Some(s),
            _ => None,
        };
        let mut rest = match only {
            Some(s) => holders.range(Holder::first_of(s)..),
            None => holders.range::<Holder, _>(..),
        };
        while let Some((holder, held)) = rest.next() {
            if only.is_some_and(|s| s != holder.session) {
                break;
            }
            if scope == Scope::Except(Some(holder.session)) {
                // It was sent this when it was raised.
                match holder.session.0.checked_add(1) {
                    Some(next) => {
                        rest = holders.range(Holder::first_of(SessionId(next))..);
                        continue;
                    }
                    None => break,
                }
            }
            #[cfg(test)]
            tests::count_visit();
            let session = match target.sessions.get_mut(&holder.session) {
                Some(session) if !target.full.contains(&holder.session) => session,
                _ => match holder.session.0.checked_add(1) {
                    Some(next) => {
                        rest = holders.range(Holder::first_of(SessionId(next))..);
                        continue;
                    }
                    None => break,
                },
            };
            let pdu = notification(raised, holder.subscriber, &held.context);
            if let Delivery::Datagram(to) = held.delivery {
                // Lightweight: outside the session's queue, whose bound
                // and closing rule do not apply.
                if !target.outbox.push(holder.session, to, &pdu) {
                    dropped = dropped.saturating_add(1);
                }
                continue;
            }
            match session.queue(&pdu, target.max_queued_bytes, target.now) {
                Ok(()) => {}
                Err(QueueError::Full) => {
                    target.full.insert(holder.session);
                }
                Err(QueueError::Encode) => dropped = dropped.saturating_add(1),
            }
        }
        dropped
    }
}

/// Where [`Subscriptions::deliver_one`] queues: the sessions, those found
/// full so far, the datagrams, the queue limit and the time.
struct Target<'a> {
    sessions: &'a mut BTreeMap<SessionId, Session>,
    full: &'a mut BTreeSet<SessionId>,
    outbox: &'a mut Outbox,
    max_queued_bytes: usize,
    now: u64,
}

/// The Lightweight notifications waiting, while a delivery runs.
struct Outbox {
    datagrams: VecDeque<Datagram>,
    bytes: usize,
    /// The most bytes that may wait: as for one session's queue.
    limit: usize,
    /// Dropped during this delivery because the limit was reached or the
    /// PDU was longer than [`MAX_DATAGRAM_LEN`].
    dropped: u64,
}

impl Outbox {
    /// Adds `pdu` for `session` to `to`; false when it did not encode
    /// (counted by the caller as an undeliverable notification). One that
    /// does not fit is dropped and counted here: UDP delivery may lose
    /// datagrams, and a transport that does not take them must not make
    /// the device grow.
    fn push(&mut self, session: SessionId, to: SocketAddr, pdu: &Pdu<'_>) -> bool {
        let mut bytes = Vec::new();
        if encode_pdu(pdu, &mut bytes).is_err() {
            return false;
        }
        if bytes.len() > MAX_DATAGRAM_LEN || self.bytes.saturating_add(bytes.len()) > self.limit {
            self.dropped = self.dropped.saturating_add(1);
            return true;
        }
        self.bytes = self.bytes.saturating_add(bytes.len());
        self.datagrams.push_back(Datagram { session, to, bytes });
        true
    }
}

/// The property a `PropertyChanged` event with data `data` is about;
/// `None` for any other event, or data too short to name one.
fn changed_property(event: EventId, data: &[u8]) -> Option<PropertyId> {
    if event != oca_root::EVENT_PROPERTY_CHANGED {
        return None;
    }
    PropertyId::decode(&mut Reader::new(data)).ok()
}

/// Exception notifications in one PDU, at most: with 17 bytes a message,
/// a PDU of under 1000 bytes, which fits one unfragmented datagram.
const EXCEPTIONS_PER_PDU: usize = 56;

/// The data of every Exception notification this device sends
/// (`Ocp1Notification2ExceptionData`, AES70-3-2024 6.2.4.7): the device
/// cancelled the subscription (type 1), it may be made again, and no
/// device-specific data (an empty blob).
const CANCELLED_BY_DEVICE: [u8; 4] = [
    anyway_control_ocp1::ExceptionData::CANCELLED_BY_DEVICE,
    1,
    0,
    0,
];

/// One PDU announcing the end of the subscriptions to `ended`.
fn exceptions(ended: &[(u32, EventId)]) -> Pdu<'static> {
    Pdu::Notifications2(
        ended
            .iter()
            .map(|&(emitter, event)| Notification2 {
                emitter,
                event,
                exception: true,
                data: &CANCELLED_BY_DEVICE,
            })
            .collect(),
    )
}

/// The one-message notification PDU of `raised`: new style when there is no
/// `subscriber`, else old style to it with `context`.
fn notification<'a>(
    raised: &'a RaisedEvent,
    subscriber: Option<(u32, MethodId)>,
    context: &'a [u8],
) -> Pdu<'a> {
    match subscriber {
        None => Pdu::Notifications2(alloc::vec![Notification2 {
            emitter: raised.emitter,
            event: raised.event,
            exception: false,
            data: &raised.data,
        }]),
        Some((target, method)) => Pdu::Notifications1(alloc::vec![Notification1 {
            target,
            method,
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
    use anyway_control_ocp1::Encode;
    use std::cell::Cell;

    std::thread_local! {
        static COMPARISONS: Cell<u64> = const { Cell::new(0) };
    }

    /// Counts one comparison of two holders, on this thread.
    pub(super) fn count_comparison() {
        COMPARISONS.with(|c| c.set(c.get() + 1));
    }

    fn comparisons() -> u64 {
        COMPARISONS.with(Cell::get)
    }

    std::thread_local! {
        static VISITS: Cell<u64> = const { Cell::new(0) };
    }

    /// Counts one holder looked at by `deliver`, on this thread.
    pub(super) fn count_visit() {
        VISITS.with(|c| c.set(c.get() + 1));
    }

    fn visits() -> u64 {
        VISITS.with(Cell::get)
    }

    fn sub(emitter: u32, style: Style) -> Subscription {
        Subscription {
            emitter,
            event: oca_root::EVENT_PROPERTY_CHANGED,
            property: None,
            style,
            delivery: Delivery::Session,
        }
    }

    fn old(context: Vec<u8>) -> Style {
        Style::Old {
            target: 55,
            method: MethodId { level: 1, index: 1 },
            context,
        }
    }

    /// The counts agree with what `by_key` holds, and no list is empty.
    fn assert_consistent(t: &Subscriptions) {
        let mut held: BTreeMap<SessionId, usize> = BTreeMap::new();
        for holders in t.by_key.values() {
            assert!(!holders.is_empty(), "an empty list is left behind");
            for h in holders.keys() {
                *held.entry(h.session).or_default() += 1;
            }
        }
        assert_eq!(held, t.counts);
    }

    #[test]
    fn remove_session_forgets_everything() {
        let (a, b) = (SessionId(1), SessionId(2));
        let mut t = Subscriptions::new(2);
        t.add(a, sub(10, Style::New)).unwrap();
        t.add(a, sub(11, Style::New)).unwrap();
        t.add(b, sub(10, Style::New)).unwrap();
        let _ = t.remove_session(a, false, usize::MAX);
        assert!(!t.counts.contains_key(&a));
        assert_eq!(t.by_key.len(), 1, "only b's subscription to 10 is left");
        assert_eq!(t.counts.get(&b), Some(&1));
        assert_consistent(&t);
        // a starts again from nothing: its limit is free.
        t.add(a, sub(12, Style::New)).unwrap();
        t.add(a, sub(13, Style::New)).unwrap();
        assert_eq!(
            t.add(a, sub(14, Style::New)),
            Err(OcaStatus::BufferOverflow)
        );
        assert_eq!(t.by_key.len(), 3, "a refused add leaves no empty list");
        assert_consistent(&t);
    }

    #[test]
    fn remove_frees_the_count() {
        let a = SessionId(1);
        let mut t = Subscriptions::new(1);
        assert_eq!(t.add(a, sub(10, old(alloc::vec![1]))), Ok(true));
        assert_eq!(t.add(a, sub(10, old(alloc::vec![2]))), Ok(false));
        let held = &t.by_key.values().next().unwrap().values().next().unwrap();
        assert_eq!(
            held.context.as_slice(),
            [2],
            "a re-add takes the new context"
        );
        t.remove(a, &sub(10, old(Vec::new())));
        assert!(t.by_key.is_empty() && t.counts.is_empty());
        assert_eq!(t.add(a, sub(11, Style::New)), Ok(true));
        assert_consistent(&t);
    }

    /// The counts and `by_key` stay consistent through a mixed sequence of
    /// adds (new, duplicate, refused), removes (held, not held) and session
    /// removals.
    #[test]
    fn counts_and_table_stay_consistent() {
        let mut t = Subscriptions::new(3);
        let mut x: u32 = 7;
        for step in 0..2000u32 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let session = SessionId((x >> 8) % 4);
            let emitter = (x >> 12) % 5;
            let property = (x >> 16)
                .is_multiple_of(3)
                .then_some(PropertyId { level: 4, index: 1 });
            let style = if (x >> 20).is_multiple_of(2) {
                Style::New
            } else {
                old(alloc::vec![(x >> 24) as u8])
            };
            let s = Subscription {
                emitter,
                event: oca_root::EVENT_PROPERTY_CHANGED,
                property,
                style,
                delivery: Delivery::Session,
            };
            match (x >> 28) % 8 {
                0..=3 => {
                    let _ = t.add(session, s);
                }
                4..=6 => t.remove(session, &s),
                _ => drop(t.remove_session(session, false, usize::MAX)),
            }
            assert_consistent(&t);
            assert!(t.counts.values().all(|&n| n <= 3), "step {step}");
        }
    }

    /// Review finding: 3.12 and 3.13 lists naming one (emitter, event) that
    /// thousands of sessions subscribe to cost a lookup per item, not a scan.
    #[test]
    fn crowded_event_costs_lookups_not_scans() {
        const SESSIONS: u32 = 4000;
        const ITEMS: u64 = 3000;
        let mut t = Subscriptions::new(4096);
        for s in 0..SESSIONS {
            t.add(SessionId(s), sub(10, Style::New)).unwrap();
        }
        // The last holder in the list: the worst case for a scan.
        let a = SessionId(SESSIONS - 1);
        let before = comparisons();
        // What a 3.12 list of ITEMS repeats of one held event does, then a
        // 3.13 list removing ITEMS subscriptions not held.
        for _ in 0..ITEMS {
            assert_eq!(t.add(a, sub(10, Style::New)), Ok(false));
        }
        for _ in 0..ITEMS {
            t.remove(a, &sub(10, old(Vec::new())));
        }
        let spent = comparisons() - before;
        // A scan would compare about SESSIONS / 2 holders per item (some 12
        // million in all); a B-tree lookup some tens.
        assert!(spent <= 2 * ITEMS * 64, "{spent} comparisons");
        assert_eq!(
            t.by_key[&(10, oca_root::EVENT_PROPERTY_CHANGED, None)].len(),
            4000
        );
        assert_consistent(&t);
    }

    /// Final review finding 1: an event costs lookups, not a walk over every
    /// holder of its (emitter, event). Holders whose property filter does
    /// not match are never looked at; a full session costs one
    /// look per event however many subscriptions it holds.
    #[test]
    fn crowded_delivery_costs_lookups_not_scans() {
        const PER_SESSION: u32 = 4096;
        const EVENTS: u64 = 100;
        const LIMIT: usize = 1 << 20;
        let gain = PropertyId { level: 4, index: 1 };
        let mut t = Subscriptions::new(PER_SESSION as usize);
        let mut sessions = BTreeMap::new();
        let open = |sessions: &mut BTreeMap<SessionId, Session>, id: u32| {
            sessions.insert(
                SessionId(id),
                Session::new(1 << 20, 0, crate::Access::Full.into()),
            );
            SessionId(id)
        };
        // Sessions 0..15: property-change subscriptions none of which
        // matches the change raised.
        for s in 0..15 {
            let s = open(&mut sessions, s);
            for i in 0..PER_SESSION {
                let mut sub = sub(10, Style::New);
                sub.property = Some(PropertyId {
                    level: 9,
                    index: i as u16,
                });
                t.add(s, sub).unwrap();
            }
        }
        // Sessions 15..21, their queues full: old-style subscriptions that
        // all match.
        for s in 15..21 {
            let s = open(&mut sessions, s);
            for i in 0..PER_SESSION {
                let style = Style::Old {
                    target: i,
                    method: MethodId { level: 1, index: 1 },
                    context: Vec::new(),
                };
                t.add(s, sub(10, style)).unwrap();
            }
            sessions.get_mut(&s).unwrap().out = alloc::vec![0; LIMIT - 8];
        }
        let full: Vec<SessionId> = (15..21).map(SessionId).collect();
        // Session 21 reads: one plain subscription.
        let reader = open(&mut sessions, 21);
        t.add(reader, sub(10, Style::New)).unwrap();

        let mut data = Vec::new();
        gain.encode(&mut data).unwrap();
        0.5f32.encode(&mut data).unwrap();
        anyway_control_model::OcaPropertyChangeType::CurrentChanged
            .encode(&mut data)
            .unwrap();
        let events: Vec<RaisedEvent> = (0..EVENTS)
            .map(|_| RaisedEvent {
                emitter: 10,
                event: oca_root::EVENT_PROPERTY_CHANGED,
                data: data.clone(),
            })
            .collect();
        let (v0, c0) = (visits(), comparisons());
        let (closing, dropped) = t.deliver(&events, &mut sessions, &Locks::new(), LIMIT, 0);
        let (spent_visits, spent_comparisons) = (visits() - v0, comparisons() - c0);
        assert_eq!((closing, dropped), (full, 0));
        let mut framer = anyway_control_ocp1::Framer::new(LIMIT);
        framer.push(&sessions[&reader].out);
        let mut got = 0;
        while framer.next_pdu().unwrap().is_some() {
            got += 1;
        }
        assert_eq!(got, EVENTS, "the reader gets every event");
        // A walk would look at some 86,000 holders per event. Here: the
        // reader and one look per full session.
        assert!(
            spent_visits <= EVENTS * 8,
            "{spent_visits} holders looked at"
        );
        assert!(
            spent_comparisons <= EVENTS * 8 * 64,
            "{spent_comparisons} comparisons"
        );
    }
}
