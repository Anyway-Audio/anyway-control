// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Block search by role (3.17, 3.18, 3.20) on a small tree, driven
//! through `testing::Peer`.

use aes70_device::controls::{Gain, Mute};
use aes70_device::testing::Peer;
use aes70_device::{Block, Device, DeviceInfo, Limits};
use aes70_model::{
    oca_block, oca_worker, OcaActionObjectSearchResult, OcaActionObjectSearchResultFlags as Flags,
    OcaClassID, OcaStatus, OcaStringComparisonType as Cmp, OCA_BLOCK, OCA_GAIN, OCA_MUTE,
};

/// The root block holds "Ch 1" (4096: "Gain" 4097, "Mute" 4098), "Ch 2"
/// (4099: "Gain" 4100, "Mute" 4101) and "Main Gain" (4102).
fn device() -> Device {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    for channel in ["Ch 1", "Ch 2"] {
        let block = dev.add(root, channel, Block::new()).unwrap();
        dev.add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .unwrap();
        dev.add(block, "Mute", Mute::new("Mute", false)).unwrap();
    }
    let main = dev
        .add(root, "Main Gain", Gain::new("Main", -80.0..=12.0, 0.0))
        .unwrap();
    assert_eq!(main.ono(), 4102);
    dev
}

const ANY_CLASS: OcaClassID = OcaClassID(Vec::new());

fn class(fields: &[u16]) -> OcaClassID {
    OcaClassID(fields.to_vec())
}

/// 3.17 (or 3.18 when `recursive`) on block `ono`: the results.
/// `query` is the search name, comparison type, class filter and result
/// flags.
fn by_role(
    p: &mut Peer,
    dev: &mut Device,
    ono: u32,
    recursive: bool,
    query: (&str, Cmp, OcaClassID, Flags),
) -> Result<Vec<OcaActionObjectSearchResult>, OcaStatus> {
    let (name, cmp, class, flags) = query;
    let method = if recursive {
        oca_block::FIND_ACTION_OBJECTS_BY_ROLE_RECURSIVE
    } else {
        oca_block::FIND_ACTION_OBJECTS_BY_ROLE
    };
    p.call(dev, ono, method, &(name.to_string(), cmp, class, flags))
        .map(|(found,): (Vec<OcaActionObjectSearchResult>,)| found)
}

/// The object numbers of `found`.
fn onos(found: &[OcaActionObjectSearchResult]) -> Vec<u32> {
    found.iter().map(|r| r.identification.o_no).collect()
}

/// 3.17 or 3.18 on `ono` asking for object numbers only.
fn find(
    p: &mut Peer,
    dev: &mut Device,
    ono: u32,
    recursive: bool,
    name: &str,
    cmp: Cmp,
) -> Vec<u32> {
    onos(&by_role(p, dev, ono, recursive, (name, cmp, ANY_CLASS, Flags::ONo)).unwrap())
}

#[test]
fn by_role_compares_as_the_model_says() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let cases: [(&str, Cmp, &[u32]); 12] = [
        // Exact and case-sensitive by default.
        ("Main Gain", Cmp::Exact, &[4102]),
        ("main gain", Cmp::Exact, &[]),
        ("Gain", Cmp::Exact, &[]),
        ("main gain", Cmp::ExactCaseInsensitive, &[4102]),
        // Substring: the role starts with the key.
        ("Ch", Cmp::Substring, &[4096, 4099]),
        ("ch", Cmp::Substring, &[]),
        ("ch", Cmp::SubstringCaseInsensitive, &[4096, 4099]),
        ("Gain", Cmp::Substring, &[]),
        // Contains: the key anywhere in the role.
        ("Gain", Cmp::Contains, &[4102]),
        ("gain", Cmp::Contains, &[]),
        ("GAIN", Cmp::ContainsCaseInsensitive, &[4102]),
        ("", Cmp::Contains, &[4096, 4099, 4102]),
    ];
    for (name, cmp, want) in cases {
        assert_eq!(
            find(&mut p, &mut dev, 100, false, name, cmp),
            want,
            "{name:?} {cmp:?}"
        );
    }
    // Only the members of the block called.
    assert_eq!(
        find(&mut p, &mut dev, 4099, false, "Gain", Cmp::Exact),
        [4100]
    );
    // A gain is no block.
    assert_eq!(
        by_role(
            &mut p,
            &mut dev,
            4097,
            false,
            ("Gain", Cmp::Exact, ANY_CLASS, Flags::ONo)
        ),
        Err(OcaStatus::BadMethod)
    );
}

