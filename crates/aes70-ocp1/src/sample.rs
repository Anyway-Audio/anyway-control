// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Random valid encodings of described types, for tests (feature `test-support`).

use crate::dynamic::enum_allows;
use crate::{from_bytes, to_bytes, Decode, DecodeError, Encode, EncodeError};
use aes70_model::{EnumDesc, TypeDesc};
use alloc::vec::Vec;

/// A small deterministic random number generator (xorshift64*).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// A generator for `seed`; the same seed always gives the same numbers.
    pub fn new(seed: u64) -> Self {
        // xorshift needs a non-zero state.
        Rng(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number in `0..n`; `n` must be non-zero.
    fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    /// A count from 0 to 3.
    fn count(&mut self) -> usize {
        self.below(4) as usize
    }
}

/// Why a typed round trip failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundTripError {
    Decode(DecodeError),
    Encode(EncodeError),
}

/// Decodes `bytes` fully as a `T` and encodes the result.
pub(crate) fn round_trip<T: Encode + Decode>(bytes: &[u8]) -> Result<Vec<u8>, RoundTripError> {
    let value: T = from_bytes(bytes).map_err(RoundTripError::Decode)?;
    to_bytes(&value).map_err(RoundTripError::Encode)
}

/// Characters strings are drawn from: one, two, three and four UTF-8 bytes.
const CHARS: &[char] = &['a', 'Z', '7', '\u{e9}', '\u{20ac}', '\u{1f400}'];

/// The canonical bytes of a random valid value of `desc`: bools 0 or 1, enum
/// values from the items or the open range, valid UTF-8, counts 0 to 3,
/// bitstring padding zero. `None` if `desc` contains an `AnyValue` or an
/// `Opaque` anywhere but at the very end.
pub fn sample(desc: &TypeDesc, rng: &mut Rng) -> Option<Vec<u8>> {
    if !sampleable(desc, true) {
        return None;
    }
    let mut out = Vec::new();
    write(desc, rng, &mut out);
    Some(out)
}

/// Whether every value of `desc` can be sampled; `at_end` says whether nothing
/// can follow it.
fn sampleable(desc: &TypeDesc, at_end: bool) -> bool {
    match desc {
        TypeDesc::AnyValue => false,
        TypeDesc::Opaque(_) => at_end,
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::List2D(item)
        | TypeDesc::Array2D(item) => sampleable(item, false),
        // No count: the array takes the rest of the bytes.
        TypeDesc::Array1D(item) => at_end && sampleable(item, false),
        TypeDesc::Map(key, value) | TypeDesc::MultiMap(key, value) => {
            sampleable(key, false) && sampleable(value, false)
        }
        TypeDesc::Variant(first, second) => sampleable(first, at_end) && sampleable(second, at_end),
        TypeDesc::Enum(e) => !e.items.is_empty() || e.open_from.is_some(),
        TypeDesc::Struct(s) => {
            let last = s.fields.len().saturating_sub(1);
            s.fields
                .iter()
                .enumerate()
                .all(|(i, f)| sampleable(&f.ty, at_end && i == last))
        }
        _ => true,
    }
}

