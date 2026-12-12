use aes70_gen::ir::{ClassDef, ElementId, Field, MethodDef, Model, TypeDef, TypeKind};
use aes70_gen::resolve::{load_overrides, parse_overrides, resolve, Overrides};
use aes70_gen::typeref::{parse_type, TypeRef};
use aes70_gen::xmi::{read_xmi, real_model_path, RawAttribute, RawModel, RawOperation};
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

fn element<'a>(raw: &'a mut RawModel, name: &str) -> &'a mut aes70_gen::xmi::RawElement {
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
    let dir = std::env::temp_dir().join(format!("aes70-gen-noreason-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("o.toml");
    std::fs::write(&path, "[[skip_element]]\nname = \"OcaFlags\"\n").unwrap();
    let err = load_overrides(&path).unwrap_err();
    std::fs::remove_file(&path).unwrap();
    assert!(err.contains("reason"), "{err}");
}

#[test]
fn real_model_resolves() {
    let Some(p) = real_model_path() else {
        eprintln!("SKIP: reference model absent");
        return;
    };
    let ov = load_overrides(&workspace().join("tools/aes70-gen/overrides.toml")).unwrap();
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
        "[[kind]]\nelement = \"OcaMuteState\"\nstereotype = \"enum\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    let t = ty(&m, "OcaMuteState");
    assert!(matches!(t.kind, TypeKind::Enum { .. }));
    assert!(t.deprecated);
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
        "[[style]]\nclass = \"OcaMute\"\nmember = \"SetState\"\nvalue = \"02m02 a:2\"\n{R}\n"
    ));
    let m = resolve(&raw, &ov).unwrap();
    assert_eq!(
        method(class(&m, "OcaMute"), "SetState").id,
        ElementId { level: 2, index: 2 }
    );
}

#[test]
fn skip_overrides_remove_members_and_elements() {
    let ov = overrides(&format!(
        "[[skip_member]]\nclass = \"OcaMute\"\nmember = \"OldThing\"\n{R}\n\
         [[skip_element]]\nname = \"OcaFlags\"\n{R}\n"
    ));
    let m = resolve(&mini(), &ov).unwrap();
    assert!(class(&m, "OcaMute")
        .methods
        .iter()
        .all(|x| x.name != "OldThing"));
    assert!(m.types.iter().all(|t| t.name != "OcaFlags"));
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
fn opaque_override_on_existing_type() {
    let ov = overrides(&format!("[[opaque]]\nname = \"OcaPair\"\n{R}\n"));
    let m = resolve(&mini(), &ov).unwrap();
    assert_eq!(ty(&m, "OcaPair").kind, TypeKind::Opaque);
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
