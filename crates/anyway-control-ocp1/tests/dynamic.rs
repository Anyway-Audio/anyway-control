// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

mod common;
use anyway_control_model::{type_desc, StructDesc, TypeDesc, TYPES};
use anyway_control_ocp1::{
    decode_value, encode_value, sample, skip_value, DecodeError, EncodeError, Reader, Rng, Value,
};
use common::{hex, mentions_opaque_or_any};

#[test]
fn v9_class_identification_round_trips() {
    let desc = type_desc("OcaClassIdentification").unwrap();
    let bytes = hex("0004 0001 0001 0001 0005 0003");
    let mut r = Reader::new(&bytes);
    let value = decode_value(&desc, &mut r).unwrap();
    assert_eq!(r.remaining(), 0);
    assert_eq!(
        value,
        Value::Struct(vec![Value::ClassId(vec![1, 1, 1, 5]), Value::U16(3)])
    );
    let mut out = Vec::new();
    encode_value(&desc, &value, &mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn skip_v6_list_of_f32() {
    let bytes = hex("0002 3f800000 bf000000");
    let mut r = Reader::new(&bytes);
    skip_value(&TypeDesc::List(&TypeDesc::F32), &mut r).unwrap();
    assert_eq!(r.remaining(), 0);
}

/// AES70-1-2024 0.2 (Compatibility): a controller of this edition keeps
/// working with a device of a newer one. The dynamic codec reads an enum
/// value the model does not list as the number received, inside a struct
/// too; encoding one stays refused.
#[test]
fn level_meter_law_unknown_and_proprietary_values() {
    let desc = type_desc("OcaLevelMeterLaw").unwrap();
    assert_eq!(
        decode_value(&desc, &mut Reader::new(&hex("64"))),
        Ok(Value::Enum(100))
    );
    let mut out = Vec::new();
    assert!(encode_value(&desc, &Value::Enum(100), &mut out).is_err());
    assert_eq!(
        decode_value(&desc, &mut Reader::new(&hex("c8"))),
        Ok(Value::Enum(200))
    );
}

#[test]
fn every_model_type_round_trips_random_samples() {
    let mut rng = Rng::new(1);
    let mut sampled = 0;
    for (name, desc) in TYPES {
        for _ in 0..50 {
            let Some(bytes) = sample(desc, &mut rng) else {
                assert!(
                    mentions_opaque_or_any(desc),
                    "{name} cannot be sampled without cause"
                );
                break;
            };
            sampled += 1;
            let mut r = Reader::new(&bytes);
            let value = decode_value(desc, &mut r)
                .unwrap_or_else(|e| panic!("{name}: {e:?} decoding {bytes:02x?}"));
            assert_eq!(r.remaining(), 0, "{name}: bytes left over");
            let mut out = Vec::new();
            encode_value(desc, &value, &mut out)
                .unwrap_or_else(|e| panic!("{name}: {e:?} encoding {value:?}"));
            assert_eq!(out, bytes, "{name}: re-encoding differs");
        }
    }
    assert!(sampled > 0);
}

static EMPTY_STRUCT: StructDesc = StructDesc {
    name: "Empty",
    fields: &[],
};
static EMPTY_DESC: TypeDesc = TypeDesc::Struct(&EMPTY_STRUCT);

#[test]
fn list32_of_field_less_structs_with_hostile_count_fails_fast() {
    let desc = TypeDesc::List32(&EMPTY_DESC);
    let bytes = hex("ffffffff");
    assert_eq!(
        decode_value(&desc, &mut Reader::new(&bytes)),
        Err(DecodeError::TooManyEmptyItems)
    );
    assert_eq!(
        skip_value(&desc, &mut Reader::new(&bytes)),
        Err(DecodeError::TooManyEmptyItems)
    );
    let list16 = TypeDesc::List(&EMPTY_DESC);
    assert_eq!(
        decode_value(&list16, &mut Reader::new(&hex("ffff"))),
        Err(DecodeError::TooManyEmptyItems)
    );
    let grid = TypeDesc::List2D(&EMPTY_DESC);
    assert_eq!(
        decode_value(&grid, &mut Reader::new(&hex("0001 ffff"))),
        Err(DecodeError::TooManyEmptyItems)
    );
}

/// Field-less structs decode whatever follows them, within the budget of
/// 4096 such items plus one per byte of input, shared by the whole decode.
#[test]
fn field_less_structs_decode_whatever_follows_within_one_budget() {
    let list = TypeDesc::List(&EMPTY_DESC);
    let three = Value::List(vec![Value::Struct(vec![]); 3]);
    let bytes = hex("0003 07");
    let mut r = Reader::new(&bytes);
    assert_eq!(decode_value(&list, &mut r), Ok(three));
    assert_eq!(decode_value(&TypeDesc::U8, &mut r), Ok(Value::U8(7)));
    let len = |v: Result<Value, DecodeError>| match v {
        Ok(Value::List(items)) => Ok(items.len()),
        other => Err(other),
    };
    assert_eq!(
        len(decode_value(&list, &mut Reader::new(&hex("03e8")))),
        Ok(1000)
    );
    assert_eq!(
        len(decode_value(&list, &mut Reader::new(&hex("1002")))),
        Ok(4098)
    );
    assert_eq!(
        decode_value(&list, &mut Reader::new(&hex("1003"))),
        Err(DecodeError::TooManyEmptyItems)
    );
    static LIST: TypeDesc = TypeDesc::List(&EMPTY_DESC);
    let nested = TypeDesc::List(&LIST);
    assert!(decode_value(&nested, &mut Reader::new(&hex("0001 0bb8"))).is_ok());
    assert_eq!(
        decode_value(&nested, &mut Reader::new(&hex("0002 0bb8 0bb8"))),
        Err(DecodeError::TooManyEmptyItems)
    );
}

#[test]
fn list32_of_field_less_structs_zero_and_one_still_decode() {
    let desc = TypeDesc::List32(&EMPTY_DESC);
    assert_eq!(
        decode_value(&desc, &mut Reader::new(&hex("00000000"))),
        Ok(Value::List(vec![]))
    );
    assert_eq!(
        decode_value(&desc, &mut Reader::new(&hex("00000001"))),
        Ok(Value::List(vec![Value::Struct(vec![])]))
    );
}

static GRID_U8: TypeDesc = TypeDesc::Array2D(&TypeDesc::U8);

#[test]
fn zero_column_grids_have_at_most_one_row() {
    assert_eq!(
        decode_value(&GRID_U8, &mut Reader::new(&hex("0000 0001"))),
        Ok(Value::Grid(vec![vec![]]))
    );
    assert_eq!(
        decode_value(&GRID_U8, &mut Reader::new(&hex("0005 0000"))),
        Ok(Value::Grid(vec![]))
    );
    assert_eq!(
        decode_value(&GRID_U8, &mut Reader::new(&hex("0000 ffff"))),
        Err(DecodeError::RowsWithoutColumns)
    );
    assert_eq!(
        decode_value(&GRID_U8, &mut Reader::new(&hex("0000 0003 0007"))),
        Err(DecodeError::RowsWithoutColumns)
    );
    // The review's input: 16640 grids of 65535 rows and no columns.
    let mut nested = (16640u16).to_be_bytes().to_vec();
    (0..16640).for_each(|_| nested.extend(hex("0000 ffff")));
    assert_eq!(
        decode_value(&TypeDesc::List(&GRID_U8), &mut Reader::new(&nested)),
        Err(DecodeError::RowsWithoutColumns)
    );
    let mut out = Vec::new();
    assert_eq!(
        encode_value(&GRID_U8, &Value::Grid(vec![vec![]; 2]), &mut out),
        Err(EncodeError::RowsWithoutColumns)
    );
    encode_value(&GRID_U8, &Value::Grid(vec![vec![]]), &mut out).unwrap();
    assert_eq!(out, hex("0000 0001"));
}

static LIST2D_U8: TypeDesc = TypeDesc::List2D(&TypeDesc::U8);

/// AES70-3-2024 Table 2 (6.3.2.3): a list of column lists; `Value::Grid`
/// holds the columns for a `List2D`.
#[test]
fn list2d_is_a_list_of_column_lists() {
    let columns = Value::Grid(vec![
        vec![Value::U8(1), Value::U8(2), Value::U8(3)],
        vec![Value::U8(4)],
    ]);
    let mut out = Vec::new();
    encode_value(&LIST2D_U8, &columns, &mut out).unwrap();
    assert_eq!(out, hex("0002 0003 010203 0001 04"));
    assert_eq!(
        decode_value(&LIST2D_U8, &mut Reader::new(&out)),
        Ok(columns)
    );
    assert_eq!(
        decode_value(&LIST2D_U8, &mut Reader::new(&hex("0003 0000 0000 0000"))),
        Ok(Value::Grid(vec![vec![]; 3]))
    );
}

static OPAQUE: TypeDesc = TypeDesc::Opaque("ConstructionParameters");

#[test]
fn opaque_may_be_empty_but_a_later_item_may_not_start_at_the_end() {
    assert_eq!(
        decode_value(&OPAQUE, &mut Reader::new(&[])),
        Ok(Value::Bytes(vec![]))
    );
    let list = TypeDesc::List(&OPAQUE);
    assert_eq!(
        decode_value(&list, &mut Reader::new(&hex("0001"))),
        Ok(Value::List(vec![Value::Bytes(vec![])]))
    );
    assert_eq!(
        decode_value(&list, &mut Reader::new(&hex("0001 0102"))),
        Ok(Value::List(vec![Value::Bytes(vec![1, 2])]))
    );
    // Not "everything, then empty".
    assert_eq!(
        decode_value(&list, &mut Reader::new(&hex("0002 0102"))),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        decode_value(
            &TypeDesc::List2D(&OPAQUE),
            &mut Reader::new(&hex("0002 0001 0102"))
        ),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        decode_value(
            &TypeDesc::Map(&TypeDesc::U8, &OPAQUE),
            &mut Reader::new(&hex("0002 01 0203"))
        ),
        Err(DecodeError::UnexpectedEnd)
    );
    // A struct ending in an empty opaque value (OcaLibVol with no data).
    let lib_vol = type_desc("OcaLibVol").unwrap();
    let TypeDesc::Struct(s) = lib_vol else {
        panic!("OcaLibVol is a struct")
    };
    let metadata = sample(&s.fields[0].ty, &mut Rng::new(5)).unwrap();
    let mut r = Reader::new(&metadata);
    let value = decode_value(&lib_vol, &mut r).unwrap();
    let Value::Struct(fields) = &value else {
        panic!("{value:?}")
    };
    assert_eq!(fields[1], Value::Bytes(vec![]));
    let mut out = Vec::new();
    encode_value(&lib_vol, &value, &mut out).unwrap();
    assert_eq!(out, metadata);
}

#[test]
fn padded_2d_grid_and_map_of_zero_byte_items_fail_fast() {
    let mut grid = hex("ffff fffe");
    grid.extend(vec![0u8; 65536]);
    assert_eq!(
        decode_value(&TypeDesc::Array2D(&EMPTY_DESC), &mut Reader::new(&grid)),
        Err(DecodeError::TooManyEmptyItems)
    );
    assert_eq!(
        decode_value(
            &TypeDesc::List2D(&EMPTY_DESC),
            &mut Reader::new(&hex("0001 ffff"))
        ),
        Err(DecodeError::TooManyEmptyItems)
    );
    let mut map = hex("ffff");
    map.extend(vec![0u8; 1024]);
    for desc in [
        TypeDesc::Map(&EMPTY_DESC, &EMPTY_DESC),
        TypeDesc::MultiMap(&EMPTY_DESC, &EMPTY_DESC),
    ] {
        assert_eq!(
            decode_value(&desc, &mut Reader::new(&map)),
            Err(DecodeError::TooManyEmptyItems)
        );
    }
}

#[test]
fn any_value_is_untyped_both_ways() {
    assert_eq!(
        decode_value(&TypeDesc::AnyValue, &mut Reader::new(&[1, 2])),
        Err(DecodeError::Untyped)
    );
    let mut out = Vec::new();
    assert_eq!(
        encode_value(&TypeDesc::AnyValue, &Value::Bytes(vec![1]), &mut out),
        Err(EncodeError::Untyped)
    );
}

#[test]
fn wrong_shape_values_are_untyped() {
    static ARRAY2: TypeDesc = TypeDesc::Array(&TypeDesc::U8, 2);
    static VARIANT: TypeDesc = TypeDesc::Variant(&TypeDesc::U8, &TypeDesc::U16);
    let class_identification = type_desc("OcaClassIdentification").unwrap();
    let mute = type_desc("OcaMuteState").unwrap();
    for (desc, value) in [
        (&TypeDesc::U8, Value::U16(1)),
        (&ARRAY2, Value::List(vec![Value::U8(1)])),
        (
            &class_identification,
            Value::Struct(vec![Value::ClassId(vec![1])]),
        ),
        (&mute, Value::Enum(9)),
        (&VARIANT, Value::Variant(2, Box::new(Value::U8(1)))),
        (&VARIANT, Value::Variant(0, Box::new(Value::U16(1)))),
    ] {
        let mut out = Vec::new();
        assert_eq!(
            encode_value(desc, &value, &mut out),
            Err(EncodeError::Untyped),
            "{desc:?} {value:?}"
        );
    }
}

#[test]
fn hostile_counts_through_decode_value() {
    static LIST_U64: TypeDesc = TypeDesc::List(&TypeDesc::U64);
    static LIST32_U8: TypeDesc = TypeDesc::List32(&TypeDesc::U8);
    static MAP: TypeDesc = TypeDesc::Map(&TypeDesc::U16, &TypeDesc::U8);
    for (desc, bytes) in [
        (&LIST_U64, "ffff 0000"),
        (&LIST32_U8, "ffffffff 00"),
        (&MAP, "ffff 0005 01"),
        (&TypeDesc::Blob, "ffff 00"),
        (&TypeDesc::LongBlob, "ffffffff 00"),
        (&TypeDesc::String, "ffff 61"),
    ] {
        assert_eq!(
            decode_value(desc, &mut Reader::new(&hex(bytes))),
            Err(DecodeError::UnexpectedEnd),
            "{desc:?} {bytes}"
        );
    }
}

#[test]
fn variant_selector_is_16_bits() {
    static VARIANT: TypeDesc = TypeDesc::Variant(&TypeDesc::U8, &TypeDesc::U16);
    let mut out = Vec::new();
    encode_value(
        &VARIANT,
        &Value::Variant(1, Box::new(Value::U16(7))),
        &mut out,
    )
    .unwrap();
    assert_eq!(out, hex("0001 0007"));
    assert_eq!(
        decode_value(&VARIANT, &mut Reader::new(&hex("0001 0007"))),
        Ok(Value::Variant(1, Box::new(Value::U16(7))))
    );
    assert_eq!(
        decode_value(&VARIANT, &mut Reader::new(&hex("0100 00"))),
        Err(DecodeError::BadVariantIndex(0x0100))
    );
}

#[test]
fn array1d_has_no_count() {
    static ARRAY1D: TypeDesc = TypeDesc::Array1D(&TypeDesc::U16);
    let value = Value::List(vec![Value::U16(1), Value::U16(2)]);
    let mut out = Vec::new();
    encode_value(&ARRAY1D, &value, &mut out).unwrap();
    assert_eq!(out, hex("0001 0002"));
    assert_eq!(decode_value(&ARRAY1D, &mut Reader::new(&out)), Ok(value));
    assert_eq!(
        decode_value(&ARRAY1D, &mut Reader::new(&hex("0001 00"))),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn unsized_array1d_is_written_only_last() {
    static ARRAY1D: TypeDesc = TypeDesc::Array1D(&TypeDesc::U8);
    let list = TypeDesc::List(&ARRAY1D);
    let two = Value::List(vec![
        Value::List(vec![Value::U8(1)]),
        Value::List(vec![Value::U8(2)]),
    ]);
    let mut out = Vec::new();
    assert_eq!(
        encode_value(&list, &two, &mut out),
        Err(EncodeError::UnsizedArrayNotLast)
    );
    static FIELDS: [anyway_control_model::FieldDesc; 2] = [
        anyway_control_model::FieldDesc {
            name: "A",
            ty: TypeDesc::Array1D(&TypeDesc::U8),
        },
        anyway_control_model::FieldDesc {
            name: "B",
            ty: TypeDesc::U8,
        },
    ];
    static STRUCT: StructDesc = StructDesc {
        name: "S",
        fields: &FIELDS,
    };
    let desc = TypeDesc::Struct(&STRUCT);
    let value = Value::Struct(vec![Value::List(vec![Value::U8(1)]), Value::U8(2)]);
    let mut out = Vec::new();
    assert_eq!(
        encode_value(&desc, &value, &mut out),
        Err(EncodeError::UnsizedArrayNotLast)
    );
}

/// Review of 2026-12-22, item 16: a dynamic value holds far more memory
/// than its wire bytes when its items are small (a `Value` per one-byte
/// item), so one decode makes a bounded number of values:
/// `VALUE_ITEMS_DEFAULT`, or what the caller sets.
#[test]
fn review_16_a_dynamic_decode_makes_a_bounded_number_of_values() {
    use anyway_control_ocp1::VALUE_ITEMS_DEFAULT;
    // An OcaList of one-byte items needs a 32-bit count to pass the
    // budget: an OcaLongBlob of them as a 32-bit list.
    static BYTES: TypeDesc = TypeDesc::List32(&TypeDesc::U8);
    let list = |n: usize| {
        let mut bytes = (n as u32).to_be_bytes().to_vec();
        bytes.resize(4 + n, 7);
        bytes
    };
    // The list itself is one value: one fewer item fits.
    let fits = list(VALUE_ITEMS_DEFAULT - 1);
    let Value::List(items) = decode_value(&BYTES, &mut Reader::new(&fits)).unwrap() else {
        panic!("a list")
    };
    assert_eq!(items.len(), VALUE_ITEMS_DEFAULT - 1);
    let over = list(VALUE_ITEMS_DEFAULT);
    assert_eq!(
        decode_value(&BYTES, &mut Reader::new(&over)),
        Err(DecodeError::TooManyValues)
    );
    // The budget is the reader's: shared by the values read through it,
    // and the caller's to set.
    let mut r = Reader::new(&over).with_value_items(VALUE_ITEMS_DEFAULT + 1);
    assert!(decode_value(&BYTES, &mut r).is_ok());
    let two = [list(3), list(3)].concat();
    let mut r = Reader::new(&two).with_value_items(7);
    assert!(decode_value(&BYTES, &mut r).is_ok());
    assert_eq!(
        decode_value(&BYTES, &mut r),
        Err(DecodeError::TooManyValues)
    );
    // Skipping decodes and drops, so it is charged alike.
    let mut r = Reader::new(&over);
    assert_eq!(skip_value(&BYTES, &mut r), Err(DecodeError::TooManyValues));
    // What the bound is for: a value is this many bytes in memory, each.
    assert!(
        core::mem::size_of::<Value>() <= 32,
        "{}",
        core::mem::size_of::<Value>()
    );
}
