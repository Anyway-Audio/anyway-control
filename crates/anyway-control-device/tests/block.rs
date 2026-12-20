// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Block search by role (3.17, 3.18, 3.20) on a small tree, driven
//! through `testing::Peer`.

use anyway_control_device::controls::{Gain, Mute};
use anyway_control_device::testing::Peer;
use anyway_control_device::{Block, Device, DeviceInfo, Limits};
use anyway_control_model::{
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
    let mut dev = Device::new(DeviceInfo::default(), any_roles());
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

/// A comparison type the model's enum does not list does not decode: a
/// parameter in an invalid format, BadFormat (AES70-2-2024 Annex A,
/// OcaStatus).
#[test]
fn unknown_comparison_type_is_bad_format() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let r: Result<(Vec<OcaActionObjectSearchResult>,), OcaStatus> = p.call(
        &mut dev,
        100,
        oca_block::FIND_ACTION_OBJECTS_BY_ROLE,
        &("Gain".to_string(), 6u8, ANY_CLASS, Flags::ONo),
    );
    assert_eq!(r, Err(OcaStatus::BadFormat));
}

#[test]
fn block_search_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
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
    use anyway_control_model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
        OcaObjectIdentification, PropertyId,
    };
    use anyway_control_ocp1::{decode_pdu, Pdu, PropertyChangedRaw};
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
            anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER,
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
/// more are added; each announcement counts as one dropped event.
///
/// What this proves: nothing is sent and the drop is counted. What it does
/// not prove: that the guard in `members_changed` skips building the list.
/// Without the guard the 65536-entry list would be built, fail to encode
/// (its count passes u16) and be counted as dropped all the same, so this
/// test passes either way; the guard only saves that work.
#[test]
fn member_list_too_long_to_announce_is_dropped() {
    use anyway_control_model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
    };
    let mut dev = Device::new(DeviceInfo::default(), any_roles());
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
            anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
    let before = dev.dropped_events();
    // 65535 members: the last still fits a list and is announced.
    // More do not, and two adds between outputs are one dropped event.
    dev.add(big, "m", Mute::new("", false)).unwrap();
    dev.add(big, "m", Mute::new("", false)).unwrap();
    p.poll(&mut dev);
    assert!(p.take_notifications().is_empty());
    assert_eq!(dev.dropped_events(), before + 1);
}

/// Subscribes `p` to event 1.1 (PropertyChanged) of object `ono`.
fn watch(p: &mut Peer, dev: &mut Device, ono: u32) {
    use anyway_control_model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
    };
    let event = OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = p
        .call(
            dev,
            anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
}

/// What notification PDU `pdu` carries: (emitter, property, the member
/// list when the property is ActionObjects 3.2).
fn change(pdu: &[u8]) -> (u32, anyway_control_model::PropertyId, Option<Vec<u32>>) {
    use anyway_control_model::{OcaObjectIdentification, PropertyId};
    use anyway_control_ocp1::{decode_pdu, Pdu, PropertyChangedRaw};
    let Pdu::Notifications2(ns) = decode_pdu(pdu).unwrap().pdu else {
        panic!("a new-style notification");
    };
    assert_eq!(ns.len(), 1);
    let raw = PropertyChangedRaw::parse(ns[0].data).unwrap();
    let list = (raw.property == PropertyId { level: 3, index: 2 }).then(|| {
        let list: Vec<OcaObjectIdentification> = raw.value_as().unwrap();
        list.iter().map(|m| m.o_no).collect()
    });
    (ns[0].emitter, raw.property, list)
}

/// Many adds to a watched block between two outputs give one notification,
/// carrying the final list: linear bytes, not one whole list per add.
#[test]
fn many_adds_between_outputs_announce_the_members_once() {
    let mut dev = Device::new(DeviceInfo::default(), any_roles());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    watch(&mut p, &mut dev, ch1.ono());
    assert!(p.take_notifications().is_empty());
    let mut added = Vec::new();
    for _ in 0..10_000 {
        added.push(dev.add(ch1, "m", Mute::new("", false)).unwrap().ono());
    }
    p.poll(&mut dev);
    let notes = p.take_notifications();
    assert_eq!(notes.len(), 1);
    let (emitter, _, list) = change(&notes[0]);
    assert_eq!(emitter, ch1.ono());
    assert_eq!(list.unwrap(), added);
    // One identification is at most 32 bytes (ono, class ID, version).
    assert!(
        notes[0].len() < 10_000 * 32 + 100,
        "{} bytes",
        notes[0].len()
    );
    // Nothing more until the next change.
    p.poll(&mut dev);
    assert!(p.take_notifications().is_empty());
}

/// Each output carries the list as it was then: adds, an output, more
/// adds, an output give two notifications.
#[test]
fn adds_on_both_sides_of_an_output_announce_twice() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    watch(&mut p, &mut dev, ch1.ono());
    let a = dev.add(ch1, "a", Mute::new("", false)).unwrap().ono();
    let b = dev.add(ch1, "b", Mute::new("", false)).unwrap().ono();
    p.poll(&mut dev);
    let c = dev.add(ch1, "c", Mute::new("", false)).unwrap().ono();
    p.poll(&mut dev);
    let notes = p.take_notifications();
    let lists: Vec<Vec<u32>> = notes.iter().map(|n| change(n).2.unwrap()).collect();
    assert_eq!(lists, [vec![a, b], vec![a, b, c]]);
}

