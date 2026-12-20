// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-05 v1.1 and v1.2, the Connection API's data and rules, for RTP.
//!
//! The RTP parameter schemas of v1.1.2 and v1.2.0 are the same apart from
//! a title and a description, so one set of types serves both versions;
//! [`ApiVersion`] carries what differs (the path and the control URN).
//!
//! [`Connection`] is the staging and activation state machine of one
//! Sender or Receiver. It reads no clock: every call that needs the time
//! is given it, as TAI.

mod bulk;
mod connection;
mod constraints;
mod resource;
mod rtp;

/// Seals [`Leg`] and [`Endpoint`]: only this crate's types implement them,
/// so methods can be added without a breaking change.
mod sealed {
    pub trait Sealed {}
}

use core::fmt;

use serde::{Deserialize, Serialize};

pub use bulk::{parse_bulk, BulkItem, BulkResult};
pub use connection::{Connection, Pending, Staging};
pub use constraints::{sendable_group, Constraint, Constraints, MULTICAST_GROUP_PATTERN};
pub use resource::{
    Activation, ActivationMode, ActivationResponse, Endpoint, ReceiverPatch, ReceiverStaged,
    Response, SenderPatch, SenderStaged, TransportFile, SDP,
};
pub use rtp::{
    FecMode, FecType, IpOrAuto, Leg, PortOrAuto, ReceiverAuto, ReceiverLeg, SenderAuto, SenderLeg,
    Unresolved,
};

/// A Connection API version this crate serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ApiVersion {
    /// v1.1.
    V1_1,
    /// v1.2.
    V1_2,
}

impl ApiVersion {
    /// Both, oldest first.
    pub const ALL: [ApiVersion; 2] = [ApiVersion::V1_1, ApiVersion::V1_2];

    /// `v1.1` or `v1.2`, as in the path `/x-nmos/connection/<version>/`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ApiVersion::V1_1 => "v1.1",
            ApiVersion::V1_2 => "v1.2",
        }
    }

    /// The Device `controls` type of this version.
    pub const fn control_type(self) -> &'static str {
        match self {
            ApiVersion::V1_1 => crate::is04::CONTROL_SR_CTRL_V1_1,
            ApiVersion::V1_2 => crate::is04::CONTROL_SR_CTRL_V1_2,
        }
    }

    /// The version in a path segment (`v1.1`, `v1.2`, with or without a
    /// trailing `/`).
    pub fn from_path(segment: &str) -> Option<ApiVersion> {
        match segment.strip_suffix('/').unwrap_or(segment) {
            "v1.1" => Some(ApiVersion::V1_1),
            "v1.2" => Some(ApiVersion::V1_2),
            _ => None,
        }
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An NMOS error response (`error.json`): the HTTP status and its body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NmosError {
    /// The HTTP status code, 400 to 599.
    pub code: u16,
    /// A message for a person.
    pub error: String,
    /// Detail for a programmer, or null. Always written.
    pub debug: Option<String>,
}

impl NmosError {
    /// An error with status `code`.
    pub fn new(code: u16, error: impl Into<String>) -> NmosError {
        NmosError {
            code,
            error: error.into(),
            debug: None,
        }
    }

    /// 400: the request broke the schema or the constraints.
    pub fn bad_request(error: impl Into<String>) -> NmosError {
        NmosError::new(400, error)
    }

    /// 404: no such resource.
    pub fn not_found(error: impl Into<String>) -> NmosError {
        NmosError::new(404, error)
    }

    /// 423: a scheduled activation is pending.
    pub fn locked() -> NmosError {
        NmosError::new(
            423,
            "an activation is scheduled: cancel it by setting activation mode to null",
        )
    }

    /// 500: a failure not caused by the request.
    pub fn internal(error: impl Into<String>) -> NmosError {
        NmosError::new(500, error)
    }

    /// The same error with `debug` set.
    #[must_use]
    pub fn with_debug(mut self, debug: impl Into<String>) -> NmosError {
        self.debug = Some(debug.into());
        self
    }
}

impl fmt::Display for NmosError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.code, self.error)
    }
}

impl std::error::Error for NmosError {}
