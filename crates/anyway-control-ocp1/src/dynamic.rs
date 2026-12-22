// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A codec driven by [`TypeDesc`] rather than Rust types: it reads and writes
//! exactly the bytes the typed codecs do for the same shapes, except that it
//! reads an enum value the model does not list (from a device of a newer
//! edition) where the typed codecs refuse it.

use crate::basic::{count16, reserve};
use crate::special::{count32, encode_bits, encode_grid_shape, grid_shape};
use crate::{Decode, DecodeError, Encode, EncodeError, Reader};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{EnumDesc, OcaBitstring, OcaClassID, TypeDesc};

/// A decoded value of any described type.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    String(String),
    /// A blob, long blob or opaque value.
    Bytes(Vec<u8>),
    Bits(Vec<bool>),
    ClassId(Vec<u16>),
    /// A list, 32-bit list or array.
    List(Vec<Value>),
    /// A 2-D value: the rows of an `Array2D`, or the columns of a `List2D`.
    Grid(Vec<Vec<Value>>),
    /// A map or multimap, its entries in wire order.
    Map(Vec<(Value, Value)>),
    /// A variant: index 0 or 1, then the value.
    Variant(u8, Box<Value>),
    Enum(u32),
    BitSet(u16),
    /// A struct's fields in wire order.
    Struct(Vec<Value>),
}

/// Reads a value of the described type.
///
/// An `Opaque` type has no known length, so it takes everything left in the
/// reader, which may be nothing: it can only be decoded when nothing follows
/// it. In a list, map or grid an item that consumes nothing after an opaque
/// value has taken the rest is `UnexpectedEnd`, so a list of two opaque
/// values cannot decode as everything, then nothing. `AnyValue` is
/// `Untyped`. An enum value the model does not list decodes, as
/// `Value::Enum` with the number received (AES70-1-2024 0.2: a controller
/// keeps working with a device of a newer edition); the typed decoders and
/// [`encode_value`] refuse it.
///
/// Every value made, nested ones included, is charged to the reader's
/// budget of dynamic values (`TooManyValues` when it is spent; see
/// [`Reader`]): a `Value` holds tens of bytes whatever its wire size.
///
/// Items that consume no bytes are charged to the reader's budget (see
/// [`Reader`]), and a 2-D value with no columns has at most one row, exactly
/// as in the typed decoders. No reservation is sized from a count alone: each
/// is at most 4096 bytes and at most one item per byte left, and vectors grow
/// as items are decoded.
pub fn decode_value(desc: &TypeDesc, r: &mut Reader<'_>) -> Result<Value, DecodeError> {
    r.charge_value()?;
    Ok(match desc {
        TypeDesc::Bool => Value::Bool(bool::decode(r)?),
        TypeDesc::U8 => Value::U8(u8::decode(r)?),
        TypeDesc::U16 => Value::U16(u16::decode(r)?),
        TypeDesc::U32 => Value::U32(u32::decode(r)?),
        TypeDesc::U64 => Value::U64(u64::decode(r)?),
        TypeDesc::I8 => Value::I8(i8::decode(r)?),
        TypeDesc::I16 => Value::I16(i16::decode(r)?),
        TypeDesc::I32 => Value::I32(i32::decode(r)?),
        TypeDesc::I64 => Value::I64(i64::decode(r)?),
        TypeDesc::F32 => Value::F32(f32::decode(r)?),
        TypeDesc::F64 => Value::F64(f64::decode(r)?),
        TypeDesc::String => Value::String(String::decode(r)?),
        TypeDesc::Blob => {
            let len = usize::from(u16::decode(r)?);
            Value::Bytes(r.take(len)?.to_vec())
        }
        TypeDesc::LongBlob => {
            let len = count_from_u32(r)?;
            Value::Bytes(r.take(len)?.to_vec())
        }
        TypeDesc::Bitstring => Value::Bits(OcaBitstring::decode(r)?.0),
        TypeDesc::ClassId => Value::ClassId(OcaClassID::decode(r)?.0),
        TypeDesc::AnyValue => return Err(DecodeError::Untyped),
        TypeDesc::Opaque(_) => Value::Bytes(r.rest().to_vec()),
        TypeDesc::Array(item, n) => {
            let n = usize::try_from(*n).map_err(|_| DecodeError::UnexpectedEnd)?;
            Value::List(decode_list(item, r, n)?)
        }
        TypeDesc::Array1D(item) => {
            let mut items = Vec::new();
            while r.remaining() > 0 {
                items.push(r.item(|r| decode_value(item, r))?);
            }
            Value::List(items)
        }
        TypeDesc::List(item) => {
            let count = usize::from(u16::decode(r)?);
            Value::List(decode_list(item, r, count)?)
        }
        TypeDesc::List32(item) => {
            let count = count_from_u32(r)?;
            Value::List(decode_list(item, r, count)?)
        }
        TypeDesc::List2D(item) => {
            let columns = usize::from(u16::decode(r)?);
            let mut grid: Vec<Vec<Value>> = reserve(columns, r.remaining());
            for _ in 0..columns {
                grid.push(r.item(|r| {
                    let count = usize::from(u16::decode(r)?);
                    decode_list(item, r, count)
                })?);
            }
            Value::Grid(grid)
        }
        TypeDesc::Array2D(item) => {
            let (rows, columns) = grid_shape(r)?;
            let mut grid: Vec<Vec<Value>> = reserve(rows, r.remaining());
            for _ in 0..rows {
                grid.push(decode_list(item, r, columns)?);
            }
            Value::Grid(grid)
        }
        TypeDesc::Map(key, value) | TypeDesc::MultiMap(key, value) => {
            let count = usize::from(u16::decode(r)?);
            let mut entries: Vec<(Value, Value)> = reserve(count, r.remaining());
            for _ in 0..count {
                entries.push(r.item(|r| Ok((decode_value(key, r)?, decode_value(value, r)?)))?);
            }
            Value::Map(entries)
        }
        TypeDesc::Variant(first, second) => match u16::decode(r)? {
            0 => Value::Variant(0, Box::new(decode_value(first, r)?)),
            1 => Value::Variant(1, Box::new(decode_value(second, r)?)),
            n => return Err(DecodeError::BadVariantIndex(n)),
        },
        TypeDesc::Enum(e) => {
            let raw = if e.wide {
                u32::from(u16::decode(r)?)
            } else {
                u32::from(u8::decode(r)?)
            };
            // A value the model does not list is kept as it came: a device
            // of a newer edition may send one, and a controller of this
            // edition still reads the rest (AES70-1-2024 0.2,
            // Compatibility). `Value::Enum` carries the raw number;
            // encoding refuses one the model does not list.
            Value::Enum(raw)
        }
        TypeDesc::BitSet => Value::BitSet(u16::decode(r)?),
        TypeDesc::Struct(s) => {
            let mut fields = Vec::with_capacity(s.fields.len());
            for field in s.fields {
                fields.push(decode_value(&field.ty, r)?);
            }
            Value::Struct(fields)
        }
    })
}