#[test]
fn by_role_recursive_searches_every_inner_block() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    assert_eq!(
        find(&mut p, &mut dev, 100, true, "Gain", Cmp::Exact),
        [4097, 4100]
    );
    assert_eq!(
        find(
            &mut p,
            &mut dev,
            100,
            true,
            "gain",
            Cmp::ContainsCaseInsensitive
        ),
        [4097, 4100, 4102]
    );
    // Depth first, each block before its members.
    assert_eq!(
        find(&mut p, &mut dev, 100, true, "", Cmp::Substring),
        [4096, 4097, 4098, 4099, 4100, 4101, 4102]
    );
    assert_eq!(
        find(&mut p, &mut dev, 4096, true, "Mute", Cmp::Exact),
        [4098]
    );
}

#[test]
fn class_filter_takes_the_class_and_its_subclasses() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let mut found = |class: OcaClassID| {
        onos(
            &by_role(
                &mut p,
                &mut dev,
                100,
                true,
                ("", Cmp::Contains, class, Flags::ONo),
            )
            .unwrap(),
        )
    };
    assert_eq!(found(class(OCA_GAIN.class_id)), [4097, 4100, 4102]);
    assert_eq!(found(class(OCA_MUTE.class_id)), [4098, 4101]);
    assert_eq!(found(class(OCA_BLOCK.class_id)), [4096, 4099]);
    // OcaWorker (1.1): every object here is one.
    assert_eq!(found(class(&[1, 1])).len(), 7);
    // OcaActuator (1.1.1): gains and mutes, not blocks.
    assert_eq!(found(class(&[1, 1, 1])), [4097, 4098, 4100, 4101, 4102]);
    assert_eq!(found(class(&[1, 2])), Vec::<u32>::new());
}

#[test]
fn result_flags_choose_the_fields() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let all = Flags::ONo
        .union(Flags::ClassIdentification)
        .union(Flags::ContainerPath)
        .union(Flags::Role)
        .union(Flags::Label);
    let found = by_role(
        &mut p,
        &mut dev,
        100,
        true,
        ("Gain", Cmp::Exact, ANY_CLASS, all),
    )
    .unwrap();
    assert_eq!(found.len(), 2);
    let r = &found[1];
    assert_eq!(r.identification.o_no, 4100);
    assert_eq!(
        r.identification.class_identification.class_id,
        class(OCA_GAIN.class_id)
    );
    assert_eq!(
        r.identification.class_identification.class_version,
        OCA_GAIN.version
    );
    assert_eq!(r.container_path, [4099]);
    assert_eq!(r.role, "Gain");
    // The block cannot read another object's label: always empty.
    assert_eq!(r.label, "");
    // An object right in the root block: its container path is empty.
    let main = by_role(
        &mut p,
        &mut dev,
        100,
        false,
        ("Main Gain", Cmp::Exact, ANY_CLASS, all),
    )
    .unwrap();
    assert_eq!(main[0].container_path, Vec::<u32>::new());

    // Fields not asked for are empty or zero.
    let role_only = by_role(
        &mut p,
        &mut dev,
        100,
        true,
        ("Gain", Cmp::Exact, ANY_CLASS, Flags::Role),
    )
    .unwrap();
    let r = &role_only[0];
    assert_eq!(r.role, "Gain");
    assert_eq!(r.identification.o_no, 0);
    assert_eq!(r.identification.class_identification.class_id, ANY_CLASS);
    assert_eq!(r.identification.class_identification.class_version, 0);
    assert!(r.container_path.is_empty());
}

#[test]
fn by_role_path() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let mut path = |ono: u32, roles: &[&str]| {
        let roles: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
        let (found,): (Vec<OcaActionObjectSearchResult>,) = p
            .call(
                &mut dev,
                ono,
                oca_block::FIND_ACTION_OBJECTS_BY_ROLE_PATH,
                &(roles, Flags::ONo.union(Flags::Role)),
            )
            .unwrap();
        onos(&found)
    };
    assert_eq!(path(100, &["Ch 2", "Mute"]), [4101]);
    assert_eq!(path(100, &["Main Gain"]), [4102]);
    assert_eq!(path(100, &["Ch 1"]), [4096]);
    // Relative to the block called.
    assert_eq!(path(4096, &["Gain"]), [4097]);
    // Exact and case-sensitive; no match, or an empty path, finds nothing.
    assert_eq!(path(100, &["ch 2", "Mute"]), Vec::<u32>::new());
    assert_eq!(path(100, &["Ch 2", "Nope"]), Vec::<u32>::new());
    assert_eq!(path(100, &["Ch 2", "Mute", "Deeper"]), Vec::<u32>::new());
    assert_eq!(path(100, &[]), Vec::<u32>::new());
}

#[test]
fn more_results_than_a_list_carries_is_buffer_overflow() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    for _ in 0..=u16::MAX {
        dev.add(root, "x", Block::new()).unwrap();
    }
    let mut p = Peer::connect(&mut dev);
    for recursive in [false, true] {
        let r = by_role(
            &mut p,
            &mut dev,
            100,
            recursive,
            ("x", Cmp::Exact, ANY_CLASS, Flags::ONo),
        );
        assert_eq!(r, Err(OcaStatus::BufferOverflow), "recursive {recursive}");
    }
    let r: Result<(Vec<OcaActionObjectSearchResult>,), OcaStatus> = p.call(
        &mut dev,
        100,
        oca_block::FIND_ACTION_OBJECTS_BY_ROLE_PATH,
        &(vec!["x".to_string()], Flags::ONo),
    );
    assert_eq!(r, Err(OcaStatus::BufferOverflow));
}

