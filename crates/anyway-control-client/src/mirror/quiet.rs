// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A connection that lives while its notifications do not. The keep-alives
//! prove the connection only, so the mirror also:
//!
//! - follows the subscription manager's `NotificationsDisabled` (3.1) and
//!   `SynchronizeState` (3.2) (AES70-2-2024 Annex A, OcaSubscriptionManager,
//!   methods 3.3 and 3.4: any controller may turn notifications off for
//!   all): while they are off every value is `Stale`, and once they are
//!   back the objects listed are read again;
//! - subscribes again, with a bounded back-off, to an object whose
//!   subscription the device ended with an Exception notification
//!   (AES70-1-2024 9.2.3 and 9.2.4.1; AES70-3-2024 6.2.4.7), its values
//!   `Stale` until then;
//! - reads every watched value again, slowly, whatever the device says of
//!   its notifications.

use super::sync::{Started, Work, MAX_STARTED};
use super::{Change, Mirror, MirrorState, ObjectEntry, PropertyEntry, ValueState};
use crate::{Connection, Error, Notification};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use anyway_control_model::object_numbers::{DEVICE_MANAGER, SUBSCRIPTION_MANAGER};
use anyway_control_model::{
    oca_root, oca_subscription_manager as sm, EventId, MethodId, OcaObjectListEventData, OcaStatus,
    PropertyId,
};
use anyway_control_ocp1::{from_bytes, ExceptionData};
#[cfg(target_has_atomic = "64")]
use core::sync::atomic::{AtomicU64, Ordering};

/// The subscription manager's events the mirror follows.
pub(super) const MANAGER_EVENTS: [EventId; 2] = [
    sm::EVENT_NOTIFICATIONS_DISABLED,
    sm::EVENT_SYNCHRONIZE_STATE,
];

/// The wait before the first round of subscribing again, in ms; it doubles
/// after each round up to [`MAX_RETRY_MS`].
const FIRST_RETRY_MS: u64 = 1_000;

/// The longest wait between rounds of subscribing again, in ms; after as
/// long without an ended or refused subscription it starts over.
const MAX_RETRY_MS: u64 = 60_000;

/// One pass of re-reads over the watched values.
#[derive(Clone, Debug, Default)]
struct Pass {
    /// When the next re-read is due; `None` while nothing is planned.
    at: Option<u64>,
    /// The time between two of them.
    every: u64,
    /// The number of values may have changed.
    recount: bool,
    /// The property last re-read; `None` at the start of a pass.
    cursor: Option<(u32, PropertyId)>,
    /// A slot of the shared `QuietBudget` is reserved, and `at` is it.
    #[cfg(target_has_atomic = "64")]
    reserved: bool,
}

#[cfg(target_has_atomic = "64")]
/// A rate shared by the quiet re-reads of many mirrors, so that a controller
/// of many silent devices does not send them all at once
/// ([`MirrorLimits::quiet_budget`](super::MirrorLimits::quiet_budget)).
///
/// A re-read of a quiet device reserves the next free slot, `1000 / rate` ms
/// after the one before it, and waits for it: the mirrors of all devices
/// together send at most `rate` such reads a second, and a pass of one read
/// from each of `n` devices takes `n / rate` seconds. The mirrors that share
/// one must be given the same clock (the `now` of their `turn`s).
#[derive(Debug)]
pub struct QuietBudget {
    gap_ms: u64,
    next: AtomicU64,
}

#[cfg(target_has_atomic = "64")]
impl QuietBudget {
    /// The rate to use, reads a second: 20. A read is one small command; 20
    /// of them a second is a few kilobytes a second from the controller, and
    /// 500 quiet devices still get a read each in 25 s, inside the 30 s of
    /// `quiet_recheck_ms`.
    pub const DEFAULT_PER_SECOND: u32 = 20;

    /// A budget of `per_second` reads a second in all (0 is taken as 1).
    #[must_use]
    pub fn new(per_second: u32) -> Self {
        QuietBudget {
            gap_ms: 1_000u64.div_ceil(u64::from(per_second.max(1))),
            next: AtomicU64::new(0),
        }
    }

