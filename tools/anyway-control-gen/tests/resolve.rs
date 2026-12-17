// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use anyway_control_gen::ir::{
    ClassDef, ElementId, Field, Getter, IntRepr, MethodDef, Model, PropertyDef, Setter, TypeDef,
    TypeKind,
};
use anyway_control_gen::resolve::{load_overrides, parse_overrides, resolve, Overrides};
use anyway_control_gen::typeref::{parse_type, TypeRef};
use anyway_control_gen::xmi::{
    read_xmi, real_model_for_test, RawAttribute, RawModel, RawOperation, RawParam,
};
use std::path::{Path, PathBuf};

fn named(s: &str) -> TypeRef {
    TypeRef::Named(s.to_string())
}

fn generic<const N: usize>(s: &str, args: [TypeRef; N]) -> TypeRef {
    TypeRef::Generic {
        name: s.to_string(),
        args: args.into(),
    }
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn mini() -> RawModel {
    read_xmi(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini.xmi")).unwrap()
}

fn element<'a>(raw: &'a mut RawModel, name: &str) -> &'a mut anyway_control_gen::xmi::RawElement {
    raw.elements.iter_mut().find(|e| e.name == name).unwrap()
}

fn class<'a>(m: &'a Model, name: &str) -> &'a ClassDef {
    m.classes.iter().find(|c| c.name == name).unwrap()
}

fn ty<'a>(m: &'a Model, name: &str) -> &'a TypeDef {
    m.types.iter().find(|t| t.name == name).unwrap()
}

fn method<'a>(c: &'a ClassDef, name: &str) -> &'a MethodDef {
    c.methods.iter().find(|m| m.name == name).unwrap()
}

fn overrides(text: &str) -> Overrides {
    parse_overrides(text).unwrap()
}

/// Resolve, expecting failure; returns the error list.
fn errors(raw: &RawModel, ov: &Overrides) -> Vec<String> {
    resolve(raw, ov).unwrap_err()
}

fn has_error(errs: &[String], parts: &[&str]) -> bool {
    errs.iter().any(|e| parts.iter().all(|p| e.contains(p)))
}

fn field<'a>(raw: &'a mut RawModel, elem: &str, name: &str) -> &'a mut RawAttribute {
    element(raw, elem)
        .attributes
        .iter_mut()
        .find(|a| a.name == name)
        .unwrap()
}

fn fields(m: &Model, name: &str) -> (Vec<String>, Vec<Field>) {
    match &ty(m, name).kind {
        TypeKind::Struct {
            type_params,
            fields,
        } => (type_params.clone(), fields.clone()),
        k => panic!("{name} is not a struct: {k:?}"),
    }
}

#[test]
fn type_strings() {
    assert_eq!(
        parse_type("OcaList< OcaPort>").unwrap(),
        generic("OcaList", [named("OcaPort")])
    );
    assert_eq!(
        parse_type("OcaMap<OcaONo,OcaList<OcaMediaClockRate>>").unwrap(),
        generic(
            "OcaMap",
            [
                named("OcaONo"),
                generic("OcaList", [named("OcaMediaClockRate")])
            ]
        )
    );
    assert_eq!(
        parse_type("OcaTimeInterval ").unwrap(),
        named("OcaTimeInterval")
    );
    assert_eq!(parse_type("void").unwrap(), TypeRef::Void);
    assert_eq!(
        parse_type("OcaBlobFixedLen<16>").unwrap(),
        generic("OcaBlobFixedLen", [TypeRef::Const(16)])
    );
    assert_eq!(
        parse_type("OcaArray1D<OcaFloat32,6>").unwrap(),
        generic("OcaArray1D", [named("OcaFloat32"), TypeRef::Const(6)])
    );
    assert!(parse_type("16").is_err());
    assert!(parse_type("OcaList<OcaONo").is_err());
}

#[test]
fn mini_resolves() {
    let m = resolve(&mini(), &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(mute.class_id, [1, 2]);
    assert_eq!(
        method(mute, "SetState").id,
        ElementId { level: 2, index: 2 }
    );
    assert!(method(mute, "OldThing").deprecated);
    assert_eq!(
        class(&m, "OcaRoot").events[0].id,
        ElementId { level: 1, index: 1 }
    );
    assert!(matches!(ty(&m, "OcaDB").kind, TypeKind::Alias { .. }));
}

#[test]
fn unknown_type_is_reported_with_location() {
    let mut broken = mini();
    let pair = element(&mut broken, "OcaPair");
    let left = pair
        .attributes
        .iter_mut()
        .find(|a| a.name == "Left")
        .unwrap();
    left.type_str = Some("OcaNope".to_string());
    let errs = resolve(&broken, &Overrides::default()).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("OcaPair") && e.contains("Left") && e.contains("OcaNope")),
        "{errs:?}"
    );
}

#[test]
fn unknown_stereotype_is_an_error() {
    let mut broken = mini();
    element(&mut broken, "OcaFlags").stereotype = Some("mystery".to_string());
    let errs = resolve(&broken, &Overrides::default()).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("OcaFlags") && e.contains("mystery")),
        "{errs:?}"
    );
}

#[test]
fn duplicate_class_id_is_an_error() {
    let mut broken = mini();
    let mut twin = element(&mut broken, "OcaMute").clone();
    twin.name = "OcaMuteTwin".to_string();
    broken.elements.push(twin);
    let errs = resolve(&broken, &Overrides::default()).unwrap_err();
    assert!(
        errs.iter().any(|e| e.contains("OcaMuteTwin")
            && e.replace("OcaMuteTwin", "").contains("OcaMute")
            && e.contains("1.2")),
        "{errs:?}"
    );
}

#[test]
fn deprecated_twin_may_share_an_id() {
    let mut raw = mini();
    let mute = element(&mut raw, "OcaMute");
    let mut twin = mute
        .operations
        .iter()
        .find(|o| o.name == "SetState")
        .unwrap()
        .clone();
    twin.name = "SetStateOld".to_string();
    twin.style = Some("02m02 d:3".to_string());
    mute.operations.push(twin);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(method(mute, "SetState").alias_of, None);
    let old = method(mute, "SetStateOld");
    assert_eq!(old.id, ElementId { level: 2, index: 2 });
    assert_eq!(old.alias_of.as_deref(), Some("SetState"));
}

