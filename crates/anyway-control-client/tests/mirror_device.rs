// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The live mirror against a real device: sync, watch, the feed and the tree.

#![allow(deprecated)]

mod support;

use anyway_control_client::mirror::{Change, MirrorLimits, MirrorState, ValueState};
use anyway_control_client::role_path::RolePathError;
use anyway_control_client::{Identity, Limits};
use anyway_control_device::controls::{Gain, Mute};
use anyway_control_device::{Block, Device, DeviceInfo};
use anyway_control_model::{
    oca_agent, oca_gain, oca_level_sensor, oca_worker, MethodId, PropertyId,
};
use anyway_control_ocp1::Value;
use support::mirror::{amp, Rig, GET_ROLE, OWN_SUBSCRIPTIONS, SUBSCRIPTION_MANAGER};

#[test]
fn sync_builds_the_tree() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let m = &rig.mirror;
    assert_eq!(m.state(), MirrorState::Live);
    assert_eq!(
        *m.identity(),
        Identity {
            name: "Virtual Amp".into(),
            model: "Virtual Amp".into(),
            manufacturer: "Anyway Audio".into(),
            serial: "0001".into(),
            version: "1.0".into(),
        }
    );
    assert_eq!(m.find("Ch 1/Gain"), Ok(ch[0].gain.ono()));
    assert_eq!(m.find("Ch 2/Level"), Ok(ch[1].level.ono()));
    assert_eq!(m.find("Ch 3/Gain"), Err(RolePathError::NotFound));
    let root = m.root().unwrap();
    assert_eq!(
        root.members.as_deref(),
        Some(&[ch[0].block.ono(), ch[1].block.ono()][..])
    );
    let gain = m.object(ch[0].gain.ono()).unwrap();
    assert_eq!(gain.class.name, "OcaGain");
    assert!(gain.exact_class);
    assert_eq!(gain.role.as_deref(), Some("Gain"));
    assert_eq!(gain.owner, Some(ch[0].block.ono()));
    assert_eq!(gain.members, None);
    // The managers, in the mirror as objects named by the device manager.
    assert!(m.managers().contains(&1) && m.managers().contains(&SUBSCRIPTION_MANAGER));
    assert_eq!(m.object(1).unwrap().role.as_deref(), Some("DeviceManager"));
    // Root, two blocks, six controls, two managers.
    assert_eq!(m.objects().count(), 11);
    assert!(!m.truncated());
    // Every block holds a subscription; no other object does.
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        3 + OWN_SUBSCRIPTIONS
    );
    let changes = rig.changes();
    assert_eq!(changes[0], Change::State(MirrorState::Syncing));
    let live = changes
        .iter()
        .position(|c| *c == Change::State(MirrorState::Live))
        .expect("Live");
    assert!(changes[..live].contains(&Change::Identity));
    // After Live only the labels, read last, each a change to its object:
    // the root, two blocks and six controls (not the managers).
    let after = &changes[live + 1..];
    assert_eq!(after.len(), 9, "{changes:?}");
    assert!(
        after.iter().all(|c| matches!(c, Change::Object(_))),
        "{changes:?}"
    );
}

#[test]
fn unwatched_values_are_not_read() {
    let (dev, ch) = amp();
    let rig = Rig::live(dev, MirrorLimits::default());
    let gain = ch[0].gain.ono();
    let entry = rig.mirror.object(gain).unwrap();
    assert!(!entry.watched);
    // No property entries until watched (ruling R28); the class still lists
    // what could be watched.
    assert!(entry.properties.is_empty());
    assert!(entry.property(oca_gain::PROP_GAIN).is_none());
    assert!(entry.class.property(oca_gain::PROP_GAIN).is_some());
    let to_gain: Vec<MethodId> = rig
        .sent
        .iter()
        .filter(|(t, _)| *t == gain)
        .map(|&(_, m)| m)
        .collect();
    assert_eq!(to_gain, [GET_ROLE, oca_worker::GET_LABEL]);
}

