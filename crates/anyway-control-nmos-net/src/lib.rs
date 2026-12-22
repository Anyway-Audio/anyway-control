// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(feature = "announce")]
pub mod announce;
pub mod http;
pub mod peer;
pub mod registry;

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
