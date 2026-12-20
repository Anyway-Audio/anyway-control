// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use anyway_control_model::*;

#[test]
fn ids_display_as_level_dot_index() {
    assert_eq!(MethodId { level: 4, index: 1 }.to_string(), "4.1");
    assert_eq!(
        PropertyId {
            level: 3,
            index: 12
        }
        .to_string(),
        "3.12"
    );
    assert_eq!(EventId { level: 1, index: 1 }.to_string(), "1.1");
}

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
    assert_eq!(oca_gain::GET_GAIN, MethodId { level: 4, index: 1 });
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
            .method(MethodId { level: 1, index: 1 })
            .unwrap()
            .name,
        "GetClassIdentification"
    );
    assert_eq!(
        OCA_ROOT.event(EventId { level: 1, index: 1 }).unwrap().name,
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
    let id = MethodId { level: 1, index: 3 };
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

fn param_type(class: &ClassInfo, method: &str, param: &str) -> &'static str {
    let m = class.methods.iter().find(|m| m.name == method).unwrap();
    m.inputs
        .iter()
        .chain(m.outputs)
        .find(|p| p.name == param)
        .unwrap()
        .type_name
}

fn property_type(class: &ClassInfo, property: &str) -> &'static str {
    class
        .properties
        .iter()
        .find(|p| p.name == property)
        .unwrap()
        .type_name
}

#[test]
fn each_wire_form_has_its_own_rust_type() {
    // OcaLongBlob, through a generated field that uses it.
    let command = OcaCommand {
        method: OcaMethod {
            o_no: 10001,
            method_id: OcaMethodID {
                def_level: 4,
                method_index: 2,
            },
        },
        parameters: vec![OcaLongBlob(vec![1, 2, 3])],
    };
    assert_eq!(command.parameters[0].0, [1, 2, 3]);
    // OcaList32, as OcaCommandSetAgent.Execute takes it.
    assert_eq!(
        param_type(&OCA_COMMAND_SET_AGENT, "Execute", "Commands"),
        "crate::OcaList32<OcaCommand>"
    );
    let commands: OcaList32<OcaCommand> = OcaList32(vec![command]);
    assert_eq!(commands.0.len(), 1);
    // OcaBitstring, as OcaBitstringSensor.Reading has it.
    assert_eq!(
        property_type(&OCA_BITSTRING_SENSOR, "Reading"),
        "crate::OcaBitstring"
    );
    let bits = OcaBitstring(vec![true, false, true]);
    assert_eq!(bits.0.len(), 3);
    // OcaArray2D, as OcaMatrix.Members has it.
    assert_eq!(
        property_type(&OCA_MATRIX, "Members"),
        "crate::OcaArray2D<OcaONo>"
    );
    let members: OcaArray2D<OcaONo> = OcaArray2D(vec![vec![1, 2], vec![3, 4]]);
    assert_eq!(members.0[1][0], 3);
    // No generated member uses these yet; they exist so that no two wire
    // forms share a Rust type.
    let _: OcaList2D<OcaUint8> = OcaList2D(vec![vec![1]]);
    let _: OcaArray1D<OcaUint8> = OcaArray1D(vec![1, 2]);
    // The sized array and the fixed-length blob are plain Rust arrays.
    #[allow(deprecated)]
    let _: OcaModelGUID = OcaModelGUID {
        reserved: [0],
        mfr_code: [1, 2, 3],
        model_code: [4, 5, 6, 7],
    };
}

#[test]
fn class_id_is_a_list_of_fields() {
    let id = OcaClassID::from(&[1u16, 1, 1, 5][..]);
    assert_eq!(id.0, OCA_GAIN.class_id);
    let ident = OcaClassIdentification {
        class_id: id,
        class_version: 3,
    };
    assert_eq!(ident.class_version, 3);
}

