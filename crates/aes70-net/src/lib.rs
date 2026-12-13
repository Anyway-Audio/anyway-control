// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

/// Connecting a controller, and running the live mirror, over TCP and any
/// byte stream (feature `controller`).
#[cfg(feature = "controller")]
pub mod controller;

/// Serving a device over TCP and any byte stream (feature `device`).
#[cfg(feature = "device")]
pub mod device;

/// Rules of the network adapters that neither the standard nor the
/// wire-format notes settle, one entry per rule; do not present them as
/// settled. These are the mirror supervisor's (`controller::mirror`,
/// `controller::mirror_tcp`, `controller::MirrorHandle`) and the streams'
/// (shutdowns and `Interrupted`, both modules); the rules of the
/// cores themselves are in `aes70_device::PROVISIONAL` and
/// `aes70_controller::PROVISIONAL`. The README lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "mirror and mirror_tcp wait first_retry_ms after a failed attempt or a loss, doubled after each attempt that does not reach Live, up to max_retry_ms; a sync that reaches Live starts it again from first_retry_ms",
    "MirrorHandle keeps watch, unwatch and watch_all as each object's latest wish, watch_all clearing those before it, until the task hands them to the mirror on a connection",
    "a write MirrorHandle::set queued that the mirror then refuses ends with WriteFailed carrying the mirror's error; one still queued when the connection is lost carries Closed with the connection's reason",
    "MirrorHandle::set queues one value per property, a newer value replacing the queued one in its place; the properties queued count against max_changes with the mirror's own writes",
    "an attempt to connect fails when the connect closure returns an error (for mirror_tcp, when the connection is refused or the address does not resolve), past connect_timeout_ms, or when its connection is lost before the sync reaches Live; MirrorHandle::failed_attempts counts them since the mirror was last Live, and each wakes the wake function",
    "a write MirrorHandle::set queued, or the mirror held, when the task ends (panic, abort, runtime shutdown, even before its first poll) ends with WriteFailed carrying TaskEnded, then Change::Ended is queued; from then on is_running() is false, set() is TaskEnded at once, watch, unwatch and watch_all do nothing, and changed() resolves at once",
    "a controller connection's stream is shut down in a task of its own, given up to 5 s, unless it failed; at most 256 such shutdowns run at once in the whole process, across every tokio runtime in it, and a stream closed past that is dropped without a shutdown; a shutdown task on a runtime that is not being driven holds its place until that runtime runs it to its end or is dropped",
    "a stream that gives Interrupted 1024 times in a row, with no byte read or written between, is taken as failed (the device ends its session; the controller closes with CloseReason::Transport) and dropped without a shutdown; a controller-side shutdown stops retrying Interrupted after 1024",
];
