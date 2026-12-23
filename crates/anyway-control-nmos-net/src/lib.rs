// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
// (But for the clocks of `sleep`.)
#![deny(unsafe_code)]
#![warn(missing_docs)]

#[cfg(feature = "announce")]
pub mod announce;
#[cfg(feature = "controller")]
pub mod controller;
pub mod http;
pub mod listener;
pub mod node;
pub mod peer;
#[cfg(feature = "registry")]
pub mod registry;
#[cfg(feature = "browse")]
mod sleep;

use std::time::{SystemTime, UNIX_EPOCH};

use anyway_control_nmos::TaiTime;

/// TAI minus UTC, in seconds, since 2017-01-01 (no leap second has been
/// added since, and none is scheduled).
pub const TAI_OFFSET_SECS: u64 = 37;

/// The TAI time, read from the system clock (UTC) plus
/// [`TAI_OFFSET_SECS`].
pub fn tai_now() -> TaiTime {
    let utc = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    TaiTime::from_duration(utc + std::time::Duration::from_secs(TAI_OFFSET_SECS))
}

/// The two clocks a registry is driven by: TAI for what is shown, and a
/// monotonic clock, which no setting of the system clock moves, for every
/// interval (a Node's expiry, a subscription's update rate).
#[cfg(feature = "registry")]
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    start: std::time::Instant,
}

#[cfg(feature = "registry")]
impl Clock {
    /// A clock whose monotonic time starts now.
    pub fn start() -> Clock {
        Clock {
            start: std::time::Instant::now(),
        }
    }

    /// The time by both clocks.
    pub fn now(&self) -> anyway_control_nmos::registry::Now {
        anyway_control_nmos::registry::Now::new(tai_now(), self.start.elapsed())
    }
}
