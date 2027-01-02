// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The register: `numbers.json` equals the constants, the classes' members
//! are the register's, and the README lists every Provisional rule.

use anyway_control_device::model::{ClassInfo, OCA_AGENT};
use anyway_control_face::numbers::{
    self, class_index, device_members, engine_members, routes_members,
};
use anyway_control_face::{ANYWAY_DEVICE, ANYWAY_ENGINE, ANYWAY_ROUTES};

#[test]
fn numbers_json_equals_the_constants() {
    let made = numbers::numbers_json();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/numbers.json");
    if std::env::var_os("ANYWAY_WRITE_NUMBERS").is_some() {
        std::fs::write(path, &made).unwrap();
    }
    let kept = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    assert_eq!(
        kept, made,
        "numbers.json differs from numbers.rs: run with ANYWAY_WRITE_NUMBERS=1 to write it"
    );
}

fn members_of(class: &ClassInfo) -> [Vec<(&'static str, (u16, u16))>; 3] {
    [
        class
            .methods
            .iter()
            .map(|m| (m.name, (m.id.level, m.id.index)))
            .collect(),
        class
            .properties
            .iter()
            .map(|p| (p.name, (p.id.level, p.id.index)))
            .collect(),
        class
            .events
            .iter()
            .map(|e| (e.name, (e.id.level, e.id.index)))
            .collect(),
    ]
}

#[test]
fn the_classes_have_the_registers_members_ids_and_versions() {
    for (class, members, index, version) in [
        (
            &ANYWAY_DEVICE,
            device_members(),
            class_index::DEVICE,
            numbers::DEVICE_CLASS_VERSION,
        ),
        (
            &ANYWAY_ENGINE,
            engine_members(),
            class_index::ENGINE,
            numbers::ENGINE_CLASS_VERSION,
        ),
        (
            &ANYWAY_ROUTES,
            routes_members(),
            class_index::ROUTES,
            numbers::ROUTES_CLASS_VERSION,
        ),
    ] {
        let got = members_of(class);
        for k in 0..3 {
            assert_eq!(got[k], members[k].to_vec(), "{}", class.name);
        }
        assert_eq!(class.class_id, &numbers::class_id(index));
        assert_eq!(class.version, version);
        assert!(class.is_a(&OCA_AGENT));
        assert!(class.class_id.starts_with(OCA_AGENT.class_id));
        assert_eq!(numbers::OCA_AGENT_CLASS_ID, OCA_AGENT.class_id);
    }
    assert_eq!(
        numbers::class_id(class_index::DEVICE),
        [1, 2, 0xFFFF, 0x00, 0x0000, 2]
    );
}

#[test]
fn a_withdrawn_or_reserved_index_is_not_reused() {
    let taken = [
        class_index::ROUTE_SUBSCRIPTIONS_WITHDRAWN,
        class_index::DEVICE,
        class_index::ENGINE,
        class_index::RESERVED_CARD,
        class_index::RESERVED_HUB,
        class_index::SECURITY,
        class_index::ROUTES,
    ];
    for (i, a) in taken.iter().enumerate() {
        for b in &taken[i + 1..] {
            assert_ne!(a, b);
        }
        assert!(*a < class_index::TESTING_FIRST);
    }
}

#[test]
fn every_member_number_is_used_once() {
    for members in [device_members(), engine_members(), routes_members()] {
        for list in members {
            for (i, a) in list.iter().enumerate() {
                for b in &list[i + 1..] {
                    assert_ne!(a.1, b.1, "{} and {}", a.0, b.0);
                    assert_ne!(a.0, b.0);
                }
            }
        }
    }
}

/// The bullets of the README's "Provisional rules" section.
fn readme_rules() -> Vec<&'static str> {
    let readme = include_str!("../README.md");
    let (_, section) = readme
        .split_once("\n## Provisional rules\n")
        .expect("a Provisional rules section");
    let section = section.split("\n## ").next().unwrap_or(section);
    section
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .collect()
}

#[test]
fn the_readme_lists_every_provisional_rule() {
    assert_eq!(readme_rules(), anyway_control_face::PROVISIONAL);
}