/// Each object's label is read in the same pass as its role; the managers,
/// whose classes have no label, are not asked. Labels do not take part in
/// role paths.
#[test]
fn labels_are_read_with_roles() {
    let mut dev = Device::new(
        support::mirror::amp_info(),
        anyway_control_device::Limits::default(),
    );
    let root = dev.root();
    let block = dev.add(root, "Ch 1", Block::with_label("Vocals")).unwrap();
    let gain = dev
        .add(block, "Gain", Gain::new("Lead", -80.0..=12.0, 0.0))
        .unwrap();
    let rig = Rig::live(dev, MirrorLimits::default());
    let m = &rig.mirror;
    assert_eq!(m.state(), MirrorState::Live);
    assert_eq!(m.object(gain.ono()).unwrap().label.as_deref(), Some("Lead"));
    assert_eq!(
        m.object(block.ono()).unwrap().label.as_deref(),
        Some("Vocals")
    );
    assert_eq!(m.root().unwrap().label.as_deref(), Some(""));
    assert_eq!(m.object(1).unwrap().label, None);
    assert_eq!(m.find("Ch 1/Gain"), Ok(gain.ono()));
    assert_eq!(m.find("Vocals/Lead"), Err(RolePathError::NotFound));
    assert_eq!(m.role_paths()[&gain.ono()], "Ch 1/Gain");
    let to_gain: Vec<MethodId> = rig
        .sent
        .iter()
        .filter(|(t, _)| *t == gain.ono())
        .map(|&(_, m)| m)
        .collect();
    assert_eq!(to_gain, [GET_ROLE, oca_worker::GET_LABEL]);
    let asked_a_manager = rig.sent.iter().any(|&(t, method)| {
        m.managers().contains(&t)
            && (method == oca_worker::GET_LABEL || method == oca_agent::GET_LABEL)
    });
    assert!(!asked_a_manager);
    assert!(!m.truncated());
}

/// With `read_labels` off no label is asked of any object and every
/// label stays `None`: `Live` is the last change. A watched object's
/// label property is still read and followed as a property; the entry's
/// label does not follow it.
#[test]
fn labels_off_sends_no_label_command() {
    assert!(MirrorLimits::default().read_labels);
    let (dev, ch) = amp();
    let mut limits = MirrorLimits::default();
    limits.read_labels = false;
    let mut rig = Rig::live(dev, limits);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    let asked = rig
        .sent
        .iter()
        .any(|&(_, method)| method == oca_worker::GET_LABEL || method == oca_agent::GET_LABEL);
    assert!(!asked, "{:?}", rig.sent);
    assert!(rig.mirror.objects().all(|e| e.label.is_none()));
    let changes = rig.changes();
    assert_eq!(
        changes.last(),
        Some(&Change::State(MirrorState::Live)),
        "{changes:?}"
    );
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    rig.set(gain, oca_worker::PROP_LABEL, Value::String("Lead".into()))
        .unwrap();
    rig.pump();
    assert_eq!(
        rig.state(gain, oca_worker::PROP_LABEL),
        ValueState::Current(Value::String("Lead".into()))
    );
    assert_eq!(rig.mirror.object(gain).unwrap().label, None);
}

/// A label changed on the device while the object is watched comes in by
/// its notification: the entry's label follows, with `Change::Object`.
#[test]
fn a_watched_label_is_kept_fresh() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let gain = ch[0].gain.ono();
    assert_eq!(
        rig.mirror.object(gain).unwrap().label.as_deref(),
        Some("Gain")
    );
    rig.watch(gain);
    rig.changes();
    rig.set(gain, oca_worker::PROP_LABEL, Value::String("Lead".into()))
        .unwrap();
    rig.pump();
    let entry = rig.mirror.object(gain).unwrap();
    assert_eq!(entry.label.as_deref(), Some("Lead"));
    assert_eq!(entry.role.as_deref(), Some("Gain"));
    assert!(rig.changes().contains(&Change::Object(gain)));
    assert_eq!(rig.mirror.find("Ch 1/Gain"), Ok(gain));
}

#[test]
fn watch_reads_and_follows() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    let entry = rig.mirror.object(gain).unwrap();
    assert!(entry.watched);
    let p = entry.property(oca_gain::PROP_GAIN).unwrap();
    assert_eq!(p.state, ValueState::Current(Value::F32(0.0)));
    assert_eq!(p.min, Some(Value::F32(-80.0)));
    assert_eq!(p.max, Some(Value::F32(12.0)));
    // The role, read with GetRole, is a property too.
    assert_eq!(
        rig.state(gain, PropertyId { level: 1, index: 5 }),
        ValueState::Current(Value::String("Gain".into()))
    );
    let changes = rig.changes();
    assert!(changes.contains(&Change::Property {
        ono: gain,
        id: oca_gain::PROP_GAIN
    }));
    let g = ch[0].gain;
    rig.link.dev.with(g, |g, cx| g.set(cx, -6.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: gain,
            id: oca_gain::PROP_GAIN
        }]
    );
    let p = rig
        .mirror
        .object(gain)
        .unwrap()
        .property(oca_gain::PROP_GAIN)
        .unwrap();
    assert_eq!(p.state, ValueState::Current(Value::F32(-6.0)));
    assert_eq!(p.min, Some(Value::F32(-80.0)), "the limits stay");
}

