// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The live mirror losing its connection and recovering on a new one.

mod support;

use anyway_control_client::mirror::{Change, Mirror, MirrorLimits, MirrorState, ValueState};
use anyway_control_client::{CloseReason, Error, Identity};
use anyway_control_device::controls::{Gain, LevelSensor, Mute};
use anyway_control_device::{Block, Device, DeviceInfo};
use anyway_control_model::{oca_gain, oca_mute, OcaStatus, OCA_GAIN};
use anyway_control_ocp1::Value;
use support::mirror::{
    amp, amp_info, base, gain_reply, member, one, refuse, subscribed_to, Rig, Scripted,
    GET_MEMBERS, GET_ROLE, OWN_SUBSCRIPTIONS, ROOT,
};
use support::Sent;

const LIVE: Change = Change::State(MirrorState::Live);
const LOST: Change = Change::State(MirrorState::Lost);
const SYNCING: Change = Change::State(MirrorState::Syncing);

fn db(v: f32) -> Value {
    Value::F32(v)
}

/// What became of Ch 2's level while the mirror was away.
#[derive(Clone, Copy, PartialEq)]
enum Level2 {
    Kept,
    Gone,
    /// A gain at its number.
    Gain,
}

/// The amp as it is when the mirror comes back, every kept object at the
/// number `m` knows it by: Ch 1's gain at `gain1` dB, Ch 2's level as
/// `level2` says, and with `trim` a gain "Trim" at 9000 in Ch 1.
fn amp_again(m: &Mirror, info: DeviceInfo, gain1: f32, level2: Level2, trim: bool) -> Device {
    let at = |p: &str| m.find(p).expect(p);
    let mut dev = Device::new(info, anyway_control_device::Limits::default());
    let root = dev.root();
    for (i, ch) in ["Ch 1", "Ch 2"].into_iter().enumerate() {
        let b = dev.add_at(root, at(ch), ch, Block::new()).unwrap();
        let g = if i == 0 { gain1 } else { 0.0 };
        let gain = Gain::new("Gain", -80.0..=12.0, g);
        dev.add_at(b, at(&format!("{ch}/Gain")), "Gain", gain)
            .unwrap();
        let mute = Mute::new("Mute", false);
        dev.add_at(b, at(&format!("{ch}/Mute")), "Mute", mute)
            .unwrap();
        let level = || at(&format!("{ch}/Level"));
        match (i, level2) {
            (1, Level2::Gone) => {}
            (1, Level2::Gain) => {
                let g = Gain::new("Level", -80.0..=12.0, 0.0);
                dev.add_at(b, level(), "Level", g).unwrap();
            }
            _ => {
                let l = LevelSensor::new("Level", -120.0..=20.0);
                dev.add_at(b, level(), "Level", l).unwrap();
            }
        }
        if trim && i == 0 {
            let t = Gain::new("Trim", -12.0..=12.0, 0.0);
            dev.add_at(b, 9000, "Trim", t).unwrap();
        }
    }
    dev
}

#[test]
fn loss_marks_stale_and_fails_writes() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    let m = rig.mirror.find("Ch 1/Mute").unwrap();
    rig.watch(g);
    rig.changes();
    // One in flight and one waiting for the gain; one for the mute.
    rig.set(g, oca_gain::PROP_GAIN, db(-6.0)).unwrap();
    rig.set(g, oca_gain::PROP_GAIN, db(-5.0)).unwrap();
    rig.set(m, oca_mute::PROP_STATE, Value::Enum(1)).unwrap();
    rig.lose();
    rig.lose();
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    let lost = Error::Closed(CloseReason::Transport);
    assert_eq!(
        rig.changes(),
        [
            LOST,
            Change::WriteFailed {
                ono: g,
                id: oca_gain::PROP_GAIN,
                error: lost.clone()
            },
            Change::WriteFailed {
                ono: m,
                id: oca_mute::PROP_STATE,
                error: lost
            },
        ]
    );
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Stale(db(0.0))
    );
    assert!(rig.mirror.objects().all(|o| !o.followed));
    assert!(
        rig.mirror.object(g).unwrap().watched,
        "kept for the recovery"
    );
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    assert_eq!(
        rig.set(g, oca_gain::PROP_GAIN, db(1.0)),
        Err(Error::NotLive)
    );
    // What the old connection still delivers changes nothing.
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    assert_eq!(rig.changes(), []);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Stale(db(0.0))
    );
}

