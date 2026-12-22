// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The live mirror at its limits and against objects that refuse or surprise.

#![allow(deprecated)]

mod support;

use anyway_control_client::mirror::{Change, MirrorLimits, MirrorState, ValueState};
use anyway_control_client::{Error, Limits};
use anyway_control_device::controls::Mute;
use anyway_control_device::generated::{OcaActuator, OcaGain, OcaRoot, OcaWorker};
use anyway_control_device::{impl_object, Block, Context, Device, DeviceInfo};
use anyway_control_model::{oca_gain, ClassInfo, OcaDB, OcaStatus, PropertyId, OCA_GAIN};
use anyway_control_ocp1::Value;
use support::mirror::{amp, Rig, OWN_SUBSCRIPTIONS};

struct RefusingGain;
impl OcaRoot for RefusingGain {}
impl OcaWorker for RefusingGain {}
impl OcaActuator for RefusingGain {}
impl OcaGain for RefusingGain {}
impl_object!(RefusingGain, OcaGain, anyway_control_model::OCA_GAIN);

#[test]
fn refused_getter_is_unreadable_not_fatal() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let g = dev.add(dev.root(), "Refuser", RefusingGain).unwrap().ono();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.watch(g);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::Status(OcaStatus::NotImplemented))
    );
    // The root methods the device answers itself still read.
    assert_eq!(
        rig.state(g, PropertyId { level: 1, index: 5 }),
        ValueState::Current(Value::String("Refuser".into()))
    );
}

/// A maker's own subclass of OcaGain, unknown to the model.
static MAKER_GAIN: ClassInfo = ClassInfo {
    name: "MakerGain",
    class_id: &[1, 1, 1, 5, 0xFFFF, 0x0000, 0x0001, 1],
    version: 1,
    parent: Some(&OCA_GAIN),
    is_abstract: false,
    deprecated: false,
    properties: &[],
    methods: &[],
    events: &[],
};

struct MakerGain;
impl OcaRoot for MakerGain {}
impl OcaWorker for MakerGain {}
impl OcaActuator for MakerGain {}
impl OcaGain for MakerGain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((-3.0, -40.0, 6.0))
    }
}
impl_object!(MakerGain, OcaGain, MAKER_GAIN);

#[test]
fn unknown_subclass_uses_ancestor() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let g = dev.add(dev.root(), "Odd", MakerGain).unwrap().ono();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let entry = rig.mirror.object(g).unwrap();
    assert_eq!(entry.class.name, "OcaGain");
    assert!(!entry.exact_class);
    assert_eq!(entry.class_id, [1, 1, 1, 5, 0xFFFF, 0, 1, 1]);
    rig.watch(g);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(Value::F32(-3.0))
    );
}

#[test]
fn value_past_max_value_bytes_is_too_large() {
    let (dev, ch) = amp();
    let mut limits = MirrorLimits::default();
    limits.max_value_bytes = 2;
    let mut rig = Rig::live(dev, limits);
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    assert_eq!(
        rig.state(gain, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::TooLarge)
    );
    // A notification past it too.
    rig.link
        .dev
        .with(ch[0].gain, |g, cx| g.set(cx, -1.0))
        .unwrap();
    rig.pump();
    assert_eq!(
        rig.state(gain, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::TooLarge)
    );
}

#[test]
fn total_bytes_budget_truncates() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    for i in 0..50 {
        dev.add(
            dev.root(),
            &format!("Mute number {i}"),
            Mute::new("", false),
        )
        .unwrap();
    }
    let mut limits = MirrorLimits::default();
    limits.max_total_bytes = 300;
    let mut rig = Rig::live(dev, limits);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(rig.mirror.truncated());
    let changes = rig.changes();
    assert_eq!(
        changes.iter().filter(|c| **c == Change::Truncated).count(),
        1
    );
    // What is held fits the budget: class IDs and roles.
    let held: usize = rig
        .mirror
        .objects()
        .map(|o| o.class_id.len() * 2 + o.role.as_ref().map_or(0, String::len))
        .sum();
    assert!(held <= 300, "{held}");
}

