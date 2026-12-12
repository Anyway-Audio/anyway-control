use aes70_gen::ir::{ClassDef, ElementId, MethodDef, Model, TypeDef, TypeKind};
use aes70_gen::resolve::{load_overrides, resolve, Overrides};
use aes70_gen::typeref::{parse_type, TypeRef};
use aes70_gen::xmi::{read_xmi, real_model_path, RawModel, RawOperation};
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
    let dir = std::env::temp_dir().join(format!("aes70-gen-ov-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{:x}.toml", text.len()));
    std::fs::write(&path, text).unwrap();
    let ov = load_overrides(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    ov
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
}
