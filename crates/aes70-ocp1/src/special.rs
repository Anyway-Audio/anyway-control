// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::basic::{count16, decode_items, reserve};
use crate::{decode_value, from_bytes, Decode, DecodeError, Encode, EncodeError, Reader, Value};
use aes70_model::{
    OcaArray1D, OcaArray2D, OcaBitstring, OcaClassID, OcaList2D, OcaList32, OcaLongBlob,
    OcaVariant, PropertyId, TypeDesc,
};
use alloc::vec::Vec;

pub(crate) fn count32(what: &'static str, len: usize) -> Result<u32, EncodeError> {
    u32::try_from(len).map_err(|_| EncodeError::TooLong { what, len })
}

/// Writes a bitstring: bit count, then the bits packed from the 0x80 bit of the
/// first byte, padding bits zero.
pub(crate) fn encode_bits(bits: &[bool], out: &mut Vec<u8>) -> Result<(), EncodeError> {
    count16("bitstring", bits.len())?.encode(out)?;
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for (i, bit) in chunk.iter().enumerate() {
            if *bit {
                byte |= 0x80 >> i;
            }
        }
        out.push(byte);
    }
    Ok(())
}

impl Encode for OcaBitstring {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        encode_bits(&self.0, out)
    }
}

impl Decode for OcaBitstring {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bits = usize::from(u16::decode(r)?);
        let bytes = r.take(bits.div_ceil(8))?;
        Ok(OcaBitstring(
            (0..bits)
                .map(|i| bytes[i / 8] & (0x80 >> (i % 8)) != 0)
                .collect(),
        ))
    }
}

impl Encode for OcaClassID {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        count16("class ID", self.0.len())?.encode(out)?;
        self.0.iter().try_for_each(|f| f.encode(out))
    }
}

impl Decode for OcaClassID {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = usize::from(u16::decode(r)?);
        decode_items(r, count).map(OcaClassID)
    }
}

impl Encode for OcaLongBlob {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        count32("long blob", self.0.len())?.encode(out)?;
        out.extend_from_slice(&self.0);
        Ok(())
    }
}

impl Decode for OcaLongBlob {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let len = usize::try_from(u32::decode(r)?).map_err(|_| DecodeError::UnexpectedEnd)?;
        Ok(OcaLongBlob(r.take(len)?.to_vec()))
    }
}

impl<T: Encode> Encode for OcaList32<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.0.iter().any(Encode::is_unsized_array) {
            return Err(EncodeError::UnsizedArrayNotLast);
        }
        count32("list32", self.0.len())?.encode(out)?;
        self.0.iter().try_for_each(|item| item.encode(out))
    }
}

impl<T: Decode> Decode for OcaList32<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = usize::try_from(u32::decode(r)?).map_err(|_| DecodeError::UnexpectedEnd)?;
        decode_items(r, count).map(OcaList32)
    }
}

/// An unsized array has no count on the wire (AES70-3-2024 Table 2): the
/// items run to the end of the data, so decoding takes everything left.
impl<T: Encode> Encode for OcaArray1D<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.0.iter().try_for_each(|item| item.encode(out))
    }

    fn is_unsized_array(&self) -> bool {
        true
    }
}

impl<T: Decode> Decode for OcaArray1D<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut items = Vec::new();
        while r.remaining() > 0 {
            items.push(r.item(T::decode)?);
        }
        Ok(OcaArray1D(items))
    }
}

/// Writes the column and row counts (in that order, AES70-3-2024 Table 2) of a 2-D value: every row must have the
/// same length, and with no columns there may be at most one row (the rule
/// [`grid_shape`] applies on decode). Shared by the typed and dynamic codecs.
pub(crate) fn encode_grid_shape<R>(
    what: &'static str,
    rows: &[Vec<R>],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let columns = rows.first().map_or(0, Vec::len);
    if rows.iter().any(|row| row.len() != columns) {
        return Err(EncodeError::RaggedRows);
    }
    if columns == 0 && rows.len() > 1 {
        return Err(EncodeError::RowsWithoutColumns);
    }
    count16(what, columns)?.encode(out)?;
    count16(what, rows.len())?.encode(out)
}