#[test]
fn unwatch_unsubscribes_and_forgets() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let held = rig.link.dev.subscriptions_held(rig.link.session);
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held + 1);
    rig.mirror.unwatch(&mut rig.link.conn, gain, rig.link.now);
    rig.pump();
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held);
    let entry = rig.mirror.object(gain).unwrap();
    assert!(!entry.watched);
    // Its property entries, values and limits, are dropped.
    assert!(entry.properties.is_empty());
    rig.changes();
    rig.link
        .dev
        .with(ch[0].gain, |g, cx| g.set(cx, -3.0))
        .unwrap();
    rig.pump();
    assert_eq!(rig.changes(), []);
    // A block keeps its subscription when unwatched.
    let block = ch[0].block.ono();
    rig.watch(block);
    rig.mirror.unwatch(&mut rig.link.conn, block, rig.link.now);
    rig.pump();
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held);
}

#[test]
fn watch_before_live_is_carried_out() {
    let (dev, ch) = amp();
    let gain = ch[0].gain.ono();
    let mut rig = Rig::new(dev, MirrorLimits::default());
    // Before the start, and while syncing.
    rig.mirror.watch(&mut rig.link.conn, gain, 0);
    rig.start();
    rig.mirror.watch(&mut rig.link.conn, ch[1].gain.ono(), 0);
    assert_eq!(rig.mirror.state(), MirrorState::Syncing);
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    for g in [gain, ch[1].gain.ono()] {
        assert!(rig.mirror.object(g).unwrap().watched);
        assert_eq!(
            rig.state(g, oca_gain::PROP_GAIN),
            ValueState::Current(Value::F32(0.0))
        );
    }
}

#[test]
fn meter_flood_merges() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let level = ch[0].level.ono();
    rig.watch(level);
    rig.changes();
    let mut last = 0.0;
    for i in 0..6000 {
        last = -100.0 + i as f32 * 0.01;
        rig.link
            .dev
            .with(ch[0].level, |l, cx| l.set_reading(cx, last));
        rig.pump();
    }
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: level,
            id: oca_level_sensor::PROP_READING
        }]
    );
    assert_eq!(
        rig.state(level, oca_level_sensor::PROP_READING),
        ValueState::Current(Value::F32(last))
    );
}

#[test]
fn feed_overflow_is_reported_once() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let mut gains = Vec::new();
    for i in 0..20 {
        let g = dev
            .add(
                dev.root(),
                &format!("G{i}"),
                Gain::new("", -80.0..=12.0, 0.0),
            )
            .unwrap();
        gains.push(g);
    }
    let mut limits = MirrorLimits::default();
    limits.max_changes = 30;
    let mut rig = Rig::live(dev, limits);
    rig.changes();
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    assert!(rig.mirror.objects().all(|o| o.watched));
    let changes = rig.changes();
    let overflows = changes.iter().filter(|c| **c == Change::Overflow).count();
    assert_eq!(overflows, 1, "{changes:?}");
    // Each gain and manager becomes followed (22, all kept: they are not
    // property changes); the property changes fill the rest of the 30.
    let objects = changes
        .iter()
        .filter(|c| matches!(c, Change::Object(_)))
        .count();
    assert_eq!(objects, 22);
    let properties = changes
        .iter()
        .filter(|c| matches!(c, Change::Property { .. }))
        .count();
    assert!(properties > 0, "the changes queued first are kept");
    assert!(changes.len() <= 2 * 30 + 1, "{}", changes.len());
    assert!(
        changes[..30].iter().all(|c| *c != Change::Overflow),
        "Overflow only past max_changes"
    );
    // Drained, the feed takes changes again.
    rig.link.dev.with(gains[7], |g, cx| g.set(cx, 1.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: gains[7].ono(),
            id: oca_gain::PROP_GAIN
        }]
    );
}

