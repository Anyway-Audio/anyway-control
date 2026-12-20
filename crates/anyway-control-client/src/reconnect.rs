// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! When a controller tries again: [`Backoff`] (the waits between attempts)
//! and [`Reconnect`] (which attempts count as failed, and when the waits
//! start again from the first). No I/O and no clock: times are the
//! caller's monotonic milliseconds.
//!
//! Every controller of this workspace reconnects by these: the browser's
//! [`Session`](crate::session::Session) (through `anyway-control-web`), the
//! native live mirror (`anyway-control-net`'s `mirror`, which the desktop
//! tools and the phone run), so a device that drops its controllers sees
//! them all come back the same way: spread out by jitter, and backing off
//! while it keeps failing, even when each attempt briefly reaches `Live`.

/// How long a connection must stay `Live` before the wait between attempts
/// starts again from the first (and the failed attempts from 0): a device
/// that reaches `Live` and then fails at once is still backed off.
pub const STABLE_LIVE_MS: u64 = 10_000;

/// The waits between attempts: `first` ms, doubling after each to `max`,
/// each shortened by a random part of up to a quarter of it, so that many
/// controllers that lost a device at once do not all come back at once.
/// The randomness is seeded: the same seed gives the same waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backoff {
    first: u64,
    max: u64,
    delay: u64,
    rng: u64,
}

impl Backoff {
    /// Waits from `first_ms` (0 counts as 1) doubling to `max_ms` (at least
    /// the first), their jitter seeded by `seed`.
    pub fn new(first_ms: u64, max_ms: u64, seed: u64) -> Backoff {
        let first = first_ms.max(1);
        Backoff {
            first,
            max: max_ms.max(first),
            delay: first,
            rng: match seed ^ 0x9E37_79B9_7F4A_7C15 {
                // xorshift stays at 0 for good: no jitter. That one seed
                // takes another state.
                0 => 0x2545_F491_4F6C_DD1D,
                state => state,
            },
        }
    }

    /// The next wait, in ms: the current delay less up to a quarter of it.
    /// The delay then doubles, up to the longest.
    pub fn next_wait(&mut self) -> u64 {
        let delay = self.delay;
        let wait = delay - self.random() % (delay / 4 + 1);
        self.delay = delay.saturating_mul(2).min(self.max);
        wait
    }

    /// The delay the next wait is drawn from, before its jitter.
    pub fn delay(&self) -> u64 {
        self.delay
    }

    /// The next wait is drawn from the first delay again.
    pub fn reset(&mut self) {
        self.delay = self.first;
    }

    /// xorshift64*: jitter only.
    fn random(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// One controller's reconnection schedule, over attempt after attempt.
///
/// The caller tells it what happens: [`Reconnect::opened`] when a
/// connection is made, [`Reconnect::live`] whenever its mirror (or
/// whatever the controller syncs) is `Live`, and [`Reconnect::ended`] when
/// the connection is lost or an attempt fails; `ended` gives the wait
/// before the next attempt. A connection counts as good only once it has
/// stayed `Live` for [`STABLE_LIVE_MS`]: then the failed attempts go back
/// to 0 and the waits start again from the first. An attempt that did not
/// open, or a connection lost before that, is a failed attempt, and the
/// wait keeps doubling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reconnect {
    backoff: Backoff,
    /// When the open connection was first seen `Live`.
    live_since: Option<u64>,
    /// The open connection has stayed `Live` for `STABLE_LIVE_MS`.
    stable: bool,
    failed_attempts: u32,
}

impl Reconnect {
    /// A schedule whose waits are `backoff`'s.
    pub fn new(backoff: Backoff) -> Reconnect {
        Reconnect {
            backoff,
            live_since: None,
            stable: false,
            failed_attempts: 0,
        }
    }

    /// A connection opened: it has not been `Live` yet.
    pub fn opened(&mut self) {
        self.live_since = None;
        self.stable = false;
    }

    /// The open connection is `Live` at `now`; the first call for a
    /// connection starts its [`STABLE_LIVE_MS`]. Checks it, as
    /// [`Reconnect::check`] does.
    pub fn live(&mut self, now: u64) {
        self.live_since.get_or_insert(now);
        self.check(now);
    }

    /// When the open connection will have stayed `Live` long enough;
    /// `None` when it is not `Live`, or already has.
    pub fn stable_at(&self) -> Option<u64> {
        match (self.live_since, self.stable) {
            (Some(t), false) => Some(t.saturating_add(STABLE_LIVE_MS)),
            _ => None,
        }
    }

    /// Whether the open connection has stayed `Live` for
    /// [`STABLE_LIVE_MS`] by `now`; the first time it has, the failed
    /// attempts go back to 0 and the waits start again from the first.
    pub fn check(&mut self, now: u64) -> bool {
        if !self.stable && self.stable_at().is_some_and(|t| now >= t) {
            self.stable = true;
            self.failed_attempts = 0;
            self.backoff.reset();
        }
        self.stable
    }