#[test]
fn duplicate_method_id_is_an_error() {
    let mut broken = mini();
    let mute = element(&mut broken, "OcaMute");
    mute.operations.push(RawOperation {
        name: "GetStateAgain".to_string(),
        style: Some("02m01".to_string()),
        stereotype: None,
        doc: None,
        params: Vec::new(),
    });
    let errs = resolve(&broken, &Overrides::default()).unwrap_err();
    assert!(
        errs.iter().any(|e| e.contains("OcaMute")
            && e.contains("GetStateAgain")
            && e.replace("GetStateAgain", "").contains("GetState")),
        "{errs:?}"
    );
}

#[test]
fn unused_override_is_an_error() {
    let ov = overrides(
        r#"
[[rename]]
from = "OcaNeverUsed"
to = "OcaUint8"
reason = "test"
"#,
    );
    let errs = resolve(&mini(), &ov).unwrap_err();
    assert!(errs.iter().any(|e| e.contains("OcaNeverUsed")), "{errs:?}");
}

#[test]
fn override_without_reason_is_rejected() {
    let dir = std::env::temp_dir().join(format!(
        "anyway-control-gen-noreason-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("o.toml");
    std::fs::write(
        &path,
        "[[skip_element]]\nname = \"OcaFlags\"\nwas = \"bitset\"\n",
    )
    .unwrap();
    let err = load_overrides(&path).unwrap_err();
    std::fs::remove_file(&path).unwrap();
    assert!(err.contains("reason"), "{err}");
}

#[test]
fn real_model_resolves() {
    let Some(p) = real_model_for_test() else {
        return;
    };
    let ov = load_overrides(&workspace().join("tools/anyway-control-gen/overrides.toml")).unwrap();
    let m = match resolve(&read_xmi(&p).unwrap(), &ov) {
        Ok(m) => m,
        Err(errs) => panic!("{} problems:\n{}", errs.len(), errs.join("\n")),
    };
    assert_eq!(m.classes.len(), 123);
    let gain = class(&m, "OcaGain");
    assert_eq!(gain.class_id, [1, 1, 1, 5]);
    assert_eq!(gain.version, 3);
    assert!(!gain.is_abstract);
    assert_eq!(method(gain, "GetGain").id, ElementId { level: 4, index: 1 });
    assert_eq!(class(&m, "OcaDeviceManager").class_id, [1, 3, 1]);
    assert_eq!(class(&m, "OcaLevelSensor").class_id, [1, 1, 2, 2]);
    assert!(class(&m, "OcaGrouper").deprecated);
    assert_eq!(
        ty(&m, "OcaStreamIndex").kind,
        TypeKind::Alias {
            target: named("OcaUint16")
        }
    );
    assert_eq!(
        method(class(&m, "OcaRoot"), "LockTotal")
            .alias_of
            .as_deref(),
        Some("SetLockNoReadWrite")
    );
    assert_eq!(
        m.classes
            .iter()
            .map(|c| c.methods.len() + c.events.len())
            .sum::<usize>(),
        865
    );
    assert_eq!(
        ty(&m, "OcaONoPath").kind,
        TypeKind::Alias {
            target: generic("OcaList", [named("OcaONo")])
        }
    );
    let TypeKind::Alias {
        target: TypeRef::Generic { name, args },
    } = &ty(&m, "OcaOrganizationID").kind
    else {
        panic!("OcaOrganizationID is not a generic alias")
    };
    assert_eq!(name, "OcaBlobFixedLen");
    assert_eq!(args.last(), Some(&TypeRef::Const(3)));
    let TypeKind::Alias {
        target: TypeRef::Generic { name, args },
    } = &ty(&m, "OcaWhen").kind
    else {
        panic!("OcaWhen is not a generic alias")
    };
    assert_eq!(name, "OcaVariant");
    assert_eq!(args.len(), 2);
    assert!(args.iter().all(|a| matches!(a, TypeRef::Named(_))));
    let TypeKind::Enum { items, .. } = &ty(&m, "OcaTimeDeliveryMechanism").kind else {
        panic!("OcaTimeDeliveryMechanism is not an enum")
    };
    let none = items.iter().find(|i| i.name == "None").unwrap();
    assert!(none.deprecated);
    assert_eq!(none.value, 1);
    // Deprecated old names sharing an ID with their renamed successor.
    let renamed: usize = m
        .classes
        .iter()
        .map(|c| {
            c.properties.iter().filter(|p| p.alias_of.is_some()).count()
                + c.methods.iter().filter(|x| x.alias_of.is_some()).count()
                + c.events.iter().filter(|x| x.alias_of.is_some()).count()
        })
        .sum();
    assert_eq!(renamed, 45);
    // A renamed struct field: the deprecated old name is kept only in the IR.
    let (_, fs) = fields(&m, "OcaMediaConnectorID");
    let emitted: Vec<&str> = fs
        .iter()
        .filter(|f| f.alias_of.is_none())
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(emitted, ["ID"]);
    let index = fs.iter().find(|f| f.name == "Index").unwrap();
    assert_eq!(index.alias_of.as_deref(), Some("ID"));
    // Two fields at position 2, ordered by a field_order override.
    let names: Vec<String> = fields(&m, "OcaJobQueueItem")
        .1
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(
        names,
        [
            "ID",
            "ProgramONo",
            "RunMode",
            "RunParameters",
            "RunWhen",
            "RunWhere"
        ]
    );
}

#[test]
fn typedef_takes_generic_arguments_from_its_generalization() {
    let m = resolve(&mini(), &Overrides::default()).unwrap();
    assert_eq!(
        ty(&m, "OcaDBList").kind,
        TypeKind::Alias {
            target: generic("OcaList", [named("OcaDB")])
        }
    );
}

#[test]
fn typedef_of_generic_without_arguments_is_an_error() {
    let mut raw = mini();
    element(&mut raw, "OcaDBList").parent_args.clear();
    let errs = errors(&raw, &Overrides::default());
    assert!(has_error(
        &errs,
        &["typedef OcaDBList", "OcaList", "without type arguments"]
    ));
}

#[test]
fn typedef_with_more_than_one_formal_parameter_is_an_error() {
    let mut raw = mini();
    element(&mut raw, "OcaDBList")
        .parent_args
        .push(("KT".to_string(), "OcaUint8".to_string()));
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(&errs, &["typedef OcaDBList", "2 formal parameters"]),
        "{errs:?}"
    );
}

#[test]
fn large_model_without_the_deprecation_package_is_an_error() {
    let mut raw = mini();
    let filler = element(&mut raw, "OcaUint8").clone();
    for i in 0..100 {
        let mut e = filler.clone();
        e.name = format!("Filler{i}");
        raw.elements.push(e);
    }
    assert!(raw.elements.len() > 100);
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(
            &errs,
            &["deprecation package not found", "Deprecated Components"]
        ),
        "{errs:?}"
    );
    element(&mut raw, "Filler0")
        .package_path
        .push("Deprecated Components".to_string());
    resolve(&raw, &Overrides::default()).unwrap();
}

