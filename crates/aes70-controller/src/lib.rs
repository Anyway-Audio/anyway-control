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
mod subscribe;

pub use call::Call;
pub use connection::{Answer, CommandId, Connection, Event, Notification, Token};
pub use error::{CloseReason, Error};
pub use limits::Limits;
#[cfg(feature = "test-support")]
pub use proxy::CallCase;
pub use proxy::{Caller, Proxy};
pub use subscribe::{property_changed, Style};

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
    "the first subscribe uses AddSubscription2 (3.8) with delivery mode Normal and an empty destination",
    "a subscribe answered NotImplemented or BadMethod switches the connection to the old style for good and is repeated with AddSubscription (3.1)",
    "an old-style subscribe names subscriber method 1.1 of object 0, an empty context, delivery mode Normal and an empty destination",
    "the caller sees one answer per subscribe or unsubscribe, carrying the final result",
    "unsubscribe uses the removal of the subscription's style (3.9 or 3.2)",
    "a notification for an (emitter, event) with no user is dropped and counted",
    "past max_subscriptions (65,536) pairs a subscribe of a new pair is Busy",
    "the style is settled by the first subscribe answered OK or refused NotImplemented or BadMethod; other failures leave it unsettled",
    "once the new style has been answered OK, a refusal does not switch styles",
    "the last user's unsubscribe while the pair's subscribe is on the wire, or a subscribe while its removal is on the wire, is Busy",
    "a failed removal still forgets the pair",
    "closing forgets every subscription",
];