#[test]
fn closing_the_connection_is_the_same_loss() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.changes();
    rig.set(g, oca_gain::PROP_GAIN, db(-6.0)).unwrap();
    rig.link.conn.close(CloseReason::Local);
    rig.pump();
    rig.lose();
    assert_eq!(
        rig.changes(),
        [
            LOST,
            Change::WriteFailed {
                ono: g,
                id: oca_gain::PROP_GAIN,
                error: Error::Closed(CloseReason::Local)
            }
        ]
    );
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Stale(db(0.0))
    );
    assert!(rig.mirror.objects().all(|o| !o.followed));
}

#[test]
fn recovery_rewatches_and_reports_differences() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    let level2 = ch[1].level.ono();
    rig.watch(g);
    rig.lose();
    rig.changes();
    let dev = amp_again(&rig.mirror, amp_info(), -3.0, Level2::Gone, true);
    rig.replace_device(dev);
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    let mut changes = rig.changes();
    // Labels are read after Live: only the new object's is a change.
    assert_eq!(changes.pop(), Some(Change::Object(9000)), "{changes:?}");
    assert_eq!(changes.first(), Some(&SYNCING), "{changes:?}");
    assert_eq!(changes.last(), Some(&LIVE), "{changes:?}");
    let mut between = changes[1..changes.len() - 1].to_vec();
    between.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        between,
        [
            Change::ObjectAdded(9000),
            Change::ObjectRemoved(level2),
            Change::Property {
                ono: g,
                id: oca_gain::PROP_GAIN
            },
        ]
    );
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(db(-3.0))
    );
    assert_eq!(rig.mirror.find("Ch 1/Trim"), Ok(9000));
    assert!(rig.mirror.object(level2).is_none());
    assert!(rig.mirror.object(g).unwrap().followed);
    // Three blocks and the gain: one subscription for the gain.
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        4 + OWN_SUBSCRIPTIONS
    );
    // Followed again: the device's changes arrive, writes work.
    rig.set(g, oca_gain::PROP_GAIN, db(-1.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(db(-1.0))
    );
}

#[test]
fn recovery_with_unchanged_device_emits_no_property_noise() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.watch(ch[1].block.ono());
    rig.changes();
    let sent = rig.sent.len();
    rig.lose();
    rig.reconnect();
    rig.start();
    rig.pump();
    assert_eq!(rig.changes(), [LOST, SYNCING, LIVE]);
    assert!(rig.sent.len() > sent, "read again");
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(db(0.0))
    );
    assert!(rig
        .mirror
        .objects()
        .all(|o| o.followed == (o.watched || o.members.is_some())));
    assert_eq!(rig.mirror.objects().count(), 11);
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        4 + OWN_SUBSCRIPTIONS
    );
    assert!(!rig.mirror.truncated());
}

#[test]
fn changed_class_is_a_removal_and_an_addition() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let level2 = ch[1].level.ono();
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    rig.lose();
    rig.changes();
    let mut info = amp_info();
    info.name = "Renamed Amp".into();
    let dev = amp_again(&rig.mirror, info, 0.0, Level2::Gain, true);
    rig.replace_device(dev);
    rig.start();
    rig.pump();
    let changes = rig.changes();
    assert_eq!(changes.last(), Some(&LIVE));
    assert!(changes.contains(&Change::Identity), "{changes:?}");
    assert_eq!(rig.mirror.identity().name, "Renamed Amp");
    let removed = changes
        .iter()
        .position(|c| *c == Change::ObjectRemoved(level2));
    let added = changes
        .iter()
        .position(|c| *c == Change::ObjectAdded(level2));
    assert!(removed.unwrap() < added.unwrap(), "{changes:?}");
    let entry = rig.mirror.object(level2).unwrap();
    assert_eq!(entry.class.name, "OcaGain");
    // watch_all covers the new objects too.
    assert!(entry.watched && entry.followed);
    assert_eq!(
        rig.state(9000, oca_gain::PROP_GAIN),
        ValueState::Current(db(0.0))
    );
    assert!(changes.contains(&Change::ObjectAdded(9000)));
}