#[test]
fn deprecated_enum_item_may_share_a_value() {
    let mut raw = mini();
    let mut old = field(&mut raw, "OcaMuteState", "Muted").clone();
    old.name = "Silenced".to_string();
    old.stereotype = Some("deprecated".to_string());
    element(&mut raw, "OcaMuteState").attributes.push(old);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let TypeKind::Enum { items, .. } = &ty(&m, "OcaMuteState").kind else {
        panic!("OcaMuteState is not an enum")
    };
    let names: Vec<(&str, u32, bool)> = items
        .iter()
        .map(|i| (i.name.as_str(), i.value, i.deprecated))
        .collect();
    assert_eq!(
        names,
        [
            ("Muted", 1, false),
            ("Silenced", 1, true),
            ("Unmuted", 2, false)
        ]
    );
}

#[test]
fn base_item_opens_an_enum() {
    let mut raw = mini();
    let mut base = field(&mut raw, "OcaMuteState", "Muted").clone();
    base.name = "ExpansionBase".to_string();
    base.initial = Some("128".to_string());
    element(&mut raw, "OcaMuteState").attributes.push(base);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let TypeKind::Enum {
        open_from, items, ..
    } = &ty(&m, "OcaMuteState").kind
    else {
        panic!("OcaMuteState is not an enum")
    };
    assert_eq!(*open_from, Some(128));
    assert_eq!(items.len(), 3);
    let m = resolve(&mini(), &Overrides::default()).unwrap();
    let TypeKind::Enum { open_from, .. } = &ty(&m, "OcaMuteState").kind else {
        panic!("OcaMuteState is not an enum")
    };
    assert_eq!(*open_from, None);
}

#[test]
fn open_enum_override_opens_an_enum_without_a_base_item() {
    let ov = overrides(&format!(
        "[[open_enum]]\nelement = \"OcaMuteState\"\nfrom = 3\n{R}\n"
    ));
    let m = resolve(&mini(), &ov).unwrap();
    let TypeKind::Enum {
        open_from, items, ..
    } = &ty(&m, "OcaMuteState").kind
    else {
        panic!("OcaMuteState is not an enum")
    };
    assert_eq!(*open_from, Some(3));
    assert_eq!(items.len(), 2);
}

#[test]
fn open_enum_override_errors() {
    // From not above every item (Unmuted is 2), or too wide for a u8 enum.
    for from in ["2", "256"] {
        let ov = overrides(&format!(
            "[[open_enum]]\nelement = \"OcaMuteState\"\nfrom = {from}\n{R}\n"
        ));
        let errs = errors(&mini(), &ov);
        assert!(
            has_error(&errs, &["open_enum OcaMuteState", "above every item"]),
            "{errs:?}"
        );
    }
    // The model opens it already.
    let mut raw = mini();
    let mut base = field(&mut raw, "OcaMuteState", "Muted").clone();
    base.name = "ExpansionBase".to_string();
    base.initial = Some("128".to_string());
    element(&mut raw, "OcaMuteState").attributes.push(base);
    let ov = overrides(&format!(
        "[[open_enum]]\nelement = \"OcaMuteState\"\nfrom = 3\n{R}\n"
    ));
    let errs = errors(&raw, &ov);
    assert!(
        has_error(&errs, &["open_enum OcaMuteState", "ExpansionBase"]),
        "{errs:?}"
    );
    // Not an enum: unused.
    let ov = overrides(&format!(
        "[[open_enum]]\nelement = \"OcaPair\"\nfrom = 3\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(has_error(&errs, &["open_enum OcaPair"]), "{errs:?}");
}

#[test]
fn unknown_base_item_is_an_error() {
    let mut raw = mini();
    let mut base = field(&mut raw, "OcaMuteState", "Muted").clone();
    base.name = "VendorBase".to_string();
    base.initial = Some("128".to_string());
    element(&mut raw, "OcaMuteState").attributes.push(base);
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(&errs, &["OcaMuteState", "VendorBase", "ExpansionBase"]),
        "{errs:?}"
    );
}

#[test]
fn enum_items_sharing_a_value_without_one_current_is_an_error() {
    // Two current items.
    let mut raw = mini();
    field(&mut raw, "OcaMuteState", "Unmuted").initial = Some("1".to_string());
    let errs = errors(&raw, &Overrides::default());
    assert!(has_error(
        &errs,
        &["OcaMuteState", "Muted and Unmuted", "share value 1"]
    ));

    // Two deprecated items and no current one.
    let mut raw = mini();
    field(&mut raw, "OcaMuteState", "Unmuted").initial = Some("1".to_string());
    for a in &mut element(&mut raw, "OcaMuteState").attributes {
        a.style = Some("d:2".to_string());
    }
    let errs = errors(&raw, &Overrides::default());
    assert!(has_error(
        &errs,
        &["OcaMuteState", "Muted and Unmuted", "share value 1"]
    ));
}

const R: &str = "reason = \"test\"";

#[test]
fn rename_override_applies() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("Foo".to_string());
    let ov = overrides(&format!(
        "[[rename]]\nfrom = \"Foo\"\nto = \"OcaUint8\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    assert_eq!(fields(&m, "OcaPair").1[0].ty, named("OcaUint8"));
}

#[test]
fn kind_override_applies() {
    let mut raw = mini();
    element(&mut raw, "OcaMuteState").stereotype = Some("deprecated".to_string());
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaMuteState"]
    ));
    let ov = overrides(&format!(
        "[[kind]]\nelement = \"OcaMuteState\"\nwas = \"deprecated\"\nstereotype = \"enum\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    let t = ty(&m, "OcaMuteState");
    assert!(matches!(t.kind, TypeKind::Enum { .. }));
    assert!(t.deprecated);
}

#[test]
fn kind_override_notices_a_corrected_model() {
    let ov = overrides(&format!(
        "[[kind]]\nelement = \"OcaMuteState\"\nwas = \"deprecated\"\nstereotype = \"enum\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["kind OcaMuteState", "\"deprecated\"", "\"enum\""]),
        "{errs:?}"
    );
}

#[test]
fn not_abstract_override_applies() {
    let mut raw = mini();
    element(&mut raw, "OcaMute").is_abstract = true;
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaMute", "isAbstract"]
    ));
    let ov = overrides(&format!("[[not_abstract]]\nclass = \"OcaMute\"\n{R}\n"));
    let m = resolve(&raw, &ov).unwrap();
    assert!(!class(&m, "OcaMute").is_abstract);
}