/// Steps over a value of the described type, with the same checks as
/// [`decode_value`]. It decodes the value and discards it, so it allocates
/// everything `decode_value` would; it is not a cheaper path.
pub fn skip_value(desc: &TypeDesc, r: &mut Reader<'_>) -> Result<(), DecodeError> {
    decode_value(desc, r).map(drop)
}

/// Writes a value of the described type. A value whose shape does not match
/// the description (including an enum value the enum does not allow, or an
/// array of the wrong length) is `Untyped`, as is any `AnyValue`.
pub fn encode_value(desc: &TypeDesc, value: &Value, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    // An unsized array has no count: it may not be an item of a list, array,
    // map or 2-D value, nor a field before the last of a struct.
    let unsized_desc = |d: &TypeDesc| matches!(d, TypeDesc::Array1D(_));
    let unsized_items = match desc {
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::List2D(item)
        | TypeDesc::Array2D(item) => unsized_desc(item),
        TypeDesc::Map(k, v) | TypeDesc::MultiMap(k, v) => unsized_desc(k) || unsized_desc(v),
        TypeDesc::Struct(s) => s
            .fields
            .split_last()
            .is_some_and(|(_, rest)| rest.iter().any(|f| unsized_desc(&f.ty))),
        _ => false,
    };
    if unsized_items {
        return Err(EncodeError::UnsizedArrayNotLast);
    }
    match (desc, value) {
        (TypeDesc::Bool, Value::Bool(v)) => v.encode(out),
        (TypeDesc::U8, Value::U8(v)) => v.encode(out),
        (TypeDesc::U16, Value::U16(v)) => v.encode(out),
        (TypeDesc::U32, Value::U32(v)) => v.encode(out),
        (TypeDesc::U64, Value::U64(v)) => v.encode(out),
        (TypeDesc::I8, Value::I8(v)) => v.encode(out),
        (TypeDesc::I16, Value::I16(v)) => v.encode(out),
        (TypeDesc::I32, Value::I32(v)) => v.encode(out),
        (TypeDesc::I64, Value::I64(v)) => v.encode(out),
        (TypeDesc::F32, Value::F32(v)) => v.encode(out),
        (TypeDesc::F64, Value::F64(v)) => v.encode(out),
        (TypeDesc::String, Value::String(v)) => v.encode(out),
        (TypeDesc::Blob, Value::Bytes(v)) => {
            count16("blob", v.len())?.encode(out)?;
            out.extend_from_slice(v);
            Ok(())
        }
        (TypeDesc::LongBlob, Value::Bytes(v)) => {
            count32("long blob", v.len())?.encode(out)?;
            out.extend_from_slice(v);
            Ok(())
        }
        (TypeDesc::Bitstring, Value::Bits(v)) => encode_bits(v, out),
        (TypeDesc::ClassId, Value::ClassId(v)) => {
            count16("class ID", v.len())?.encode(out)?;
            v.iter().try_for_each(|f| f.encode(out))
        }
        (TypeDesc::Opaque(_), Value::Bytes(v)) => {
            out.extend_from_slice(v);
            Ok(())
        }
        (TypeDesc::Array(item, n), Value::List(items)) => {
            if usize::try_from(*n).ok() != Some(items.len()) {
                return Err(EncodeError::Untyped);
            }
            encode_list(item, items, out)
        }
        (TypeDesc::Array1D(item), Value::List(items)) => encode_list(item, items, out),
        (TypeDesc::List(item), Value::List(items)) => {
            count16("list", items.len())?.encode(out)?;
            encode_list(item, items, out)
        }
        (TypeDesc::List32(item), Value::List(items)) => {
            count32("list32", items.len())?.encode(out)?;
            encode_list(item, items, out)
        }
        (TypeDesc::List2D(item), Value::Grid(columns)) => {
            count16("list2d", columns.len())?.encode(out)?;
            columns.iter().try_for_each(|column| {
                count16("list2d", column.len())?.encode(out)?;
                encode_list(item, column, out)
            })
        }
        (TypeDesc::Array2D(item), Value::Grid(rows)) => encode_grid("array2d", item, rows, out),
        (TypeDesc::Map(key, val), Value::Map(entries)) => {
            encode_entries("map", key, val, entries, out)
        }
        (TypeDesc::MultiMap(key, val), Value::Map(entries)) => {
            encode_entries("multimap", key, val, entries, out)
        }
        (TypeDesc::Variant(first, second), Value::Variant(index, v)) => {
            let arm = match index {
                0 => first,
                1 => second,
                _ => return Err(EncodeError::Untyped),
            };
            u16::from(*index).encode(out)?;
            encode_value(arm, v, out)
        }
        (TypeDesc::Enum(e), Value::Enum(v)) => {
            if !enum_allows(e, *v) {
                return Err(EncodeError::Untyped);
            }
            if e.wide {
                u16::try_from(*v)
                    .map_err(|_| EncodeError::Untyped)?
                    .encode(out)
            } else {
                u8::try_from(*v)
                    .map_err(|_| EncodeError::Untyped)?
                    .encode(out)
            }
        }
        (TypeDesc::BitSet, Value::BitSet(v)) => v.encode(out),
        (TypeDesc::Struct(s), Value::Struct(fields)) => {
            if s.fields.len() != fields.len() {
                return Err(EncodeError::Untyped);
            }
            s.fields
                .iter()
                .zip(fields)
                .try_for_each(|(field, v)| encode_value(&field.ty, v, out))
        }
        _ => Err(EncodeError::Untyped),
    }
}

