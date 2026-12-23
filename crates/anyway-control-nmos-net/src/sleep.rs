// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Whether this computer slept: it may have been carried anywhere.
//!
//! By two clocks that nobody sets, of which one stands still in sleep and the
//! other goes on, as Anyway Stream has it (`sleep.rs` there): `CLOCK_BOOTTIME`
//! and `CLOCK_MONOTONIC` on Linux, `CLOCK_MONOTONIC_RAW` and
//! `CLOCK_UPTIME_RAW` on macOS, interrupt time and unbiased interrupt time on
//! Windows. Never the time of day: it jumps when a computer has just got it
//! from NTP or PTP, and that is at the start of every show.
//!
//! Not run on a computer that slept. A virtual machine that its host stopped
//! shows on neither clock.

use std::time::Duration;

/// How long this computer has slept since it started. Only a difference of
/// two of these means anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Slept(i64);

/// Less than this is no sleep: the two clocks are read one after the other,
/// and a busy computer may do something else between.
const A_SLEEP: Duration = Duration::from_millis(50);

impl Slept {
    /// As it is now. The same always on a system whose clocks are not known.
    pub(crate) fn now() -> Slept {
        let mut best = (i64::MAX, 0);
        for _ in 0..3 {
            let Some((before, through, after)) = read() else {
                return Slept(0);
            };
            let took = after.saturating_sub(before);
            if took < best.0 {
                let between = before.saturating_add(took / 2);
                best = (took, through.saturating_sub(between));
            }
            if took < 1_000_000 {
                break;
            }
        }
        Slept(best.1)
    }

    /// Whether it slept between this and a later one.
    pub(crate) fn before(self, later: Slept) -> bool {
        let more = u64::try_from(later.0.saturating_sub(self.0)).unwrap_or(0);
        Duration::from_nanos(more) > A_SLEEP
    }

    #[cfg(test)]
    pub(crate) fn less(self, some: Duration) -> Slept {
        Slept(self.0 - i64::try_from(some.as_nanos()).unwrap())
    }

    #[cfg(test)]
    pub(crate) fn and(self, more: Duration) -> Slept {
        Slept(self.0 + i64::try_from(more.as_nanos()).unwrap())
    }
}

/// In nanoseconds: the clock that stands still, the one that goes on, and the
/// first again.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read() -> Option<(i64, i64, i64)> {
    #[cfg(target_os = "linux")]
    const CLOCKS: (libc::clockid_t, libc::clockid_t) =
        (libc::CLOCK_MONOTONIC, libc::CLOCK_BOOTTIME);
    #[cfg(target_os = "macos")]
    const CLOCKS: (libc::clockid_t, libc::clockid_t) =
        (libc::CLOCK_UPTIME_RAW, libc::CLOCK_MONOTONIC_RAW);
    // (32 bits wide on some systems.)
    #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
    let clock = |id| {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: it writes one timespec, through a pointer to a local.
        #[allow(unsafe_code)]
        let done = unsafe { libc::clock_gettime(id, &mut time) };
        let seconds = i64::from(time.tv_sec).saturating_mul(1_000_000_000);
        (done == 0).then(|| seconds.saturating_add(i64::from(time.tv_nsec)))
    };
    Some((clock(CLOCKS.0)?, clock(CLOCKS.1)?, clock(CLOCKS.0)?))
}

#[cfg(windows)]
fn read() -> Option<(i64, i64, i64)> {
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise,
    };
    let still = || {
        let mut count = 0u64;
        // SAFETY: it writes one u64, through a pointer to a local.
        #[allow(unsafe_code)]
        unsafe {
            QueryUnbiasedInterruptTimePrecise(&mut count)
        };
        i64::try_from(count).unwrap_or(i64::MAX).saturating_mul(100)
    };
    let through = || {
        let mut count = 0u64;
        // SAFETY: as above.
        #[allow(unsafe_code)]
        unsafe {
            QueryInterruptTimePrecise(&mut count)
        };
        i64::try_from(count).unwrap_or(i64::MAX).saturating_mul(100)
    };
    Some((still(), through(), still()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read() -> Option<(i64, i64, i64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_that_is_awake_has_not_slept() {
        let first = Slept::now();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!first.before(Slept::now()), "waiting is no sleep");
        assert!(first.before(first.and(Duration::from_secs(1))));
        assert!(!first.and(Duration::from_secs(1)).before(first));
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert!(read().is_some());
    }
}