/// Reads the column and row counts (in that order) of a 2-D value. A row of no columns takes
/// no bytes, so more than one of them is `RowsWithoutColumns`; no rows with
/// any column count is accepted. Every row then has at least one item, each
/// of which consumes bytes or is charged to the reader's budget.
pub(crate) fn grid_shape(r: &mut Reader<'_>) -> Result<(usize, usize), DecodeError> {
    let columns = usize::from(u16::decode(r)?);
    let rows = usize::from(u16::decode(r)?);
    if columns == 0 && rows > 1 {
        return Err(DecodeError::RowsWithoutColumns);
    }
    Ok((rows, columns))
}

fn encode_rows<T: Encode>(
    what: &'static str,
    rows: &[Vec<T>],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    encode_grid_shape(what, rows, out)?;
    rows.iter().flatten().try_for_each(|item| item.encode(out))
}

fn decode_rows<T: Decode>(r: &mut Reader<'_>) -> Result<Vec<Vec<T>>, DecodeError> {
    let (rows, columns) = grid_shape(r)?;
    // rows * columns can be huge, so only the row list is reserved, bounded in bytes.
    let mut out = reserve(rows, r.remaining());
    for _ in 0..rows {
        out.push(decode_items(r, columns)?);
    }
    Ok(out)
}

/// A list of lists, the column list outermost (AES70-3-2024 Table 2): a
/// 16-bit count of columns, then each column as an ordinary counted list.
impl<T: Encode> Encode for OcaList2D<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.0.encode(out)
    }
}

impl<T: Decode> Decode for OcaList2D<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Vec::<Vec<T>>::decode(r).map(OcaList2D)
    }
}

impl<T: Encode> Encode for OcaArray2D<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        encode_rows("array2d", &self.0, out)
    }
}

impl<T: Decode> Decode for OcaArray2D<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        decode_rows(r).map(OcaArray2D)
    }
}

impl<A: Encode, B: Encode> Encode for OcaVariant<A, B> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            OcaVariant::First(a) => {
                0u16.encode(out)?;
                a.encode(out)
            }
            OcaVariant::Second(b) => {
                1u16.encode(out)?;
                b.encode(out)
            }
        }
    }
}

impl<A: Decode, B: Decode> Decode for OcaVariant<A, B> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match u16::decode(r)? {
            0 => A::decode(r).map(OcaVariant::First),
            1 => B::decode(r).map(OcaVariant::Second),
            n => Err(DecodeError::BadVariantIndex(n)),
        }
    }
}

/// A property-changed event's data with the value left as bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PropertyChangedRaw<'a> {
    pub property: PropertyId,
    pub value: &'a [u8],
    pub change_type: u8,
}

impl<'a> PropertyChangedRaw<'a> {
    /// Splits event data into property, value bytes and change type (the last byte).
    pub fn parse(data: &'a [u8]) -> Result<Self, DecodeError> {
        if data.len() < 5 {
            return Err(DecodeError::UnexpectedEnd);
        }
        let (body, last) = data.split_at(data.len() - 1);
        let mut r = Reader::new(body);
        let property = PropertyId::decode(&mut r)?;
        Ok(PropertyChangedRaw {
            property,
            value: r.rest(),
            change_type: last[0],
        })
    }

    /// Decodes the value bytes; trailing bytes are an error.
    pub fn value_as<T: Decode>(&self) -> Result<T, DecodeError> {
        from_bytes(self.value)
    }

    /// Decodes the value bytes as the type `ty` describes (for example the
    /// property's type from the model); trailing bytes are an error.
    pub fn value_with(&self, ty: &TypeDesc) -> Result<Value, DecodeError> {
        let mut r = Reader::new(self.value);
        let value = decode_value(ty, &mut r)?;
        if r.remaining() != 0 {
            return Err(DecodeError::TrailingBytes);
        }
        Ok(value)
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.property.level.to_be_bytes());
        out.extend_from_slice(&self.property.index.to_be_bytes());
        out.extend_from_slice(self.value);
        out.push(self.change_type);
    }
}