#[test]
fn object_added_at_runtime_appears() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    let trim = rig
        .link
        .dev
        .add(ch[0].block, "Trim", Gain::new("Trim", -12.0..=12.0, 0.0))
        .unwrap()
        .ono();
    rig.pump();
    // Its label is read after, and arrives as a change to the object.
    assert_eq!(
        rig.changes(),
        [Change::ObjectAdded(trim), Change::Object(trim)]
    );
    let entry = rig.mirror.object(trim).unwrap();
    assert_eq!(entry.role.as_deref(), Some("Trim"));
    assert_eq!(entry.label.as_deref(), Some("Trim"));
    assert!(!entry.followed, "neither a block nor watched");
    assert!(rig.mirror.object(ch[0].block.ono()).unwrap().followed);
    assert_eq!(entry.owner, Some(ch[0].block.ono()));
    assert_eq!(rig.mirror.find("Ch 1/Trim"), Ok(trim));
    let members = rig
        .mirror
        .object(ch[0].block.ono())
        .unwrap()
        .members
        .clone();
    assert_eq!(members.unwrap().last(), Some(&trim));
    // A new block is followed too.
    let inner = rig
        .link
        .dev
        .add(ch[1].block, "Inner", Block::new())
        .unwrap();
    rig.pump();
    let deep = rig
        .link
        .dev
        .add(inner, "Deep", Mute::new("Deep", false))
        .unwrap()
        .ono();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [
            Change::ObjectAdded(inner.ono()),
            // The new block's subscription is confirmed: it is followed;
            // then its label comes, the first change still unread
            // standing for both.
            Change::Object(inner.ono()),
            Change::ObjectAdded(deep),
            Change::Object(deep)
        ]
    );
    assert_eq!(rig.mirror.find("Ch 2/Inner/Deep"), Ok(deep));
}

#[test]
fn watch_all_covers_objects_added_later() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    let trim = rig
        .link
        .dev
        .add(ch[0].block, "Trim", Gain::new("Trim", -12.0..=12.0, 3.0))
        .unwrap()
        .ono();
    rig.pump();
    assert!(rig.mirror.object(trim).unwrap().watched);
    assert_eq!(
        rig.state(trim, oca_gain::PROP_GAIN),
        ValueState::Current(Value::F32(3.0))
    );
}

#[test]
fn find_names_both_objects_of_an_ambiguous_path() {
    let mut dev = Device::new(DeviceInfo::default(), {
        let mut l = anyway_control_device::Limits::default();
        l.unique_roles = false;
        l
    });
    let a = dev.add(dev.root(), "Twin", Mute::new("", false)).unwrap();
    let b = dev.add(dev.root(), "Twin", Mute::new("", false)).unwrap();
    let rig = Rig::live(dev, MirrorLimits::default());
    let twins = Err(RolePathError::Ambiguous {
        segment: 0,
        candidates: vec![a.ono(), b.ono()],
    });
    assert_eq!(rig.mirror.find("Twin"), twins);
    assert_eq!(rig.mirror.find("twin"), twins);
    assert_eq!(rig.mirror.find("Twin/x"), twins);
    // A device of this crate cannot hold an empty role below the root
    // block (AES70-1-2024 8.3.1); an empty segment finds nothing here.
    assert_eq!(rig.mirror.find(""), Err(RolePathError::NotFound));
    assert_eq!(rig.mirror.find("Blank"), Err(RolePathError::NotFound));
}

#[test]
fn find_falls_back_to_any_case_only_when_unique() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let ch = dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let upper = dev.add(ch, "Gain", Mute::new("", false)).unwrap();
    let lower = dev.add(ch, "gain", Mute::new("", false)).unwrap();
    let mute = dev.add(ch, "Mute", Mute::new("", false)).unwrap();
    let rig = Rig::live(dev, MirrorLimits::default());
    // Exact beats the case fallback.
    assert_eq!(rig.mirror.find("Ch 1/Gain"), Ok(upper.ono()));
    assert_eq!(rig.mirror.find("Ch 1/gain"), Ok(lower.ono()));
    // A unique match in any case, at every step.
    assert_eq!(rig.mirror.find("CH 1/MUTE"), Ok(mute.ono()));
    // Two in any case and none exact: ambiguous.
    assert_eq!(
        rig.mirror.find("ch 1/GAIN"),
        Err(RolePathError::Ambiguous {
            segment: 1,
            candidates: vec![upper.ono(), lower.ono()],
        })
    );
}

