// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use alloc::vec::Vec;
use anyway_control_model::{EventId, OcaStatus, PropertyId};
use anyway_control_ocp1::{DecodeError, EncodeError};
use core::fmt;

/// Why a command did not give its result.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The device answered with this status, not `OK`.
    Status(OcaStatus),
    /// The device answered with a status byte the model does not list.
    UnknownStatus(u8),
    /// The answer's parameters do not decode as the call's result.
    Decode(DecodeError),
    /// The call's parameters do not encode.
    Encode(EncodeError),
    /// No answer came within `Limits::command_timeout_ms`.
    Timeout,
    /// Too many commands, or bytes, are waiting to be sent; see
    /// `Limits::max_queued_commands` and `Limits::max_queued_bytes`.
    Busy,
    /// The connection is closed, for this reason.
    Closed(CloseReason),
    /// The device is not taking the bytes sent: this command would take
    /// the bytes not yet transmitted past `Limits::max_output_bytes`.
    /// Nothing was queued and the connection stays open.
    OutputFull,
    /// The command's PDU alone is larger than `Limits::max_output_bytes`:
    /// it can never be sent on this connection, however long the caller
    /// waits. Nothing was queued and the connection stays open.
    PduTooLarge,
    /// A subscription's buffer overflowed: this many notifications were
    /// dropped, oldest first (from `anyway_control_net::controller::TypedSubscription::next`).
    Lagged(u64),
    /// A value larger than the live mirror keeps
    /// (`mirror::MirrorLimits::max_value_bytes`), or past its byte budget.
    TooLarge,
    /// The property has no setter (or the object's class has no such
    /// property): it cannot be written.
    NoSetter,
    /// No such object: the mirror does not hold it, or the device removed
    /// it.
    UnknownObject,
    /// The live mirror is not `Live` (not started, syncing, or lost): it
    /// takes no writes.
    NotLive,
    /// The task running the mirror (`anyway_control_net::controller::MirrorHandle`) has ended: it sends nothing
    /// more. From `MirrorHandle::set` once it has ended, however it
    /// ended, and in `Change::WriteFailed` for the writes it still held
    /// when it panicked or was stopped (a loss without
    /// `anyway_control_net::controller::MirrorOptions::reconnect` fails them with `Closed` first).
    TaskEnded,
    /// A notification of this event, not the one the reader reads
    /// (from [`property_changed`](crate::property_changed), which reads
    /// PropertyChanged, 1.1).
    OtherEvent(EventId),
    /// A property-changed notification for a property the class given to
    /// [`property_changed`](crate::property_changed) and its ancestors do
    /// not have.
    UnknownProperty(PropertyId),
    /// An exception notification (Notification2 with the exception flag
    /// set) of the subscribed event, from a typed subscription
    /// (`anyway_control_net::controller::TypedSubscription::next`) or
    /// [`property_changed`](crate::property_changed): its data, exception
    /// data rather than the event's, as bytes. It reads as
    /// [`ocp1::ExceptionData`](crate::ocp1::ExceptionData), a provisional
    /// layout (kind, try again, blob).
    Exception(Vec<u8>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Status(s) => write!(f, "the device answered {s:?}"),
            Error::UnknownStatus(b) => {
                write!(
                    f,
                    "the device answered status {b}, which the model does not list"
                )
            }
            Error::Decode(e) => write!(f, "the answer does not decode: {e}"),
            Error::Encode(e) => write!(f, "the parameters do not encode: {e}"),
            Error::Timeout => f.write_str("no answer within the command timeout"),
            Error::Busy => f.write_str("too many commands waiting to be sent"),
            Error::Closed(r) => write!(f, "the connection is closed: {r}"),
            Error::OutputFull => {
                f.write_str("too many bytes wait to be sent: the device is not taking them")
            }
            Error::PduTooLarge => {
                f.write_str("the command is larger than the connection's output limit")
            }
            Error::Lagged(n) => write!(f, "{n} notifications dropped for want of room"),
            Error::TooLarge => f.write_str("the value is larger than the mirror keeps"),
            Error::NoSetter => f.write_str("the property has no setter"),
            Error::UnknownObject => f.write_str("no such object"),
            Error::NotLive => f.write_str("the mirror is not live"),
            Error::TaskEnded => f.write_str("the mirror's task has ended"),
            Error::OtherEvent(e) => {
                write!(
                    f,
                    "a notification of event {}.{}, not this one",
                    e.level, e.index
                )
            }
            Error::UnknownProperty(p) => write!(
                f,
                "a change of property {}.{}, which the class does not have",
                p.level, p.index
            ),
            Error::Exception(data) => write!(
                f,
                "an exception notification ({} bytes of exception data)",
                data.len()
            ),
        }
    }
}

