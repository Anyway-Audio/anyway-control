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
}

impl Feed {
    pub(super) fn new(max: usize) -> Feed {
        Feed {
            queue: VecDeque::new(),
            waiting: BTreeSet::new(),
            overflowed: false,
            max,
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
        }
    }
}
