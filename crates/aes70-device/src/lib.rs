#![doc = include_str!("../README.md")]
#![no_std]
extern crate alloc;

mod block;
mod context;
mod device;
mod handle;
/// One trait per class of the model, for a device author to implement, and
/// one dispatch function per class.
#[rustfmt::skip]
#[allow(deprecated, unused_variables, clippy::all)]
pub mod generated;
mod managers;
mod object;
mod session;
mod setup;
#[cfg(feature = "test-support")]
pub mod testing;
mod tree;

pub use block::Block;
pub use context::{Context, RaisedEvent, SessionId};
pub use device::Device;
pub use handle::{AddError, Handle};
pub use managers::DeviceManager;
pub use object::{ClassDispatch, Object};
pub use setup::{DeviceInfo, Limits};
pub use tree::Tree;

/// What [`impl_object!`] expands to names; not part of the API.
#[doc(hidden)]
pub mod __private {
    pub use aes70_model::{ClassInfo, MethodId, OcaStatus};
    pub use alloc::vec::Vec;
}

/// Device-side rules that neither the model nor the wire-format notes
/// settle, one entry per rule; do not present them as settled.
pub const PROVISIONAL: &[&str] = &[
    "an ID shared by a deprecated and a current method name answers in the current form",
    "a call giving exactly the parameters a method takes, with leftover bytes after them, is ParameterError",
    "parameters beyond those a method takes are ignored",
    "a call claiming more parameters than the typed inputs, with no bytes after them, is ParameterError (every OCP.1 value takes at least one byte)",
    "responses, notifications and PDUs of an undefined type (above 5) sent by a controller are ignored",
    "the root block's role is \"Root\"; the device manager's role, and its name in GetManagers, is \"DeviceManager\"",
    "a manager added at its fixed object number is a member of no block",
    "a command PDU whose responses, with what is already queued for the session, would pass max_queued_bytes closes the session; its remaining commands are not executed",
    "GetOcaVersion answers 3: the model gives no number for its edition",
    "OcaManufacturer is the manufacturer's name; OcaProduct is the model as name and model ID, the version as revision level, the manufacturer as brand name; every other field is empty or zero",
    "GetDeviceRole and GetMessage answer an empty string, GetResetCause PowerOn, GetOperationalState NormalOperation with no details",
];
