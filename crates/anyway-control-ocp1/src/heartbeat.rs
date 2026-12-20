// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! [`Heartbeat`]: the keep-alive timer of one OCP.1 connection, for both
//! ends. The controller's connection (`anyway-control-client`) and the
//! device's session (`anyway-control-device`) keep time with it, so the
//! two sides cannot drift apart on when a keep-alive is due or when
//! silence ends a connection.

use crate::KeepAlive;

/// What [`Heartbeat::due`] finds at a moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Nothing yet.
    Nothing,
    /// A keep-alive is to be sent: an interval has passed with nothing
    /// sent.
    Send,
    /// Nothing has been received for three intervals: the connection is
    /// to be closed. Checked before [`Due::Send`].
    Silent,
}

/// The interval of `keep_alive` in ms; 0 for an interval of zero.
pub fn keep_alive_ms(keep_alive: KeepAlive) -> u64 {
    match keep_alive {
        KeepAlive::Seconds(s) => u64::from(s).saturating_mul(1000),
        KeepAlive::Millis(ms) => u64::from(ms),
    }
}

/// The keep-alive form of `ms`: seconds when it is a whole number of them
/// that fits, else milliseconds; `None` for 0.
pub fn keep_alive_form(ms: u32) -> Option<KeepAlive> {
    if ms == 0 {
        return None;
    }
    if ms.is_multiple_of(1000) {
        if let Ok(s) = u16::try_from(ms / 1000) {
            return Some(KeepAlive::Seconds(s));
        }
    }
    Some(KeepAlive::Millis(ms))
}

/// One connection's keep-alive timer: when a keep-alive is due (one
/// interval after the last thing sent) and when silence closes the
/// connection (three intervals after the last whole PDU received). No
/// I/O and no clock: times are the caller's monotonic milliseconds.
///
/// Without an interval (none declared, or one of zero) nothing is ever
/// due. A deadline past `u64::MAX` never falls due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    interval: Option<KeepAlive>,
    last_sent: u64,
    last_received: u64,
}

impl Heartbeat {
    /// A timer started at `now`, with `interval` (`None`, or an interval of
    /// zero: no heartbeat).
    pub fn new(interval: Option<KeepAlive>, now: u64) -> Heartbeat {
        let mut h = Heartbeat {
            interval: None,
            last_sent: now,
            last_received: now,
        };
        h.set_interval(interval);
        h
    }

    /// Takes a new interval (`None`, or one of zero, turns it off). The
    /// times of the last PDU sent and received stay.
    pub fn set_interval(&mut self, interval: Option<KeepAlive>) {
        self.interval = interval.filter(|&k| keep_alive_ms(k) != 0);
    }

    /// The interval in the form it was given; `None` without one.
    pub fn interval(&self) -> Option<KeepAlive> {
        self.interval
    }

    /// The interval in ms; `None` without one.
    pub fn interval_ms(&self) -> Option<u64> {
        self.interval.map(keep_alive_ms)
    }

    /// Something was sent at `now`.
    pub fn sent(&mut self, now: u64) {
        self.last_sent = now;
    }

    /// A whole PDU was received at `now`.
    pub fn received(&mut self, now: u64) {
        self.last_received = now;
    }

    /// When a whole PDU was last received (or the timer started).
    pub fn last_received(&self) -> u64 {
        self.last_received
    }

    /// When a keep-alive is next due; `None` without an interval.
    pub fn send_at(&self) -> Option<u64> {
        self.last_sent.checked_add(self.interval_ms()?)
    }

    /// When silence closes the connection; `None` without an interval.
    pub fn silent_at(&self) -> Option<u64> {
        // At most 3 * u32::MAX ms (or 3 * u16::MAX s): never saturates.
        self.last_received
            .checked_add(self.interval_ms()?.saturating_mul(3))
    }

    /// The earlier of [`Heartbeat::send_at`] and [`Heartbeat::silent_at`].
    pub fn next_due(&self) -> Option<u64> {
        self.send_at().into_iter().chain(self.silent_at()).min()
    }

    /// What is due at `now`: silence first, then a keep-alive.
    pub fn due(&self, now: u64) -> Due {
        if self.silent_at().is_some_and(|t| now >= t) {
            Due::Silent
        } else if self.send_at().is_some_and(|t| now >= t) {
            Due::Send
        } else {
            Due::Nothing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_due_without_an_interval() {
        for k in [
            None,
            Some(KeepAlive::Seconds(0)),
            Some(KeepAlive::Millis(0)),
        ] {
            let h = Heartbeat::new(k, 0);
            assert_eq!(h.next_due(), None);
            assert_eq!(h.due(u64::MAX), Due::Nothing);
        }
    }

    #[test]
    fn a_keep_alive_after_an_interval_silence_after_three() {
        let mut h = Heartbeat::new(Some(KeepAlive::Seconds(1)), 100);
        assert_eq!(h.next_due(), Some(1100));
        assert_eq!(h.due(1099), Due::Nothing);
        assert_eq!(h.due(1100), Due::Send);
        h.sent(1100);
        h.received(1500);
        assert_eq!(h.send_at(), Some(2100));
        assert_eq!(h.silent_at(), Some(4500));
        h.sent(4400);
        assert_eq!(h.due(4500), Due::Silent);
    }

    #[test]
    fn deadlines_past_the_end_of_time_never_fall_due() {
        let h = Heartbeat::new(Some(KeepAlive::Millis(u32::MAX)), u64::MAX - 5);
        assert_eq!(h.next_due(), None);
        assert_eq!(h.due(u64::MAX), Due::Nothing);
    }

    #[test]
    fn forms() {
        assert_eq!(keep_alive_form(0), None);
        assert_eq!(keep_alive_form(1000), Some(KeepAlive::Seconds(1)));
        assert_eq!(keep_alive_form(1500), Some(KeepAlive::Millis(1500)));
        assert_eq!(
            keep_alive_form(70_000_000),
            Some(KeepAlive::Millis(70_000_000))
        );
        assert_eq!(keep_alive_ms(KeepAlive::Seconds(3)), 3000);
    }
}