#[test]
fn block_with_label() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let ch = dev
        .add(dev.root(), "Ch 1", Block::with_label("Input 1"))
        .unwrap();
    let long = dev
        .add(dev.root(), "Long", Block::with_label("x".repeat(70_000)))
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    let (label,): (String,) = p
        .call(&mut dev, ch.ono(), oca_worker::GET_LABEL, &())
        .unwrap();
    assert_eq!(label, "Input 1");
    let (label,): (String,) = p
        .call(&mut dev, long.ono(), oca_worker::GET_LABEL, &())
        .unwrap();
    assert_eq!(label.len(), 255);
    let (label,): (String,) = p.call(&mut dev, 100, oca_worker::GET_LABEL, &()).unwrap();
    assert_eq!(label, "");
}

#[test]
fn unknown_comparison_type_is_parameter_error() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let r: Result<(Vec<OcaActionObjectSearchResult>,), OcaStatus> = p.call(
        &mut dev,
        100,
        oca_block::FIND_ACTION_OBJECTS_BY_ROLE,
        &("Gain".to_string(), 6u8, ANY_CLASS, Flags::ONo),
    );
    assert_eq!(r, Err(OcaStatus::ParameterError));
}

#[test]
fn block_search_rules_are_provisional() {
    let p = aes70_device::PROVISIONAL;
    for needle in [
        "class filter",
        "ResultFlags",
        "label",
        "container path",
        "empty role path",
        "case-insensitive",
        "65535 results",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}

/// Adding a member to a block raises the block's `ActionObjects` (3.2)
/// changed, the value its new member list, for the sessions subscribed to
/// the block's event 1.1.
#[test]
fn adding_a_member_announces_the_new_member_list() {
    use aes70_model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
        OcaObjectIdentification, PropertyId,
    };
    use aes70_ocp1::{decode_pdu, Pdu, PropertyChangedRaw};
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let gain = dev
        .add(ch1, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    let event = OcaEvent {
        emitter_o_no: ch1.ono(),
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = p
        .call(
            &mut dev,
            aes70_model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
    let trim = dev
        .add(ch1, "Trim", Gain::new("Trim", -12.0..=12.0, 0.0))
        .unwrap();
    // An object added to another block is not announced on this one.
    dev.add(root, "Other", Mute::new("Other", false)).unwrap();
    p.poll(&mut dev);
    let notes = p.take_notifications();
    assert_eq!(notes.len(), 1);
    let Pdu::Notifications2(ns) = decode_pdu(&notes[0]).unwrap().pdu else {
        panic!("a new-style notification");
    };
    assert_eq!(ns[0].emitter, ch1.ono());
    let raw = PropertyChangedRaw::parse(ns[0].data).unwrap();
    assert_eq!(raw.property, PropertyId { level: 3, index: 2 });
    assert_eq!(raw.change_type, 1, "CurrentChanged");
    let list: Vec<OcaObjectIdentification> = raw.value_as().unwrap();
    let onos: Vec<u32> = list.iter().map(|m| m.o_no).collect();
    assert_eq!(onos, [gain.ono(), trim.ono()]);
    assert_eq!(
        list[1].class_identification.class_id,
        OcaClassID::from(OCA_GAIN.class_id)
    );
}

/// A block with more members than a list carries announces nothing when
/// one more is added; the change counts as a dropped event.
///
/// What this proves: nothing is sent and the drop is counted. What it does
/// not prove: that the guard in `members_changed` skips building the list.
/// Without the guard the 65536-entry list would be built, fail to encode
/// (its count passes u16) and be counted as dropped all the same, so this
/// test passes either way; the guard only saves that work.
#[test]
fn member_list_too_long_to_announce_is_dropped() {
    use aes70_model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
    };
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let big = dev.add(root, "Big", Block::new()).unwrap();
    for _ in 0..u16::MAX {
        dev.add(big, "m", Mute::new("", false)).unwrap();
    }
    let mut p = Peer::connect(&mut dev);
    let event = OcaEvent {
        emitter_o_no: big.ono(),
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = p
        .call(
            &mut dev,
            aes70_model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
    let before = dev.dropped_events();
    // 65535 members: the last still fits a list and is announced.
    // One more does not.
    dev.add(big, "m", Mute::new("", false)).unwrap();
    p.poll(&mut dev);
    assert!(p.take_notifications().is_empty());
    assert_eq!(dev.dropped_events(), before + 1);
}
