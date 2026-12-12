use aes70_model::*;

#[test]
fn enum_values() {
    assert_eq!(OcaMuteState::Muted as u8, 1);
    assert_eq!(OcaMuteState::Unmuted as u8, 2);
    assert_eq!(OcaStatus::OK as u8, 0);
    assert_eq!(OcaStatus::ParameterOutOfRange as u8, 7);
    assert_eq!(OcaMuteState::try_from(2u8), Ok(OcaMuteState::Unmuted));
    assert_eq!(OcaMuteState::try_from(9u8), Err(UnknownValue(9)));
}

#[test]
fn struct_shapes() {
    let id = OcaMethodID {
        def_level: 4,
        method_index: 1,
    };
    assert_eq!(id.def_level, 4);
    let _db: OcaDB = -6.0_f32;
    let _onos: Vec<OcaONo> = vec![10001u32]; // OcaONo aliases down to u32
}

#[test]
fn bitset() {
    assert_eq!(OcaParameterMask::Par3.0, 4);
}

#[test]
#[allow(deprecated)]
fn deprecated_enum_name_is_an_alias() {
    assert_eq!(
        OcaTimeDeliveryMechanism::None,
        OcaTimeDeliveryMechanism::Local
    );
    assert_eq!(
        OcaTimeDeliveryMechanism::try_from(1u8),
        Ok(OcaTimeDeliveryMechanism::Local)
    );
}

#[test]
fn gain_table() {
    assert_eq!(OCA_GAIN.class_id, [1, 1, 1, 5]);
    assert_eq!(OCA_GAIN.version, 3);
    assert_eq!(oca_gain::GET_GAIN, ElementId { level: 4, index: 1 });
    let m = OCA_GAIN.method(oca_gain::GET_GAIN).unwrap();
    assert_eq!(
        m.outputs.iter().map(|p| p.name).collect::<Vec<_>>(),
        ["Gain", "minGain", "maxGain"]
    );
    assert!(m.inputs.is_empty());
}

#[test]
fn inheritance() {
    assert!(OCA_GAIN.is_a(&OCA_ROOT));
    assert!(!OCA_ROOT.is_a(&OCA_GAIN));
    // a root method is reachable from a leaf class
    assert_eq!(
        OCA_MUTE
            .method(ElementId { level: 1, index: 1 })
            .unwrap()
            .name,
        "GetClassIdentification"
    );
    assert_eq!(
        OCA_ROOT
            .event(ElementId { level: 1, index: 1 })
            .unwrap()
            .name,
        "PropertyChanged"
    );
}

#[test]
fn registry() {
    assert_eq!(CLASSES.len(), 123);
    assert_eq!(class_by_id(&[1, 1, 1, 2]).unwrap().name, "OcaMute");
    assert_eq!(class_by_id(&[1, 3, 1]).unwrap().name, "OcaDeviceManager");
    assert!(class_by_id(&[9, 9]).is_none());
    assert!(CLASSES.windows(2).all(|w| w[0].class_id < w[1].class_id)); // sorted, no duplicates
    assert!(class_by_id(&[1, 1, 1, 5])
        .unwrap()
        .properties
        .iter()
        .all(|p| p.name != "ClassID"));
}

#[test]
fn renamed_member_resolves_to_current_name() {
    let id = ElementId { level: 1, index: 3 };
    assert_eq!(OCA_ROOT.method(id).unwrap().name, "SetLockNoReadWrite");
    let old = OCA_ROOT
        .methods
        .iter()
        .find(|m| m.name == "LockTotal")
        .unwrap();
    assert_eq!(
        OCA_GAIN.method(id).unwrap().name,
        "SetLockNoReadWrite" // resolved from a descendant
    );
    assert_eq!(old.alias_of, Some("SetLockNoReadWrite"));
    assert!(old.deprecated);
    assert_eq!(old.id, id);
}

#[test]
fn type_names_use_the_generated_spelling() {
    let m = OCA_ROOT
        .methods
        .iter()
        .flat_map(|m| m.inputs.iter().chain(m.outputs))
        .map(|p| p.type_name)
        .collect::<Vec<_>>();
    assert!(!m.is_empty());
    assert!(m.iter().all(|t| !t.contains(" <") && !t.contains("< ")));
    // A known generic parameter, spelled as in the data types.
    let get_members = OCA_BLOCK
        .methods
        .iter()
        .find(|m| m.name == "GetMembers")
        .unwrap();
    assert_eq!(
        get_members.outputs[0].type_name,
        "Vec<OcaObjectIdentification>"
    );
}

#[test]
#[allow(deprecated)]
fn position_enable_override() {
    let p = OCA_SWITCH
        .properties
        .iter()
        .find(|p| p.name == "PositionEnable")
        .unwrap();
    assert_eq!(p.alias_of, Some("PositionEnableFlags"));
    assert_eq!(oca_switch::PROP_POSITION_ENABLE, p.id);
}
