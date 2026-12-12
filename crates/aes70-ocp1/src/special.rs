use crate::basic::{check_progress, count16, decode_items};
use crate::{from_bytes, Decode, DecodeError, Encode, EncodeError, Reader};
use aes70_model::{
    OcaArray1D, OcaArray2D, OcaBitstring, OcaClassID, OcaList2D, OcaList32, OcaLongBlob,
    OcaVariant, PropertyId,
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

impl<T: Encode> Encode for OcaArray1D<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.0.encode(out)
    }
}

impl<T: Decode> Decode for OcaArray1D<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Vec::<T>::decode(r).map(OcaArray1D)
    }
}

fn encode_rows<T: Encode>(
    what: &'static str,
    rows: &[Vec<T>],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let columns = rows.first().map_or(0, Vec::len);
    if rows.iter().any(|row| row.len() != columns) {
        return Err(EncodeError::RaggedRows);
    }
    count16(what, rows.len())?.encode(out)?;
    count16(what, columns)?.encode(out)?;
    rows.iter().flatten().try_for_each(|item| item.encode(out))
}

fn decode_rows<T: Decode>(r: &mut Reader<'_>) -> Result<Vec<Vec<T>>, DecodeError> {
    let rows = usize::from(u16::decode(r)?);
    let columns = usize::from(u16::decode(r)?);
    // rows * columns can be huge, so only the row list is reserved, bounded by the input.
    let mut out = Vec::with_capacity(rows.min(r.remaining()));
    for done in 0..rows {
        let before = r.remaining();
        out.push(decode_items(r, columns)?);
        if columns > 0 {
            check_progress(before, r, ((rows - done - 1) * columns) as u64)?;
        }
    }
    Ok(out)
}

impl<T: Encode> Encode for OcaList2D<T> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        encode_rows("list2d", &self.0, out)
    }
}

impl<T: Decode> Decode for OcaList2D<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        decode_rows(r).map(OcaList2D)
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
                out.push(0);
                a.encode(out)
            }
            OcaVariant::Second(b) => {
                out.push(1);
                b.encode(out)
            }
        }
    }
}

impl<A: Decode, B: Decode> Decode for OcaVariant<A, B> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match u8::decode(r)? {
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
        let level = u16::decode(&mut r)?;
        let index = u16::decode(&mut r)?;
        Ok(PropertyChangedRaw {
            property: PropertyId { level, index },
            value: r.rest(),
            change_type: last[0],
        })
    }

    /// Decodes the value bytes; trailing bytes are an error.
    pub fn value_as<T: Decode>(&self) -> Result<T, DecodeError> {
        from_bytes(self.value)
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.property.level.to_be_bytes());
        out.extend_from_slice(&self.property.index.to_be_bytes());
        out.extend_from_slice(self.value);
        out.push(self.change_type);
    }
}
