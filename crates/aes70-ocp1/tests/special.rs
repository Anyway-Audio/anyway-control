// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;
use aes70_model::{
    OcaArray1D, OcaArray2D, OcaBitstring, OcaClassID, OcaList2D, OcaList32, OcaLongBlob,
    OcaVariant, PropertyId,
};
use aes70_ocp1::{
    from_bytes, to_bytes, Decode, DecodeError, EncodeError, Params, PropertyChangedRaw, Reader,
    PROVISIONAL,
};
use common::hex;

#[test]
fn v5_bitstring() {
    let v = OcaBitstring(vec![
        true, false, true, false, false, false, false, true, true,
    ]);
    assert_eq!(to_bytes(&v).unwrap(), hex("0009 a1 80"));
    assert_eq!(from_bytes::<OcaBitstring>(&hex("0009 a1 80")), Ok(v));
}

#[test]
fn bitstring_padding_bits_are_cleared_on_reencode() {
    let v = from_bytes::<OcaBitstring>(&hex("0009 a1 ff")).unwrap();
    assert_eq!(v.0.len(), 9);
    assert_eq!(to_bytes(&v).unwrap(), hex("0009 a1 80"));
}

#[test]
fn v9_class_id() {
    let v = OcaClassID(vec![1, 1, 1, 5]);
    assert_eq!(to_bytes(&v).unwrap(), hex("0004 0001 0001 0001 0005"));
    assert_eq!(
        from_bytes::<OcaClassID>(&hex("0004 0001 0001 0001 0005")),
        Ok(v)
    );
}

#[test]
fn long_blob_and_list32() {
    let b = OcaLongBlob(vec![9, 8]);
    assert_eq!(to_bytes(&b).unwrap(), hex("00000002 0908"));
    assert_eq!(from_bytes::<OcaLongBlob>(&hex("00000002 0908")), Ok(b));
    let l = OcaList32(vec![1u8, 2]);
    assert_eq!(to_bytes(&l).unwrap(), hex("00000002 0102"));
    assert_eq!(from_bytes::<OcaList32<u8>>(&hex("00000002 0102")), Ok(l));
}

