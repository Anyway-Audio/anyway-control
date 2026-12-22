// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::DecodeError;

/// The items that take no bytes on the wire (see [`Reader`]) one decode may
/// produce before counting the input's length.
pub const EMPTY_ITEMS_BASE: usize = 4096;

/// The dynamic values ([`Value`](crate::Value)) one reader makes unless
/// [`Reader::with_value_items`] says otherwise: 262,144, which is 8 MiB of
/// `Value`s on a 64-bit target (32 bytes each) and 6 MiB on wasm32 (24
/// each), before what strings and blobs hold of their own (their wire
/// bytes, once).
pub const VALUE_ITEMS_DEFAULT: usize = 262_144;

/// A cursor over bytes being decoded.
///
/// It keeps the budget for dynamic values too: every [`Value`](crate::Value)
/// that [`decode_value`](crate::decode_value) makes through this reader
/// (each item of a list, each field of a struct, the list or struct itself)
/// is charged one unit, from [`VALUE_ITEMS_DEFAULT`] or what
/// [`Reader::with_value_items`] set; when it runs out the decode fails with
/// `TooManyValues`. A `Value` is tens of bytes in memory whatever its wire
/// size, so without the bound a megabyte of one-byte items would decode to
/// tens of megabytes. `skip_value` decodes and drops, and is charged alike;
/// the typed decoders are not.
///
/// It also keeps the budget for items that take no bytes on the wire (a
/// struct with no fields, such as `OcaEmptyEventData`, or a struct of such
/// fields). Every item of a list, fixed array, map or 2-D value that consumes
/// no bytes is charged one unit; the budget starts at [`EMPTY_ITEMS_BASE`]
/// plus the length of the bytes given to [`Reader::new`], and is shared by
/// everything decoded through this reader, typed or dynamic, nested or not.
/// When it runs out the decode fails with `TooManyEmptyItems`. So any list
/// of up to 4096 such items decodes whatever follows it, and a decode of
/// `n` bytes produces at most `n + 4096` of them in all, which bounds its
/// work and memory by a constant plus a multiple of `n`.
#[derive(Clone, Debug)]
pub struct Reader<'a> {
    bytes: &'a [u8],
    empty_items_left: usize,
    values_left: usize,
    rest_taken: bool,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader {
            bytes,
            empty_items_left: EMPTY_ITEMS_BASE.saturating_add(bytes.len()),
            values_left: VALUE_ITEMS_DEFAULT,
            rest_taken: false,
        }
    }

    /// The same reader with `items` dynamic values left to make (see
    /// [`Reader`]): for a caller that knows its memory, smaller or larger
    /// than [`VALUE_ITEMS_DEFAULT`].
    #[must_use]
    pub fn with_value_items(mut self, items: usize) -> Self {
        self.values_left = items;
        self
    }

    /// Charges one dynamic value to the budget.
    pub(crate) fn charge_value(&mut self) -> Result<(), DecodeError> {
        self.values_left = self
            .values_left
            .checked_sub(1)
            .ok_or(DecodeError::TooManyValues)?;
        Ok(())
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len()
    }

    /// Takes the next `n` bytes, or fails with `UnexpectedEnd` if fewer are left.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if n > self.bytes.len() {
            return Err(DecodeError::UnexpectedEnd);
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(head)
    }

    /// Takes everything left.
    pub fn rest(&mut self) -> &'a [u8] {
        self.rest_taken = true;
        core::mem::take(&mut self.bytes)
    }

    /// Looks at everything left without consuming it.
    pub(crate) fn peek(&self) -> &'a [u8] {
        self.bytes
    }

    /// Decodes one item of a counted structure (a list, fixed array, map or
    /// row of a 2-D value) with `decode`. An item that consumes no bytes is
    /// charged against the budget (`TooManyEmptyItems` once it is spent),
    /// and is `UnexpectedEnd` if an earlier value already took the rest of
    /// the input ([`Reader::rest`], an opaque value): so a list of two
    /// opaque values cannot decode as everything, then nothing.
    pub(crate) fn item<T>(
        &mut self,
        decode: impl FnOnce(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<T, DecodeError> {
        let before = self.remaining();
        let rest_taken_before = self.rest_taken;
        let item = decode(self)?;
        if self.remaining() == before {
            if rest_taken_before {
                return Err(DecodeError::UnexpectedEnd);
            }
            self.empty_items_left = self
                .empty_items_left
                .checked_sub(1)
                .ok_or(DecodeError::TooManyEmptyItems)?;
        }
        Ok(item)
    }
}