    /// Reserves the next slot at or after `now`; its time.
    fn slot(&self, now: u64) -> u64 {
        let mut next = self.next.load(Ordering::Relaxed);
        loop {
            let at = next.max(now);
            match self.next.compare_exchange_weak(
                next,
                at.saturating_add(self.gap_ms),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return at,
                Err(seen) => next = seen,
            }
        }
    }
}

/// Two budgets are the same when they are the one budget.
#[cfg(target_has_atomic = "64")]
impl PartialEq for QuietBudget {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self, other)
    }
}

#[cfg(target_has_atomic = "64")]
impl Eq for QuietBudget {}

/// The least time between two of the slow re-reads, in ms, however many
/// objects are watched: sixteen controllers send a device 3.2 commands a
/// second in all, which a small one can bear for ever.
const MIN_CHECK_SPACING_MS: u64 = 5_000;

/// The same while the device is quiet and its stale values are read again
/// ([`MirrorLimits::quiet_recheck_ms`](super::MirrorLimits::quiet_recheck_ms)):
/// sixteen controllers send a device 16 commands a second in all, for as long
/// as the silence lasts.
const MIN_QUIET_CHECK_SPACING_MS: u64 = 1_000;

/// Properties without a setter that stay as they are while a device runs
/// (what it is, what it can do), by their names in the model: not read
/// again. One missing here costs a read a pass, no more.
const FIXED: &[&str] = &[
    "AvailableDecodingSchemes",
    "AvailableEncodingSchemes",
    "BlockFactoryONo",
    "ClockSourceTypesSupported",
    "Configurability",
    "ControlProtocol",
    "CoordinateSystem",
    "DeviceRevisionID",
    "GlobalType",
    "LinkType",
    "Lockable",
    "Manufacturer",
    "MaxChannelsPerEndpoint",
    "MaxLen",
    "MaxOrder",
    "MaxPinsPerConnector",
    "MaxPortsPerChannel",
    "MaxPortsPerPin",
    "MaxSinkConnectors",
    "MaxSourceConnectors",
    "MediaProtocol",
    "ModelDescription",
    "ModelGUID",
    "ModelInfo",
    "OcaVersion",
    "Owner",
    "PositionDescriptorFieldFlags",
    "Product",
    "Protocol",
    "RatesSupported",
    "ResetCause",
    "Role",
    "SerialNumber",
    "SupportedRates",
    "TFMaxLength",
    "TFMinLength",
    "Type",
];

/// Whether a slow re-read may refresh `p`: it has a getter, can change, and
/// the device has not refused to give it.
fn worth_checking(p: &PropertyEntry) -> bool {
    p.info.getter.is_some()
        && (p.info.setter.is_some() || !FIXED.contains(&p.info.name))
        && !matches!(&p.state, ValueState::Unreadable(e) if !is_locked(e))
}

/// The getters a device answers to any session whatever the lock
/// (AES70-1-2024 clause 26: the class, whether it can be locked, the role
/// and the lock state are not what a lock protects; the device crate's
/// rule of the same list).
pub(super) const READ_UNDER_ANY_LOCK: [MethodId; 4] = [
    oca_root::GET_CLASS_IDENTIFICATION,
    oca_root::GET_LOCKABLE,
    oca_root::GET_ROLE,
    oca_root::GET_LOCK_STATE,
];

/// The device refused a read because another controller holds the lock.
pub(super) fn is_locked(e: &Error) -> bool {
    matches!(e, Error::Status(OcaStatus::Locked))
}

/// A property change this long after `NotificationsDisabled`, in ms, says
/// that notifications are back without a `SynchronizeState`; one sooner may
/// have been on its way.
const GRACE_MS: u64 = 1_000;

