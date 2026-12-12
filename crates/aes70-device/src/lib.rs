#![doc = include_str!("../README.md")]
#![no_std]
extern crate alloc;

mod context;
/// One trait per class of the model, for a device author to implement, and
/// one dispatch function per class.
#[rustfmt::skip]
#[allow(deprecated, unused_variables, clippy::all)]
pub mod generated;
mod object;

pub use context::{Context, RaisedEvent, SessionId, Tree};
pub use object::{ClassDispatch, Object};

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
];
