// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-12, the NMOS Control Protocol, with no I/O (but in `net`, behind
//! the feature `is12-net`): the MS-05-02 device
//! model of a device whose Receivers and Senders are monitored
//! (BCP-008-01 and BCP-008-02), and the JSON messages a controller sends
//! it. docs/design/nmos-is12.md is the design.
//!
//! - [`Device`] is the model and its sessions. The program tells it which
//!   Receivers and Senders there are ([`Device::set_monitors`]) and what it
//!   measures of each ([`Device::observe`]); a listener opens a session for
//!   each WebSocket ([`Device::connect`]), gives it each message
//!   ([`Device::receive`]) and sends what [`Device::take_outgoing`] holds.
//! - [`monitor`] turns what is measured into the BCP-008 statuses. What is
//!   not measured is never shown as healthy.
//! - [`Access`] says what a session may change. Its default is to read.

mod catalogue;
mod device;
pub mod message;
pub mod model_files;
pub mod monitor;
#[cfg(feature = "is12-net")]
pub mod net;

pub use device::{Config, Device, Direction, Host, Monitored, NoLabels, Note, SessionId};
pub use message::ElementId;

/// The control type of an IS-12 endpoint in an IS-04 Device's `controls`.
pub const CONTROL_NCP_V1_0: &str = "urn:x-nmos:control:ncp/v1.0";
/// The path the endpoint is served at. IS-12 names none; the `href` of the
/// control says it.
pub const PATH: &str = "/x-nmos/ncp/v1.0";
/// The version of MS-05-02 the model follows (`ncVersion`).
pub const MS_05_02_VERSION: &str = "v1.0.0";

/// What a session may do. Each level holds the ones before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// Read and subscribe.
    #[default]
    Read,
    /// Also change how a monitor reports: `statusReportingDelay`,
    /// `autoResetCountersAndMessages`, `ResetCountersAndMessages`. Nothing
    /// the audio depends on.
    Operate,
    /// Also set user labels.
    Administer,
}

/// The status of a result (`NcMethodStatus`), those given here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Status {
    /// Done.
    Ok = 200,
    /// The command or message is malformed.
    BadCommandFormat = 400,
    /// The session may not do it.
    Unauthorized = 401,
    /// No such object.
    BadOid = 404,
    /// The property is read-only.
    Readonly = 405,
    /// Not possible for this object or property.
    InvalidRequest = 406,
    /// Too large.
    BufferOverflow = 413,
    /// No such item in the sequence.
    IndexOutOfBounds = 414,
    /// An argument is missing, of the wrong type or outside its bounds.
    ParameterError = 417,
    /// The device failed to do it.
    DeviceError = 500,
    /// No such method.
    MethodNotImplemented = 501,
    /// No such property.
    PropertyNotImplemented = 502,
}

impl Status {
    /// Its number.
    pub const fn code(self) -> u16 {
        self as u16
    }
}