#[test]
fn huge_counts_fail_without_allocating() {
    assert_eq!(
        from_bytes::<OcaList32<u8>>(&hex("ffffffff 00")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaLongBlob>(&hex("ffffffff 00")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaArray2D<u32>>(&hex("ffff ffff 00")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaList2D<u8>>(&hex("ffff 0001 00")),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn array2d_rows() {
    // AES70-3-2024 Table 2 (6.3.2.3): the column count comes first, then the
    // row count; items go row by row.
    let a = OcaArray2D(vec![vec![1u8, 2, 3], vec![4, 5, 6]]);
    assert_eq!(to_bytes(&a).unwrap(), hex("0003 0002 010203 040506"));
    assert_eq!(
        from_bytes::<OcaArray2D<u8>>(&hex("0003 0002 010203 040506")),
        Ok(a)
    );
}

#[test]
fn array2d_empty_and_zero_columns() {
    let empty = OcaArray2D::<u8>(vec![]);
    assert_eq!(to_bytes(&empty).unwrap(), hex("0000 0000"));
    assert_eq!(from_bytes::<OcaArray2D<u8>>(&hex("0000 0000")), Ok(empty));
    let one = OcaArray2D::<u8>(vec![vec![]]);
    assert_eq!(to_bytes(&one).unwrap(), hex("0000 0001"));
    assert_eq!(from_bytes::<OcaArray2D<u8>>(&hex("0000 0001")), Ok(one));
    // No rows with some columns is accepted (and re-encodes as 0 by 0).
    assert_eq!(
        from_bytes::<OcaArray2D<u8>>(&hex("0005 0000")),
        Ok(OcaArray2D(vec![]))
    );
    // With no columns, at most one row, whatever follows.
    assert_eq!(
        from_bytes::<OcaArray2D<u8>>(&hex("0000 0002")),
        Err(DecodeError::RowsWithoutColumns)
    );
    let followed = hex("0000 0003 0007");
    assert_eq!(
        OcaArray2D::<u8>::decode(&mut Reader::new(&followed)),
        Err(DecodeError::RowsWithoutColumns)
    );
    // The encoder refuses what the decoder would.
    assert_eq!(
        to_bytes(&OcaArray2D::<u8>(vec![vec![]; 3])),
        Err(EncodeError::RowsWithoutColumns)
    );
}

/// AES70-3-2024 Table 2 (6.3.2.3): a list of lists, the column list
/// outermost, each column an ordinary counted list. `OcaList2D` holds the
/// columns.
#[test]
fn list2d_is_a_list_of_column_lists() {
    let l = OcaList2D(vec![vec![1u8, 2, 3], vec![4]]);
    assert_eq!(to_bytes(&l).unwrap(), hex("0002 0003 010203 0001 04"));
    assert_eq!(
        from_bytes::<OcaList2D<u8>>(&hex("0002 0003 010203 0001 04")),
        Ok(l)
    );
    assert_eq!(to_bytes(&OcaList2D::<u8>(vec![])).unwrap(), hex("0000"));
    let empty_columns = OcaList2D::<u8>(vec![vec![]; 3]);
    assert_eq!(
        to_bytes(&empty_columns).unwrap(),
        hex("0003 0000 0000 0000")
    );
    assert_eq!(
        from_bytes::<OcaList2D<u8>>(&hex("0003 0000 0000 0000")),
        Ok(empty_columns)
    );
    assert_eq!(
        from_bytes::<OcaList2D<u8>>(&hex("0002 0001 01")),
        Err(DecodeError::UnexpectedEnd)
    );
}

/// The review's cases: a zero-column grid followed by bytes encoded and then
/// failed to decode. Now the encoder refuses them.
#[test]
fn zero_column_grids_followed_by_bytes_are_refused_at_encode() {
    let mut out = Vec::new();
    assert_eq!(
        (OcaArray2D::<u8>(vec![vec![]; 3]), 7u8).encode_params(&mut out),
        Err(EncodeError::RowsWithoutColumns)
    );
    let mut out = Vec::new();
    assert_eq!(
        (OcaArray2D::<u8>(vec![vec![]; 6]), 7u32).encode_params(&mut out),
        Err(EncodeError::RowsWithoutColumns)
    );
}

/// The review's input: 16640 grids of 65535 rows and no columns. It used to
/// allocate about 535 MB; now the first grid is refused.
#[test]
fn nested_zero_column_grids_fail_fast() {
    let mut bytes = (16640u16).to_be_bytes().to_vec();
    (0..16640).for_each(|_| bytes.extend(hex("0000 ffff")));
    assert_eq!(
        from_bytes::<Vec<OcaArray2D<u8>>>(&bytes),
        Err(DecodeError::RowsWithoutColumns)
    );
}

#[test]
fn ragged_rows_are_rejected() {
    assert_eq!(
        to_bytes(&OcaArray2D(vec![vec![1u8, 2], vec![3]])),
        Err(EncodeError::RaggedRows)
    );
    // Columns of a list-of-lists need not match.
    assert_eq!(
        to_bytes(&OcaList2D(vec![vec![1u8], vec![3, 4]])).unwrap(),
        hex("0002 0001 01 0002 0304")
    );
}

#[test]
fn variant() {
    let v = OcaVariant::<u8, u16>::Second(7);
    // AES70-3-2024 Table 2 (6.3.2.3): the selector is 16 bits.
    assert_eq!(to_bytes(&v).unwrap(), hex("0001 0007"));
    assert_eq!(from_bytes::<OcaVariant<u8, u16>>(&hex("0001 0007")), Ok(v));
    assert_eq!(
        from_bytes::<OcaVariant<u8, u16>>(&hex("0000 05")),
        Ok(OcaVariant::First(5))
    );
    assert_eq!(
        from_bytes::<OcaVariant<u8, u16>>(&hex("0002 00")),
        Err(DecodeError::BadVariantIndex(2))
    );
    assert_eq!(
        from_bytes::<OcaVariant<u8, u16>>(&hex("0100 00")),
        Err(DecodeError::BadVariantIndex(0x0100))
    );
}

#[test]
fn property_changed_raw() {
    let data = hex("0004 0001 01 01");
    let p = PropertyChangedRaw::parse(&data).unwrap();
    assert_eq!(p.property, PropertyId { level: 4, index: 1 });
    assert_eq!(p.value, [1]);
    assert_eq!(p.change_type, 1);
    assert_eq!(p.value_as::<u8>(), Ok(1));
    assert_eq!(p.value_as::<u16>(), Err(DecodeError::UnexpectedEnd));
    let mut out = Vec::new();
    p.encode(&mut out);
    assert_eq!(out, data);
    assert_eq!(
        PropertyChangedRaw::parse(&hex("0004 0001 01"))
            .unwrap()
            .value,
        []
    );
    assert_eq!(
        PropertyChangedRaw::parse(&hex("0004 0001")),
        Err(DecodeError::UnexpectedEnd)
    );
    let two_data = hex("0004 0001 0102 01");
    let two = PropertyChangedRaw::parse(&two_data).unwrap();
    assert_eq!(two.value_as::<u8>(), Err(DecodeError::TrailingBytes));
}

#[test]
fn provisional_list() {
    assert_eq!(
        PROVISIONAL,
        [
            "OcaArray1D",
            "notification exception data",
            "extra parameters ignored"
        ]
    );
}

/// A type that takes no bytes on the wire, like a struct with no fields.
#[derive(Debug, PartialEq)]
struct ZeroBytes;

impl Decode for ZeroBytes {
    fn decode(_: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(ZeroBytes)
    }
}

#[test]
fn list32_of_zero_byte_items_with_hostile_count_fails_fast() {
    assert_eq!(
        from_bytes::<OcaList32<ZeroBytes>>(&hex("ffffffff")),
        Err(DecodeError::TooManyEmptyItems)
    );
}

#[test]
fn list_of_zero_byte_items_with_hostile_counts_fails_fast() {
    assert_eq!(
        from_bytes::<Vec<ZeroBytes>>(&hex("ffff")),
        Err(DecodeError::TooManyEmptyItems)
    );
    assert_eq!(
        from_bytes::<OcaList2D<ZeroBytes>>(&hex("0001 ffff")),
        Err(DecodeError::TooManyEmptyItems)
    );
}

#[test]
fn zero_byte_lists_of_zero_or_one_item_still_decode() {
    assert_eq!(
        from_bytes::<OcaList32<ZeroBytes>>(&hex("00000000")),
        Ok(OcaList32(vec![]))
    );
    assert_eq!(
        from_bytes::<OcaList32<ZeroBytes>>(&hex("00000001")),
        Ok(OcaList32(vec![ZeroBytes]))
    );
}

/// Items that take no bytes decode whatever follows them, within the budget.
#[test]
fn zero_byte_items_decode_whatever_follows() {
    use aes70_model::OcaEmptyEventData as Empty;
    let bytes = hex("0003 07");
    let mut r = Reader::new(&bytes);
    assert_eq!(
        Vec::<Empty>::decode(&mut r),
        Ok(vec![Empty {}, Empty {}, Empty {}])
    );
    assert_eq!(u8::decode(&mut r), Ok(7));
    assert_eq!(r.remaining(), 0);
    // 1000 of them at the very end of the input.
    assert_eq!(
        from_bytes::<Vec<Empty>>(&hex("03e8")).map(|v| v.len()),
        Ok(1000)
    );
}

/// The budget: 4096 items that take no bytes, plus one per byte of input.
#[test]
fn zero_byte_items_share_one_budget() {
    // Two bytes of input: 4098 items.
    assert_eq!(
        from_bytes::<Vec<ZeroBytes>>(&hex("1002")).map(|v| v.len()),
        Ok(4098)
    );
    assert_eq!(
        from_bytes::<Vec<ZeroBytes>>(&hex("1003")),
        Err(DecodeError::TooManyEmptyItems)
    );
    // Nested lists draw on the same budget: two lists of 3000 fit alone,
    // not together (6 bytes of input: 4102 items).
    assert_eq!(
        from_bytes::<Vec<Vec<ZeroBytes>>>(&hex("0001 0bb8")).map(|v| v[0].len()),
        Ok(3000)
    );
    assert_eq!(
        from_bytes::<Vec<Vec<ZeroBytes>>>(&hex("0002 0bb8 0bb8")),
        Err(DecodeError::TooManyEmptyItems)
    );
}

#[test]
fn padded_2d_grid_of_zero_byte_items_fails_fast() {
    // rows 65535, columns 65534, then 64 KiB of padding: about 4.3e9 items.
    let mut bytes = hex("ffff fffe");
    bytes.extend(vec![0u8; 65536]);
    assert_eq!(
        from_bytes::<OcaArray2D<ZeroBytes>>(&bytes),
        Err(DecodeError::TooManyEmptyItems)
    );
}

/// AES70-3-2024 Table 2 (6.3.2.3): an unsized array has no count of its own;
/// it takes the bytes to the end of the value it is in.
#[test]
fn array1d_has_no_count() {
    let a = OcaArray1D(vec![1u16, 2]);
    assert_eq!(to_bytes(&a).unwrap(), hex("0001 0002"));
    assert_eq!(from_bytes::<OcaArray1D<u16>>(&hex("0001 0002")), Ok(a));
    assert_eq!(to_bytes(&OcaArray1D::<u16>(vec![])).unwrap(), hex(""));
    assert_eq!(
        from_bytes::<OcaArray1D<u16>>(&hex("")),
        Ok(OcaArray1D(vec![]))
    );
    // A half item at the end is a truncation.
    assert_eq!(
        from_bytes::<OcaArray1D<u16>>(&hex("0001 00")),
        Err(DecodeError::UnexpectedEnd)
    );
    // Items that take no bytes cannot be counted from the input.
    assert_eq!(
        from_bytes::<OcaArray1D<ZeroBytes>>(&hex("")),
        Ok(OcaArray1D(vec![]))
    );
}

#[test]
fn truncated_bitstring_and_class_id_fail() {
    assert_eq!(
        from_bytes::<OcaBitstring>(&hex("0009 a1")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaClassID>(&hex("0003 0001")),
        Err(DecodeError::UnexpectedEnd)
    );
}

/// The standard gives an unsized array no count and does not say how a
/// reader finds its length, so this crate writes one only as the last value
/// of its parameter list (the reader takes the rest).
#[test]
fn unsized_array1d_is_written_only_last() {
    let a = OcaArray1D(vec![1u8, 2]);
    let mut out = Vec::new();
    assert_eq!(
        (a.clone(), 7u8).encode_params(&mut out),
        Err(EncodeError::UnsizedArrayNotLast)
    );
    let mut out = Vec::new();
    (7u8, a.clone()).encode_params(&mut out).unwrap();
    assert_eq!(out, [7, 1, 2]);
    let mut out = Vec::new();
    (a.clone(),).encode_params(&mut out).unwrap();
    assert_eq!(out, [1, 2]);
    // Inside a list the reader could not tell where each one ends.
    assert_eq!(
        to_bytes(&vec![a.clone(), a.clone()]),
        Err(EncodeError::UnsizedArrayNotLast)
    );
    assert_eq!(
        to_bytes(&[a.clone(), a]),
        Err(EncodeError::UnsizedArrayNotLast)
    );
}
