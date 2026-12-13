// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![doc = include_str!("../README.md")]

#[cfg(feature = "wasm")]
pub mod bindings;
pub mod engine;
pub mod json;
pub mod session;
pub mod value;

pub use engine::Engine;
pub use session::{
    Answered, Event, Options, Reason, RequestId, Session, State, TransportId,
    KEEP_ALIVE_CHANGE_MIN_MS, STABLE_LIVE_MS,
};

/// The controller core this crate wraps (`aes70-controller`), with the
/// model and the wire protocol as `aes70_controller::model` and
/// `aes70_controller::ocp1`.
pub use aes70_controller as controller;

/// This crate's rules that neither the standard nor the wire-format notes
/// settle, one entry per rule; do not present them as settled. The README
/// lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "a session asks for its first transport when it is made; a transport not opened within connect_timeout_ms, or closed before the session stayed Live for STABLE_LIVE_MS (10 s), is a failed attempt",
    "the wait after a failed attempt or a loss starts at first_retry_ms and doubles after each attempt that does not stay Live for STABLE_LIVE_MS, up to max_retry_ms; staying Live that long starts it again from first_retry_ms; each wait is shortened by a random part of up to a quarter of it, from Options::seed",
    "a keep-alive interval set while a transport is open with another interval drops that transport and asks at once for a new one, with no wait and no failed attempt counted, but no sooner than KEEP_ALIVE_CHANGE_MIN_MS (10 s) after that transport opened",
    "a call into the session later than the connection's next deadline by the keep-alive interval or more is a lapse, given once per deadline; with a keep-alive interval of 0 there are none",
    "every receive runs what is due, as handle_timeout does",
    "the host's subscriptions are made again on every connection, each answer given; one refused (any error but Closed) is removed; the answer to one unsubscribed since is not given",
    "at most max_events events wait to be polled: past it a notification, Subscribed or Lapse is dropped and counted in one Dropped event, a State replaces the latest State waiting, and reads and calls are Busy",
    "reads and calls need an open transport and are not queued across a loss; those open when it is lost fail with Closed",
];
