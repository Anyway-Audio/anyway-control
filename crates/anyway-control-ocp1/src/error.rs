// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use core::fmt;

/// Why bytes could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
    UnexpectedEnd,
    TrailingBytes,
    InvalidUtf8,
    UnknownEnumValue {
        type_name: &'static str,
        value: u32,
    },
    BadVariantIndex(u16),
    Untyped,
    BadSync(u8),
    BadVersion(u16),
    BadPduType(u8),
    BadSize,
    BadKeepAlive,
    /// A command, response or notification PDU with a message count of 0
    /// (AES70-3-2024 6.2.1.2: at least one).
    NoMessages,
    PduTooLarge(u32),
    ParameterCount {
        expected: u8,
        found: u8,
    },
    /// A 2-D value with no columns and more than one row.
    RowsWithoutColumns,
    /// More items that take no bytes than the decode's budget allows (see
    /// [`Reader`](crate::Reader)).
    TooManyEmptyItems,
    /// More dynamic values than the reader's budget allows (see
    /// [`Reader`](crate::Reader)).
    TooManyValues,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::UnexpectedEnd => f.write_str("unexpected end of data"),
            DecodeError::TrailingBytes => f.write_str("bytes left over after the value"),
            DecodeError::InvalidUtf8 => f.write_str("invalid UTF-8 in a string"),
            DecodeError::UnknownEnumValue { type_name, value } => {
                write!(f, "{value} is not a value of {type_name}")
            }
            DecodeError::BadVariantIndex(n) => write!(f, "variant index {n} is not 0 or 1"),
            DecodeError::Untyped => f.write_str("the type is not described (OcaAnyValue)"),
            DecodeError::BadSync(b) => write!(f, "bad sync byte {b:#04x} (expected 0x3b)"),
            DecodeError::BadVersion(v) => write!(f, "bad protocol version {v}"),
            DecodeError::BadPduType(t) => write!(f, "unknown PDU type {t}"),
            DecodeError::BadSize => f.write_str("a size field does not match the data"),
            DecodeError::BadKeepAlive => f.write_str("malformed keep-alive"),
            DecodeError::NoMessages => f.write_str("a PDU holds no messages"),
            DecodeError::PduTooLarge(n) => write!(f, "PDU size {n} is over the limit"),
            DecodeError::ParameterCount { expected, found } => {
                write!(f, "expected {expected} parameters, found {found}")
            }
            DecodeError::RowsWithoutColumns => {
                f.write_str("a 2-D value has more than one row but no columns")
            }
            DecodeError::TooManyEmptyItems => {
                f.write_str("too many items that take no bytes on the wire")
            }
            DecodeError::TooManyValues => f.write_str("more values than the decode may make"),
        }
    }
}

impl core::error::Error for DecodeError {}

/// Why a value could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    TooLong {
        what: &'static str,
        len: usize,
    },
    RaggedRows,
    Untyped,
    /// A keep-alive interval of zero. The decoder accepts one, but this crate
    /// never writes one: AES70-3-2024 gives it no meaning.
    BadKeepAlive,
    /// A 2-D value with no columns and more than one row, which the decoder
    /// rejects.
    RowsWithoutColumns,
    /// A command, response or notification PDU with no messages.
    NoMessages,
    /// An unsized `OcaArray1D` that is not the last value of its parameter
    /// list: it has no count on the wire, so a reader could not tell where
    /// it ends.
    UnsizedArrayNotLast,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::TooLong { what, len } => write!(f, "{what} too long to encode: {len}"),
            EncodeError::RaggedRows => f.write_str("rows of a 2-D value differ in length"),
            EncodeError::Untyped => f.write_str("the value does not match its type description"),
            EncodeError::BadKeepAlive => f.write_str("keep-alive interval of zero"),
            EncodeError::NoMessages => f.write_str("a PDU must hold at least one message"),
            EncodeError::UnsizedArrayNotLast => {
                f.write_str("an unsized array has no count and must be the last parameter")
            }
            EncodeError::RowsWithoutColumns => {
                f.write_str("a 2-D value has more than one row but no columns")
            }
        }
    }
}

impl core::error::Error for EncodeError {}
