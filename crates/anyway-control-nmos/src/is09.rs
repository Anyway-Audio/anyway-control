// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-09 v1.0 system parameters, the read side: the System API's `/global`
//! resource and what a node takes from it.
//!
//! Nothing here changes a clock. The PTP domain is reported when it
//! differs from the node's own; applying it is never automatic.

use core::time::Duration;

use serde::{Deserialize, Serialize};

use crate::id::Uuid;
use crate::is04::ResourceCore;
use crate::tai::Version;

/// The System API version read.
pub const API_VERSION: &str = "v1.0";

/// The heartbeat interval when no System API is found (IS-04's default
/// and IS-09's `default`).
pub const DEFAULT_HEARTBEAT_INTERVAL: u32 = 5;

/// `is04` of the global resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Is04Params {
    /// Seconds between heartbeats to the Registration API, 1 to 1000.
    pub heartbeat_interval: u32,
}

/// `ptp` of the global resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtpParams {
    /// Announce intervals before an Announce timeout, 2 to 10.
    pub announce_receipt_timeout: u8,
    /// The system's PTP domain, 0 to 127.
    pub domain_number: u8,
}

/// `syslog` or `syslogv2` of the global resource.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyslogParams {
    /// The server's host name or address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Its port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// The System API's global configuration resource (`global.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Global {
    /// The common keys: `id` and `version` identify the system and its
    /// configuration's age.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// IS-04 parameters.
    pub is04: Is04Params,
    /// PTP parameters.
    pub ptp: PtpParams,
    /// A syslog v2 (TLS) server, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syslogv2: Option<SyslogParams>,
    /// A syslog v1 (UDP) server, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syslog: Option<SyslogParams>,
}

/// A global resource out of the schema's bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlobalError {
    /// `heartbeat_interval` outside 1 to 1000.
    HeartbeatInterval(u32),
    /// `announce_receipt_timeout` outside 2 to 10.
    AnnounceReceiptTimeout(u8),
    /// `domain_number` above 127.
    DomainNumber(u8),
    /// A syslog port of 0.
    SyslogPort,
}

impl core::fmt::Display for GlobalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GlobalError::HeartbeatInterval(v) => {
                write!(f, "heartbeat_interval {v} is outside 1 to 1000")
            }
            GlobalError::AnnounceReceiptTimeout(v) => {
                write!(f, "announce_receipt_timeout {v} is outside 2 to 10")
            }
            GlobalError::DomainNumber(v) => write!(f, "domain_number {v} is above 127"),
            GlobalError::SyslogPort => f.write_str("a syslog port of 0"),
        }
    }
}

impl std::error::Error for GlobalError {}

impl Global {
    /// Reads a `/global` body and checks the schema's bounds.
    pub fn from_json(body: &[u8]) -> Result<Global, String> {
        let g: Global = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        g.check().map_err(|e| e.to_string())?;
        Ok(g)
    }

    /// The schema's bounds, which the types alone do not hold.
    pub fn check(&self) -> Result<(), GlobalError> {
        if !(1..=1000).contains(&self.is04.heartbeat_interval) {
            return Err(GlobalError::HeartbeatInterval(self.is04.heartbeat_interval));
        }
        if !(2..=10).contains(&self.ptp.announce_receipt_timeout) {
            return Err(GlobalError::AnnounceReceiptTimeout(
                self.ptp.announce_receipt_timeout,
            ));
        }
        if self.ptp.domain_number > 127 {
            return Err(GlobalError::DomainNumber(self.ptp.domain_number));
        }
        for s in [&self.syslog, &self.syslogv2].into_iter().flatten() {
            if s.port == Some(0) {
                return Err(GlobalError::SyslogPort);
            }
        }
        Ok(())
    }

    /// The heartbeat interval to use.
    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.is04.heartbeat_interval))
    }

    /// The system's identity, to store and compare at the next start.
    pub fn system(&self) -> SystemIdentity {
        SystemIdentity {
            id: self.core.id,
            version: self.core.version,
        }
    }

    /// The system's PTP domain when it is not `ours`: a report for the
    /// history, never a change.
    pub fn domain_mismatch(&self, ours: u8) -> Option<DomainMismatch> {
        (self.ptp.domain_number != ours).then_some(DomainMismatch {
            system: self.ptp.domain_number,
            ours,
        })
    }
}

