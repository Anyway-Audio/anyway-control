// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

mod common;
use anyway_control_model::{
    type_desc, OcaClassID, OcaClassIdentification, OcaComponent, OcaLevelMeterLaw, OcaMuteState,
    OcaParameterMask, OcaPropertyChangedEventData, TypeDesc,
};
use anyway_control_ocp1::{
    decode_value, encode_value, from_bytes, sample, to_bytes, DecodeError, Params, Reader, Rng,
    RoundTripError, ALL_TYPES,
};
use common::{hex, mentions_opaque_or_any};

#[test]
fn typed_struct_matches_pinned_bytes() {
    let v = OcaClassIdentification {
        class_id: OcaClassID(vec![1, 1, 1, 5]),
        class_version: 3,
    };
    assert_eq!(to_bytes(&v).unwrap(), hex("0004 0001 0001 0001 0005 0003"));
    assert_eq!(
        from_bytes::<OcaClassIdentification>(&hex("0004 0001 0001 0001 0005 0003")),
        Ok(v)
    );
}

#[test]
fn enums_and_bitsets() {
    assert_eq!(to_bytes(&OcaMuteState::Muted).unwrap(), [1]);
    assert_eq!(
        from_bytes::<OcaMuteState>(&[9]),
        Err(DecodeError::UnknownEnumValue {
            type_name: "OcaMuteState",
            value: 9
        })
    );
    assert_eq!(
        to_bytes(&OcaLevelMeterLaw::try_from(200u8).unwrap()).unwrap(),
        [200]
    );
    assert_eq!(to_bytes(&OcaComponent::BootLoader).unwrap(), [0, 0]);
    assert_eq!(to_bytes(&OcaParameterMask::Par3).unwrap(), [0, 4]);
    assert_eq!(
        from_bytes::<OcaParameterMask>(&[0x80, 0x04]).unwrap().0,
        0x8004
    ); // unknown bits kept
}

/// A device's version entry: every component but the boot loader (0) is
/// device-specific, so OcaComponent is open (PR #3 review, finding 2).
#[test]
fn version_with_a_device_specific_component_round_trips() {
    use anyway_control_model::OcaVersion;
    let bytes = hex("00000001 00000002 00000003 0001");
    let v: OcaVersion = from_bytes(&bytes).unwrap();
    assert_eq!((v.major, v.minor, v.build), (1, 2, 3));
    assert_eq!(v.component.value(), 1);
    assert_eq!(to_bytes(&v).unwrap(), bytes);
    let desc = type_desc("OcaVersion").unwrap();
    let value = decode_value(&desc, &mut Reader::new(&bytes)).unwrap();
    let mut out = Vec::new();
    encode_value(&desc, &value, &mut out).unwrap();
    assert_eq!(out, bytes);
    let list = hex("0002 00000001 00000000 00000000 0000 00000002 00000000 00000000 ffff");
    let versions: Vec<OcaVersion> = from_bytes(&list).unwrap();
    assert_eq!(versions[0].component, OcaComponent::BootLoader);
    assert_eq!(versions[1].component.value(), 0xffff);
    assert_eq!(to_bytes(&versions).unwrap(), list);
}

#[test]
fn typed_property_changed() {
    let d: OcaPropertyChangedEventData<u8> = from_bytes(&hex("0004 0001 01 01")).unwrap();
    assert_eq!((d.property_id.def_level, d.property_value), (4, 1));
}

/// An enum value the model does not list, inside a struct, names the enum.
#[test]
fn unknown_enum_value_inside_a_struct() {
    assert_eq!(
        from_bytes::<OcaPropertyChangedEventData<u8>>(&hex("0004 0001 01 09")),
        Err(DecodeError::UnknownEnumValue {
            type_name: "OcaPropertyChangeType",
            value: 9
        })
    );
}

/// An opaque value takes the rest of the bytes, which may be none.
#[test]
fn opaque_takes_the_rest_and_may_be_empty() {
    use anyway_control_model::ConstructionParameters as P;
    assert_eq!(from_bytes::<P>(&[1, 2, 3]), Ok(P(vec![1, 2, 3])));
    assert_eq!(from_bytes::<P>(&[]), Ok(P(vec![])));
    assert_eq!(to_bytes(&P(vec![7, 8])).unwrap(), [7, 8]);
    assert_eq!(to_bytes(&P(vec![])).unwrap(), []);
}

/// OcaBlock.ConstructMember with zero construction parameters.
#[test]
fn construct_member_with_empty_construction_parameters() {
    use anyway_control_model::ConstructionParameters as P;
    let class_id = hex("0004 0001 0001 0001 0005");
    assert_eq!(
        <(OcaClassID, P)>::decode_params(2, &class_id),
        Ok((OcaClassID(vec![1, 1, 1, 5]), P(vec![])))
    );
}