#[test]
fn class_id_override_applies() {
    let mut raw = mini();
    element(&mut raw, "OcaMute")
        .class_id_tags
        .push("1.9".to_string());
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaMute", "1.9"]
    ));
    let ov = overrides(&format!(
        "[[class_id]]\nclass = \"OcaMute\"\nvalue = \"1.2\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    assert_eq!(class(&m, "OcaMute").class_id, [1, 2]);
}

#[test]
fn style_override_applies() {
    let mut raw = mini();
    let mute = element(&mut raw, "OcaMute");
    let set = mute
        .operations
        .iter_mut()
        .find(|o| o.name == "SetState")
        .unwrap();
    set.style = Some("02m02;a2".to_string());
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaMute.SetState", ";a2"]
    ));
    let ov = overrides(&format!(
        "[[style]]\nclass = \"OcaMute\"\nmember = \"SetState\"\nwas = \" 02m02;a2 \"\nvalue = \"02m02 a:2\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    assert_eq!(
        method(class(&m, "OcaMute"), "SetState").id,
        ElementId { level: 2, index: 2 }
    );
}

#[test]
fn style_override_notices_a_corrected_model() {
    let ov = overrides(&format!(
        "[[style]]\nclass = \"OcaMute\"\nmember = \"SetState\"\nwas = \"02m02;a2\"\nvalue = \"02m02 a:2\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["style OcaMute.SetState", "02m02;a2", "\"02m02\""]),
        "{errs:?}"
    );
}

#[test]
fn skip_overrides_remove_members_and_elements() {
    let ov = overrides(&format!(
        "[[skip_member]]\nclass = \"OcaMute\"\nmember = \"OldThing\"\nwas = \"02m03 d:3\"\n{R}\n\
         [[skip_member]]\nclass = \"OcaRoot\"\nmember = \"Role\"\nwas = \"01p05\"\n{R}\n\
         [[skip_element]]\nname = \"OcaFlags\"\nwas = \"bitset\"\n{R}\n"
    ));
    let m = resolve(&mini(), &ov).unwrap();
    assert!(class(&m, "OcaMute")
        .methods
        .iter()
        .all(|x| x.name != "OldThing"));
    assert!(class(&m, "OcaRoot")
        .properties
        .iter()
        .all(|x| x.name != "Role"));
    assert!(m.types.iter().all(|t| t.name != "OcaFlags"));
}

#[test]
fn skip_member_without_style_is_matched_by_none() {
    let mut raw = mini();
    field(&mut raw, "OcaRoot", "Role").style = None;
    let ov = overrides(&format!(
        "[[skip_member]]\nclass = \"OcaRoot\"\nmember = \"Role\"\nwas = \"<none>\"\n{R}\n"
    ));
    resolve(&raw, &ov).unwrap();
}

#[test]
fn skip_overrides_notice_a_corrected_model() {
    let ov = overrides(&format!(
        "[[skip_member]]\nclass = \"OcaMute\"\nmember = \"OldThing\"\nwas = \"<none>\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(
            &errs,
            &["skip_member OcaMute.OldThing", "<none>", "02m03 d:3"]
        ),
        "{errs:?}"
    );
    let ov = overrides(&format!(
        "[[skip_element]]\nname = \"OcaFlags\"\nwas = \"enum\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["skip_element OcaFlags", "\"enum\"", "\"bitset\""]),
        "{errs:?}"
    );
}

#[test]
fn type_param_override_applies() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("DT".to_string());
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaPair.Left", "DT"]
    ));
    let ov = overrides(&format!(
        "[[type_param]]\nstruct = \"OcaPair\"\nparam = \"DT\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    let (params, fs) = fields(&m, "OcaPair");
    assert_eq!(params, ["DT"]);
    assert_eq!(fs[0].ty, named("DT"));
}

#[test]
fn handwritten_override_leaves_the_type_to_the_model_crate() {
    let ov = overrides(&format!(
        "[[handwritten]]\nname = \"OcaPair\"\nwas = \"struct\"\n{R}\n"
    ));
    let m = resolve(&mini(), &ov).unwrap();
    assert_eq!(ty(&m, "OcaPair").kind, TypeKind::HandWritten);
    let src = anyway_control_gen::emit::emit_types(&m, false).unwrap();
    assert!(!src.contains("struct OcaPair"), "{src}");
}

#[test]
fn handwritten_override_naming_nothing_is_an_error() {
    let ov = overrides(&format!(
        "[[handwritten]]\nname = \"OcaNoSuchType\"\nwas = \"struct\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["unused override", "OcaNoSuchType"]),
        "{errs:?}"
    );
}

#[test]
fn handwritten_override_notices_a_corrected_model() {
    let ov = overrides(&format!(
        "[[handwritten]]\nname = \"OcaPair\"\nwas = \"datatype\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(
            &errs,
            &["handwritten OcaPair", "\"datatype\"", "\"struct\""]
        ),
        "{errs:?}"
    );
}

#[test]
fn opaque_override_on_existing_type() {
    let ov = overrides(&format!(
        "[[opaque]]\nname = \"OcaPair\"\nwas = \"struct\"\n{R}\n"
    ));
    let m = resolve(&mini(), &ov).unwrap();
    assert_eq!(ty(&m, "OcaPair").kind, TypeKind::Opaque);
}

#[test]
fn opaque_override_notices_a_corrected_model() {
    let ov = overrides(&format!(
        "[[opaque]]\nname = \"OcaPair\"\nwas = \"datatype\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["opaque OcaPair", "\"datatype\"", "\"struct\""]),
        "{errs:?}"
    );
}

#[test]
fn opaque_was_is_required_for_an_existing_type_and_refused_for_a_new_one() {
    let err = parse_overrides(&format!("[[opaque]]\nname = \"OcaPair\"\n{R}\n")).unwrap_err();
    assert!(
        err.contains("opaque OcaPair") && err.contains("was"),
        "{err}"
    );
    let err = parse_overrides(&format!(
        "[[opaque]]\nname = \"RawBytes\"\nnew = true\nwas = \"struct\"\n{R}\n"
    ))
    .unwrap_err();
    assert!(
        err.contains("opaque RawBytes") && err.contains("was"),
        "{err}"
    );
}

#[test]
fn opaque_override_defines_a_new_type() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("[some bytes]".to_string());
    let ov = overrides(&format!(
        "[[rename]]\nfrom = \"[some bytes]\"\nto = \"RawBytes\"\n{R}\n\
         [[opaque]]\nname = \"RawBytes\"\nnew = true\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    assert_eq!(ty(&m, "RawBytes").kind, TypeKind::Opaque);
    assert_eq!(fields(&m, "OcaPair").1[0].ty, named("RawBytes"));
}

#[test]
fn typedef_without_parent_is_an_error() {
    let mut raw = mini();
    element(&mut raw, "OcaDB").parent = None;
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaDB", "parent"]
    ));
}

