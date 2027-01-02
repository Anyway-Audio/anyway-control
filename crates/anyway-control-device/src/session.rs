// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::{Grant, Role};
use alloc::vec::Vec;
use anyway_control_ocp1::{encode_pdu, Framer, Heartbeat, KeepAlive, Pdu};

/// One controller's connection: the bytes it sent that do not yet form a
/// whole PDU, the bytes queued for it, and its heartbeat.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) framer: Framer,
    pub(crate) out: Vec<u8>,
    /// Who the session is and what it may do.
    pub(crate) grant: Grant,
    /// The controller's last keep-alive interval (none until it sends one,
    /// or after it sent one of zero), when a PDU was last received and when
    /// anything was last queued: the timer the controller's connection
    /// keeps too.
    heartbeat: Heartbeat,
    /// When a read of this session's own connection, begun at that time,
    /// last found nothing waiting; `None` while the host does not say
    /// ([`Device::read_empty`]), when silence is judged by the clock alone.
    empty_at: Option<u64>,
    /// Its last command that was refused.
    pub(crate) refused: Option<crate::context::RefusedCommand>,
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
            heartbeat: Heartbeat::new(None, now),
            empty_at: None,
            refused: None,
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
                self.heartbeat.sent(now);
                return Ok(());
            }
        };
        self.out.truncate(start);
        result
    }

    /// Records that a whole PDU arrived at `now`.
    pub(crate) fn received(&mut self, now: u64) {
        self.heartbeat.received(now);
    }

    /// The heartbeat's interval in ms; `None` without a heartbeat (no
    /// keep-alive received, or the heartbeat turned off with one of zero).
    pub(crate) fn heartbeat_ms(&self) -> Option<u64> {
        self.heartbeat.interval_ms()
    }

    /// When a whole PDU was last received (or the session opened), in ms.
    pub(crate) fn last_received(&self) -> u64 {
        self.heartbeat.last_received()
    }

    /// Takes the controller's keep-alive interval; `None` (interval zero)
    /// turns the heartbeat off.
    pub(crate) fn set_heartbeat(&mut self, heartbeat: Option<KeepAlive>) {
        self.heartbeat.set_interval(heartbeat);
    }

    /// The earliest time [`Session::tick`] has something to do; `None`
    /// without a heartbeat. A deadline past `u64::MAX` never falls due.
    pub(crate) fn next_due(&self) -> Option<u64> {
        self.heartbeat.next_due()
    }

    /// A read of the session's own connection, begun at `at`, found nothing
    /// waiting.
    pub(crate) fn read_empty(&mut self, at: u64) {
        self.empty_at = Some(self.empty_at.map_or(at, |e| e.max(at)));
    }

    /// Whether silence from `deadline` on is shown: a read of the session's
    /// own connection, begun at or after `deadline`, found nothing. True
    /// whenever the host does not report its reads (silence is then judged
    /// by the clock alone).
    pub(crate) fn silence_shown(&self, deadline: u64) -> bool {
        self.empty_at.is_none_or(|at| at >= deadline)
    }

    /// What is due at `now`: closing first, then a keep-alive. Silence closes
    /// a session only once it is shown ([`Session::silence_shown`]): a
    /// server that was slow to read what its controller sent must read
    /// before it judges.
    pub(crate) fn tick(&self, now: u64) -> Due {
        if let Some(at) = self.heartbeat.silent_at() {
            if now >= at && self.silence_shown(at) {
                return Due::Close;
            }
        }
        match (self.heartbeat.send_at(), self.heartbeat.interval()) {
            (Some(at), Some(k)) if now >= at => Due::KeepAlive(k),
            _ => Due::Nothing,
        }
    }
}