fn write(desc: &TypeDesc, rng: &mut Rng, out: &mut Vec<u8>) {
    match desc {
        TypeDesc::Bool => out.push(rng.below(2) as u8),
        TypeDesc::U8 | TypeDesc::I8 => random_bytes(rng, 1, out),
        TypeDesc::U16 | TypeDesc::I16 | TypeDesc::BitSet => random_bytes(rng, 2, out),
        TypeDesc::U32 | TypeDesc::I32 | TypeDesc::F32 => random_bytes(rng, 4, out),
        TypeDesc::U64 | TypeDesc::I64 | TypeDesc::F64 => random_bytes(rng, 8, out),
        TypeDesc::String => {
            let n = rng.count();
            push_u16(n, out);
            for _ in 0..n {
                let c = CHARS[rng.below(CHARS.len() as u64) as usize];
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        TypeDesc::Blob => {
            let n = rng.count();
            push_u16(n, out);
            random_bytes(rng, n, out);
        }
        TypeDesc::LongBlob => {
            let n = rng.count();
            push_u32(n, out);
            random_bytes(rng, n, out);
        }
        TypeDesc::Bitstring => {
            let bits = rng.below(13) as usize;
            push_u16(bits, out);
            for byte in 0..bits.div_ceil(8) {
                let used = (bits - byte * 8).min(8);
                // The top `used` bits (all eight for a full byte).
                let mask = (0xff00u16 >> used) as u8;
                out.push(rng.next_u64() as u8 & mask);
            }
        }
        TypeDesc::ClassId => {
            let n = rng.count();
            push_u16(n, out);
            random_bytes(rng, 2 * n, out);
        }
        TypeDesc::Opaque(_) => {
            // Empty is a legal opaque value.
            let n = rng.count();
            random_bytes(rng, n, out);
        }
        TypeDesc::AnyValue => unreachable!("sample checks for AnyValue first"),
        TypeDesc::Array(item, n) => {
            for _ in 0..*n {
                write(item, rng, out);
            }
        }
        TypeDesc::List(item) => {
            let n = rng.count();
            push_u16(n, out);
            (0..n).for_each(|_| write(item, rng, out));
        }
        TypeDesc::Array1D(item) => {
            let n = rng.count();
            (0..n).for_each(|_| write(item, rng, out));
        }
        TypeDesc::List32(item) => {
            let n = rng.count();
            push_u32(n, out);
            (0..n).for_each(|_| write(item, rng, out));
        }
        TypeDesc::List2D(item) => {
            let columns = rng.count();
            push_u16(columns, out);
            for _ in 0..columns {
                let n = rng.count();
                push_u16(n, out);
                (0..n).for_each(|_| write(item, rng, out));
            }
        }
        TypeDesc::Array2D(item) => {
            let mut rows = rng.count();
            // With no rows the column count is zero, as the encoder writes it.
            let columns = if rows == 0 { 0 } else { rng.count() };
            // With no columns there is at most one row: the encoder refuses
            // more and the decoder rejects them (`RowsWithoutColumns`).
            if columns == 0 {
                rows = rows.min(1);
            }
            push_u16(columns, out);
            push_u16(rows, out);
            (0..rows * columns).for_each(|_| write(item, rng, out));
        }
        TypeDesc::Map(key, value) | TypeDesc::MultiMap(key, value) => {
            let n = rng.count();
            push_u16(n, out);
            for _ in 0..n {
                write(key, rng, out);
                write(value, rng, out);
            }
        }
        TypeDesc::Variant(first, second) => {
            let index = rng.below(2) as u16;
            push_u16(usize::from(index), out);
            write(if index == 0 { first } else { second }, rng, out);
        }
        TypeDesc::Enum(e) => {
            let value = enum_value(e, rng);
            if e.wide {
                push_u16(value as usize, out);
            } else {
                out.push(value as u8);
            }
        }
        TypeDesc::Struct(s) => s.fields.iter().for_each(|f| write(&f.ty, rng, out)),
    }
}

/// A listed value, or (for an open enum, half the time) one from the open range.
fn enum_value(e: &EnumDesc, rng: &mut Rng) -> u32 {
    let max: u32 = if e.wide { 0xffff } else { 0xff };
    let value = match e.open_from {
        Some(from) if e.items.is_empty() || rng.below(2) == 0 => {
            from + rng.below(u64::from(max - from) + 1) as u32
        }
        _ => e.items[rng.below(e.items.len() as u64) as usize].1,
    };
    debug_assert!(enum_allows(e, value));
    value
}

fn random_bytes(rng: &mut Rng, n: usize, out: &mut Vec<u8>) {
    (0..n).for_each(|_| out.push(rng.next_u64() as u8));
}

fn push_u16(n: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(&(n as u16).to_be_bytes());
}

fn push_u32(n: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(&(n as u32).to_be_bytes());
}
