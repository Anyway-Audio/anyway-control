#![doc = include_str!("../README.md")]
#![no_std]
extern crate alloc;

mod context;
/// One trait per class of the model, for a device author to implement.
#[rustfmt::skip]
#[allow(deprecated, unused_variables, clippy::all)]
pub mod generated;
mod object;

pub use context::{Context, RaisedEvent, SessionId, Tree};
pub use object::Object;

/// Device-side rules that neither the model nor the wire-format notes
/// settle, one entry per rule; do not present them as settled.
pub const PROVISIONAL: &[&str] = &[];