/// What the mirror knows of its connection's notifications, and the timed
/// work it does about them.
#[derive(Debug, Default)]
pub(super) struct Quiet {
    /// The latest time given.
    clock: u64,
    /// Since when the device's notifications are off.
    off_since: Option<u64>,
    /// Objects whose subscription the device ended, until it is made
    /// again: whether the mirror asks for it by itself.
    lapsed: BTreeMap<u32, bool>,
    /// The manager's events whose subscription the device ended.
    lapsed_events: BTreeSet<EventId>,
    /// When the lapsed subscriptions are asked for again.
    retry_at: Option<u64>,
    /// The wait before the round after the next.
    retry_wait: u64,
    /// The latest round, or ended or refused subscription.
    trouble_at: u64,
    /// The slow re-read of everything watched
    /// ([`MirrorLimits::recheck_ms`](super::MirrorLimits::recheck_ms)).
    slow: Pass,
    /// The re-read of what is `Stale` because the device is quiet
    /// ([`MirrorLimits::quiet_recheck_ms`](super::MirrorLimits::quiet_recheck_ms)),
    /// planned only while that lasts. It has its own timer and cursor, so
    /// that neither pass starves the other.
    fast: Pass,
    /// A slow re-read is on the connection.
    checking: bool,
    /// The watched objects a read of which the device refused as Locked:
    /// under another controller's `LockNoReadWrite`.
    locked: BTreeSet<u32>,
    /// Of those not locked now, the ones taken as readable again because
    /// the device sent a change of theirs, no read answered since.
    told: BTreeSet<u32>,
    /// The objects whose device sends changes while it refuses reads as
    /// Locked (it does not withhold them): a change of theirs says
    /// nothing of the lock.
    told_under_lock: BTreeSet<u32>,
}

/// Makes every `Current` value of `e` `Stale`; the properties it did so to.
pub(super) fn make_stale(e: &mut ObjectEntry) -> Vec<PropertyId> {
    let mut made = Vec::new();
    for p in &mut e.properties {
        p.state = match core::mem::replace(&mut p.state, ValueState::NotRead) {
            ValueState::Current(v) => {
                made.push(p.info.id);
                ValueState::Stale(v)
            }
            other => other,
        };
    }
    made
}

impl Mirror {
    /// Whether the device sends notifications, as far as it has said: false
    /// from its `NotificationsDisabled` (another controller turned them off
    /// for all) until its `SynchronizeState`, every value being `Stale`
    /// meanwhile. True again after a loss: a new connection starts over. A
    /// device whose notifications were off already when the connection was
    /// made does not say so; its values are then as old as the latest slow
    /// re-read ([`MirrorLimits::recheck_ms`](super::MirrorLimits::recheck_ms)).
    pub fn notifications_on(&self) -> bool {
        self.quiet.off_since.is_none()
    }

    /// When [`Mirror::turn`] next has timed work to do (a slow re-read,
    /// subscribing again after an exception), on the clock given to it;
    /// `None` when there is none. Never in the past after a `turn` at the
    /// present time.
    pub fn next_timeout(&self) -> Option<u64> {
        if self.state != MirrorState::Live {
            return None;
        }
        let check = [self.quiet.slow.at, self.quiet.fast.at]
            .into_iter()
            .flatten()
            .min()
            .filter(|_| !self.quiet.checking);
        self.quiet.retry_at.into_iter().chain(check).min()
    }

    /// Takes the caller's time.
    pub(super) fn advance(&mut self, now: u64) {
        self.quiet.clock = self.quiet.clock.max(now);
    }

    /// Nothing of the old connection is kept.
    pub(super) fn quiet_reset(&mut self) {
        self.quiet = Quiet::default();
    }

    /// The number of watched properties may have changed.
    pub(super) fn recount_checks(&mut self) {
        self.quiet.slow.recount = true;
        self.quiet.fast.recount = true;
    }

    /// Object `o` needs no subscription any more, or has one.
    pub(super) fn lapse_over(&mut self, o: u32) {
        self.quiet.lapsed.remove(&o);
    }

    /// Whether values of `o` cannot be relied on to be kept up to date
    /// though a subscription was had: they are `Stale`, not `Current`.
    pub(super) fn is_quiet(&self, o: u32) -> bool {
        self.quiet.off_since.is_some()
            || self.quiet.lapsed.contains_key(&o)
            || self.quiet.locked.contains(&o)
    }

