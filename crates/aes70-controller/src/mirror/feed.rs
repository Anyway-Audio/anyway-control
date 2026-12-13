// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The change feed: changes in order, a property's change queued once
//! while it waits, and one `Overflow` when the feed is full.

use super::Change;
use aes70_model::PropertyId;
use alloc::collections::{BTreeSet, VecDeque};

/// The changes not yet taken. Up to `max` changes wait. Past it a new
/// property change is dropped and one `Overflow` is queued (until it is
/// taken); other changes are still queued, up to twice `max`, past which
/// they are dropped too (the `Overflow` already tells the reader to
/// re-read). `State`, `Identity` and `Truncated`, a handful in a mirror's
/// life, are always queued.
#[derive(Debug)]
pub(super) struct Feed {
    queue: VecDeque<Change>,
    /// The (object, property) pairs with a `Property` change waiting.
    waiting: BTreeSet<(u32, PropertyId)>,
    overflowed: bool,
    max: usize,
    /// Changes queued since the feed was made, `Overflow` included.
    queued: u64,
}

impl Feed {
    pub(super) fn new(max: usize) -> Feed {
        Feed {
            queue: VecDeque::new(),
            waiting: BTreeSet::new(),
            overflowed: false,
            max,
            queued: 0,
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
            Change::State(_) | Change::Identity | Change::Truncated => {}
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
            Change::Overflow => self.overflowed = false,
            _ => {}
        }
        Some(change)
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

    /// A write handed over for the mirror ended without reaching it.
    pub(crate) fn write_refused(&mut self, ono: u32, id: PropertyId, error: crate::Error) {
        self.feed.push(Change::WriteFailed { ono, id, error });
    }
}
