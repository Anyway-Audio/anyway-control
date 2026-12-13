// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The change feed: changes in order, a property's change queued once
//! while it waits, and one `Overflow` when the feed is full; a write's
//! failure is never dropped.

use super::Change;
use aes70_model::PropertyId;
use alloc::collections::{BTreeSet, VecDeque};

/// The changes not yet taken. Up to `max` changes wait. Past it a new
/// property change is dropped and one `Overflow` is queued (until it is
/// taken); other changes are still queued, up to twice `max`, past which
/// they are dropped too (the `Overflow` already tells the reader to
/// re-read). `Object` changes wait apart: one per object at most (a
/// later one for an object whose change waits is not queued again), not
/// counted in `max`, up to `max_objects` of them, past which one is
/// dropped with an `Overflow` (only a device churning object numbers gets
/// there), so a burst of them (every label read after `Live`) never
/// pushes out a property change. `State`, `Identity`, `Truncated` and `Ended`, a handful in
/// a mirror's life, are always queued, and so is `WriteFailed`, which the
/// copy cannot show. Those waiting bound the writes: `set` is `Busy`
/// while `max_changes` wait, whatever the property, and with the writes
/// not yet ended they count against `max_changes` for a new property. A
/// write accepted can still add at most three (in flight, waiting, and in
/// the adapter handle's queue), so fewer than four times `max_changes` wait.
#[derive(Debug)]
pub(super) struct Feed {
    queue: VecDeque<Change>,
    /// The (object, property) pairs with a `Property` change waiting.
    waiting: BTreeSet<(u32, PropertyId)>,
    /// The objects with an `Exception` change waiting.
    exceptions: BTreeSet<u32>,
    /// The objects with an `Object` change waiting.
    objects: BTreeSet<u32>,
    /// `Object` changes waiting at most.
    max_objects: usize,
    overflowed: bool,
    max: usize,
    /// Changes queued since the feed was made, `Overflow` included.
    queued: u64,
    /// `WriteFailed` changes waiting.
    failed: usize,
    /// `Ended` has been queued (by `Mirror::task_ended`).
    ended: bool,
}

impl Feed {
    pub(super) fn new(max: usize, max_objects: usize) -> Feed {
        Feed {
            queue: VecDeque::new(),
            waiting: BTreeSet::new(),
            exceptions: BTreeSet::new(),
            objects: BTreeSet::new(),
            max_objects,
            overflowed: false,
            max,
            queued: 0,
            failed: 0,
            ended: false,
        }
    }

    pub(super) fn push(&mut self, change: Change) {
        match change {
            Change::Property { ono, id } => {
                if self.waiting.contains(&(ono, id)) {
                    return;
                }
                if self.bounded() >= self.max {
                    self.overflow();
                    return;
                }
                self.waiting.insert((ono, id));
            }
            Change::Exception(ono) => {
                if self.exceptions.contains(&ono) {
                    return;
                }
                if self.bounded() >= self.max {
                    self.overflow();
                    if self.bounded() >= self.max.saturating_mul(2) {
                        return;
                    }
                }
                self.exceptions.insert(ono);
            }
            Change::Object(ono) => {
                if self.objects.contains(&ono) {
                    return;
                }
                if self.objects.len() >= self.max_objects {
                    self.overflow();
                    return;
                }
                self.objects.insert(ono);
            }
            Change::State(_) | Change::Identity | Change::Truncated | Change::Ended => {}
            Change::WriteFailed { .. } => self.failed += 1,
            _ => {
                if self.bounded() >= self.max {
                    self.overflow();
                    if self.bounded() >= self.max.saturating_mul(2) {
                        return;
                    }
                }
            }
        }
        self.queue.push_back(change);
        self.queued += 1;
    }

    pub(super) fn pop(&mut self) -> Option<Change> {
        let change = self.queue.pop_front()?;
        match &change {
            Change::Property { ono, id } => {
                self.waiting.remove(&(*ono, *id));
            }
            Change::Exception(ono) => {
                self.exceptions.remove(ono);
            }
            Change::Object(ono) => {
                self.objects.remove(ono);
            }
            Change::Overflow => self.overflowed = false,
            Change::WriteFailed { .. } => self.failed -= 1,
            _ => {}
        }
        Some(change)
    }

    /// The changes waiting that count against `max`: all but `Object`.
    fn bounded(&self) -> usize {
        self.queue.len() - self.objects.len()
    }

    /// `WriteFailed` changes waiting to be taken.
    pub(super) fn failed(&self) -> usize {
        self.failed
    }

    /// Queues `Overflow` unless one is waiting.
    fn overflow(&mut self) {
        if !self.overflowed {
            self.overflowed = true;
            self.queue.push_back(Change::Overflow);
            self.queued += 1;
        }
    }
}