#[test]
fn class_without_parent_is_an_error() {
    let mut raw = mini();
    element(&mut raw, "OcaMute").parent = None;
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaMute", "parent"]
    ));
}

#[test]
fn styleless_field_of_multi_field_struct_is_an_error() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").style = None;
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaPair.Left", "style"]
    ));
}

#[test]
fn number_outside_generic_argument_is_an_error() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("16".to_string());
    assert!(has_error(
        &errors(&raw, &Overrides::default()),
        &["OcaPair.Left", "16"]
    ));
}

#[test]
fn member_name_override_renames_a_member() {
    let ov = overrides(
        r#"
[[member_name]]
class = "OcaMute"
member = "GetState"
value = "ReadState"
reason = "test"
"#,
    );
    let m = resolve(&mini(), &ov).unwrap();
    let c = class(&m, "OcaMute");
    assert!(c.methods.iter().any(|m| m.name == "ReadState"));
    assert!(c.methods.iter().all(|m| m.name != "GetState"));
}

#[test]
fn struct_fields_sharing_a_position_is_an_error() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Right").style = Some("1".to_string());
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(&errs, &["OcaPair", "Left", "Right", "position 1"]),
        "{errs:?}"
    );
}

#[test]
fn deprecated_struct_field_sharing_a_position_is_a_rename() {
    let mut raw = mini();
    let mut old = field(&mut raw, "OcaPair", "Left").clone();
    old.name = "OldLeft".to_string();
    old.style = Some("1 d:2".to_string());
    element(&mut raw, "OcaPair").attributes.push(old);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let (_, fs) = fields(&m, "OcaPair");
    let names: Vec<(&str, Option<&str>)> = fs
        .iter()
        .map(|f| (f.name.as_str(), f.alias_of.as_deref()))
        .collect();
    assert_eq!(
        names,
        [("Left", None), ("OldLeft", Some("Left")), ("Right", None)]
    );
    let src = anyway_control_gen::emit::emit_types(&m, false).unwrap();
    assert!(src.contains("pub left: OcaUint16"), "{src}");
    assert!(!src.contains("old_left"), "{src}");
}

