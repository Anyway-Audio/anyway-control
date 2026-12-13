// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_gen::xmi::{read_xmi, real_model_for_test, Direction};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn mini_reads() {
    let m = read_xmi(&fixture("mini.xmi")).unwrap();
    let mute = m.elements.iter().find(|e| e.name == "OcaMute").unwrap();
    assert_eq!(mute.stereotype.as_deref(), Some("controlClass"));
    assert_eq!(mute.parent.as_deref(), Some("OcaRoot"));
    assert_eq!(mute.class_id_tags, ["1.2"]);
    assert_eq!(mute.package_path, ["Mini", "Control Classes"]);
    let set = mute
        .operations
        .iter()
        .find(|o| o.name == "SetState")
        .unwrap();
    assert_eq!(set.style.as_deref(), Some("02m02 ")); // raw, untrimmed
    assert_eq!(
        set.params
            .iter()
            .filter(|p| p.direction == Direction::In)
            .count(),
        1
    );
    assert!(set.params.iter().any(|p| p.direction == Direction::Return));
    let old = mute
        .operations
        .iter()
        .find(|o| o.name == "OldThing")
        .unwrap();
    assert_eq!(old.style.as_deref(), Some("02m03 d:3"));
    let root = m.elements.iter().find(|e| e.name == "OcaRoot").unwrap();
    assert!(root.is_abstract);
    assert_eq!(root.parent, None);
    let db = m.elements.iter().find(|e| e.name == "OcaDB").unwrap();
    assert_eq!(db.parent.as_deref(), Some("OcaFloat32"));
    assert!(db.parent_args.is_empty());
    let list = m.elements.iter().find(|e| e.name == "OcaDBList").unwrap();
    assert_eq!(list.parent.as_deref(), Some("OcaList"));
    assert_eq!(list.parent_args, [("DT".to_string(), "OcaDB".to_string())]);
    let pair = m.elements.iter().find(|e| e.name == "OcaPair").unwrap();
    assert_eq!(
        pair.attributes[1].type_str.as_deref(),
        Some("OcaList<OcaDB>")
    );
    assert_eq!(pair.attributes[1].style.as_deref(), Some("2"));
    let state = m
        .elements
        .iter()
        .find(|e| e.name == "OcaMuteState")
        .unwrap();
    assert_eq!(state.attributes[0].initial.as_deref(), Some("1"));
}

#[test]
fn windows_1252_is_decoded() {
    let m = read_xmi(&fixture("mini.xmi")).unwrap();
    let state = m
        .elements
        .iter()
        .find(|e| e.name == "OcaMuteState")
        .unwrap();
    assert!(state.doc.as_deref().unwrap().contains("Caf\u{e9}"));
}

#[test]
fn missing_file_is_an_error_with_path() {
    let e = read_xmi(Path::new("/nonexistent/x.xmi")).unwrap_err();
    assert!(e.to_string().contains("/nonexistent/x.xmi"));
}

#[test]
fn unnamed_class_element_is_reported_by_idref() {
    let text = std::fs::read(fixture("mini.xmi")).unwrap();
    let needle = b" name=\"OcaDB\" scope=\"public\">";
    let at = text
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    let mut broken = text[..at].to_vec();
    broken.extend_from_slice(b" scope=\"public\">");
    broken.extend_from_slice(&text[at + needle.len()..]);
    let dir = std::env::temp_dir().join(format!("aes70-gen-unnamed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("unnamed.xmi");
    std::fs::write(&path, broken).unwrap();
    let err = read_xmi(&path).unwrap_err().to_string();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(err.contains("without a name"), "{err}");
    assert!(
        err.contains("EAID_00000007_0000_4000_8000_000000000000"),
        "{err}"
    );
}

#[test]
fn real_model_counts() {
    let Some(p) = real_model_for_test() else {
        return;
    };
    let m = read_xmi(&p).unwrap();
    assert_eq!(m.elements.len(), 505);
    assert_eq!(
        m.elements
            .iter()
            .filter(|e| e.stereotype.as_deref() == Some("primitive"))
            .count(),
        25
    );
    assert_eq!(
        m.elements.iter().map(|e| e.operations.len()).sum::<usize>(),
        865
    );
    assert_eq!(
        m.elements
            .iter()
            .filter(|e| !e.class_id_tags.is_empty())
            .count(),
        131
    );
    let gain = m.elements.iter().find(|e| e.name == "OcaGain").unwrap();
    let get = gain
        .operations
        .iter()
        .find(|o| o.name == "GetGain")
        .unwrap();
    let outs: Vec<_> = get
        .params
        .iter()
        .filter(|p| p.direction == Direction::Out)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(outs, ["Gain", "minGain", "maxGain"]);
    let with_args: Vec<&str> = m
        .elements
        .iter()
        .filter(|e| !e.parent_args.is_empty())
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(with_args.len(), 5);
    let path = m.elements.iter().find(|e| e.name == "OcaONoPath").unwrap();
    assert_eq!(path.parent_args, [("DT".to_string(), "OcaONo".to_string())]);
}
