mod common;
use aes70_model::{
    type_desc, OcaClassID, OcaClassIdentification, OcaComponent, OcaLevelMeterLaw, OcaMuteState,
    OcaParameterMask, OcaPropertyChangedEventData, TypeDesc,
};
use aes70_ocp1::{from_bytes, sample, to_bytes, DecodeError, Params, Rng, ALL_TYPES};
use common::hex;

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
    use aes70_model::ConstructionParameters as P;
    assert_eq!(from_bytes::<P>(&[1, 2, 3]), Ok(P(vec![1, 2, 3])));
    assert_eq!(from_bytes::<P>(&[]), Ok(P(vec![])));
    assert_eq!(to_bytes(&P(vec![7, 8])).unwrap(), [7, 8]);
    assert_eq!(to_bytes(&P(vec![])).unwrap(), []);
}

/// OcaBlock.ConstructMember with zero construction parameters.
#[test]
fn construct_member_with_empty_construction_parameters() {
    use aes70_model::ConstructionParameters as P;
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
    use aes70_model::{OcaLibVol, OcaLibVolData, OcaLibVolMetadata};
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
    use aes70_model::ConstructionParameters as P;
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
        from_bytes::<aes70_model::OcaList2D<P>>(&hex("0002 0001 0102")),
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
    assert_eq!(tested + skipped.len(), aes70_model::TYPE_COUNT);
    for name in &skipped {
        assert!(
            mentions_opaque_or_any(&type_desc(name).unwrap()),
            "{name} skipped without cause"
        );
    }
    println!("round-tripped {tested}, skipped {skipped:?}");
}

/// The names in `ALL_TYPES` are those of `aes70_model::TYPES`, in order.
#[test]
fn all_types_follows_the_model_table() {
    let ours: Vec<&str> = ALL_TYPES.iter().map(|(n, _)| *n).collect();
    let model: Vec<&str> = aes70_model::TYPES.iter().map(|(n, _)| *n).collect();
    assert_eq!(ours, model);
}

/// True when `desc` contains an `Opaque` or an `AnyValue` anywhere.
fn mentions_opaque_or_any(desc: &TypeDesc) -> bool {
    match desc {
        TypeDesc::Opaque(_) | TypeDesc::AnyValue => true,
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::Array1D(item)
        | TypeDesc::List2D(item)
        | TypeDesc::Array2D(item) => mentions_opaque_or_any(item),
        TypeDesc::Map(a, b) | TypeDesc::MultiMap(a, b) | TypeDesc::Variant(a, b) => {
            mentions_opaque_or_any(a) || mentions_opaque_or_any(b)
        }
        TypeDesc::Struct(s) => s.fields.iter().any(|f| mentions_opaque_or_any(&f.ty)),
        _ => false,
    }
}