#[test]
fn thousands_of_objects_reach_live_through_busy() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    for b in 0..30 {
        let block = dev.add(dev.root(), &format!("B{b}"), Block::new()).unwrap();
        for i in 0..100 {
            dev.add(block, &format!("M{i}"), Mute::new("", false))
                .unwrap();
        }
    }
    // A connection with little room: the mirror meets Busy often.
    let mut conn = Limits::default();
    conn.max_outstanding = 2;
    conn.max_queued_commands = 3;
    let mut rig = Rig::with(dev, conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    // Root, 30 blocks, 3000 mutes, 2 managers.
    assert_eq!(rig.mirror.objects().count(), 3033);
    assert!(rig.mirror.objects().all(|o| o.role.is_some()));
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    let read = rig
        .mirror
        .objects()
        .filter(|o| o.properties.iter().any(|p| p.state != ValueState::NotRead))
        .count();
    assert_eq!(read, 3033);
}

#[test]
fn closed_connection_is_lost() {
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    rig.link
        .conn
        .close(anyway_control_client::CloseReason::Local);
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    assert_eq!(rig.changes(), [Change::State(MirrorState::Lost)]);
}

/// Root and four blocks, each holding a mute.
fn four_blocks() -> Device {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    for b in 0..4 {
        let block = dev.add(dev.root(), &format!("B{b}"), Block::new()).unwrap();
        dev.add(block, "Mute", Mute::new("", false)).unwrap();
    }
    dev
}

fn truncations(changes: &[Change]) -> usize {
    changes.iter().filter(|c| **c == Change::Truncated).count()
}

#[test]
fn subscription_limit_still_walks_every_block() {
    let mut conn = Limits::default();
    conn.max_subscriptions = 2 + OWN_SUBSCRIPTIONS;
    let mut rig = Rig::with(four_blocks(), conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(rig.mirror.truncated());
    assert_eq!(truncations(&rig.changes()), 1);
    // Root, four blocks, four mutes, two managers: the whole tree.
    assert_eq!(rig.mirror.objects().count(), 11);
    for b in 0..4 {
        assert!(rig.mirror.find(&format!("B{b}/Mute")).is_ok());
    }
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        2 + OWN_SUBSCRIPTIONS
    );
}

#[test]
fn subscription_limit_leaves_watches_unwatched() {
    // Root and four blocks take five; one watch fits.
    let mut conn = Limits::default();
    conn.max_subscriptions = 6 + OWN_SUBSCRIPTIONS;
    let mut rig = Rig::with(four_blocks(), conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    rig.changes();
    assert!(!rig.mirror.truncated());
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(rig.mirror.truncated());
    let changes = rig.changes();
    assert_eq!(truncations(&changes), 1);
    // Every block is watched on the subscription it holds; of the six
    // others (two managers, four mutes) one got the last subscription.
    let others: Vec<u32> = rig
        .mirror
        .objects()
        .filter(|o| o.members.is_none())
        .map(|o| o.ono)
        .collect();
    assert_eq!(others.len(), 6);
    let watched: Vec<u32> = others
        .iter()
        .copied()
        .filter(|&m| rig.mirror.object(m).unwrap().watched)
        .collect();
    assert_eq!(watched.len(), 1);
    for &m in others.iter().filter(|m| !watched.contains(m)) {
        let entry = rig.mirror.object(m).unwrap();
        // Each watch turned back is told, not only the first.
        assert!(changes.contains(&Change::Object(m)), "#{m}: {changes:?}");
        assert!(entry.properties.is_empty());
    }
    assert!(rig
        .mirror
        .objects()
        .filter(|o| o.members.is_some())
        .all(|o| o.watched));
    let held = rig.link.dev.subscriptions_held(rig.link.session);
    assert_eq!(held, 6 + OWN_SUBSCRIPTIONS);
    // An unsubscribe still goes out at the limit.
    rig.mirror
        .unwatch(&mut rig.link.conn, watched[0], rig.link.now);
    rig.pump();
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held - 1);
}