#[test]
fn nesting_past_max_depth_truncates_once() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let mut at = dev.root();
    let mut chain = Vec::new();
    for i in 0..6 {
        at = dev.add(at, &format!("B{i}"), Block::new()).unwrap();
        chain.push(at.ono());
    }
    let mut limits = MirrorLimits::default();
    limits.max_depth = 3;
    let mut rig = Rig::live(dev, limits);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(rig.mirror.truncated());
    // Depths 1 to 3 are held; 4 and below are not.
    assert!(chain[..3].iter().all(|&b| rig.mirror.object(b).is_some()));
    assert!(chain[3..].iter().all(|&b| rig.mirror.object(b).is_none()));
    assert_eq!(rig.mirror.find("B0/B1/B2"), Ok(chain[2]));
    let changes = rig.changes();
    assert_eq!(
        changes.iter().filter(|c| **c == Change::Truncated).count(),
        1
    );
}

/// A gain that refuses every method of its own.

#[test]
fn rewatch_reads_only_after_the_new_subscribe() {
    let (dev, ch) = amp();
    // Room for every read at once, so none waits behind the subscribe.
    let mut conn = Limits::default();
    conn.max_outstanding = 64;
    let mut rig = Rig::with(dev, conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    // Unwatch and watch again at once: the connection holds the new
    // subscribe until the unsubscribe is answered.
    rig.mirror.unwatch(&mut rig.link.conn, gain, rig.link.now);
    rig.mirror.watch(&mut rig.link.conn, gain, rig.link.now);
    let to_dev = rig.link.conn.transmit();
    rig.link
        .dev
        .receive(rig.link.session, &to_dev, rig.link.now);
    let mut to_conn = Vec::new();
    rig.link.dev.transmit(rig.link.session, &mut to_conn);
    rig.link.conn.receive(&to_conn, rig.link.now);
    while let Some(e) = rig.link.conn.poll_event() {
        rig.mirror.handle(&mut rig.link.conn, &e, rig.link.now);
    }
    // Now the device holds no subscription and the new subscribe has not
    // reached it: a change here is notified to no one.
    rig.link
        .dev
        .with(ch[0].gain, |g, cx| g.set(cx, -6.0))
        .unwrap();
    rig.pump();
    assert_eq!(
        rig.state(gain, oca_gain::PROP_GAIN),
        ValueState::Current(Value::F32(-6.0))
    );
}

#[test]
fn role_paths_are_given_only_when_they_find_the_object_again() {
    let mut dev = Device::new(DeviceInfo::default(), {
        let mut l = anyway_control_device::Limits::default();
        l.unique_roles = false;
        l
    });
    let root = dev.root();
    // Same-role siblings in the last segment.
    let sensors = dev.add(root, "Sensors", Block::new()).unwrap();
    let a = dev
        .add(sensors, "Level Meter", Mute::new("", false))
        .unwrap();
    let b = dev
        .add(sensors, "Level Meter", Mute::new("", false))
        .unwrap();
    let peak = dev.add(sensors, "Peak", Mute::new("", false)).unwrap();
    // Same-role siblings in a middle segment, each with a unique member.
    let ch_a = dev.add(root, "Ch", Block::new()).unwrap();
    let in_a = dev.add(ch_a, "Gain", Mute::new("", false)).unwrap();
    let ch_b = dev.add(root, "Ch", Block::new()).unwrap();
    let in_b = dev.add(ch_b, "Gain", Mute::new("", false)).unwrap();
    // A role holding the separator: its joined path names something else.
    let slash = dev.add(root, "A/B", Mute::new("", false)).unwrap();
    let rig = Rig::live(dev, MirrorLimits::default());
    let m = &rig.mirror;
    let paths = m.role_paths();
    let path = |o: u32| paths.get(&o).map(String::as_str);
    assert_eq!(path(peak.ono()), Some("Sensors/Peak"));
    assert_eq!(path(sensors.ono()), Some("Sensors"));
    for o in [
        a.ono(),
        b.ono(),
        ch_a.ono(),
        in_a.ono(),
        ch_b.ono(),
        in_b.ono(),
    ] {
        assert_eq!(path(o), None, "#{o}");
    }
    assert_eq!(path(slash.ono()), None);
    // The root block has no role path, nor do the managers.
    assert_eq!(path(100), None);
    assert_eq!(path(1), None);
    // What it gives, find gives back.
    for (o, p) in &paths {
        assert_eq!(m.find(p), Ok(*o), "{p}");
    }
}
