// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(feature = "wasm")]
pub mod bindings;
pub mod engine;
#[cfg(feature = "secure")]
pub mod secure;
#[cfg(feature = "secure-wasm")]
pub mod secure_bindings;
/// The JSON reader and writer, from `anyway-control-client` (feature
/// `json`), re-exported under its old path.
pub mod json {
    pub use anyway_control_client::json::*;
}
/// The controller session, which lives in `anyway-control-client` so that
/// every controller (this crate's WebAssembly engine, native hosts, the
/// phone's core) runs the one copy; re-exported here under its old path.
pub mod session {
    pub use anyway_control_client::session::*;
}
/// The one JSON form of AES70 values (`anyway_control_client::json::value`),
/// re-exported under its old path.
pub mod value {
    pub use anyway_control_client::json::value::*;
}

pub use engine::Engine;
pub use session::{
    Answered, Event, Options, Reason, RequestId, Session, State, TransportId,
    KEEP_ALIVE_CHANGE_MIN_MS, STABLE_LIVE_MS,
};

/// The controller core this crate wraps (`anyway-control-client`), with the
/// model and the wire protocol as `anyway_control_client::model` and
/// `anyway_control_client::ocp1`.
pub use anyway_control_client as controller;

/// This crate's rules that neither the standard nor the wire-format notes
/// settle, one entry per rule; do not present them as settled. The README
/// lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "a session asks for its first transport when it is made; a transport not opened within connect_timeout_ms, or closed before the session stayed Live for STABLE_LIVE_MS (10 s), is a failed attempt",
    "the wait after a failed attempt or a loss starts at first_retry_ms and doubles after each attempt that does not stay Live for STABLE_LIVE_MS, up to max_retry_ms; staying Live that long starts it again from first_retry_ms; each wait is shortened by a random part of up to a quarter of it, from Options::seed",
    "a keep-alive interval set while a transport is open with another interval drops that transport and asks at once for a new one, with no wait and no failed attempt counted, but no sooner than KEEP_ALIVE_CHANGE_MIN_MS (10 s) after that transport opened",
    "a call into the session later than the connection's next deadline by the keep-alive interval or more is a lapse, given once per deadline; with a keep-alive interval of 0 there are none",
    "every receive runs what is due, as handle_timeout does, except a keep-alive change waiting for KEEP_ALIVE_CHANGE_MIN_MS, which only handle_timeout makes",
    "the host's subscriptions are made again on every connection, each answer given; one refused (any error but Closed) is removed; the answer to one unsubscribed since is not given",
    "max_events bounds the notification, State, Subscribed and Lapse events waiting to be polled: past it a notification, Subscribed or Lapse is dropped and counted in one Dropped event, and a State replaces the latest State waiting, in that State's place, so the order between kinds of events is not kept while the queue is full; answers and the Dropped event are outside the bound, and reads and calls are Busy while the events waiting and the requests open reach max_events, so at most 2 * max_events + 1 events wait; the mirror's changes have their own bound, MirrorLimits::max_changes, and their own overflow change",
    "reads and calls need an open transport and are not queued across a loss; those open when it is lost fail with Closed",
];