/// A deprecated library volume whose data is empty round-trips.
#[test]
#[allow(deprecated)]
fn lib_vol_with_empty_data_round_trips() {
    use anyway_control_model::{OcaLibVol, OcaLibVolData, OcaLibVolMetadata};
    let desc = type_desc("OcaLibVolMetadata").unwrap();
    let metadata = sample(&desc, &mut Rng::new(5)).unwrap();
    let meta: OcaLibVolMetadata = from_bytes(&metadata).unwrap();
    let v: OcaLibVol = from_bytes(&metadata).unwrap();
    assert_eq!(
        v,
        OcaLibVol {
            metadata: meta,
            data: OcaLibVolData(vec![])
        }
    );
    assert_eq!(to_bytes(&v).unwrap(), metadata);
}

/// Two opaque values in a list cannot decode as everything, then nothing.
#[test]
fn opaque_list_cannot_end_in_an_empty_item() {
    use anyway_control_model::ConstructionParameters as P;
    assert_eq!(
        from_bytes::<Vec<P>>(&hex("0002 0102")),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(from_bytes::<Vec<P>>(&hex("0001")), Ok(vec![P(vec![])]));
    assert_eq!(
        from_bytes::<Vec<P>>(&hex("0001 0102")),
        Ok(vec![P(vec![1, 2])])
    );
    assert_eq!(
        from_bytes::<anyway_control_model::OcaList2D<P>>(&hex("0002 0001 0102")),
        Err(DecodeError::UnexpectedEnd)
    );
}

/// Every typed codec agrees, byte for byte, with the description-driven one.
#[test]
fn every_type_round_trips() {
    let mut rng = Rng::new(2);
    let (mut tested, mut skipped) = (0, Vec::new());
    for (name, round_trip) in ALL_TYPES {
        let desc = type_desc(name).unwrap();
        let mut any = false;
        for _ in 0..50 {
            let Some(bytes) = sample(&desc, &mut rng) else {
                break;
            };
            assert_eq!(round_trip(&bytes).as_deref(), Ok(&bytes[..]), "{name}");
            any = true;
        }
        if any {
            tested += 1
        } else {
            skipped.push(*name)
        }
    }
    assert_eq!(tested + skipped.len(), anyway_control_model::TYPE_COUNT);
    for name in &skipped {
        assert!(
            mentions_opaque_or_any(&type_desc(name).unwrap()),
            "{name} skipped without cause"
        );
    }
    println!("round-tripped {tested}, skipped {skipped:?}");
}

/// The names in `ALL_TYPES` are those of `anyway_control_model::TYPES`, in order.
#[test]
fn all_types_follows_the_model_table() {
    let ours: Vec<&str> = ALL_TYPES.iter().map(|(n, _)| *n).collect();
    let model: Vec<&str> = anyway_control_model::TYPES
        .iter()
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(ours, model);
}

/// For every enum of the model and every value its width allows, the typed
/// codec and the dynamic one accept the same values, fail the same way, and
/// re-encode identically.
#[test]
fn every_enum_value_agrees_typed_and_dynamic() {
    let (mut enums, mut accepted) = (0, 0);
    for ((name, desc), (typed_name, typed)) in anyway_control_model::TYPES.iter().zip(ALL_TYPES) {
        assert_eq!(name, typed_name);
        let TypeDesc::Enum(e) = desc else {
            continue;
        };
        enums += 1;
        let max: u32 = if e.wide { 0xffff } else { 0xff };
        for v in 0..=max {
            let bytes = if e.wide {
                (v as u16).to_be_bytes().to_vec()
            } else {
                vec![v as u8]
            };
            let mut r = Reader::new(&bytes);
            let dynamic = decode_value(desc, &mut r);
            match (typed(&bytes), &dynamic) {
                (Ok(out), Ok(value)) => {
                    let mut again = Vec::new();
                    encode_value(desc, value, &mut again).unwrap();
                    assert_eq!((&out, &again), (&bytes, &bytes), "{name} {v}");
                    accepted += 1;
                }
                (Err(RoundTripError::Decode(t)), Err(d)) => assert_eq!(&t, d, "{name} {v}"),
                // A value the model does not list: typed refuses, dynamic
                // keeps the number (AES70-1-2024 0.2) and will not encode it.
                (
                    Err(RoundTripError::Decode(DecodeError::UnknownEnumValue { value, .. })),
                    Ok(anyway_control_ocp1::Value::Enum(d)),
                ) if value == *d => {
                    assert!(encode_value(
                        desc,
                        &anyway_control_ocp1::Value::Enum(*d),
                        &mut Vec::new()
                    )
                    .is_err());
                }
                (t, d) => panic!("{name} value {v}: typed {t:?}, dynamic {d:?}"),
            }
        }
    }
    assert!(enums > 0);
    println!("{enums} enums, {accepted} values accepted by both");
}