#[test]
fn numbers_md_names_every_group_of_the_register() {
    let md = include_str!("../NUMBERS.md");
    for key in [
        "class_index",
        "caps",
        "st",
        "fine",
        "flags",
        "send_fine",
        "send_flags",
        "error_halt",
        "device_state",
        "time_source",
        "source_kind",
        "via",
        "access_role",
        "clock_known",
        "clock_role",
        "latency_kind",
        "dante_line",
        "dante_line_flags",
        "dante_source",
        "dante_receiver",
        "dante_carrier",
        "dante_engine_kind",
        "dante_rank",
        "dante_fit",
        "dante_document",
        "detail_kind",
        "take_result",
        "source_match",
        "set_flags",
        "set_line",
        "place_state",
        "check_result",
        "alert",
        "check",
        "check_max_age",
        "limits",
    ] {
        assert!(md.contains(&format!("`{key}`")), "NUMBERS.md lacks `{key}`");
    }
    assert!(md.contains(numbers::NMOS_NAMESPACE));
    assert!(md.contains(numbers::HARDWARE_AID_NAMESPACE));
}

#[test]
fn the_faces_device_ids_are_nmoss() {
    use anyway_control_face::id;
    use anyway_control_nmos::{IdScheme, Uuid};
    for mac in [[0u8; 6], [0x02, 0x11, 0x22, 0x33, 0x44, 0x55], [0xff; 6]] {
        let aid = id::device_id_from_eui48(mac);
        assert_eq!(aid, Uuid::device_id_from_eui48(mac));
        assert_eq!(
            &id::nmos_node_id(&aid),
            IdScheme::from_device_id(aid).node().as_bytes()
        );
    }
    assert_eq!(
        id::EUI48_NAMESPACE,
        *anyway_control_nmos::EUI48_NAMESPACE.as_bytes()
    );
    assert_eq!(
        id::DEVICE_ID_NAMESPACE,
        *anyway_control_nmos::DEVICE_ID_NAMESPACE.as_bytes()
    );
}

#[test]
fn receiver_flags_are_single_bits_each_once_and_the_register_names_them() {
    use anyway_control_face::numbers::flags;
    let all = [
        flags::UNIT_REPLACED,
        flags::RENAMED,
        flags::CLOCK_HOLDOVER,
        flags::CLOCK_CHANGED,
        flags::STREAM_CLOCK,
        flags::SECOND_PATH_NOT_PLAYED,
        flags::NAME_CONFLICT,
        flags::FIRST_PATH_DOWN,
        flags::SECOND_PATH_DOWN,
        flags::RESYNCING,
        flags::CHANNELS_MISSING,
    ];
    assert!(all.iter().all(|f| f.count_ones() == 1));
    assert_eq!(
        all.iter().fold(0, |a, f| a | f).count_ones(),
        11,
        "each once"
    );
    assert_eq!(flags::CHANNELS_MISSING, 1024);
    assert!(numbers::numbers_json().contains("\"channels_missing\": 1024"));
}

/// A controller asks from these on: each is the version that brought the
/// member, today the newest one, and NUMBERS.md says the same versions.
#[test]
fn what_a_controller_asks_from_is_the_version_that_has_it() {
    use anyway_control_face::request::since;
    use numbers::{DEVICE_CLASS_VERSION, ENGINE_CLASS_VERSION, ROUTES_CLASS_VERSION};
    assert_eq!(since::DEVICE_DETAILS, DEVICE_CLASS_VERSION);
    assert_eq!(since::ENGINE, ENGINE_CLASS_VERSION);
    assert_eq!(since::ROUTES, ROUTES_CLASS_VERSION);
    let text = include_str!("../NUMBERS.md").replace('\n', " ");
    let said = format!(
        "Class version {DEVICE_CLASS_VERSION} for AnywayDevice, {ENGINE_CLASS_VERSION} for \
         AnywayEngine, {ROUTES_CLASS_VERSION} for AnywayRoutes"
    );
    assert!(text.contains(&said), "NUMBERS.md does not say: {said}");
}
