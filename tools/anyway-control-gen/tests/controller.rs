// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use anyway_control_gen::emit::emit_controller;
use anyway_control_gen::ir::{Model, Param, TypeDef, TypeKind};
use anyway_control_gen::resolve::load_overrides;
use anyway_control_gen::resolve::{resolve, Overrides};
use anyway_control_gen::typeref::TypeRef;
use anyway_control_gen::xmi::{read_xmi, real_model_for_test};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_anyway-control-gen");

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The two-class fixture: OcaRoot and OcaMute.
fn mini_model() -> Model {
    let raw = read_xmi(&manifest().join("tests/fixtures/mini.xmi")).unwrap();
    resolve(&raw, &Overrides::default()).unwrap()
}

/// The source with every run of whitespace made one space.
fn flat(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `src` with no whitespace and no trailing commas, so that a check does not
/// depend on where the formatter wraps a long line.
fn squash(src: &str) -> String {
    src.split_whitespace()
        .collect::<String>()
        .replace(",>", ">")
        .replace(",)", ")")
}

#[test]
fn mini_controller_is_stable() {
    let m = mini_model();
    assert_eq!(m.classes.len(), 2);
    let src = emit_controller(&m, false).unwrap();
    assert_eq!(src, emit_controller(&m, false).unwrap());
    syn::parse_file(&src).unwrap();
    // The whole text, pinned: an emitter change shows here first. To
    // update it, write emit_controller(&mini_model(), false) to the file.
    let golden =
        std::fs::read_to_string(manifest().join("tests/fixtures/mini_controller.rs")).unwrap();
    assert_eq!(src, golden);
}

#[test]
fn mini_controller_shapes() {
    let src = flat(&emit_controller(&mini_model(), false).unwrap());
    for want in [
        // One output is the bare type; no output is ().
        "pub fn get_state(ono: u32) -> Call<anyway_control_model::OcaMuteState> { Call::new(ono, MethodId { level: 2, index: 1 }, &(), one) }",
        "pub fn set_state( ono: u32, state: anyway_control_model::OcaMuteState, ) -> Call<()> {",
        // Inherited methods through Deref; the root holds the caller.
        "impl<C> core::ops::Deref for OcaMuteProxy<C> { type Target = OcaRootProxy<C>;",
        "pub struct OcaRootProxy<C> { caller: C, ono: u32, }",
        "pub async fn set_state( &self, state: anyway_control_model::OcaMuteState, ) -> Result<(), Error> { self.caller().call(calls::oca_mute::set_state(self.ono(), state)).await }",
        "const CLASS: &'static ClassInfo = &anyway_control_model::OCA_MUTE;",
        // Deprecated methods stay marked.
        "#[deprecated(note = \"deprecated in AES70-2024\")] pub fn old_thing(ono: u32)",
        "#[deprecated(note = \"deprecated in AES70-2024\")] pub async fn old_thing(&self)",
        // Readers.
        "pub fn state_changed( n: &Notification, ) -> Option<Result<anyway_control_model::OcaMuteState, DecodeError>> { changed(n, PropertyId { level: 2, index: 1 }) }",
        "pub const PROPERTY_CHANGED: EventId = EventId { level: 1, index: 1 };",
        "-> Option<Result<PropertyChangedRaw<'_>, DecodeError>> { raw_change(n) }",
        "pub static ALL_PROXIES: &[&ClassInfo] = &[ &anyway_control_model::OCA_MUTE, &anyway_control_model::OCA_ROOT, ];",
        "name: \"OcaMute.SetState\", build: |ono, r| Ok( crate::proxy::answer_bytes( calls::oca_mute::set_state(ono, anyway_control_ocp1::Decode::decode(r)?), anyway_control_ocp1::Params::encode_params, ), ),",
    ] {
        assert!(src.contains(want), "missing {want}\nin {src}");
    }
}

fn mute_method<'m>(m: &'m mut Model, name: &str) -> &'m mut anyway_control_gen::ir::MethodDef {
    let c = m.classes.iter_mut().find(|c| c.name == "OcaMute").unwrap();
    c.methods.iter_mut().find(|md| md.name == name).unwrap()
}