    /// The connection was lost, or the attempt failed, at `now`: counted
    /// as a failed attempt unless the connection had stayed `Live` for
    /// [`STABLE_LIVE_MS`]. The wait before the next attempt, in ms.
    pub fn ended(&mut self, now: u64) -> u64 {
        if !self.check(now) {
            self.failed_attempts = self.failed_attempts.saturating_add(1);
        }
        self.live_since = None;
        self.stable = false;
        self.backoff.next_wait()
    }

    /// Attempts that failed since a connection last stayed `Live` for
    /// [`STABLE_LIVE_MS`]: one that did not open, or was lost before that.
    pub fn failed_attempts(&self) -> u32 {
        self.failed_attempts
    }

    /// The waits.
    pub fn backoff(&self) -> &Backoff {
        &self.backoff
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn waits_double_to_the_cap_each_shortened_by_up_to_a_quarter() {
        let mut b = Backoff::new(1000, 30_000, 7);
        let delays = [1000, 2000, 4000, 8000, 16_000, 30_000, 30_000];
        for d in delays {
            assert_eq!(b.delay(), d);
            let w = b.next_wait();
            assert!(w <= d && w >= d - d / 4, "{w} from {d}");
        }
        b.reset();
        assert_eq!(b.delay(), 1000);
    }

    /// The seed whose state would be 0 (xorshift's fixed point) still
    /// gives jitter.
    #[test]
    fn no_seed_gives_waits_without_jitter() {
        let mut b = Backoff::new(1_000_000, 1_000_000, 0x9E37_79B9_7F4A_7C15);
        let waits: Vec<u64> = (0..8).map(|_| b.next_wait()).collect();
        assert!(waits.iter().any(|&w| w != 1_000_000), "{waits:?}");
    }

    #[test]
    fn zero_first_counts_as_one_and_the_cap_is_at_least_the_first() {
        let mut b = Backoff::new(0, 0, 1);
        assert_eq!(b.next_wait(), 1);
        assert_eq!(b.next_wait(), 1);
        let mut b = Backoff::new(500, 100, 1);
        assert_eq!(b.delay(), 500);
        b.next_wait();
        assert_eq!(b.delay(), 500);
    }

    /// D1 of the one-base audit: a device that reaches `Live` and drops
    /// at once is backed off, not retried at the first delay for ever.
    #[test]
    fn a_connection_lost_soon_after_live_is_still_a_failure() {
        let mut r = Reconnect::new(Backoff::new(1000, 30_000, 3));
        let mut now = 0;
        let mut delays = Vec::new();
        for _ in 0..6 {
            r.opened();
            now += 50;
            r.live(now);
            now += STABLE_LIVE_MS - 1;
            delays.push(r.backoff().delay());
            now += r.ended(now);
        }
        assert_eq!(delays, [1000, 2000, 4000, 8000, 16_000, 30_000]);
        assert_eq!(r.failed_attempts(), 6);
    }

    #[test]
    fn staying_live_long_enough_starts_the_waits_again() {
        let mut r = Reconnect::new(Backoff::new(1000, 30_000, 3));
        for _ in 0..3 {
            r.ended(0);
        }
        assert_eq!((r.failed_attempts(), r.backoff().delay()), (3, 8000));
        r.opened();
        r.live(100);
        assert_eq!(r.stable_at(), Some(100 + STABLE_LIVE_MS));
        assert!(!r.check(100 + STABLE_LIVE_MS - 1));
        assert_eq!(r.failed_attempts(), 3);
        assert!(r.check(100 + STABLE_LIVE_MS));
        assert_eq!((r.failed_attempts(), r.backoff().delay()), (0, 1000));
        assert_eq!(r.stable_at(), None);
        let wait = r.ended(20_000);
        assert!((750..=1000).contains(&wait));
        assert_eq!(r.failed_attempts(), 0);
    }

    /// Lost after `STABLE_LIVE_MS` with nobody having called `check`: the
    /// loss itself checks.
    #[test]
    fn a_loss_after_long_enough_is_not_a_failure() {
        let mut r = Reconnect::new(Backoff::new(1000, 30_000, 3));
        r.ended(0);
        r.opened();
        r.live(10);
        r.ended(10 + STABLE_LIVE_MS);
        assert_eq!(r.failed_attempts(), 0);
    }

    /// Controllers with different seeds that lose a flapping device at the
    /// same moments do not retry in lockstep: their attempts spread out.
    #[test]
    fn flapping_controllers_do_not_retry_in_lockstep() {
        const CONTROLLERS: u64 = 16;
        let mut schedules: Vec<Reconnect> = (0..CONTROLLERS)
            .map(|seed| Reconnect::new(Backoff::new(1000, 30_000, seed * 0x1234_5678 + 1)))
            .collect();
        // The device comes up, every controller is Live within 100 ms, and
        // the device drops them all 2 s later; five times.
        for round in 0..5u64 {
            let mut retries: Vec<u64> = schedules
                .iter_mut()
                .map(|r| {
                    r.opened();
                    r.live(round * 100_000 + 100);
                    r.ended(round * 100_000 + 2000)
                })
                .collect();
            retries.sort_unstable();
            retries.dedup();
            assert!(
                retries.len() as u64 >= CONTROLLERS / 2,
                "round {round}: {retries:?}"
            );
            let d = 1000u64 << round;
            assert!(retries.iter().all(|&w| w <= d && w >= d - d / 4));
        }
    }
}
