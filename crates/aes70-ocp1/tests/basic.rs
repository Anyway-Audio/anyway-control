// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;
use aes70_model::{OcaMap, OcaMultiMap};
use aes70_ocp1::{from_bytes, to_bytes, Decode, DecodeError, EncodeError, Reader};
use common::hex;

#[test]
fn v6_list_of_f32() {
    let v = vec![1.0f32, -0.5];
    assert_eq!(to_bytes(&v).unwrap(), hex("0002 3f800000 bf000000"));
    assert_eq!(
        from_bytes::<Vec<f32>>(&hex("0002 3f800000 bf000000")),
        Ok(v)
    );
}

#[test]
fn v7_i64() {
    assert_eq!(to_bytes(&-4294967297i64).unwrap(), hex("fffffffe ffffffff"));
    assert_eq!(
        from_bytes::<i64>(&hex("fffffffe ffffffff")),
        Ok(-4294967297)
    );
}

#[test]
fn v8_string() {
    let s = String::from("h\u{e9}llo");
    assert_eq!(to_bytes(&s).unwrap(), hex("0005 68 c3a9 6c 6c 6f"));
    assert_eq!(from_bytes::<String>(&hex("0005 68 c3a9 6c 6c 6f")), Ok(s));
}

#[test]
fn bool_decodes_any_non_zero_as_true() {
    assert_eq!(from_bytes::<bool>(&[2]), Ok(true));
    assert_eq!(to_bytes(&true).unwrap(), [1]);
}

#[test]
fn string_counts_code_points() {
    assert_eq!(
        from_bytes::<String>(&hex("0001 c3")),
        Err(DecodeError::InvalidUtf8)
    );
    assert_eq!(
        from_bytes::<String>(&hex("0003 6869")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        from_bytes::<String>(&hex("0001 6869")),
        Err(DecodeError::TrailingBytes)
    );
}

#[test]
fn too_long_to_encode() {
    let e = to_bytes(&vec![0u8; 65536]).unwrap_err();
    assert_eq!(
        e,
        EncodeError::TooLong {
            what: "list",
            len: 65536
        }
    );
}

#[test]
fn map_keeps_wire_order_and_duplicates() {
    let m = from_bytes::<OcaMap<u16, u8>>(&hex("0002 0005 01 0005 02")).unwrap();
    assert_eq!(m.0, [(5, 1), (5, 2)]);
    let mm = from_bytes::<OcaMultiMap<u16, u8>>(&hex("0002 0005 01 0005 02")).unwrap();
    assert_eq!(to_bytes(&mm).unwrap(), hex("0002 0005 01 0005 02"));
}

#[test]
fn fixed_array_has_no_count() {
    assert_eq!(to_bytes(&[1u8, 2, 3]).unwrap(), [1, 2, 3]);
    assert_eq!(from_bytes::<[u8; 3]>(&[1, 2, 3]), Ok([1, 2, 3]));
}

/// Takes no bytes on the wire.
#[derive(Debug, PartialEq)]
struct ZeroBytes;

impl Decode for ZeroBytes {
    fn decode(_: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(ZeroBytes)
    }
}

#[test]
fn padded_map_of_zero_byte_entries_fails_fast() {
    let mut bytes = hex("ffff");
    bytes.extend(vec![0u8; 1024]);
    assert_eq!(
        from_bytes::<OcaMap<ZeroBytes, ZeroBytes>>(&bytes),
        Err(DecodeError::TooManyEmptyItems)
    );
    assert_eq!(
        from_bytes::<OcaMultiMap<ZeroBytes, ZeroBytes>>(&bytes),
        Err(DecodeError::TooManyEmptyItems)
    );
}

#[test]
fn malformed_utf8_is_rejected() {
    for bad in [
        "0001 ff",         // not a lead byte
        "0001 80",         // a continuation byte as lead
        "0001 c080",       // overlong NUL
        "0001 eda080",     // a surrogate
        "0001 f880808080", // a five-byte form
    ] {
        assert_eq!(
            from_bytes::<String>(&hex(bad)),
            Err(DecodeError::InvalidUtf8),
            "{bad}"
        );
    }
}

#[test]
fn hostile_map_count_fails() {
    assert_eq!(
        from_bytes::<OcaMap<u16, u8>>(&hex("ffff 0005 01")),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn too_long_map_to_encode() {
    let m = OcaMap(vec![(0u8, 0u8); 65536]);
    assert_eq!(
        to_bytes(&m),
        Err(EncodeError::TooLong {
            what: "map",
            len: 65536
        })
    );
}