#[test]
fn open_enum_has_one_form_per_value() {
    assert_eq!(OcaLevelMeterLaw::try_from(1u8), Ok(OcaLevelMeterLaw::VU));
    let p = OcaLevelMeterLaw::try_from(200u8).unwrap();
    assert!(matches!(p, OcaLevelMeterLaw::Proprietary(v) if v.get() == 200));
    assert_eq!(p.value(), 200);
    assert_eq!(OcaLevelMeterLaw::try_from(100u8), Err(UnknownValue(100)));
}

/// Open by an `open_enum` override: every value but the boot loader's is
/// device-specific, and the model has no base item to say so.
#[test]
fn component_is_open_from_one() {
    use anyway_control_model::OcaComponent as C;
    assert_eq!(C::try_from(0u16), Ok(C::BootLoader));
    assert_eq!(C::BootLoader.value(), 0);
    for v in [1u16, 2, 0x7fff, u16::MAX] {
        let c = C::try_from(v).unwrap();
        assert!(matches!(c, C::Proprietary(p) if p.get() == v));
        assert_eq!(c.value(), v);
    }
}

#[test]
fn open_enum_holds_proprietary_values() {
    type E = OcaPositionCoordinateSystem;
    assert_eq!(E::ProprietaryBase, 128);
    let p = E::try_from(200u8).unwrap();
    assert!(matches!(p, E::Proprietary(v) if v.get() == 200));
    assert_eq!(p.value(), 200);
    assert!(matches!(E::try_from(128u8), Ok(E::Proprietary(v)) if v.get() == 128));
    assert_eq!(E::try_from(6u8), Ok(E::NAV));
    assert_eq!(E::NAV.value(), 6);
    assert_eq!(E::try_from(50u8), Err(UnknownValue(50)));
    for v in 0..=u8::MAX {
        if let Ok(x) = E::try_from(v) {
            assert_eq!(x.value(), v);
        }
    }
}

#[test]
fn closed_enum_rejects_unlisted_values() {
    assert_eq!(OcaMuteState::try_from(9u8), Err(UnknownValue(9)));
    assert_eq!(OcaMuteState::try_from(200u8), Err(UnknownValue(200)));
    assert_eq!(OcaMuteState::Unmuted.value(), 2);
}

#[test]
#[allow(deprecated)]
fn renamed_struct_field_is_emitted_once() {
    // The model's deprecated Index shares ID's position: one wire field.
    let id = OcaMediaConnectorID { id: 7 };
    assert_eq!(id.id, 7);
}

#[test]
#[allow(deprecated)]
fn deprecated_class_is_still_registered() {
    let grouper = class_by_id(&[1, 2, 2]).unwrap();
    assert_eq!(grouper.name, "OcaGrouper");
    assert!(grouper.deprecated);
    assert!(core::ptr::eq(grouper, &OCA_GROUPER));
}

#[test]
fn ids_are_typed() {
    let m: MethodId = oca_gain::GET_GAIN;
    let p: PropertyId = oca_gain::PROP_GAIN;
    assert_eq!((m.level, m.index), (4, 1));
    assert_eq!((p.level, p.index), (4, 1));
    assert_eq!(
        OcaMethodID::from(m),
        OcaMethodID {
            def_level: 4,
            method_index: 1
        }
    );
    assert_eq!(
        MethodId::from(OcaMethodID {
            def_level: 4,
            method_index: 2
        }),
        oca_gain::SET_GAIN
    );
    let e: EventId = oca_root::EVENT_PROPERTY_CHANGED;
    assert_eq!((e.level, e.index), (1, 1));
    assert_eq!(
        OcaPropertyID::from(p),
        OcaPropertyID {
            def_level: 4,
            property_index: 1
        }
    );
    assert_eq!(
        PropertyId::from(OcaPropertyID {
            def_level: 4,
            property_index: 1
        }),
        p
    );
    assert_eq!(
        OcaEventID::from(e),
        OcaEventID {
            def_level: 1,
            event_index: 1
        }
    );
    assert_eq!(
        EventId::from(OcaEventID {
            def_level: 1,
            event_index: 1
        }),
        e
    );
}