/// The member change is announced before anything else queued for the
/// session after it: here a notification from a newly added object.
#[test]
fn member_change_comes_before_what_follows_it() {
    use anyway_control_model::oca_gain;
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    watch(&mut p, &mut dev, ch1.ono());
    let gain = dev
        .add(ch1, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    // A command from the session goes after the pending member change.
    watch(&mut p, &mut dev, gain.ono());
    let back = p.take_notifications();
    assert_eq!(back.len(), 1);
    assert_eq!(change(&back[0]).2.unwrap(), [gain.ono()]);
    // A member added, then a change from a new object: the member list
    // first.
    let trim = dev
        .add(ch1, "Trim", Gain::new("Trim", -12.0..=12.0, 0.0))
        .unwrap();
    dev.with(gain, |g, cx| g.set(cx, -6.0)).unwrap();
    p.poll(&mut dev);
    let notes = p.take_notifications();
    assert_eq!(notes.len(), 2);
    assert_eq!(change(&notes[0]).2.unwrap(), [gain.ono(), trim.ono()]);
    let (emitter, property, _) = change(&notes[1]);
    assert_eq!(emitter, gain.ono());
    assert_eq!(property, oca_gain::PROP_GAIN);
}

/// Adds to a block nobody watches leave nothing to announce: a session
/// that subscribes afterwards is told nothing of them, and nothing counts
/// as dropped.
#[test]
fn unwatched_adds_announce_nothing_later() {
    let mut dev = Device::new(DeviceInfo::default(), any_roles());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    for _ in 0..10_000 {
        dev.add(ch1, "m", Mute::new("", false)).unwrap();
    }
    watch(&mut p, &mut dev, ch1.ono());
    p.poll(&mut dev);
    assert!(p.take_notifications().is_empty());
    assert_eq!(dev.dropped_events(), 0);
}

/// A command from a session goes on the wire after a member change made
/// before it: notification first, then the response.
#[test]
fn member_change_goes_before_a_later_response() {
    use anyway_control_ocp1::{encode_pdu, Command, Framer, Pdu};
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    watch(&mut p, &mut dev, ch1.ono());
    dev.add(ch1, "a", Mute::new("", false)).unwrap();
    let mut buf = Vec::new();
    let command =
        Command::with_params(77, ch1.ono(), oca_block::GET_ACTION_OBJECTS, &(), &mut buf).unwrap();
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages: vec![command],
        },
        &mut pdu,
    )
    .unwrap();
    dev.receive(p.session(), &pdu, 0);
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    let mut framer = Framer::new(1 << 20);
    framer.push(&out);
    let mut kinds = Vec::new();
    while let Some(pdu) = framer.next_pdu().unwrap() {
        kinds.push(pdu[7]);
    }
    // 5: notifications (new style), 3: responses.
    assert_eq!(kinds, [5, 3]);
}

/// A keep-alive tick announces pending member changes before it queues a
/// keep-alive; the announcement counts as traffic, so no keep-alive is due.
#[test]
fn member_change_goes_before_a_keep_alive() {
    use anyway_control_ocp1::{Framer, KeepAlive};
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    watch(&mut p, &mut dev, ch1.ono());
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    dev.add(ch1, "a", Mute::new("", false)).unwrap();
    dev.handle_timeout(1000);
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    let mut framer = Framer::new(1 << 20);
    framer.push(&out);
    let mut kinds = Vec::new();
    while let Some(pdu) = framer.next_pdu().unwrap() {
        kinds.push(pdu[7]);
    }
    // 5: notifications (new style); no 4 (keep-alive).
    assert_eq!(kinds, [5]);
}

/// A session leaving while a member change is pending: the other
/// subscriber is still told once; when the last one leaves, nothing is
/// built and nothing counts as dropped.
#[test]
fn member_change_pending_when_a_session_leaves() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ch1 = dev.add(root, "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let mut q = Peer::connect(&mut dev);
    watch(&mut p, &mut dev, ch1.ono());
    watch(&mut q, &mut dev, ch1.ono());
    p.take_notifications();
    let a = dev.add(ch1, "a", Mute::new("", false)).unwrap().ono();
    dev.disconnect(q.session());
    p.poll(&mut dev);
    let notes = p.take_notifications();
    assert_eq!(notes.len(), 1);
    assert_eq!(change(&notes[0]).2.unwrap(), [a]);
    dev.add(ch1, "b", Mute::new("", false)).unwrap();
    dev.disconnect(p.session());
    assert_eq!(dev.dropped_events(), 0);
}

/// Limits that let block members share a role (`Limits::unique_roles`
/// off), for trees of many like members.
fn any_roles() -> Limits {
    let mut l = Limits::default();
    l.unique_roles = false;
    l
}