/// The adapter surface: what a task of its own that runs the mirror needs
/// beyond the calls made with a connection's events. See "Driving the
/// mirror from your own task" on [`Mirror`](super::Mirror).
impl super::Mirror {
    /// Starts the work waiting that the connection has room for, as any
    /// call with `conn` does: call it when the connection has room again
    /// (its output drained). Does nothing unless the mirror is `Syncing`
    /// or `Live` and `conn` is the connection it was last started on: a
    /// foreign connection is never written to, and a mirror turned only on
    /// one stalls (no error is given). Never panics.
    pub fn turn(&mut self, conn: &mut crate::Connection, now: u64) {
        self.pump(conn, now);
    }

    /// How many changes have been queued since the mirror was made: a
    /// count that only grows, so a task that remembers it knows changes
    /// came when it has moved (the changes may since have been taken). In
    /// any state.
    pub fn changes_queued(&self) -> u64 {
        self.feed.queued
    }

    /// True while changes wait to be taken by
    /// [`Mirror::poll_change`](super::Mirror::poll_change). In any state.
    pub fn has_changes(&self) -> bool {
        !self.feed.queue.is_empty()
    }

    /// The connection is gone and none will come (the adapter's task is
    /// ending): as [`Mirror::connection_lost`](super::Mirror::connection_lost),
    /// the writes in flight or waiting failing with `error`. When
    /// `Syncing` or `Live` the mirror becomes `Lost`, its values
    /// `Stale`; in any other state (never started, `Connecting`, already
    /// `Lost`) it does nothing, so calling it on every exit path is safe.
    /// The commands it had started stay the mirror's (their answers do
    /// nothing) until the connection's `Event::Closed` or the next
    /// `start`.
    ///
    /// Order at the end of a task: this first, then
    /// [`Mirror::write_refused`](super::Mirror::write_refused) for each write the adapter still holds,
    /// then [`Mirror::task_ended`](super::Mirror::task_ended); take the changes after that.
    pub fn connection_ended(&mut self, error: crate::Error) {
        self.lost(error);
    }

    /// The adapter's task has ended: queues `Change::Ended`, the feed's
    /// last change, once (a second call adds nothing). It changes nothing
    /// else: the state and the writes are as they were, so call
    /// [`Mirror::connection_ended`](super::Mirror::connection_ended) (and `write_refused` for the writes
    /// the adapter held) first, or a `Live` mirror's feed ends with writes
    /// still in flight. In any state.
    pub fn task_ended(&mut self) {
        if !self.feed.ended {
            self.feed.ended = true;
            self.feed.push(Change::Ended);
        }
    }

    /// A write the adapter took but never handed to
    /// [`Mirror::set_prepared`](super::Mirror::set_prepared) (its task ended or the connection was
    /// lost while it was queued, or `set_prepared` refused it) ended
    /// with `error`: queues `Change::WriteFailed` (never dropped from the
    /// feed). It touches no write of the mirror's own, so it is not for a
    /// write `set_prepared` accepted: that one ends by itself, and may
    /// still land. In any state.
    pub fn write_refused(&mut self, ono: u32, id: PropertyId, error: crate::Error) {
        self.feed.push(Change::WriteFailed { ono, id, error });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use alloc::vec::Vec;

    /// Past twice `max` other changes are dropped, but not a write's
    /// failure nor the end of the task.
    #[test]
    fn a_full_feed_still_queues_write_failures_and_the_end() {
        let mut feed = Feed::new(2, 10);
        for ono in 0..10 {
            feed.push(Change::ObjectAdded(ono));
        }
        let id = PropertyId { level: 4, index: 1 };
        let failed = Change::WriteFailed {
            ono: 1,
            id,
            error: Error::TaskEnded,
        };
        feed.push(failed.clone());
        feed.push(Change::Ended);
        let all: Vec<Change> = core::iter::from_fn(|| feed.pop()).collect();
        assert!(all.contains(&Change::Overflow), "{all:?}");
        assert!(all.ends_with(&[failed, Change::Ended]), "{all:?}");
    }

    /// `Object` changes: one per object waiting, not counted in `max`,
    /// up to `max_objects`, then dropped with one `Overflow`.
    #[test]
    fn object_changes_wait_apart_once_per_object() {
        let mut feed = Feed::new(2, 3);
        for ono in [1, 2, 1, 3, 2, 4, 5] {
            feed.push(Change::Object(ono));
        }
        let id = PropertyId { level: 4, index: 1 };
        feed.push(Change::Property { ono: 1, id });
        feed.push(Change::Property { ono: 2, id });
        let all: Vec<Change> = core::iter::from_fn(|| feed.pop()).collect();
        assert_eq!(
            all,
            [
                Change::Object(1),
                Change::Object(2),
                Change::Object(3),
                Change::Overflow,
                Change::Property { ono: 1, id },
            ]
        );
        // Taken, an object's change is queued again.
        feed.push(Change::Object(1));
        assert_eq!(feed.pop(), Some(Change::Object(1)));
    }
}
