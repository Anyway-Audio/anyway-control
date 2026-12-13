#![doc = include_str!("../README.md")]
#![no_std]
extern crate alloc;

mod call;
mod connection;
mod error;
/// A call builder per method, a proxy per class and typed notification
/// readers, for every class of the model.
#[rustfmt::skip]
#[allow(deprecated, clippy::all)]
pub mod generated;
mod limits;
mod proxy;

pub use call::Call;
pub use connection::{Answer, CommandId, Connection, Event, Notification, Token};
pub use error::{CloseReason, Error};
pub use limits::Limits;
#[cfg(feature = "test-support")]
pub use proxy::CallCase;
pub use proxy::{Caller, Proxy};

/// The object model (`aes70-model`): class descriptions, method,
/// property and event IDs, and the data types methods take and return.
pub use aes70_model as model;
/// The OCP.1 wire protocol (`aes70-ocp1`): encoding and decoding values
/// and PDUs.
pub use aes70_ocp1 as ocp1;

/// Controller-side rules that neither the model nor the wire-format notes
/// settle, one entry per rule; do not present them as settled.
pub const PROVISIONAL: &[&str] = &[
    "one command per PDU",
    "commands from a device are ignored",
    "an old-style notification's context is ignored",
    "the controller's keep-alive interval is 1 s",
    "three silent intervals mean the device is gone",
    "a whole PDU of any type counts as hearing from the device",
    "a command's timeout runs from when it goes on the wire, not from when it is queued",
    "a keep-alive interval of 0 sends no keep-alive and never closes for silence",
];