/// The model's five methods with an inout parameter list it as input and output.
#[test]
#[allow(deprecated)] // two of the classes are deprecated in AES70-2024
fn inout_parameters_appear_on_both_sides() {
    for (class, method, param) in [
        (&OCA_MEDIA_TRANSPORT_SESSION_AGENT, "AddSession", "Session"),
        (
            &OCA_MEDIA_TRANSPORT_SESSION_AGENT,
            "AddConnection",
            "Connection",
        ),
        (&OCA_MEDIA_TRANSPORT_APPLICATION, "AddEndpoint", "Endpoint"),
        (&OCA_TASK_MANAGER, "AddTask", "Task"),
        (
            &OCA_MEDIA_TRANSPORT_NETWORK,
            "AddSinkConnector",
            "Connector",
        ),
    ] {
        let m = class.methods.iter().find(|m| m.name == method).unwrap();
        assert!(m.inputs.iter().any(|p| p.name == param), "{method} input");
        assert!(m.outputs.iter().any(|p| p.name == param), "{method} output");
    }
}

/// A class with `class_id` under `parent`, for the Lineage Key checks.
fn class(class_id: &'static [u16], parent: Option<&'static ClassInfo>) -> ClassInfo {
    ClassInfo {
        name: "Test",
        class_id,
        version: 1,
        parent,
        is_abstract: false,
        deprecated: false,
        properties: &[],
        methods: &[],
        events: &[],
    }
}

/// AES70-1-2024 6.2.2.5.1 to 6.2.2.5.4: every model class keeps the
/// Lineage Key rules, and a nonstandard class is held to them too.
#[test]
fn class_ids_keep_the_lineage_key_rules() {
    for c in CLASSES {
        assert_eq!(c.check_class_id(), Ok(()), "{}", c.name);
    }
    let gain = Some(&OCA_GAIN);
    // An Authority ID (AES's, 0x000B5E) then a class index, as in the
    // clause's example; a volatile index for testing.
    let ok: [&'static [u16]; 3] = [
        &[1, 1, 1, 5, 0xFFFF, 0x0000, 0x0B5E, 2300],
        &[1, 1, 1, 5, 0xFFFF, 0x00FF, 0xFFFF, 1],
        &[1, 1, 1, 5, 0xFF00],
    ];
    for id in ok {
        assert_eq!(class(id, gain).check_class_id(), Ok(()), "{id:?}");
    }
    let bad: [(&'static [u16], ClassIdError); 8] = [
        (&[1, 1, 1, 5, 0], ClassIdError::ZeroIndex),
        (&[1, 1, 1, 5, 0x8000], ClassIdError::DeprecatedIndex),
        (&[1, 1, 1, 5, 0xFEFF], ClassIdError::DeprecatedIndex),
        (
            &[1, 1, 1, 5, 0xFFFF, 0x0100, 0x0B5E, 1],
            ClassIdError::BadAuthority,
        ),
        (
            &[1, 1, 1, 5, 0xFFFF, 0x0000, 0x0B5E],
            ClassIdError::BadAuthority,
        ),
        (
            &[1, 1, 1, 5, 0xFFFF, 0, 1, 2, 0xFFFF, 0, 1, 3],
            ClassIdError::BadAuthority,
        ),
        (&[1, 1, 2, 5, 1], ClassIdError::NotItsParents),
        (&[1, 1, 1, 5], ClassIdError::SameAsParent),
    ];
    for (id, err) in bad {
        assert_eq!(class(id, gain).check_class_id(), Err(err), "{id:?}");
    }
    assert_eq!(
        class(&[2], None).check_class_id(),
        Err(ClassIdError::NotFromRoot)
    );
    assert_eq!(
        class(&[0xFFFF, 0, 1, 1], None).check_class_id(),
        Err(ClassIdError::NotFromRoot)
    );
}