    /// Whether watched object `ono` is under another controller's
    /// `LockNoReadWrite` (its own, or one on the device manager), as far
    /// as the mirror knows: the device refused a read of it as Locked, and
    /// none has been answered since. The device sends this controller no
    /// value of such an object, so its values are `Stale`; they are read
    /// again when the lock ends, which the mirror learns from the object's
    /// lock state when the object (or, for a lock on the device manager,
    /// the device manager) is watched, and otherwise from its slow
    /// re-reads ([`MirrorLimits::recheck_ms`](super::MirrorLimits::recheck_ms)).
    pub fn locked_by_another(&self, ono: u32) -> bool {
        self.quiet.locked.contains(&ono)
    }

    /// A read of watched object `o` was refused as Locked: its values are
    /// `Stale` from now.
    pub(super) fn read_locked(&mut self, o: u32) {
        if self.quiet.told.remove(&o) {
            self.quiet.told_under_lock.insert(o);
        }
        if !self.quiet.locked.insert(o) {
            return;
        }
        let stale = self.objects.get_mut(&o).map(make_stale);
        for id in stale.into_iter().flatten() {
            self.feed.push(Change::Property { ono: o, id });
        }
        self.feed.push(Change::Locked {
            ono: o,
            locked: true,
        });
    }

    /// A read of `o` was answered: no lock keeps this controller from it.
    /// After one that did, every value is read again.
    pub(super) fn read_unlocked(&mut self, o: u32) {
        self.quiet.told.remove(&o);
        if self.quiet.locked.remove(&o) {
            self.feed.push(Change::Locked {
                ono: o,
                locked: false,
            });
            self.queue_reads(o);
        }
    }

    /// Object `o` is not watched any more, or gone.
    pub(super) fn lock_forget(&mut self, o: u32) {
        self.quiet.locked.remove(&o);
        self.quiet.told.remove(&o);
        self.quiet.told_under_lock.remove(&o);
    }

    /// The device sent a change of a property of watched object `o`. A
    /// device that withholds a locked object's changes (AES70-1-2024
    /// clause 26 rule 5) sends one only to a controller that may read the
    /// object, so a lock that kept this controller from it has ended: the
    /// values are read again, before the change is taken. A device found
    /// to send changes under the lock is not believed a second time.
    pub(super) fn told_a_change(&mut self, o: u32) {
        if !self.quiet.locked.contains(&o) || self.quiet.told_under_lock.contains(&o) {
            return;
        }
        self.quiet.locked.remove(&o);
        self.quiet.told.insert(o);
        self.feed.push(Change::Locked {
            ono: o,
            locked: false,
        });
        self.queue_reads(o);
    }

    /// The lock state of watched object `o` changed: what this controller
    /// may read of it may have, so it is read again; after a change of the
    /// device manager's, whose lock is the whole device's, every watched
    /// object.
    pub(super) fn lock_state_changed(&mut self, o: u32) {
        if o == DEVICE_MANAGER {
            let watched: Vec<u32> = self
                .objects
                .values()
                .filter(|e| e.watched)
                .map(|e| e.ono)
                .collect();
            for w in watched {
                self.queue_reads(w);
            }
        } else {
            self.queue_reads(o);
        }
    }

    /// Takes a notification of the subscription manager's own events 3.1
    /// and 3.2; false when `n` is another.
    pub(super) fn manager_notification(&mut self, n: &Notification) -> bool {
        if n.emitter != SUBSCRIPTION_MANAGER || !MANAGER_EVENTS.contains(&n.event) {
            return false;
        }
        if n.exception {
            if may_try_again(n) && self.quiet.lapsed_events.insert(n.event) {
                self.trouble();
            }
        } else if n.event == sm::EVENT_NOTIFICATIONS_DISABLED {
            self.notifications_off();
        } else {
            // A list that does not decode says nothing of which: all.
            let list = from_bytes::<OcaObjectListEventData>(&n.data).ok();
            self.notifications_back(list.map(|l| l.object_list.into_iter().collect()));
        }
        true
    }