impl core::error::Error for Error {}

impl Error {
    /// The kind of error as a stable name, for programs (JSON, logs): the
    /// variant's name in lower camel case (`"status"`, `"timeout"`,
    /// `"closed"`, ...). The `Display` text is for people and may change.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Status(_) => "status",
            Error::UnknownStatus(_) => "unknownStatus",
            Error::Decode(_) => "decode",
            Error::Encode(_) => "encode",
            Error::Timeout => "timeout",
            Error::Busy => "busy",
            Error::Closed(_) => "closed",
            Error::OutputFull => "outputFull",
            Error::PduTooLarge => "pduTooLarge",
            Error::Lagged(_) => "lagged",
            Error::TooLarge => "tooLarge",
            Error::NoSetter => "noSetter",
            Error::UnknownObject => "unknownObject",
            Error::NotLive => "notLive",
            Error::TaskEnded => "taskEnded",
            Error::OtherEvent(_) => "otherEvent",
            Error::UnknownProperty(_) => "unknownProperty",
            Error::Exception(_) => "exception",
        }
    }

    /// The refusal this error is, when the device refused the command for
    /// who the session is or because something is locked
    /// ([`Error::Status`] with `PermissionDenied` or `Locked`); `None` for
    /// every other error.
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Error::Status(s) => Refusal::of(*s),
            _ => None,
        }
    }
}

/// A command the device refused, typed so that a page or a command line
/// can word it ("ask an admin", "locked"), not as a generic error.
/// (Provisional.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Refusal {
    /// `PermissionDenied` (15): the session's role does not allow it.
    PermissionDenied,
    /// `Locked` (3): the object or the device is locked against it (by
    /// another session's lock, or a device lock).
    Locked,
}

impl Refusal {
    /// The refusal a status is, if it is one.
    pub fn of(status: OcaStatus) -> Option<Refusal> {
        match status {
            OcaStatus::PermissionDenied => Some(Refusal::PermissionDenied),
            OcaStatus::Locked => Some(Refusal::Locked),
            _ => None,
        }
    }

    /// The status the device answered.
    pub fn status(self) -> OcaStatus {
        match self {
            Refusal::PermissionDenied => OcaStatus::PermissionDenied,
            Refusal::Locked => OcaStatus::Locked,
        }
    }

    /// Its name: `"permissionDenied"` or `"locked"`.
    pub fn name(self) -> &'static str {
        match self {
            Refusal::PermissionDenied => "permissionDenied",
            Refusal::Locked => "locked",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::PermissionDenied => "not allowed for this session's role",
            Refusal::Locked => "locked",
        })
    }
}

/// Why a connection closed.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CloseReason {
    /// [`Connection::close`](crate::Connection::close) was called.
    Local,
    /// Nothing was received for three keep-alive intervals.
    KeepAliveLost,
    /// The device sent bytes that do not frame or a PDU that does not
    /// decode.
    BadPdu(DecodeError),
    /// The device made the connection pass a limit, named here.
    Limit(&'static str),
    /// The transport under the connection failed.
    Transport,
}

impl fmt::Display for CloseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloseReason::Local => f.write_str("closed locally"),
            CloseReason::KeepAliveLost => {
                f.write_str("nothing heard from the device for three keep-alive intervals")
            }
            CloseReason::BadPdu(e) => write!(f, "the device sent bytes that do not decode: {e}"),
            CloseReason::Limit(what) => write!(f, "the device passed the limit on {what}"),
            CloseReason::Transport => f.write_str("the transport failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_typed() {
        let denied = Error::Status(OcaStatus::PermissionDenied);
        assert_eq!(denied.refusal(), Some(Refusal::PermissionDenied));
        assert_eq!(
            Error::Status(OcaStatus::Locked).refusal(),
            Some(Refusal::Locked)
        );
        assert_eq!(
            Error::Status(OcaStatus::ParameterOutOfRange).refusal(),
            None
        );
        assert_eq!(Error::Timeout.refusal(), None);
        assert_eq!(Refusal::Locked.status(), OcaStatus::Locked);
        assert_eq!(Refusal::PermissionDenied.name(), "permissionDenied");
    }
}