#[test]
fn field_order_override_orders_fields() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Right").style = Some("1".to_string());
    let ov = overrides(&format!(
        "[[field_order]]\nstruct = \"OcaPair\"\nfields = [\"Right\", \"Left\"]\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    let names: Vec<String> = fields(&m, "OcaPair")
        .1
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(names, ["Right", "Left"]);
}

#[test]
fn field_order_override_must_list_every_field() {
    let ov = overrides(&format!(
        "[[field_order]]\nstruct = \"OcaPair\"\nfields = [\"Left\"]\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["field_order OcaPair", "Left", "Right"]),
        "{errs:?}"
    );
}

#[test]
fn bare_generic_head_needs_a_fill_override() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("OcaList".to_string());
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(
            &errs,
            &["OcaPair.Left", "OcaList", "without type arguments", "fill"]
        ),
        "{errs:?}"
    );
    let ov = overrides(&format!(
        "[[fill]]\nsite = \"OcaPair.Left\"\nwas = \"OcaList\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    assert_eq!(m.fills, ["OcaPair.Left"]);
    let src = anyway_control_gen::emit::emit_types(&m, false).unwrap();
    assert!(src.contains("pub left: crate::OcaAnyValue"), "{src}");
}

#[test]
fn bare_generic_struct_needs_a_fill_override() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("DT".to_string());
    field(&mut raw, "OcaMute", "State").type_str = Some("OcaPair".to_string());
    let param = format!("[[type_param]]\nstruct = \"OcaPair\"\nparam = \"DT\"\n{R}\n");
    let errs = errors(&raw, &overrides(&param));
    assert!(
        has_error(
            &errs,
            &["OcaMute.State", "OcaPair", "without type arguments"]
        ),
        "{errs:?}"
    );
    let ov = overrides(&format!(
        "{param}[[fill]]\nsite = \"OcaMute.State\"\nwas = \"OcaPair\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    let src = anyway_control_gen::emit::emit_classes(&m, false).unwrap();
    assert!(
        src.contains("type_name: \"OcaPair<crate::OcaAnyValue>\""),
        "{src}"
    );
}

#[test]
fn generic_model_struct_is_accepted_as_a_head() {
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("DT".to_string());
    field(&mut raw, "OcaMute", "State").type_str = Some("OcaPair<OcaUint8>".to_string());
    let ov = overrides(&format!(
        "[[type_param]]\nstruct = \"OcaPair\"\nparam = \"DT\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    let src = anyway_control_gen::emit::emit_classes(&m, false).unwrap();
    assert!(src.contains("type_name: \"OcaPair<OcaUint8>\""), "{src}");

    // A struct without type parameters is no generic head.
    let mut raw = mini();
    field(&mut raw, "OcaMute", "State").type_str = Some("OcaPair<OcaUint8>".to_string());
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(
            &errs,
            &["OcaMute.State", "OcaPair", "not a known generic type"]
        ),
        "{errs:?}"
    );
}

#[test]
fn fill_override_notices_a_corrected_model() {
    let ov = overrides(&format!(
        "[[fill]]\nsite = \"OcaPair.Right\"\nwas = \"OcaList\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["unused override", "fill OcaPair.Right"]),
        "{errs:?}"
    );
    let mut raw = mini();
    field(&mut raw, "OcaPair", "Left").type_str = Some("OcaList".to_string());
    let ov = overrides(&format!(
        "[[fill]]\nsite = \"OcaPair.Left\"\nwas = \"OcaList<OcaDB>\"\n{R}\n"
    ));
    let errs = errors(&raw, &ov);
    assert!(
        has_error(
            &errs,
            &["fill OcaPair.Left", "OcaList<OcaDB>", "\"OcaList\""]
        ),
        "{errs:?}"
    );
}

#[test]
fn bitset_width_comes_from_its_parent() {
    let m = resolve(&mini(), &Overrides::default()).unwrap();
    assert!(matches!(
        ty(&m, "OcaFlags").kind,
        TypeKind::BitSet {
            repr: IntRepr::U16,
            ..
        }
    ));
}

#[test]
fn bitset_without_a_bitset_parent_needs_a_width_override() {
    let mut raw = mini();
    element(&mut raw, "OcaFlags").parent = None;
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(&errs, &["bitset OcaFlags", "bitset_width"]),
        "{errs:?}"
    );
    let width = |bits: u32| {
        overrides(&format!(
            "[[bitset_width]]\nelement = \"OcaFlags\"\nbits = {bits}\n{R}\n"
        ))
    };
    let m = resolve(&raw, &width(8)).unwrap();
    assert!(matches!(
        ty(&m, "OcaFlags").kind,
        TypeKind::BitSet {
            repr: IntRepr::U8,
            ..
        }
    ));
    let m = resolve(&raw, &width(16)).unwrap();
    assert!(matches!(
        ty(&m, "OcaFlags").kind,
        TypeKind::BitSet {
            repr: IntRepr::U16,
            ..
        }
    ));
    let errs = errors(&raw, &width(12));
    assert!(
        has_error(&errs, &["bitset_width OcaFlags", "12"]),
        "{errs:?}"
    );
    // The model gives a width: the override is in the way.
    let errs = errors(&mini(), &width(16));
    assert!(
        has_error(&errs, &["bitset_width OcaFlags", "OcaBitSet16"]),
        "{errs:?}"
    );
    // A parent that is no bitset width.
    let mut raw = mini();
    element(&mut raw, "OcaFlags").parent = Some("OcaUint16".to_string());
    let errs = errors(&raw, &Overrides::default());
    assert!(
        has_error(&errs, &["bitset OcaFlags", "OcaUint16"]),
        "{errs:?}"
    );
}

#[test]
fn unused_member_name_override_is_an_error() {
    let ov = overrides(
        r#"
[[member_name]]
class = "OcaMute"
member = "NoSuchMember"
value = "Other"
reason = "test"
"#,
    );
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["unused override", "OcaMute.NoSuchMember"]),
        "{errs:?}"
    );
}

const OBJECT_NUMBERS: &str =
    "[[object_numbers]]\nelement = \"OcaManagerDefaultObjectNumbers\"\nwas = \"struct\"\n";

/// The mini model with a table-of-constants element: the shape of the real
/// `OcaManagerDefaultObjectNumbers` (a struct whose fields have initial values).
fn with_table() -> RawModel {
    let mut raw = mini();
    let mut e = element(&mut raw, "OcaMuteState").clone();
    e.name = "OcaManagerDefaultObjectNumbers".to_string();
    e.stereotype = Some("struct".to_string());
    e.attributes[1].stereotype = Some("deprecated".to_string());
    raw.elements.push(e);
    raw
}

#[test]
fn object_numbers_override_reads_the_constants() {
    let ov = overrides(&format!("{OBJECT_NUMBERS}{R}\n"));
    let m = resolve(&with_table(), &ov).unwrap();
    let got: Vec<_> = m
        .object_numbers
        .iter()
        .map(|n| (n.name.as_str(), n.value, n.deprecated))
        .collect();
    assert_eq!(got, [("Muted", 1, false), ("Unmuted", 2, true)]);
    assert!(m
        .types
        .iter()
        .all(|t| t.name != "OcaManagerDefaultObjectNumbers"));
}

#[test]
fn object_numbers_override_errors() {
    // Unused: the model has no such element.
    let ov = overrides(&format!("{OBJECT_NUMBERS}{R}\n"));
    let errs = errors(&mini(), &ov);
    assert!(has_error(&errs, &["object_numbers"]), "{errs:?}");
    // The stereotype changed.
    let mut raw = with_table();
    element(&mut raw, "OcaManagerDefaultObjectNumbers").stereotype = Some("enum".to_string());
    let errs = errors(&raw, &ov);
    assert!(
        has_error(&errs, &["object_numbers", "stereotype"]),
        "{errs:?}"
    );
    // A value that is not a number, and two names with one value.
    let mut raw = with_table();
    field(&mut raw, "OcaManagerDefaultObjectNumbers", "Muted").initial = Some("x".to_string());
    let errs = errors(&raw, &ov);
    assert!(has_error(&errs, &["Muted", "not a number"]), "{errs:?}");
    let mut raw = with_table();
    field(&mut raw, "OcaManagerDefaultObjectNumbers", "Muted").initial = Some("2".to_string());
    let errs = errors(&raw, &ov);
    assert!(has_error(&errs, &["Unmuted", "same value"]), "{errs:?}");
}

#[test]
fn real_model_object_numbers() {
    let Some(p) = real_model_for_test() else {
        return;
    };
    let ov = load_overrides(&workspace().join("tools/anyway-control-gen/overrides.toml")).unwrap();
    let m = resolve(&read_xmi(&p).unwrap(), &ov).unwrap();
    assert_eq!(m.object_numbers.len(), 14);
    assert_eq!(m.object_numbers.iter().filter(|n| n.deprecated).count(), 3);
    let value = |name: &str| {
        m.object_numbers
            .iter()
            .find(|n| n.name == name)
            .unwrap()
            .value
    };
    assert_eq!(value("DeviceManager"), 1);
    assert_eq!(value("SubscriptionManager"), 4);
}

const PARAM_DIRECTION: &str =
    "[[param_direction]]\nclass = \"OcaMute\"\nmethod = \"SetState\"\nparam = \"State\"\n";

#[test]
fn param_direction_override_turns_an_input_into_an_output() {
    let ov = overrides(&format!(
        "{PARAM_DIRECTION}was = \"in\"\nvalue = \"out\"\n{R}\n"
    ));
    let m = resolve(&mini(), &ov).unwrap();
    let set = method(class(&m, "OcaMute"), "SetState");
    assert!(set.inputs.is_empty());
    let outputs: Vec<_> = set.outputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(outputs, ["State"]);
}

#[test]
fn param_direction_override_errors() {
    // The model's direction is not the expected one: it may be corrected.
    let ov = overrides(&format!(
        "{PARAM_DIRECTION}was = \"out\"\nvalue = \"in\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(
            &errs,
            &["param_direction OcaMute.SetState(State)", "direction"]
        ),
        "{errs:?}"
    );
    // Unused: no such parameter.
    let ov = overrides(&format!(
        "[[param_direction]]\nclass = \"OcaMute\"\nmethod = \"SetState\"\nparam = \"Nope\"\nwas = \"in\"\nvalue = \"out\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["unused override", "OcaMute.SetState(Nope)"]),
        "{errs:?}"
    );
    // A direction that is not in, out or inout, and one that changes nothing.
    let bad = parse_overrides(&format!(
        "{PARAM_DIRECTION}was = \"in\"\nvalue = \"sideways\"\n{R}\n"
    ))
    .unwrap_err();
    assert!(bad.contains("sideways"), "{bad}");
    let same = parse_overrides(&format!(
        "{PARAM_DIRECTION}was = \"in\"\nvalue = \"in\"\n{R}\n"
    ))
    .unwrap_err();
    assert!(same.contains("param_direction"), "{same}");
}

#[test]
fn real_model_add_property_change_subscription2_list_reports_statuses() {
    let Some(p) = real_model_for_test() else {
        return;
    };
    let ov = load_overrides(&workspace().join("tools/anyway-control-gen/overrides.toml")).unwrap();
    let m = resolve(&read_xmi(&p).unwrap(), &ov).unwrap();
    let c = class(&m, "OcaSubscriptionManager");
    for name in ["AddSubscription2List", "AddPropertyChangeSubscription2List"] {
        let me = method(c, name);
        let outputs: Vec<_> = me.outputs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(outputs, ["ResultStatuses"], "{name}");
        assert!(
            me.inputs.iter().all(|p| p.name != "ResultStatuses"),
            "{name}"
        );
    }
}

fn prop<'a>(c: &'a ClassDef, name: &str) -> &'a PropertyDef {
    c.properties.iter().find(|p| p.name == name).unwrap()
}

fn op<'a>(raw: &'a mut RawModel, class: &str, name: &str) -> &'a mut RawOperation {
    element(raw, class)
        .operations
        .iter_mut()
        .find(|o| o.name == name)
        .unwrap()
}