    fn notifications_off(&mut self) {
        if self.quiet.off_since.is_some() {
            return;
        }
        self.quiet.off_since = Some(self.quiet.clock);
        for e in self.objects.values_mut() {
            make_stale(e);
        }
        self.feed.push(Change::Notifications { on: false });
    }

    /// A property change came while notifications were said to be off: past
    /// the grace time they are back, and what was missed is not known.
    pub(super) fn heard_a_change(&mut self) {
        if let Some(since) = self.quiet.off_since {
            if self.quiet.clock >= since.saturating_add(GRACE_MS) {
                self.notifications_back(None);
            }
        }
    }

    /// Notifications are back (or were turned off before the connection was
    /// made, and now on): the objects of `changed` (`None`: all) are
    /// read again. The other values, `Stale` since the device said "off",
    /// are `Current`: they raised no event meanwhile. During a recovery
    /// they are not, for what is held is from before the loss: all are read.
    fn notifications_back(&mut self, changed: Option<BTreeSet<u32>>) {
        let was_off = self.quiet.off_since.take().is_some();
        let recovering = self.recovery.is_some();
        let changed = changed.filter(|_| !(was_off && recovering));
        let mut again = Vec::new();
        for (&o, e) in &mut self.objects {
            if changed.as_ref().is_none_or(|c| c.contains(&o)) {
                again.push((o, e.members.is_some()));
            } else if was_off && !self.quiet.lapsed.contains_key(&o) {
                for p in &mut e.properties {
                    p.state = match core::mem::replace(&mut p.state, ValueState::NotRead) {
                        ValueState::Stale(v) => ValueState::Current(v),
                        other => other,
                    };
                }
            }
        }
        if was_off {
            self.feed.push(Change::Notifications { on: true });
        }
        for (o, block) in again {
            if block {
                self.push(Work::Members(o));
                self.push(Work::Label(o));
            }
            // One whose subscribe is not answered is read after it.
            if !self.jobs.awaiting.contains(&o) {
                self.queue_reads(o);
            }
        }
    }

    /// The device ended the subscription to object `o`, by exception
    /// notification `n`: it is not followed and its values are `Stale`
    /// until the subscription is made again, which the mirror asks for
    /// unless the device says not to try. Nothing when the mirror held none,
    /// or has asked for another already.
    pub(super) fn subscription_lapsed(&mut self, o: u32, n: &Notification) {
        if !self.subscription_settled(o) || !self.subscribed.remove(&o) {
            return;
        }
        self.jobs.confirmed.remove(&o);
        let again = may_try_again(n);
        self.quiet.lapsed.insert(o, again);
        let stale = self.objects.get_mut(&o).map(make_stale);
        for id in stale.into_iter().flatten() {
            self.feed.push(Change::Property { ono: o, id });
        }
        self.set_followed(o);
        if again {
            self.trouble();
        }
    }

    /// The device refused to make the lapsed subscription to `o` again.
    pub(super) fn lapse_goes_on(&mut self, o: u32) {
        if self.quiet.lapsed.get(&o) == Some(&true) {
            self.trouble();
        }
    }

    /// A subscription is to be asked for again: with the next round.
    fn trouble(&mut self) {
        let q = &mut self.quiet;
        if q.retry_wait == 0 || q.clock.saturating_sub(q.trouble_at) >= MAX_RETRY_MS {
            q.retry_wait = FIRST_RETRY_MS;
        }
        q.trouble_at = q.clock;
        if q.retry_at.is_none() {
            q.retry_at = Some(q.clock.saturating_add(q.retry_wait));
        }
    }

