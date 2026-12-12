mod common;
use aes70_model::{
    OcaArray1D, OcaArray2D, OcaBitstring, OcaClassID, OcaList2D, OcaList32, OcaLongBlob,
    OcaVariant, PropertyId,
};
use aes70_ocp1::{
    from_bytes, to_bytes, Decode, DecodeError, EncodeError, PropertyChangedRaw, Reader, PROVISIONAL,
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
    let a = OcaArray2D(vec![vec![1u8, 2, 3], vec![4, 5, 6]]);
    assert_eq!(to_bytes(&a).unwrap(), hex("0002 0003 010203 040506"));
    assert_eq!(
        from_bytes::<OcaArray2D<u8>>(&hex("0002 0003 010203 040506")),
        Ok(a)
    );
}

#[test]
fn list2d_empty_and_zero_columns() {
    let empty = OcaList2D::<u8>(vec![]);
    assert_eq!(to_bytes(&empty).unwrap(), hex("0000 0000"));
    assert_eq!(from_bytes::<OcaList2D<u8>>(&hex("0000 0000")), Ok(empty));
    assert_eq!(
        from_bytes::<OcaList2D<u8>>(&hex("0001 0000")),
        Ok(OcaList2D(vec![vec![]]))
    );
    // Rows of no columns take no bytes: more of them than the bytes that
    // follow is an error, as for any zero-byte item.
    assert_eq!(
        from_bytes::<OcaList2D<u8>>(&hex("0003 0000")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaArray2D<u8>>(&hex("ffff 0000")),
        Err(DecodeError::UnexpectedEnd)
    );
    // Followed by enough bytes, they decode.
    let followed = hex("0003 0000 0007");
    let mut r = Reader::new(&followed);
    assert_eq!(
        OcaList2D::<u8>::decode(&mut r),
        Ok(OcaList2D(vec![vec![], vec![], vec![]]))
    );
    assert_eq!(r.remaining(), 2);
}

#[test]
fn nested_zero_column_grids_fail_fast() {
    let mut bytes = hex("0064");
    (0..100).for_each(|_| bytes.extend(hex("ffff 0000")));
    assert_eq!(
        from_bytes::<Vec<OcaList2D<u8>>>(&bytes),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<Vec<OcaArray2D<u8>>>(&bytes),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn ragged_rows_are_rejected() {
    assert_eq!(
        to_bytes(&OcaArray2D(vec![vec![1u8, 2], vec![3]])),
        Err(EncodeError::RaggedRows)
    );
    assert_eq!(
        to_bytes(&OcaList2D(vec![vec![1u8], vec![3, 4]])),
        Err(EncodeError::RaggedRows)
    );
}

#[test]
fn variant() {
    let v = OcaVariant::<u8, u16>::Second(7);
    assert_eq!(to_bytes(&v).unwrap(), hex("01 0007"));
    assert_eq!(from_bytes::<OcaVariant<u8, u16>>(&hex("01 0007")), Ok(v));
    assert_eq!(
        from_bytes::<OcaVariant<u8, u16>>(&hex("00 05")),
        Ok(OcaVariant::First(5))
    );
    assert_eq!(
        from_bytes::<OcaVariant<u8, u16>>(&hex("02 00")),
        Err(DecodeError::BadVariantIndex(2))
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
    assert_eq!(PROVISIONAL.len(), 8);
    assert_eq!(PROVISIONAL[0], "OcaLongBlob");
    assert_eq!(PROVISIONAL[7], "extra parameters ignored");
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
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn list_of_zero_byte_items_with_hostile_counts_fails_fast() {
    assert_eq!(
        from_bytes::<Vec<ZeroBytes>>(&hex("ffff")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaList2D<ZeroBytes>>(&hex("0001 ffff")),
        Err(DecodeError::UnexpectedEnd)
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

#[test]
fn padded_2d_grid_of_zero_byte_items_fails_fast() {
    // rows 65535, columns 65534, then 64 KiB of padding: every row alone
    // would pass, the whole grid is about 4.3e9 items.
    let mut bytes = hex("ffff fffe");
    bytes.extend(vec![0u8; 65536]);
    assert_eq!(
        from_bytes::<OcaList2D<ZeroBytes>>(&bytes),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<OcaArray2D<ZeroBytes>>(&bytes),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn array1d_is_a_counted_list() {
    let a = OcaArray1D(vec![1u16, 2]);
    assert_eq!(to_bytes(&a).unwrap(), hex("0002 0001 0002"));
    assert_eq!(from_bytes::<OcaArray1D<u16>>(&hex("0002 0001 0002")), Ok(a));
    assert_eq!(
        from_bytes::<OcaArray1D<u16>>(&hex("ffff 0001")),
        Err(DecodeError::UnexpectedEnd)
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
