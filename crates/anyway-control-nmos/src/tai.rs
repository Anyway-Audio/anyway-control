// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! TAI timestamps in the NMOS form `<seconds>:<nanoseconds>`.

use core::fmt;
use core::str::FromStr;
use core::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const NANOS_PER_SEC: u32 = 1_000_000_000;

/// A TAI time, or a TAI interval, as NMOS writes it: `<seconds>:<nanoseconds>`
/// (IS-04 "APIs: Common Keys", "Version"; IS-05 "Scheduled Activations").
///
/// `1439299836:10` is 1439299836 seconds and 10 nanoseconds. The same type
/// holds an absolute time (seconds since the PTP epoch, 1970-01-01 TAI) and,
/// for `activate_scheduled_relative`, an interval.
///
/// Nanoseconds are kept below 1,000,000,000. Reading accepts what the AMWA
/// schemas' pattern `^[0-9]+:[0-9]+$` accepts, except a nanosecond field of
/// 1,000,000,000 or more, or seconds beyond `u64`, which are refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaiTime {
    secs: u64,
    nanos: u32,
}

/// The `version` of an IS-04 resource: the TAI time of its last change.
pub type Version = TaiTime;

impl TaiTime {
    /// Zero: the PTP epoch, or an empty interval.
    pub const ZERO: TaiTime = TaiTime { secs: 0, nanos: 0 };

    /// A time from seconds and nanoseconds; `None` when `nanos` is
    /// 1,000,000,000 or more.
    pub const fn new(secs: u64, nanos: u32) -> Option<TaiTime> {
        if nanos >= NANOS_PER_SEC {
            None
        } else {
            Some(TaiTime { secs, nanos })
        }
    }

    /// A time from a [`Duration`] since the epoch (or an interval).
    pub const fn from_duration(d: Duration) -> TaiTime {
        TaiTime {
            secs: d.as_secs(),
            nanos: d.subsec_nanos(),
        }
    }

    /// The time as a [`Duration`] since the epoch.
    pub const fn as_duration(self) -> Duration {
        Duration::new(self.secs, self.nanos)
    }

    /// Whole seconds.
    pub const fn secs(self) -> u64 {
        self.secs
    }

    /// Nanoseconds past the whole seconds, below 1,000,000,000.
    pub const fn nanos(self) -> u32 {
        self.nanos
    }

    /// `self + other`, `None` on overflow.
    pub fn checked_add(self, other: TaiTime) -> Option<TaiTime> {
        self.as_duration()
            .checked_add(other.as_duration())
            .map(TaiTime::from_duration)
    }

    /// `self - other`, `None` when `other` is later.
    pub fn checked_sub(self, other: TaiTime) -> Option<TaiTime> {
        self.as_duration()
            .checked_sub(other.as_duration())
            .map(TaiTime::from_duration)
    }

    /// The next version of a resource whose last version was `self`, for a
    /// change made at `now`: `now` when it is later than `self`, otherwise
    /// one nanosecond after `self`, so a resource's versions only increase
    /// even when the clock steps back or two changes share an instant. At
    /// the last representable time (`u64::MAX` seconds and 999,999,999
    /// nanoseconds, some 584 billion years on) it can only return the
    /// same value.
    #[must_use]
    pub fn next_version(self, now: TaiTime) -> TaiTime {
        if now > self {
            now
        } else {
            self.checked_add(TaiTime { secs: 0, nanos: 1 })
                .unwrap_or(self)
        }
    }
}

impl fmt::Display for TaiTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.secs, self.nanos)
    }
}

/// A string that is not `<seconds>:<nanoseconds>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaiTimeError;

impl fmt::Display for TaiTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "not a TAI time of the form <seconds>:<nanoseconds>, nanoseconds below 1000000000",
        )
    }
}

impl std::error::Error for TaiTimeError {}

fn digits(s: &str) -> Result<&str, TaiTimeError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TaiTimeError);
    }
    Ok(s)
}

impl FromStr for TaiTime {
    type Err = TaiTimeError;

    fn from_str(s: &str) -> Result<TaiTime, TaiTimeError> {
        let (secs, nanos) = s.split_once(':').ok_or(TaiTimeError)?;
        let secs: u64 = digits(secs)?.parse().map_err(|_| TaiTimeError)?;
        // The pattern allows leading zeros and any length: read the
        // value, then bound it.
        let nanos = digits(nanos)?.trim_start_matches('0');
        let nanos: u32 = if nanos.is_empty() {
            0
        } else if nanos.len() > 10 {
            return Err(TaiTimeError);
        } else {
            let n: u64 = nanos.parse().map_err(|_| TaiTimeError)?;
            u32::try_from(n).map_err(|_| TaiTimeError)?
        };
        TaiTime::new(secs, nanos).ok_or(TaiTimeError)
    }
}

impl Serialize for TaiTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TaiTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<TaiTime, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_nmos_form() {
        let t: TaiTime = "1439299836:10".parse().unwrap();
        assert_eq!((t.secs(), t.nanos()), (1439299836, 10));
        assert_eq!(t.to_string(), "1439299836:10");
        assert_eq!("0:0".parse::<TaiTime>().unwrap(), TaiTime::ZERO);
        assert_eq!("5:000000001".parse::<TaiTime>().unwrap().nanos(), 1);
        assert_eq!(
            "5:999999999".parse::<TaiTime>().unwrap().nanos(),
            999_999_999
        );
    }

    #[test]
    fn refuses_what_is_not_seconds_colon_nanoseconds() {
        for s in [
            "",
            ":",
            "1:",
            ":1",
            "1.5",
            "1:2:3",
            "-1:0",
            "1:-0",
            " 1:0",
            "1:0 ",
            "a:0",
            "1:1000000000",
            "1:99999999999",
            "18446744073709551616:0",
            "+1:0",
        ] {
            assert!(s.parse::<TaiTime>().is_err(), "{s:?}");
        }
    }

    #[test]
    fn versions_only_increase() {
        let v = TaiTime::new(100, 5).unwrap();
        let later = TaiTime::new(101, 0).unwrap();
        assert_eq!(v.next_version(later), later);
        assert_eq!(v.next_version(v), TaiTime::new(100, 6).unwrap());
        assert_eq!(
            TaiTime::new(100, 999_999_999)
                .unwrap()
                .next_version(TaiTime::ZERO),
            TaiTime::new(101, 0).unwrap()
        );
    }

    #[test]
    fn arithmetic() {
        let a = TaiTime::new(10, 900_000_000).unwrap();
        let b = TaiTime::new(2, 200_000_000).unwrap();
        assert_eq!(a.checked_add(b), TaiTime::new(13, 100_000_000));
        assert_eq!(a.checked_sub(b), TaiTime::new(8, 700_000_000));
        assert_eq!(b.checked_sub(a), None);
        assert_eq!(
            TaiTime::new(u64::MAX, 0)
                .unwrap()
                .checked_add(TaiTime::new(1, 0).unwrap()),
            None
        );
    }

    #[test]
    fn serde_is_a_string() {
        let t = TaiTime::new(1, 2).unwrap();
        assert_eq!(serde_json::to_string(&t).unwrap(), "\"1:2\"");
        assert_eq!(serde_json::from_str::<TaiTime>("\"1:2\"").unwrap(), t);
        assert!(serde_json::from_str::<TaiTime>("12").is_err());
    }
}