fn param<'a>(raw: &'a mut RawModel, class: &str, method: &str, name: &str) -> &'a mut RawParam {
    op(raw, class, method)
        .params
        .iter_mut()
        .find(|p| p.name == name)
        .unwrap()
}

#[test]
fn accessors_link_by_name_and_type() {
    let m = resolve(&mini(), &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    let state = prop(mute, "State");
    assert_eq!(
        state.getter,
        Some(Getter {
            method: method(mute, "GetState").id,
            value: 0,
            min: None,
            max: None
        })
    );
    assert_eq!(
        state.setter,
        Some(Setter {
            method: method(mute, "SetState").id
        })
    );
    let root = class(&m, "OcaRoot");
    let role = prop(root, "Role");
    assert_eq!(
        role.getter.map(|g| g.method),
        Some(method(root, "GetRole").id)
    );
    assert_eq!(role.setter, None);
}

#[test]
fn getter_reports_limit_outputs_of_the_same_type() {
    let mut raw = mini();
    let get = op(&mut raw, "OcaMute", "GetState");
    let value = get
        .params
        .iter()
        .find(|p| p.name == "State")
        .unwrap()
        .clone();
    let mut other = value.clone();
    other.name = "MinOther".to_string();
    other.type_str = Some("OcaUint8".to_string());
    get.params.push(other);
    for name in ["minState", "MAXState"] {
        let mut p = value.clone();
        p.name = name.to_string();
        get.params.push(p);
    }
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(
        prop(mute, "State").getter,
        Some(Getter {
            method: method(mute, "GetState").id,
            value: 0,
            min: Some(2),
            max: Some(3)
        })
    );
}

#[test]
fn accessors_need_the_property_type_and_shape() {
    // Getter output and setter input of another type.
    let mut raw = mini();
    param(&mut raw, "OcaMute", "GetState", "State").type_str = Some("OcaUint8".to_string());
    param(&mut raw, "OcaMute", "SetState", "State").type_str = Some("OcaUint8".to_string());
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let state = prop(class(&m, "OcaMute"), "State");
    assert_eq!((state.getter, state.setter), (None, None));
    // A getter with an input, a setter with two.
    let mut raw = mini();
    let mut input = param(&mut raw, "OcaMute", "SetState", "State").clone();
    input.name = "Extra".to_string();
    op(&mut raw, "OcaMute", "GetState")
        .params
        .push(input.clone());
    op(&mut raw, "OcaMute", "SetState").params.push(input);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let state = prop(class(&m, "OcaMute"), "State");
    assert_eq!((state.getter, state.setter), (None, None));
}

#[test]
fn accessors_skip_old_method_names_and_follow_property_aliases() {
    // GetState becomes the deprecated old name of ReadState: not a getter.
    let mut raw = mini();
    let current = op(&mut raw, "OcaMute", "GetState");
    let style = current.style.clone().unwrap();
    let mut old = current.clone();
    current.name = "ReadState".to_string();
    old.style = Some(format!("{style} d:3"));
    element(&mut raw, "OcaMute").operations.push(old);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(
        method(mute, "GetState").alias_of.as_deref(),
        Some("ReadState")
    );
    assert_eq!(prop(mute, "State").getter, None);
    // A deprecated old property name takes the links of its current one.
    let mut raw = mini();
    let mut old = field(&mut raw, "OcaMute", "State").clone();
    old.name = "OldState".to_string();
    old.style = Some(format!("{} d:3", old.style.clone().unwrap()));
    element(&mut raw, "OcaMute").attributes.push(old);
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    let (state, old) = (prop(mute, "State"), prop(mute, "OldState"));
    assert_eq!(old.alias_of.as_deref(), Some("State"));
    assert!(state.getter.is_some() && state.setter.is_some());
    assert_eq!((old.getter, old.setter), (state.getter, state.setter));
}

const ACCESSOR: &str = "[[accessor]]\nclass = \"OcaMute\"\nproperty = \"State\"\n";

#[test]
fn accessor_override_names_the_methods() {
    // A getter under another name.
    let mut raw = mini();
    op(&mut raw, "OcaMute", "GetState").name = "FetchState".to_string();
    let m = resolve(&raw, &Overrides::default()).unwrap();
    assert_eq!(prop(class(&m, "OcaMute"), "State").getter, None);
    let ov = overrides(&format!("{ACCESSOR}getter = \"FetchState\"\n{R}\n"));
    let m = resolve(&raw, &ov).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(
        prop(mute, "State").getter.map(|g| g.method),
        Some(method(mute, "FetchState").id)
    );
    // getter = "" forces none; the setter keeps its rule link.
    let ov = overrides(&format!("{ACCESSOR}getter = \"\"\n{R}\n"));
    let m = resolve(&mini(), &ov).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(prop(mute, "State").getter, None);
    assert_eq!(
        prop(mute, "State").setter.map(|s| s.method),
        Some(method(mute, "SetState").id)
    );
    // setter = "" forces none.
    let ov = overrides(&format!("{ACCESSOR}setter = \"\"\n{R}\n"));
    let m = resolve(&mini(), &ov).unwrap();
    let state = prop(class(&m, "OcaMute"), "State");
    assert!(state.getter.is_some());
    assert_eq!(state.setter, None);
    // value_output picks the output and skips the type check.
    let mut raw = mini();
    param(&mut raw, "OcaMute", "GetState", "State").type_str = Some("OcaUint8".to_string());
    let ov = overrides(&format!("{ACCESSOR}value_output = 0\n{R}\n"));
    let m = resolve(&raw, &ov).unwrap();
    let mute = class(&m, "OcaMute");
    assert_eq!(
        prop(mute, "State").getter,
        Some(Getter {
            method: method(mute, "GetState").id,
            value: 0,
            min: None,
            max: None
        })
    );
}

#[test]
fn accessor_override_errors() {
    // Matches no property.
    let ov = overrides(&format!(
        "[[accessor]]\nclass = \"OcaMute\"\nproperty = \"Nope\"\ngetter = \"GetState\"\n{R}\n"
    ));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["unused override", "accessor OcaMute.Nope"]),
        "{errs:?}"
    );
    // Names a method the class lacks.
    let ov = overrides(&format!("{ACCESSOR}getter = \"Nope\"\n{R}\n"));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["accessor OcaMute.State", "Nope"]),
        "{errs:?}"
    );
    // The type check applies to an overridden name.
    let mut raw = mini();
    op(&mut raw, "OcaMute", "GetState").name = "FetchState".to_string();
    param(&mut raw, "OcaMute", "FetchState", "State").type_str = Some("OcaUint8".to_string());
    let ov = overrides(&format!("{ACCESSOR}getter = \"FetchState\"\n{R}\n"));
    let errs = errors(&raw, &ov);
    assert!(
        has_error(&errs, &["accessor OcaMute.State", "FetchState"]),
        "{errs:?}"
    );
    // A setter that does not take the value.
    let ov = overrides(&format!("{ACCESSOR}setter = \"GetState\"\n{R}\n"));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["accessor OcaMute.State", "GetState"]),
        "{errs:?}"
    );
    // value_output past the outputs.
    let ov = overrides(&format!("{ACCESSOR}value_output = 5\n{R}\n"));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["accessor OcaMute.State", "value_output"]),
        "{errs:?}"
    );
    // The rule already gives these links: the model may have been corrected.
    let ov = overrides(&format!("{ACCESSOR}getter = \"GetState\"\n{R}\n"));
    let errs = errors(&mini(), &ov);
    assert!(
        has_error(&errs, &["accessor OcaMute.State", "already"]),
        "{errs:?}"
    );
    // An entry that says nothing, and value_output with getter = "".
    let empty = parse_overrides(&format!("{ACCESSOR}{R}\n")).unwrap_err();
    assert!(empty.contains("accessor OcaMute.State"), "{empty}");
    let both =
        parse_overrides(&format!("{ACCESSOR}getter = \"\"\nvalue_output = 0\n{R}\n")).unwrap_err();
    assert!(both.contains("value_output"), "{both}");
}

