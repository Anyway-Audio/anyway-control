use crate::{Decode, DecodeError, Encode, EncodeError, Reader};
use aes70_model::{OcaMap, OcaMultiMap};
use alloc::string::String;
use alloc::vec::Vec;

impl Encode for bool {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        out.push(u8::from(*self));
        Ok(())
    }
}

impl Decode for bool {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(r.take(1)?[0] != 0)
    }
}

macro_rules! int_codec {
    ($($t:ty),*) => {$(
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
                out.extend_from_slice(&self.to_be_bytes());
                Ok(())
            }
        }
        impl Decode for $t {
            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                let b = r.take(core::mem::size_of::<$t>())?;
                Ok(<$t>::from_be_bytes(b.try_into().map_err(|_| DecodeError::UnexpectedEnd)?))
            }
        }
    )*};
}
int_codec!(u8, u16, u32, u64, i8, i16, i32, i64);

impl Encode for f32 {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.to_bits().encode(out)
    }
}

impl Decode for f32 {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(f32::from_bits(u32::decode(r)?))
    }
}

impl Encode for f64 {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.to_bits().encode(out)
    }
}

impl Decode for f64 {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(f64::from_bits(u64::decode(r)?))
    }
}

pub(crate) fn count16(what: &'static str, len: usize) -> Result<u16, EncodeError> {
    u16::try_from(len).map_err(|_| EncodeError::TooLong { what, len })
}

impl Encode for String {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        count16("string", self.chars().count())?.encode(out)?;
        out.extend_from_slice(self.as_bytes());
        Ok(())
    }
}

impl Decode for String {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = u16::decode(r)?;
        // Walk the lead bytes to find where the counted code points end.
        let data = r.peek();
        let mut end = 0usize;
        for _ in 0..count {
            let lead = *data.get(end).ok_or(DecodeError::UnexpectedEnd)?;
            let len = match lead {
                0x00..=0x7f => 1,
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => return Err(DecodeError::InvalidUtf8),
            };
            if end + len > data.len() {
                return Err(DecodeError::InvalidUtf8);
            }
            end += len;
        }
        let bytes = r.take(end)?;
        let s = core::str::from_utf8(bytes).map_err(|_| DecodeError::InvalidUtf8)?;
        Ok(String::from(s))
    }
}

/// The most memory, in bytes, a decode reserves ahead of the items it has
/// actually read. Past this the vector grows as items arrive.
const RESERVE_BYTES: usize = 4096;

/// An empty vector for `count` items of `T` with `remaining` bytes left. It
/// reserves at most `min(count, remaining, RESERVE_BYTES / size_of::<T>())`
/// items, so a count read off the wire never sizes an allocation: the vector
/// grows only as items are decoded from bytes that are present.
pub(crate) fn reserve<T>(count: usize, remaining: usize) -> Vec<T> {
    let cap = RESERVE_BYTES / core::mem::size_of::<T>().max(1);
    Vec::with_capacity(count.min(remaining).min(cap))
}

/// Reads `count` items. The reservation is bounded in bytes (see [`reserve`]).
///
/// An item type can take zero bytes on the wire (a struct with no fields), so
/// a hostile count would otherwise loop for billions of rounds. Guarantee: once
/// an item has consumed no bytes, the decode fails with `UnexpectedEnd` unless
/// the items still due number no more than the bytes remaining; every later
/// item consumes nothing as well, so the loop then runs at most that many more
/// times. Accepted cost: with no bytes left, a list of two or more zero-byte
/// items is rejected (count 0 and 1 decode), and so is a fixed array of them;
/// the model has neither. The 2-D, map and dynamic paths apply the same check
/// across their whole count (see [`check_progress`]).
pub(crate) fn decode_items<T: Decode>(
    r: &mut Reader<'_>,
    count: usize,
) -> Result<Vec<T>, DecodeError> {
    let mut items = reserve(count, r.remaining());
    for done in 0..count {
        let before = r.remaining();
        items.push(T::decode(r)?);
        check_progress(before, r, done, (count - done - 1) as u64)?;
    }
    Ok(items)
}

/// Called after item number `done` (from 0) of a counted structure, which
/// started with `before` bytes left. When the item consumed no bytes
/// (`r.remaining() == before`) it fails with `UnexpectedEnd` if either
///
/// - the `still_due` items to come exceed the bytes remaining, or
/// - it is not the first item and it started with nothing left. An opaque
///   value takes everything left and may be empty; this keeps a list of two
///   of them from decoding as "everything, then nothing".
///
/// Callers pass the items due in the whole structure, not the part they are
/// looping over: a list passes its remaining items, a map its remaining
/// entries, a 2-D grid (after each row) rows left times columns, counting a
/// row of zero columns as one item, in u64. Shared by the typed and dynamic
/// decodes.
pub(crate) fn check_progress(
    before: usize,
    r: &Reader<'_>,
    done: usize,
    still_due: u64,
) -> Result<(), DecodeError> {
    if r.remaining() == before && ((done > 0 && before == 0) || still_due > before as u64) {
        return Err(DecodeError::UnexpectedEnd);
    }
    Ok(())
}

/// The items still due in a grid after row `done` of `rows`: the rows left
/// times the columns, a row of no columns counting as one item.
pub(crate) fn rows_still_due(rows: usize, done: usize, columns: usize) -> u64 {
    (rows - done - 1) as u64 * columns.max(1) as u64
}

impl<T: Encode> Encode for Vec<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        count16("list", self.len())?.encode(out)?;
        self.iter().try_for_each(|item| item.encode(out))
    }
}

impl<T: Decode> Decode for Vec<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = u16::decode(r)?;
        decode_items(r, usize::from(count))
    }
}

impl<T: Encode, const N: usize> Encode for [T; N] {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.iter().try_for_each(|item| item.encode(out))
    }
}

impl<T: Decode, const N: usize> Decode for [T; N] {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        decode_items(r, N)?
            .try_into()
            .map_err(|_| DecodeError::UnexpectedEnd)
    }
}

fn encode_entries<K: Encode, V: Encode>(
    what: &'static str,
    entries: &[(K, V)],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    count16(what, entries.len())?.encode(out)?;
    entries.iter().try_for_each(|(k, v)| {
        k.encode(out)?;
        v.encode(out)
    })
}

fn decode_entries<K: Decode, V: Decode>(r: &mut Reader<'_>) -> Result<Vec<(K, V)>, DecodeError> {
    let count = usize::from(u16::decode(r)?);
    let mut entries = reserve(count, r.remaining());
    for done in 0..count {
        let before = r.remaining();
        let k = K::decode(r)?;
        entries.push((k, V::decode(r)?));
        check_progress(before, r, done, (count - done - 1) as u64)?;
    }
    Ok(entries)
}

impl<K: Encode, V: Encode> Encode for OcaMap<K, V> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        encode_entries("map", &self.0, out)
    }
}

impl<K: Decode, V: Decode> Decode for OcaMap<K, V> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        decode_entries(r).map(OcaMap)
    }
}

impl<K: Encode, V: Encode> Encode for OcaMultiMap<K, V> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        encode_entries("multimap", &self.0, out)
    }
}

impl<K: Decode, V: Decode> Decode for OcaMultiMap<K, V> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        decode_entries(r).map(OcaMultiMap)
    }
}