    /// Asks for every lapsed subscription again, when due: one round for
    /// all of them, so the rounds, not the objects, are what backs off.
    pub(super) fn run_retries(&mut self) {
        let q = &mut self.quiet;
        if self.state != MirrorState::Live || q.retry_at.is_none_or(|at| q.clock < at) {
            return;
        }
        q.retry_at = None;
        q.trouble_at = q.clock;
        q.retry_wait = q.retry_wait.saturating_mul(2).min(MAX_RETRY_MS);
        for event in core::mem::take(&mut q.lapsed_events) {
            self.push(Work::Listen(event));
        }
        let lapsed: Vec<u32> = self
            .quiet
            .lapsed
            .iter()
            .filter(|(o, &again)| again && !self.subscribed.contains(o))
            .map(|(&o, _)| o)
            .collect();
        for o in lapsed {
            self.request_subscribe(o);
            if self.objects.get(&o).is_some_and(|e| e.watched) {
                self.jobs.awaiting.insert(o);
            }
        }
    }

    /// While the device is quiet (its notifications are off, or it ended a
    /// subscription of an object that is not made again yet): how many values
    /// are `Stale` and may be read again; else `None`. Also `None` when none
    /// is.
    fn quiet_stale(&self) -> Option<usize> {
        if self.quiet.off_since.is_none() && self.quiet.lapsed.is_empty() {
            return None;
        }
        let n = self
            .objects
            .values()
            .flat_map(|e| &e.properties)
            .filter(|p| worth_checking(p) && matches!(p.state, ValueState::Stale(_)))
            .count();
        (n > 0).then_some(n)
    }

    /// The slow re-read has ended.
    pub(super) fn check_done(&mut self) {
        self.quiet.checking = false;
    }

    /// Reads the next watched value again, when due: one at a time, only
    /// while `Live` with no other work waiting, each value at most once per
    /// `MirrorLimits::recheck_ms` and never two within
    /// `MIN_CHECK_SPACING_MS`. While the device is quiet (notifications
    /// off, or a subscription of an object ended) what is `Stale` is read
    /// again within `quiet_recheck_ms` by a pass of its own, with its own
    /// timer and cursor: all else goes on as `recheck_ms` says. When both
    /// are due, the one that has waited longer goes first.
    pub(super) fn run_checks(&mut self, conn: &mut Connection, now: u64) {
        if self.state != MirrorState::Live || self.quiet.checking {
            return;
        }
        let stale = self
            .quiet_stale()
            .filter(|_| self.limits.quiet_recheck_ms != 0);
        if stale.is_none() && self.quiet.fast.at.is_some() {
            // Nothing is quiet any more: the next quiet spell starts over.
            self.quiet.fast = Pass {
                recount: true,
                ..Pass::default()
            };
        }
        let slow_due = self.limits.recheck_ms != 0 && self.pass_due(false, None);
        let fast_due = stale.is_some() && self.pass_due(true, stale);
        let fast = match (slow_due, fast_due) {
            (false, false) => return,
            (true, false) => false,
            (false, true) => true,
            (true, true) => self.quiet.fast.at <= self.quiet.slow.at,
        };
        self.pass_advance(fast);
        if self.jobs.idle() && self.jobs.started.len() < MAX_STARTED {
            self.check_next(conn, now, fast);
        }
        if !self.quiet.checking {
            // Nothing was started: the other pass waits its turn, not
            // for ever in the past.
            if slow_due {
                self.pass_advance(false);
            }
            if fast_due {
                self.pass_advance(true);
            }
        }
    }

