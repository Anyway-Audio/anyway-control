// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_model::*;

#[test]
fn primitive_and_alias_descriptions() {
    assert_eq!(type_desc("OcaDB"), Some(TypeDesc::F32));
    assert_eq!(type_desc("OcaONo"), Some(TypeDesc::U32));
    assert_eq!(
        type_desc("OcaOrganizationID"),
        Some(TypeDesc::Array(&TypeDesc::U8, 3))
    );
    assert_eq!(type_desc("OcaClassID"), Some(TypeDesc::ClassId));
    assert_eq!(type_desc("NoSuchType"), None);
}

#[test]
fn struct_and_enum_descriptions() {
    let Some(TypeDesc::Struct(s)) = type_desc("OcaClassIdentification") else {
        panic!()
    };
    assert_eq!(
        s.fields.iter().map(|f| f.name).collect::<Vec<_>>(),
        ["ClassID", "ClassVersion"]
    );
    assert_eq!(s.fields[1].ty, TypeDesc::U16);
    let Some(TypeDesc::Enum(e)) = type_desc("OcaLevelMeterLaw") else {
        panic!()
    };
    assert_eq!((e.wide, e.open_from), (false, Some(128)));
    let Some(TypeDesc::Enum(c)) = type_desc("OcaComponent") else {
        panic!()
    };
    assert!(c.wide);
}

#[test]
fn members_carry_descriptions() {
    let get = OCA_GAIN.method(oca_gain::GET_GAIN).unwrap();
    assert_eq!(
        get.outputs.iter().map(|p| p.ty).collect::<Vec<_>>(),
        [TypeDesc::F32; 3]
    );
    let changed = OCA_ROOT.event(oca_root::EVENT_PROPERTY_CHANGED).unwrap();
    let TypeDesc::Struct(s) = changed.data else {
        panic!()
    };
    assert_eq!(s.fields[1].ty, TypeDesc::AnyValue);
}

#[test]
fn description_table_is_complete() {
    assert!(type_desc("OcaString").is_some());
    assert_eq!(aes70_model::TYPE_COUNT, aes70_model::TYPES.len());
}