/// True when the enum lists `value` or it lies in the enum's open range.
pub(crate) fn enum_allows(e: &EnumDesc, value: u32) -> bool {
    e.items.iter().any(|(_, v)| *v == value) || e.open_from.is_some_and(|from| value >= from)
}

fn count_from_u32(r: &mut Reader<'_>) -> Result<usize, DecodeError> {
    usize::try_from(u32::decode(r)?).map_err(|_| DecodeError::UnexpectedEnd)
}

fn decode_list(
    item: &TypeDesc,
    r: &mut Reader<'_>,
    count: usize,
) -> Result<Vec<Value>, DecodeError> {
    let mut items: Vec<Value> = reserve(count, r.remaining());
    for _ in 0..count {
        items.push(r.item(|r| decode_value(item, r))?);
    }
    Ok(items)
}

fn encode_list(item: &TypeDesc, items: &[Value], out: &mut Vec<u8>) -> Result<(), EncodeError> {
    items.iter().try_for_each(|v| encode_value(item, v, out))
}

fn encode_grid(
    what: &'static str,
    item: &TypeDesc,
    rows: &[Vec<Value>],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    encode_grid_shape(what, rows, out)?;
    rows.iter().try_for_each(|row| encode_list(item, row, out))
}

fn encode_entries(
    what: &'static str,
    key: &TypeDesc,
    val: &TypeDesc,
    entries: &[(Value, Value)],
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    count16(what, entries.len())?.encode(out)?;
    entries.iter().try_for_each(|(k, v)| {
        encode_value(key, k, out)?;
        encode_value(val, v, out)
    })
}
