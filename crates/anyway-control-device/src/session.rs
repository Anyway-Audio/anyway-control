// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::{Grant, Role};
use alloc::vec::Vec;
use anyway_control_ocp1::{encode_pdu, Framer, KeepAlive, Pdu};

/// One controller's connection: the bytes it sent that do not yet form a
/// whole PDU, the bytes queued for it, and its heartbeat.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) framer: Framer,
    pub(crate) out: Vec<u8>,
    /// Who the session is and what it may do.
    pub(crate) grant: Grant,
    /// The controller's last keep-alive interval; `None` until it sends one,
    /// or after it sent one of zero.
    heartbeat: Option<KeepAlive>,
    /// When a PDU was last received (or the session opened), in ms.
    last_received: u64,
    /// When anything was last queued (or the session opened), in ms.
    last_sent: u64,
}

/// Why a PDU was not queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueueError {
    /// It would take the queue past `Limits::max_queued_bytes`; the session
    /// is to be closed.
    Full,
    /// It does not encode.
    Encode,
}

/// What [`Session::tick`] found due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Due {
    Nothing,
    /// A keep-alive is to be queued, in this form and value.
    KeepAlive(KeepAlive),
    /// Nothing has been received for three intervals.
    Close,
}

impl Session {
    /// A session opened at `now` with `grant`, whose PDUs may be at most `max_pdu_len`
    /// bytes long.
    pub(crate) fn new(max_pdu_len: usize, now: u64, grant: Grant) -> Session {
        Session {
            framer: Framer::new(max_pdu_len),
            out: Vec::new(),
            grant,
            heartbeat: None,
            last_received: now,
            last_sent: now,
        }
    }

    /// Whether the session holds a read-only seat: its role is
    /// [`Role::Viewer`] (see `Limits::read_only_seats`).
    pub(crate) fn read_only(&self) -> bool {
        self.grant.role == Role::Viewer
    }

    /// How many more bytes may be queued under `max_queued_bytes`.
    pub(crate) fn room(&self, max_queued_bytes: usize) -> usize {
        max_queued_bytes.saturating_sub(self.out.len())
    }

    /// Queues `pdu` at `now` when it encodes and fits in [`Session::room`];
    /// the one place responses, notifications and keep-alives are queued. On
    /// `Err` the queue is left as it was.
    pub(crate) fn queue(
        &mut self,
        pdu: &Pdu<'_>,
        max_queued_bytes: usize,
        now: u64,
    ) -> Result<(), QueueError> {
        let start = self.out.len();
        let result = match encode_pdu(pdu, &mut self.out) {
            Err(_) => Err(QueueError::Encode),
            Ok(()) if self.out.len() > max_queued_bytes => Err(QueueError::Full),
            Ok(()) => {
                self.last_sent = now;
                return Ok(());
            }
        };
        self.out.truncate(start);
        result
    }

    /// Records that a whole PDU arrived at `now`.
    pub(crate) fn received(&mut self, now: u64) {
        self.last_received = now;
    }

    /// The heartbeat's interval in ms; `None` without a heartbeat (no
    /// keep-alive received, or the heartbeat turned off with one of zero).
    pub(crate) fn heartbeat_ms(&self) -> Option<u64> {
        Some(match self.heartbeat? {
            KeepAlive::Seconds(s) => u64::from(s).saturating_mul(1000),
            KeepAlive::Millis(ms) => u64::from(ms),
        })
    }

    /// When a whole PDU was last received (or the session opened), in ms.
    pub(crate) fn last_received(&self) -> u64 {
        self.last_received
    }

    /// Takes the controller's keep-alive interval; `None` (interval zero)
    /// turns the heartbeat off.
    pub(crate) fn set_heartbeat(&mut self, heartbeat: Option<KeepAlive>) {
        self.heartbeat = heartbeat;
    }

    /// The earliest time [`Session::tick`] has something to do; `None`
    /// without a heartbeat. A deadline past `u64::MAX` never falls due.
    pub(crate) fn next_due(&self) -> Option<u64> {
        let (send, close) = self.deadlines()?;
        send.into_iter().chain(close).min()
    }

    /// What is due at `now`: closing first, then a keep-alive.
    pub(crate) fn tick(&self, now: u64) -> Due {
        let (Some(heartbeat), Some((send, close))) = (self.heartbeat, self.deadlines()) else {
            return Due::Nothing;
        };
        if close.is_some_and(|t| now >= t) {
            Due::Close
        } else if send.is_some_and(|t| now >= t) {
            Due::KeepAlive(heartbeat)
        } else {
            Due::Nothing
        }
    }

    /// When a keep-alive is to be sent (one interval after the last thing
    /// queued) and when the session is to close (three intervals after the
    /// last PDU received); `None` without a heartbeat, and either deadline
    /// `None` when it would pass `u64::MAX`.
    fn deadlines(&self) -> Option<(Option<u64>, Option<u64>)> {
        let interval = self.heartbeat_ms()?;
        // At most 3 * u32::MAX, so this never saturates.
        let silence = interval.saturating_mul(3);
        Some((
            self.last_sent.checked_add(interval),
            self.last_received.checked_add(silence),
        ))
    }
}
