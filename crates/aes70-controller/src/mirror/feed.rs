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
/// re-read). `State`, `Identity`, `Truncated` and `Ended`, a handful in
/// a mirror's life, are always queued, and so is `WriteFailed`, which the
/// copy cannot show. Those waiting bound the writes: `set` is `Busy`
/// while `max_changes` wait, whatever the property, and with the writes
/// not yet ended they count against `max_changes` for a new property. A
/// write accepted can still add at most three (in flight, waiting, and in
/// the TCP handle's queue), so fewer than four times `max_changes` wait.
#[derive(Debug)]
pub(super) struct Feed {
    queue: VecDeque<Change>,
    /// The (object, property) pairs with a `Property` change waiting.
    waiting: BTreeSet<(u32, PropertyId)>,
    /// The objects with an `Exception` change waiting.
    exceptions: BTreeSet<u32>,
    overflowed: bool,
    max: usize,
    /// Changes queued since the feed was made, `Overflow` included.
    queued: u64,
    /// `WriteFailed` changes waiting.
    failed: usize,
}

impl Feed {
    pub(super) fn new(max: usize) -> Feed {
        Feed {
            queue: VecDeque::new(),
            waiting: BTreeSet::new(),
            exceptions: BTreeSet::new(),
            overflowed: false,
            max,
            queued: 0,
            failed: 0,
        }
    }

    pub(super) fn push(&mut self, change: Change) {
        match change {
            Change::Property { ono, id } => {
                if self.waiting.contains(&(ono, id)) {
                    return;
                }
                if self.queue.len() >= self.max {
                    self.overflow();
                    return;
                }
                self.waiting.insert((ono, id));
            }
            Change::Exception(ono) => {
                if self.exceptions.contains(&ono) {
                    return;
                }
                if self.queue.len() >= self.max {
                    self.overflow();
                    if self.queue.len() >= self.max.saturating_mul(2) {
                        return;
                    }
                }
                self.exceptions.insert(ono);
            }
            Change::State(_) | Change::Identity | Change::Truncated | Change::Ended => {}
            Change::WriteFailed { .. } => self.failed += 1,
            _ => {
                if self.queue.len() >= self.max {
                    self.overflow();
                    if self.queue.len() >= self.max.saturating_mul(2) {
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
            Change::Overflow => self.overflowed = false,
            Change::WriteFailed { .. } => self.failed -= 1,
            _ => {}
        }
        Some(change)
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

/// What the TCP task (`tcp_mirror`) needs of the mirror beyond its
/// public surface.
#[cfg(feature = "tokio")]
impl super::Mirror {
    /// Starts the work waiting that the connection has room for, as any
    /// call with `conn` does.
    pub(crate) fn turn(&mut self, conn: &mut crate::Connection, now: u64) {
        self.pump(conn, now);
    }

    /// Changes queued since the mirror was made: when it moves, changes
    /// came.
    pub(crate) fn changes_queued(&self) -> u64 {
        self.feed.queued
    }

    /// True while changes wait to be taken.
    pub(crate) fn has_changes(&self) -> bool {
        !self.feed.queue.is_empty()
    }

    /// The connection is gone and none will come (the TCP mirror's task
    /// ended): as [`Mirror::connection_lost`], the writes failing with
    /// `error`.
    pub(crate) fn connection_ended(&mut self, error: crate::Error) {
        self.lost(error);
    }

    /// The TCP mirror's task ended: the last change, `Ended`.
    pub(crate) fn task_ended(&mut self) {
        self.feed.push(Change::Ended);
    }

    /// A write handed over for the mirror ended without reaching it.
    pub(crate) fn write_refused(&mut self, ono: u32, id: PropertyId, error: crate::Error) {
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
        let mut feed = Feed::new(2);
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
}