/// The system's PTP domain differs from the node's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainMismatch {
    /// The system's domain.
    pub system: u8,
    /// The node's domain.
    pub ours: u8,
}

/// Which system a node was configured in: the global resource's `id` and
/// `version`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemIdentity {
    /// The system's ID.
    pub id: Uuid,
    /// The time of its configuration's last change.
    pub version: Version,
}

/// How the system found at start compares with the one stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemChange {
    /// Nothing stored: the first system this node has seen.
    First,
    /// The same system, the same configuration.
    Same,
    /// The same system, a newer configuration.
    Updated,
    /// The same system, an older configuration (the system's own clock
    /// or a restore; reported, treated as the same system).
    Older,
    /// Another system: the node was moved. The design's rule is to hold
    /// sends until told (this crate only says which case it is).
    Other,
}

impl SystemChange {
    /// Compares the system found with the one stored.
    pub fn compare(stored: Option<SystemIdentity>, found: SystemIdentity) -> SystemChange {
        match stored {
            None => SystemChange::First,
            Some(s) if s.id != found.id => SystemChange::Other,
            Some(s) if found.version > s.version => SystemChange::Updated,
            Some(s) if found.version < s.version => SystemChange::Older,
            Some(_) => SystemChange::Same,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(hb: u32, art: u8, dom: u8) -> Global {
        Global {
            core: ResourceCore::new(
                Uuid::new_v4([1; 16]),
                Version::new(10, 0).unwrap(),
                "System",
            ),
            is04: Is04Params {
                heartbeat_interval: hb,
            },
            ptp: PtpParams {
                announce_receipt_timeout: art,
                domain_number: dom,
            },
            syslogv2: None,
            syslog: None,
        }
    }

    #[test]
    fn bounds() {
        assert!(global(5, 3, 0).check().is_ok());
        assert!(global(1000, 10, 127).check().is_ok());
        assert_eq!(
            global(0, 3, 0).check(),
            Err(GlobalError::HeartbeatInterval(0))
        );
        assert_eq!(
            global(1001, 3, 0).check(),
            Err(GlobalError::HeartbeatInterval(1001))
        );
        assert_eq!(
            global(5, 1, 0).check(),
            Err(GlobalError::AnnounceReceiptTimeout(1))
        );
        assert_eq!(
            global(5, 11, 0).check(),
            Err(GlobalError::AnnounceReceiptTimeout(11))
        );
        assert_eq!(
            global(5, 3, 128).check(),
            Err(GlobalError::DomainNumber(128))
        );
        let mut g = global(5, 3, 0);
        g.syslog = Some(SyslogParams {
            hostname: None,
            port: Some(0),
        });
        assert_eq!(g.check(), Err(GlobalError::SyslogPort));
        assert!(Global::from_json(br#"{"id":"x"}"#).is_err());
    }

    #[test]
    fn domain_is_reported_not_applied() {
        let g = global(8, 3, 127);
        assert_eq!(g.heartbeat_interval(), Duration::from_secs(8));
        assert_eq!(g.domain_mismatch(127), None);
        assert_eq!(
            g.domain_mismatch(0),
            Some(DomainMismatch {
                system: 127,
                ours: 0
            })
        );
    }

    #[test]
    fn system_changes() {
        let a = SystemIdentity {
            id: Uuid::new_v4([1; 16]),
            version: Version::new(10, 0).unwrap(),
        };
        let newer = SystemIdentity {
            version: Version::new(11, 0).unwrap(),
            ..a
        };
        let older = SystemIdentity {
            version: Version::new(9, 0).unwrap(),
            ..a
        };
        let other = SystemIdentity {
            id: Uuid::new_v4([2; 16]),
            ..a
        };
        assert_eq!(SystemChange::compare(None, a), SystemChange::First);
        assert_eq!(SystemChange::compare(Some(a), a), SystemChange::Same);
        assert_eq!(SystemChange::compare(Some(a), newer), SystemChange::Updated);
        assert_eq!(SystemChange::compare(Some(a), older), SystemChange::Older);
        assert_eq!(SystemChange::compare(Some(a), other), SystemChange::Other);
    }
}