#[test]
fn accessors_compare_types_through_typedefs() {
    // OcaDB is a typedef of OcaFloat32; OcaDBList of OcaList<OcaDB>.
    let mut raw = mini();
    field(&mut raw, "OcaMute", "State").type_str = Some("OcaDB".to_string());
    param(&mut raw, "OcaMute", "GetState", "State").type_str = Some("OcaFloat32".to_string());
    param(&mut raw, "OcaMute", "SetState", "State").type_str = Some("OcaDB".to_string());
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    let state = prop(mute, "State");
    assert_eq!(
        state.getter.map(|g| g.method),
        Some(method(mute, "GetState").id)
    );
    assert_eq!(
        state.setter.map(|s| s.method),
        Some(method(mute, "SetState").id)
    );
    // Inside generic arguments too.
    let mut raw = mini();
    field(&mut raw, "OcaMute", "State").type_str = Some("OcaDBList".to_string());
    param(&mut raw, "OcaMute", "GetState", "State").type_str =
        Some("OcaList<OcaFloat32>".to_string());
    param(&mut raw, "OcaMute", "SetState", "State").type_str = Some("OcaList<OcaDB>".to_string());
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let mute = class(&m, "OcaMute");
    let state = prop(mute, "State");
    assert_eq!(
        state.getter.map(|g| g.method),
        Some(method(mute, "GetState").id)
    );
    assert_eq!(
        state.setter.map(|s| s.method),
        Some(method(mute, "SetState").id)
    );
    // A real wire mismatch (f32 against u16) does not link.
    let mut raw = mini();
    field(&mut raw, "OcaMute", "State").type_str = Some("OcaDB".to_string());
    param(&mut raw, "OcaMute", "GetState", "State").type_str = Some("OcaUint16".to_string());
    param(&mut raw, "OcaMute", "SetState", "State").type_str =
        Some("OcaList<OcaFloat32>".to_string());
    let m = resolve(&raw, &Overrides::default()).unwrap();
    let state = prop(class(&m, "OcaMute"), "State");
    assert_eq!((state.getter, state.setter), (None, None));
}