    /// Plans a pass; whether a re-read of it is due now. Its timer stays
    /// where it is while it is due, until [`Mirror::pass_advance`].
    fn pass_due(&mut self, fast: bool, stale: Option<usize>) -> bool {
        let clock = self.quiet.clock;
        let (every, least) = if fast {
            (self.limits.quiet_recheck_ms, MIN_QUIET_CHECK_SPACING_MS)
        } else {
            (self.limits.recheck_ms, MIN_CHECK_SPACING_MS)
        };
        let p = if fast {
            &self.quiet.fast
        } else {
            &self.quiet.slow
        };
        let due = p.at.is_some_and(|at| clock >= at);
        if p.at.is_some() && !due {
            return false;
        }
        if p.recount || (due && p.cursor.is_none()) {
            let n = match stale {
                Some(n) => n,
                None => self
                    .objects
                    .values()
                    .map(|e| e.properties.iter().filter(|p| worth_checking(p)).count())
                    .sum(),
            };
            let spacing = every.checked_div(u64::try_from(n).unwrap_or(u64::MAX));
            let p = if fast {
                &mut self.quiet.fast
            } else {
                &mut self.quiet.slow
            };
            p.recount = false;
            let Some(spacing) = spacing else {
                p.at = None;
                return false;
            };
            p.every = spacing.max(least);
            if !due {
                p.at = Some(clock.saturating_add(p.every));
            }
        } else if !due {
            return false;
        }
        #[cfg(target_has_atomic = "64")]
        if fast && due {
            if self.quiet.fast.reserved {
                self.quiet.fast.reserved = false;
                return true;
            }
            if let Some(budget) = &self.limits.quiet_budget {
                let slot = budget.slot(clock);
                if slot > clock {
                    self.quiet.fast.at = Some(slot);
                    self.quiet.fast.reserved = true;
                    return false;
                }
            }
        }
        due
    }

    /// A re-read of the pass is taken: the next one is due after its time.
    fn pass_advance(&mut self, fast: bool) {
        let clock = self.quiet.clock;
        let p = if fast {
            &mut self.quiet.fast
        } else {
            &mut self.quiet.slow
        };
        p.at = Some(clock.saturating_add(p.every));
    }

    /// Starts the re-read of the next value of a pass.
    fn check_next(&mut self, conn: &mut Connection, now: u64, fast: bool) {
        let cursor = if fast {
            self.quiet.fast.cursor
        } else {
            self.quiet.slow.cursor
        };
        let next = self
            .check_after(cursor, fast)
            .or_else(|| self.check_after(None, fast));
        let p = if fast {
            &mut self.quiet.fast
        } else {
            &mut self.quiet.slow
        };
        p.cursor = next;
        let Some((o, id)) = next else {
            return;
        };
        match self.begin(conn, Work::Check(o, id), now) {
            Ok(Some((id, started))) => {
                self.jobs.started.insert(id, (started, false));
                self.quiet.checking = true;
            }
            Err(Error::Closed(reason)) => self.lost(Error::Closed(reason)),
            // No room, or no such value any more: its next turn comes.
            _ => {}
        }
        if self.check_after(next, fast).is_none() {
            let p = if fast {
                &mut self.quiet.fast
            } else {
                &mut self.quiet.slow
            };
            p.cursor = None;
        }
    }

    /// The first watched value after `at` in (object, property) order that
    /// a slow re-read may refresh (see [`worth_checking`]), once it has been
    /// read.
    fn check_after(
        &self,
        at: Option<(u32, PropertyId)>,
        only_stale: bool,
    ) -> Option<(u32, PropertyId)> {
        let from = at.map_or(0, |(o, _)| o);
        self.objects.range(from..).find_map(|(&o, e)| {
            e.properties
                .iter()
                .filter(|p| worth_checking(p) && p.state != ValueState::NotRead)
                .filter(|p| !only_stale || matches!(p.state, ValueState::Stale(_)))
                .map(|p| (o, p.info.id))
                .filter(|&k| at.is_none_or(|at| k > at))
                .min()
        })
    }
}

/// Whether the device lets the subscription exception `n` ended be made
/// again (AES70-3-2024 6.2.4.7, TryAgain); data that does not decode does
/// not forbid it.
fn may_try_again(n: &Notification) -> bool {
    from_bytes::<ExceptionData>(&n.data).map_or(true, |e| e.try_again)
}

impl Mirror {
    /// Subscribes to the manager's events, before anything is read.
    pub(super) fn listen(&mut self) {
        for event in MANAGER_EVENTS {
            self.push(Work::Listen(event));
        }
    }

    /// The command that subscribes to the manager's `event`.
    pub(super) fn begin_listen(
        conn: &mut Connection,
        event: EventId,
        now: u64,
    ) -> Result<(crate::CommandId, Started), Error> {
        let id = conn.subscribe(SUBSCRIPTION_MANAGER, event, now)?;
        Ok((id, Started::Listen(event)))
    }
}
