// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::DecodeError;

/// The items that take no bytes on the wire (see [`Reader`]) one decode may
/// produce before counting the input's length.
pub const EMPTY_ITEMS_BASE: usize = 4096;

/// A cursor over bytes being decoded.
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
    rest_taken: bool,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader {
            bytes,
            empty_items_left: EMPTY_ITEMS_BASE.saturating_add(bytes.len()),
            rest_taken: false,
        }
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
