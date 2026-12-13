// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_ocp1::DEFAULT_MAX_PDU_LEN;

/// Bounds on what a connection holds, and its timing.
///
/// Built from [`Default`], fields set one by one: more may come, so it
/// cannot be written as a struct literal outside this crate.
///
/// ```
/// let mut limits = aes70_controller::Limits::default();
/// limits.command_timeout_ms = 2000;
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// The largest PDU accepted from the device, sync byte included
    /// (default [`DEFAULT_MAX_PDU_LEN`]).
    pub max_pdu_len: usize,
    /// Commands sent and not yet answered (default 8); the rest wait, in
    /// order.
    pub max_outstanding: usize,
    /// Commands waiting to be sent (default 1024); past it `send` is
    /// `Error::Busy`.
    pub max_queued_commands: usize,
    /// Encoded bytes of the commands waiting to be sent (default 4 MiB);
    /// past it `send` is `Error::Busy`.
    pub max_queued_bytes: usize,
    /// Events not yet taken by `poll_event` (default 4096); past it the
    /// connection closes with `CloseReason::Limit("events")`.
    pub max_pending_events: usize,
    /// Bytes held by events not yet taken (default 4 MiB): answers'
    /// parameters and notifications' data; past it the connection closes
    /// with `CloseReason::Limit("event bytes")`.
    pub max_pending_event_bytes: usize,
    /// How long a sent command waits for its answer, in ms (default 5000).
    pub command_timeout_ms: u64,
    /// The keep-alive interval, in ms (default 1000); 0 sends none and
    /// never closes for silence.
    pub keep_alive_ms: u32,
    /// (emitter, event) pairs subscribed or on their way (default 65,536);
    /// past it `subscribe` for a new pair is `Error::Busy`.
    pub max_subscriptions: usize,
    /// Bytes queued for the device and not yet taken by
    /// `Connection::transmit` (default 1 MiB): a command, subscription or
    /// write that would take them past it is `Error::OutputFull` and
    /// queues nothing (`Error::PduTooLarge`, for good, when its PDU alone
    /// is past it). Only new commands are refused: those already waiting
    /// for a slot still go out as slots free, so the bytes can pass it by
    /// up to `max_queued_bytes` (and the TCP task holds up to one more
    /// chunk the socket has not taken). Keep-alives are still queued; over
    /// it for three keep-alive intervals, the connection closes with
    /// `CloseReason::Limit("output bytes")` (never without keep-alives).
    pub max_output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_pdu_len: DEFAULT_MAX_PDU_LEN,
            max_outstanding: 8,
            max_queued_commands: 1024,
            max_queued_bytes: 4 << 20,
            max_pending_events: 4096,
            max_pending_event_bytes: 4 << 20,
            command_timeout_ms: 5000,
            keep_alive_ms: 1000,
            max_subscriptions: 65_536,
            max_output_bytes: 1 << 20,
        }
    }
}
