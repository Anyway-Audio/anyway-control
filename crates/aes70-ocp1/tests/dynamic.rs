mod common;
use aes70_model::{type_desc, StructDesc, TypeDesc, TYPES};
use aes70_ocp1::{decode_value, encode_value, sample, skip_value, DecodeError, Reader, Rng, Value};
use common::hex;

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

#[test]
fn level_meter_law_unknown_and_proprietary_values() {
    let desc = type_desc("OcaLevelMeterLaw").unwrap();
    assert_eq!(
        decode_value(&desc, &mut Reader::new(&hex("64"))),
        Err(DecodeError::UnknownEnumValue {
            type_name: "OcaLevelMeterLaw",
            value: 100
        })
    );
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
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(
        skip_value(&desc, &mut Reader::new(&bytes)),
        Err(DecodeError::UnexpectedEnd)
    );
    let list16 = TypeDesc::List(&EMPTY_DESC);
    assert_eq!(
        decode_value(&list16, &mut Reader::new(&hex("ffff"))),
        Err(DecodeError::UnexpectedEnd)
    );
    let grid = TypeDesc::List2D(&EMPTY_DESC);
    assert_eq!(
        decode_value(&grid, &mut Reader::new(&hex("0001 ffff"))),
        Err(DecodeError::UnexpectedEnd)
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

#[test]
fn padded_2d_grid_and_map_of_zero_byte_items_fail_fast() {
    let mut grid = hex("ffff fffe");
    grid.extend(vec![0u8; 65536]);
    for desc in [
        TypeDesc::List2D(&EMPTY_DESC),
        TypeDesc::Array2D(&EMPTY_DESC),
    ] {
        assert_eq!(
            decode_value(&desc, &mut Reader::new(&grid)),
            Err(DecodeError::UnexpectedEnd)
        );
    }
    let mut map = hex("ffff");
    map.extend(vec![0u8; 1024]);
    for desc in [
        TypeDesc::Map(&EMPTY_DESC, &EMPTY_DESC),
        TypeDesc::MultiMap(&EMPTY_DESC, &EMPTY_DESC),
    ] {
        assert_eq!(
            decode_value(&desc, &mut Reader::new(&map)),
            Err(DecodeError::UnexpectedEnd)
        );
    }
}