#[test]
fn renamed_aliased_and_opaque_methods() {
    let mut m = mini_model();
    // A method named as an inherited one takes the class suffix.
    mute_method(&mut m, "OldThing").name = "GetRole".to_string();
    // An alias of SetState gets no function of its own.
    let mut old = mute_method(&mut m, "SetState").clone();
    old.name = "PutState".to_string();
    old.deprecated = true;
    old.alias_of = Some("SetState".to_string());
    // A trailing opaque input is passed as rest_count and rest.
    m.types.push(TypeDef {
        name: "Blobby".to_string(),
        kind: TypeKind::Opaque,
        deprecated: false,
        doc: None,
    });
    m.types.sort_by(|a, b| a.name.cmp(&b.name));
    let set = mute_method(&mut m, "SetState");
    set.inputs.push(Param {
        name: "Extra".to_string(),
        ty: TypeRef::Named("Blobby".to_string()),
    });
    let c = m.classes.iter_mut().find(|c| c.name == "OcaMute").unwrap();
    c.methods.push(old);
    let src = flat(&emit_controller(&m, false).unwrap());
    assert!(src.contains("pub fn get_role_mute(ono: u32)"), "{src}");
    assert!(src.contains("pub async fn get_role_mute(&self)"), "{src}");
    assert!(
        src.contains("Not `get_role`: that is `OcaRoot.GetRole` (method 1.5), inherited."),
        "{src}"
    );
    assert!(!src.contains("put_state"), "{src}");
    assert!(src.contains("pub fn set_state( ono: u32, state: anyway_control_model::OcaMuteState, rest_count: u8, rest: &[u8], ) -> Call<()> { Call::with_rest( ono, MethodId { level: 2, index: 2 }, &(state,), rest_count, rest, Params::decode_params, ) }"), "{src}");
    assert!(
        src.contains(
            "calls::oca_mute::set_state( ono, anyway_control_ocp1::Decode::decode(r)?, 1, r.rest(), )"
        ),
        "{src}"
    );
    assert!(!src.contains("Blobby"), "{src}");
}

#[test]
fn a_method_named_as_a_proxy_name_is_an_error() {
    let mut m = mini_model();
    mute_method(&mut m, "OldThing").name = "Caller".to_string();
    let errors = emit_controller(&m, false).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("OcaMute.Caller") && e.contains("caller")),
        "{errors:?}"
    );
}

/// On the real model: a reader for every property but the two whose type
/// holds an `OcaAnyValue`, and for every event.
#[test]
fn real_model_readers() {
    let Some(p) = real_model_for_test() else {
        return;
    };
    let ov = load_overrides(&manifest().join("overrides.toml")).unwrap();
    let m = resolve(&read_xmi(&p).unwrap(), &ov).unwrap();
    let src = emit_controller(&m, false).unwrap();
    let props = m
        .classes
        .iter()
        .flat_map(|c| &c.properties)
        .filter(|p| p.alias_of.is_none())
        .count();
    let readers = src.matches("changed(n, PropertyId {").count();
    assert_eq!((props, readers), (372, 370));
    assert!(!src.contains("fn volumes_changed("));
    assert!(!src.contains("fn streams_changed("));
    let events = m.classes.iter().flat_map(|c| &c.events).count();
    let event_readers = src.matches("event(n, ").count() + src.matches("raw_change(n)").count();
    assert_eq!(event_readers, events);
    // Every event with an owned reader has a typed description built on it.
    let owned = src.matches("event(n, ").count();
    let typed = src.matches(": TypedEvent<").count();
    assert_eq!(typed, owned);
    // And a subscribe method on its class's proxy, over any Subscriber.
    let subscribes = src.matches("pub async fn subscribe_").count();
    assert_eq!(subscribes, owned);
    assert!(
        flat(&src).contains("impl<C: Subscriber> crate::generated::OcaCounterNotifierProxy<C> {")
    );
    assert!(squash(&src).contains(
        "pubasyncfnsubscribe_counter_update(&self)->Result<C::Typed<anyway_control_model::OcaCounterUpdateEventData>,Error>"
    ));
    assert!(!src.contains("feature = \"tokio\""));
    assert!(!src.contains("crate::tcp::"));
    assert!(squash(&src).contains(
        "pubconstCOUNTER_UPDATE_EVENT:TypedEvent<anyway_control_model::OcaCounterUpdateEventData>=TypedEvent::new(&anyway_control_model::OCA_COUNTER_NOTIFIER,COUNTER_UPDATE,counter_update);"
    ));
}

/// A unique scratch directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("anyway-control-gen-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(s: &Scratch, extra: &[&str]) -> Output {
    let ov = s.0.join("overrides.toml");
    std::fs::write(&ov, "").unwrap();
    Command::new(BIN)
        .arg("--xmi")
        .arg(manifest().join("tests/fixtures/mini.xmi"))
        .arg("--overrides")
        .arg(&ov)
        .arg("--out")
        .arg(s.0.join("out"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn check_covers_the_controller_file() {
    let s = Scratch::new("controller");
    let dir = s.0.join("controller");
    let flag = ["--controller-out", dir.to_str().unwrap()];
    assert!(!dir.exists());
    let o = run(&s, &flag);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let text = std::fs::read_to_string(dir.join("generated.rs")).unwrap();
    assert_eq!(text, emit_controller(&mini_model(), false).unwrap());
    let mut check = flag.to_vec();
    check.push("--check");
    assert_eq!(run(&s, &check).status.code(), Some(0));
    std::fs::write(dir.join("generated.rs"), format!("{text} ")).unwrap();
    let o = run(&s, &check);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(3), "{err}");
    assert!(
        err.contains("stale:") && err.contains("controller"),
        "{err}"
    );
    std::fs::remove_file(dir.join("generated.rs")).unwrap();
    assert_eq!(run(&s, &check).status.code(), Some(3));
}
