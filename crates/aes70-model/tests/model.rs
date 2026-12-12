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