#[test]
fn followed_difference_is_reported_at_the_end() {
    let refusing = std::cell::Cell::new(false);
    let answer = |c: &Sent| {
        if refusing.get() && subscribed_to(c) == Some(4096) {
            return refuse(OcaStatus::ProcessingFailed);
        }
        match (c.target, c.method) {
            (ROOT, GET_MEMBERS) => one(&vec![member(4096, OCA_GAIN.class_id)]),
            (4096, GET_ROLE) => one(&String::from("g")),
            (4096, m) if m == oca_gain::GET_GAIN => gain_reply(0.0),
            _ => base(c),
        }
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.serve(answer);
    assert!(s.mirror.object(4096).unwrap().followed);
    s.changes();
    s.mirror.connection_lost();
    s.reconnect();
    refusing.set(true);
    s.start();
    s.serve(answer);
    assert_eq!(s.changes(), [LOST, SYNCING, Change::Object(4096), LIVE]);
    let e = s.mirror.object(4096).unwrap();
    assert!(e.watched && !e.followed);
    let state = &e.property(oca_gain::PROP_GAIN).unwrap().state;
    assert_eq!(*state, ValueState::Current(db(0.0)), "read once");
}

#[test]
fn second_loss_during_recovery_recovers() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.changes();
    rig.lose();
    rig.reconnect();
    rig.start();
    rig.round();
    rig.round();
    rig.lose();
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Stale(db(0.0))
    );
    rig.reconnect();
    rig.start();
    rig.pump();
    assert_eq!(rig.changes(), [LOST, SYNCING, LOST, SYNCING, LIVE]);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(db(0.0))
    );
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        4 + OWN_SUBSCRIPTIONS
    );
}

#[test]
fn loss_during_the_first_sync_leaks_nothing() {
    let (dev, ch) = amp();
    let mut rig = Rig::new(dev, MirrorLimits::default());
    rig.mirror.watch(&mut rig.link.conn, ch[0].gain.ono(), 0);
    rig.start();
    rig.round();
    rig.lose();
    // The new connection's command IDs start again where the old one's
    // did: an answer the mirror took for the old connection's would stall
    // the recovery.
    rig.reconnect();
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(rig.mirror.objects().count(), 11);
    assert_eq!(rig.mirror.find("Ch 2/Level"), Ok(ch[1].level.ono()));
    assert_eq!(
        rig.state(ch[0].gain.ono(), oca_gain::PROP_GAIN),
        ValueState::Current(db(0.0))
    );
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        4 + OWN_SUBSCRIPTIONS
    );
}

#[test]
fn truncated_is_worked_out_afresh() {
    // Room for every object but one.
    let mut limits = MirrorLimits::default();
    limits.max_objects = 10;
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, limits);
    assert!(rig.mirror.truncated());
    rig.changes();
    rig.lose();
    rig.reconnect();
    rig.start();
    rig.pump();
    assert!(rig.mirror.truncated());
    assert_eq!(
        rig.changes(),
        [LOST, SYNCING, LIVE],
        "Truncated not given again"
    );
    // A smaller device fits.
    rig.lose();
    let dev = amp_again(&rig.mirror, amp_info(), 0.0, Level2::Gone, false);
    rig.replace_device(dev);
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(!rig.mirror.truncated());
}

#[test]
fn identity_stays_until_the_re_read_is_complete() {
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let old = rig.mirror.identity().clone();
    rig.lose();
    rig.changes();
    let mut info = amp_info();
    info.name = "Renamed Amp".into();
    let new = Identity {
        name: "Renamed Amp".into(),
        ..old.clone()
    };
    let dev = amp_again(&rig.mirror, info, 0.0, Level2::Kept, false);
    rig.replace_device(dev);
    rig.start();
    // Event by event, the reader sees the old identity or the new one,
    // never one half read.
    let link = &mut rig.link;
    loop {
        let to_dev = link.conn.transmit();
        link.dev.receive(link.session, &to_dev, link.now);
        let mut to_conn = Vec::new();
        link.dev.transmit(link.session, &mut to_conn);
        link.conn.receive(&to_conn, link.now);
        let mut moved = !to_dev.is_empty() || !to_conn.is_empty();
        while let Some(e) = link.conn.poll_event() {
            moved = true;
            rig.mirror.handle(&mut link.conn, &e, link.now);
            let id = rig.mirror.identity();
            assert!(*id == old || *id == new, "{id:?}");
        }
        if !moved {
            break;
        }
    }
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(*rig.mirror.identity(), new);
    let changes = rig.changes();
    let identities = changes.iter().filter(|c| **c == Change::Identity).count();
    assert_eq!(identities, 1, "{changes:?}");
}

#[test]
fn watch_of_an_object_whose_class_changed_is_dropped() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let level2 = ch[1].level.ono();
    rig.watch(level2);
    rig.lose();
    let dev = amp_again(&rig.mirror, amp_info(), 0.0, Level2::Gain, false);
    rig.replace_device(dev);
    rig.start();
    rig.pump();
    let e = rig.mirror.object(level2).unwrap();
    assert_eq!(e.class.name, "OcaGain");
    assert!(!e.watched && !e.followed);
    // The three blocks only.
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        3 + OWN_SUBSCRIPTIONS
    );
}
