// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The locks of the controller's side, and the one order they are taken in.
//!
//! **While one is held no other is taken, nothing is called that was given
//! from outside, and nothing is waited for**: no channel that can be full, no
//! browse, no thread. With one exception, which is needed: whoever looks at
//! the [`Reader`](super::reader::Reader)'s list asks for each device
//! whether it may be called, a thousand times for a thousand devices. So
//! there is an order of two:
//!
//! 1. [`Place::List`]: the Reader's list;
//! 2. [`Place::Rules`]: what decides whether an address is called: a
//!    `browse::Door`, what a search knows, a program's own filter. With one
//!    of these held nothing else is taken, not another of the same place
//!    either.
//!
//! A build with debug assertions panics where a thread takes them otherwise,
//! at the first time and not only when two threads meet.

use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(debug_assertions)]
thread_local! {
    /// The places this thread holds, one bit each.
    static HELD: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Where a lock stands in the order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Place {
    /// The Reader's list.
    List = 1,
    /// Whether an address may be called.
    Rules = 2,
}

/// A mutex with its place in the order.
#[derive(Debug)]
pub struct Ordered<T> {
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    place: Place,
    inner: Mutex<T>,
}

/// The lock, until this is dropped.
#[derive(Debug)]
pub struct Held<'a, T> {
    #[cfg(debug_assertions)]
    place: Place,
    inner: MutexGuard<'a, T>,
}

impl<T> Ordered<T> {
    /// A lock at this place.
    pub const fn new(place: Place, inner: T) -> Ordered<T> {
        Ordered {
            place,
            inner: Mutex::new(inner),
        }
    }

    /// Waits for it. After a panic of somebody who held it, it is given all
    /// the same: nothing in here is left half made between two calls.
    ///
    /// # Panics
    ///
    /// With debug assertions, when this thread holds one of this place or
    /// of a later one.
    pub fn lock(&self) -> Held<'_, T> {
        #[cfg(debug_assertions)]
        HELD.with(|held| {
            let place = self.place as u8;
            assert!(
                held.get() < place,
                "{:?} is locked while a lock of its place or a later one is held",
                self.place
            );
            held.set(held.get() | place);
        });
        Held {
            #[cfg(debug_assertions)]
            place: self.place,
            inner: self.inner.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}

/// To be called before anything that was given from outside is called, or
/// is waited for.
///
/// # Panics
///
/// With debug assertions, when this thread holds one of these locks.
pub fn none_is_held() {
    #[cfg(debug_assertions)]
    HELD.with(|held| assert_eq!(held.get(), 0, "called with a lock held"));
}

impl<T> Deref for Held<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> DerefMut for Held<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

#[cfg(debug_assertions)]
impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        HELD.with(|held| held.set(held.get() & !(self.place as u8)));
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    #[test]
    fn a_wrong_order_shows_without_a_second_thread() {
        let (list, rules) = (Ordered::new(Place::List, 1), Ordered::new(Place::Rules, 2));
        let panics = |f: &dyn Fn()| catch_unwind(AssertUnwindSafe(f)).is_err();
        assert_eq!(*list.lock() + *rules.lock(), 3);
        none_is_held();
        let held = rules.lock();
        assert!(panics(&|| drop(list.lock())), "the other way round");
        let other = Ordered::new(Place::Rules, 3);
        assert!(panics(&|| drop(other.lock())), "two of one place");
        assert!(panics(&none_is_held));
        drop(held);
        let held = list.lock();
        assert!(panics(&|| drop(list.lock())), "the same twice");
        drop(rules.lock());
        assert!(panics(&none_is_held), "the list is still held");
        drop(held);
        none_is_held();
        drop(list.lock());
    }
}
