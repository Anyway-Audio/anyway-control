// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;

mod basic;
mod dynamic;
mod error;
mod framer;
pub mod heartbeat;
#[rustfmt::skip]
#[allow(clippy::all, deprecated)]
mod generated;
mod message;
mod params;
mod reader;
#[cfg(feature = "test-support")]
mod sample;
mod special;

pub use dynamic::{decode_value, encode_value, skip_value, Value};
pub use error::{DecodeError, EncodeError};
pub use framer::{Framer, DEFAULT_MAX_PDU_LEN};
#[cfg(feature = "test-support")]
pub use generated::ALL_TYPES;
pub use heartbeat::Heartbeat;
pub use message::{
    decode_pdu, encode_pdu, Command, Decoded, ExceptionData, KeepAlive, Notification1,
    Notification2, Pdu, Response, MIN_PDU_LEN, PROTOCOL_VERSION, SYNC,
};
pub use params::Params;
pub use reader::{Reader, EMPTY_ITEMS_BASE, VALUE_ITEMS_DEFAULT};
#[cfg(feature = "test-support")]
pub use sample::{sample, Rng, RoundTripError};
pub use special::PropertyChangedRaw;

/// Encodings that the text of AES70-3-2024 does not settle; do not present
/// them as settled. `OcaLongBlob` and `OcaList32` are confirmed by it (Table
/// 2 of 6.3.2.3) and `OcaList2D`, `OcaArray2D` and `OcaVariant` were
/// corrected to it, so they are no longer listed. `OcaArray1D` has no count
/// there, but the standard does not say how a reader finds its length.
pub const PROVISIONAL: &[&str] = &[
    "OcaArray1D",
    "notification exception data",
    "extra parameters ignored",
    "unknown enum values read dynamically",
];

use alloc::vec::Vec;

/// Writes a value in its OCP.1 wire form.
pub trait Encode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError>;

    /// Whether the value is an unsized array (`OcaArray1D`), which has no
    /// count on the wire and so may only be the last value of a parameter
    /// list. The default is false.
    fn is_unsized_array(&self) -> bool {
        false
    }
}

/// Reads a value from its OCP.1 wire form.
pub trait Decode: Sized {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// Encodes a value into a new buffer.
pub fn to_bytes<T: Encode>(value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    value.encode(&mut out)?;
    Ok(out)
}

/// Decodes a value that must use all of `bytes`.
pub fn from_bytes<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut r = Reader::new(bytes);
    let value = T::decode(&mut r)?;
    if r.remaining() != 0 {
        return Err(DecodeError::TrailingBytes);
    }
    Ok(value)
}
