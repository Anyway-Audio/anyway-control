// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The live mirror against a `Script` playing a device that misbehaves.

#![allow(deprecated)]

mod support;

use anyway_control_client::mirror::{Change, MirrorLimits, MirrorState, ValueState};
use anyway_control_client::{Error, Identity, Limits};
use anyway_control_model::{
    oca_gain, oca_worker, OcaModelDescription, OcaObjectIdentification, OcaStatus, OCA_BLOCK,
    OCA_GAIN,
};
use anyway_control_ocp1::{to_bytes, Value};
use support::mirror::{
    base, changed, member, one, refuse, Scripted, GET_MEMBERS, GET_ROLE, MEMBERS, PROPERTY_CHANGED,
    ROOT,
};
use support::{Script, Sent};

#[test]
fn vanished_object_is_removed() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![
            member(4096, OCA_GAIN.class_id),
            member(4097, OCA_GAIN.class_id),
        ]),
        (4096, GET_ROLE) => refuse(OcaStatus::BadONo),
        (4097, GET_ROLE) => one(&String::from("Stays")),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(s.mirror.object(4096).is_none());
    assert_eq!(
        s.mirror.root().unwrap().members.as_deref(),
        Some(&[4097][..])
    );
    assert_eq!(s.mirror.find("Stays"), Ok(4097));
}

#[test]
fn refused_role_is_none_and_never_found() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![
            member(4096, OCA_GAIN.class_id),
            member(4097, OCA_GAIN.class_id),
        ]),
        (4096, GET_ROLE) => refuse(OcaStatus::NotImplemented),
        (4097, GET_ROLE) => one(&String::new()),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.object(4096).unwrap().role, None);
    assert_eq!(s.mirror.object(4097).unwrap().role.as_deref(), Some(""));
    assert_eq!(s.mirror.find(""), Ok(4097));
}

/// A refused or timed-out label read leaves the label unknown: it is no
/// error, and the mirror is not truncated.
#[test]
fn refused_label_is_none() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![
            member(4096, OCA_GAIN.class_id),
            member(4097, OCA_GAIN.class_id),
        ]),
        (4096, GET_ROLE) => one(&String::from("A")),
        (4096, oca_worker::GET_LABEL) => refuse(OcaStatus::NotImplemented),
        (4097, GET_ROLE) => one(&String::from("B")),
        (4097, oca_worker::GET_LABEL) => one(&String::from("Bee")),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.object(4096).unwrap().label, None);
    assert_eq!(s.mirror.object(4096).unwrap().role.as_deref(), Some("A"));
    assert_eq!(s.mirror.object(4097).unwrap().label.as_deref(), Some("Bee"));
    // The root's label, refused by `base`.
    assert_eq!(s.mirror.root().unwrap().label, None);
    assert!(!s.mirror.truncated());
    assert_eq!(s.mirror.find("B"), Ok(4097));
    assert!(s.mirror.find("Bee").is_err());
}

/// A block is followed for its members; a change of its label comes with
/// the same subscription and is kept, announced as `Change::Object`.
#[test]
fn a_block_label_change_is_kept() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, oca_worker::GET_LABEL) => one(&String::from("Old")),
        _ => base(c),
    });
    assert_eq!(s.mirror.root().unwrap().label.as_deref(), Some("Old"));
    s.changes();
    let pdu = Script::notification2(
        ROOT,
        PROPERTY_CHANGED,
        false,
        &changed(
            oca_worker::PROP_LABEL,
            &to_bytes(&String::from("New")).unwrap(),
        ),
    );
    assert!(!s.notify(&pdu));
    assert_eq!(s.mirror.root().unwrap().label.as_deref(), Some("New"));
    assert_eq!(s.changes(), [Change::Object(ROOT)]);
    assert_eq!(s.mirror.root().unwrap().role.as_deref(), Some("Root"));
}

/// A recovery reads every label again and reports one that changed.
#[test]
fn a_recovery_reports_a_changed_label() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, oca_worker::GET_LABEL) => one(&String::from("Old")),
        _ => base(c),
    });
    s.changes();
    s.mirror.connection_lost();
    s.reconnect();
    s.start();
    s.serve(|c| match (c.target, c.method) {
        (ROOT, oca_worker::GET_LABEL) => one(&String::from("New")),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.root().unwrap().label.as_deref(), Some("New"));
    assert!(s.changes().contains(&Change::Object(ROOT)));
}

/// The members of the root block: gains 4096 on, `n` of them.
fn gains(n: u32) -> Vec<OcaObjectIdentification> {
    (0..n)
        .map(|i| member(4096 + i, OCA_GAIN.class_id))
        .collect()
}

/// `Live` does not wait for labels: they are read after it and each
/// arrives as a change to its object.
#[test]
fn live_comes_before_labels() {
    let mut s = Scripted::new(MirrorLimits::default());
    let waiting = s.serve_some(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => Some(one(&gains(2))),
        (_, oca_worker::GET_LABEL) => None,
        _ => Some(base(c)),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(waiting.len(), 3, "{waiting:?}");
    assert!(waiting.iter().all(|c| c.method == oca_worker::GET_LABEL));
    s.changes();
    for c in &waiting {
        let label = to_bytes(&format!("L{}", c.target)).unwrap();
        s.conn.receive(&Script::answer(c.handle, 0, 1, &label), 0);
    }
    s.serve(base);
    assert_eq!(
        s.mirror.object(4096).unwrap().label.as_deref(),
        Some("L4096")
    );
    assert_eq!(s.mirror.root().unwrap().label.as_deref(), Some("L100"));
    let mut changes = s.changes();
    changes.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        changes,
        [
            Change::Object(ROOT),
            Change::Object(4096),
            Change::Object(4097)
        ]
    );
}

/// A device that never answers GetLabel: after the first label read that
/// times out, no more are asked on that connection. Nothing fails.
#[test]
fn a_label_timeout_stops_label_reads() {
    let mut conn = Limits::default();
    conn.keep_alive_ms = 0;
    let mut s = Scripted::with_limits(conn, MirrorLimits::default());
    let respond = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => Some(one(&gains(20))),
        (_, oca_worker::GET_LABEL) => None,
        _ => Some(base(c)),
    };
    let first = s.serve_some(respond).len();
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!((1..21).contains(&first), "{first} asked at once");
    s.time_out(60_000);
    let later = s.serve_some(respond);
    assert!(
        later.is_empty(),
        "no label asked after a timeout: {later:?}"
    );
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(!s.mirror.truncated());
    assert!(s.mirror.objects().all(|o| o.label.is_none()));
}

/// A refusal by status, `BadONo` included, leaves that label unknown and
/// the object in place; the other labels are still read. A label past
/// `max_value_bytes` is not kept.
#[test]
fn a_refused_label_does_not_stop_the_others() {
    let mut s = Scripted::new({
        let mut limits = MirrorLimits::default();
        limits.max_value_bytes = 16;
        limits
    });
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&gains(12)),
        (4096, oca_worker::GET_LABEL) => refuse(OcaStatus::NotImplemented),
        (4097, oca_worker::GET_LABEL) => refuse(OcaStatus::BadONo),
        (4098, oca_worker::GET_LABEL) => one(&"x".repeat(100)),
        (_, oca_worker::GET_LABEL) => one(&format!("L{}", c.target)),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.object(4096).unwrap().label, None);
    assert_eq!(s.mirror.object(4097).unwrap().label, None);
    assert_eq!(s.mirror.object(4098).unwrap().label, None);
    for o in 4099..4108 {
        assert_eq!(
            s.mirror.object(o).unwrap().label,
            Some(format!("L{o}")),
            "#{o}"
        );
    }
}

#[test]
fn self_listing_block_ends_there() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![member(200, OCA_BLOCK.class_id)]),
        (200, GET_MEMBERS) => one(&vec![
            member(200, OCA_BLOCK.class_id),
            member(ROOT, OCA_BLOCK.class_id),
        ]),
        (200, GET_ROLE) => one(&String::from("Loop")),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.objects().filter(|o| o.ono == 200).count(), 1);
    assert_eq!(
        s.mirror.object(200).unwrap().members.as_deref(),
        Some(&[][..])
    );
    assert_eq!(s.mirror.object(200).unwrap().owner, Some(ROOT));
    assert!(!s.mirror.truncated());
    assert!(!s.changes().contains(&Change::Truncated));
}

#[test]
fn identity_falls_back_to_model_description() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method.level, c.method.index) {
        (1, 3, 21 | 22) => refuse(OcaStatus::NotImplemented),
        (1, 3, 3) => one(&String::from("0042")),
        (1, 3, 4) => one(&String::from("Old Amp")),
        (1, 3, 6) => one(&OcaModelDescription {
            manufacturer: "Acme".into(),
            name: "Old Model".into(),
            version: "2.1".into(),
        }),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(
        *s.mirror.identity(),
        Identity {
            name: "Old Amp".into(),
            model: "Old Model".into(),
            manufacturer: "Acme".into(),
            serial: "0042".into(),
            version: "2.1".into(),
        }
    );
    assert!(s.changes().contains(&Change::Identity));
}

#[test]
fn removed_block_removes_its_subtree() {
    let mut s = Scripted::new(MirrorLimits::default());
    let mut listed = true;
    let answer = |c: &Sent, listed: bool| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) if listed => one(&vec![
            member(4096, OCA_BLOCK.class_id),
            member(5000, OCA_GAIN.class_id),
        ]),
        (ROOT, GET_MEMBERS) => one(&vec![member(5000, OCA_GAIN.class_id)]),
        (4096, GET_MEMBERS) => one(&vec![member(4097, OCA_GAIN.class_id)]),
        (_, GET_ROLE) => one(&format!("R{}", c.target)),
        _ => base(c),
    };
    s.serve(|c| answer(c, listed));
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.find("R4096/R4097"), Ok(4097));
    s.changes();
    listed = false;
    let pdu = Script::notification2(
        ROOT,
        PROPERTY_CHANGED,
        false,
        &changed(
            MEMBERS,
            &to_bytes(&vec![member(5000, OCA_GAIN.class_id)]).unwrap(),
        ),
    );
    assert!(!s.notify(&pdu), "a notification is left for others");
    s.serve(|c| answer(c, listed));
    let mut changes = s.changes();
    changes.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        changes,
        [Change::ObjectRemoved(4096), Change::ObjectRemoved(4097)]
    );
    assert!(s.mirror.object(4096).is_none() && s.mirror.object(4097).is_none());
    assert_eq!(
        s.mirror.root().unwrap().members.as_deref(),
        Some(&[5000][..])
    );
}

#[test]
fn hostile_device_is_bounded() {
    let mut limits = MirrorLimits::default();
    limits.max_objects = 50;
    let mut s = Scripted::new(limits);
    let huge: Vec<OcaObjectIdentification> = (0..20_000)
        .map(|i| member(10_000 + i, OCA_GAIN.class_id))
        .collect();
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&huge),
        (_, GET_ROLE) => one(&String::from("x")),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.objects().count(), 50);
    assert!(s.mirror.truncated());
    assert_eq!(
        s.changes()
            .iter()
            .filter(|c| **c == Change::Truncated)
            .count(),
        1
    );
    // A notification for an object the mirror does not hold (someone
    // else's subscription) is ignored.
    support::subscribe_all(&mut s.conn, &[(99_999, PROPERTY_CHANGED)]);
    let pdu = Script::notification2(
        99_999,
        PROPERTY_CHANGED,
        false,
        &changed(oca_gain::PROP_GAIN, &1.0f32.to_be_bytes()),
    );
    assert!(!s.notify(&pdu));
    assert_eq!(s.changes(), []);
    // A change whose value does not decode makes the value unreadable.
    let g = 10_000;
    s.mirror.watch(&mut s.conn, g, 0);
    s.serve(|c| match (c.target, c.method) {
        (_, GET_ROLE) => one(&String::from("x")),
        (_, m) if m == oca_gain::GET_GAIN => {
            let mut p = Vec::new();
            for v in [0.0f32, -10.0, 10.0] {
                p.extend_from_slice(&v.to_be_bytes());
            }
            (0, 3, p)
        }
        _ => base(c),
    });
    assert_eq!(
        s.mirror
            .object(g)
            .unwrap()
            .property(oca_gain::PROP_GAIN)
            .unwrap()
            .state,
        ValueState::Current(Value::F32(0.0))
    );
    s.changes();
    let pdu = Script::notification2(
        g,
        PROPERTY_CHANGED,
        false,
        &changed(oca_gain::PROP_GAIN, &[1, 2]),
    );
    s.notify(&pdu);
    assert!(matches!(
        s.mirror
            .object(g)
            .unwrap()
            .property(oca_gain::PROP_GAIN)
            .unwrap()
            .state,
        ValueState::Unreadable(Error::Decode(_))
    ));
    assert_eq!(
        s.changes(),
        [Change::Property {
            ono: g,
            id: oca_gain::PROP_GAIN
        }]
    );
    // Data that does not even parse is ignored.
    let pdu = Script::notification2(g, PROPERTY_CHANGED, false, &[0]);
    s.notify(&pdu);
    assert_eq!(s.changes(), []);
    assert_eq!(s.mirror.state(), MirrorState::Live);
}

#[test]
fn close_during_sync_never_goes_live() {
    let mut s = Scripted::new(MirrorLimits::default());
    // The sync's first commands are on the wire, unanswered.
    assert!(!s.script.read(&mut s.conn).is_empty());
    s.conn.close(anyway_control_client::CloseReason::Local);
    while let Some(e) = s.conn.poll_event() {
        s.mirror.handle(&mut s.conn, &e, 0);
    }
    assert_eq!(s.mirror.state(), MirrorState::Lost);
    let changes = s.changes();
    assert!(
        !changes.contains(&Change::State(MirrorState::Live)),
        "{changes:?}"
    );
    assert_eq!(
        changes
            .iter()
            .filter(|c| **c == Change::State(MirrorState::Lost))
            .count(),
        1
    );
}

#[test]
fn moved_object_survives_reordered_rereads() {
    let moved = std::cell::Cell::new(false);
    let answer = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![
            member(200, OCA_BLOCK.class_id),
            member(300, OCA_BLOCK.class_id),
        ]),
        (200, GET_MEMBERS) if !moved.get() => one(&vec![member(400, OCA_GAIN.class_id)]),
        (300, GET_MEMBERS) if moved.get() => one(&vec![member(400, OCA_GAIN.class_id)]),
        (200 | 300, GET_MEMBERS) => one(&Vec::<OcaObjectIdentification>::new()),
        (_, GET_ROLE) => one(&format!("R{}", c.target)),
        _ => base(c),
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert_eq!(s.mirror.object(400).unwrap().owner, Some(200));
    s.changes();
    // 400 moves from 200 to 300; 300's re-read lands first.
    moved.set(true);
    let empty = to_bytes(&Vec::<OcaObjectIdentification>::new()).unwrap();
    let full = to_bytes(&vec![member(400, OCA_GAIN.class_id)]).unwrap();
    s.notify(&Script::notification2(
        300,
        PROPERTY_CHANGED,
        false,
        &changed(MEMBERS, &full),
    ));
    s.serve(answer);
    assert_eq!(
        s.mirror.object(400).unwrap().owner,
        Some(200),
        "the first owner keeps it"
    );
    s.notify(&Script::notification2(
        200,
        PROPERTY_CHANGED,
        false,
        &changed(MEMBERS, &empty),
    ));
    s.serve(answer);
    let entry = s.mirror.object(400).expect("still held");
    assert_eq!(entry.owner, Some(300));
    assert_eq!(
        s.mirror.object(300).unwrap().members.as_deref(),
        Some(&[400][..])
    );
    assert_eq!(
        s.mirror.object(200).unwrap().members.as_deref(),
        Some(&[][..])
    );
    assert_eq!(s.mirror.find("R300/R400"), Ok(400));
    // Carried over: the reader is told its owner changed.
    let changes = s.changes();
    assert!(changes.contains(&Change::Object(400)), "{changes:?}");
    assert!(!changes.contains(&Change::ObjectRemoved(400)));
}

#[test]
fn hostile_input_during_sync_still_reaches_live() {
    let mut s = Scripted::unstarted(MirrorLimits::default());
    // Someone else subscribed to an object the mirror never has.
    support::subscribe_all(&mut s.conn, &[(99_999, PROPERTY_CHANGED)]);
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.start();
    let answer = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![member(4096, OCA_GAIN.class_id)]),
        (_, GET_ROLE) => one(&String::from("g")),
        _ => base(c),
    };
    let mut delivered_during_sync = 0;
    while s.step(answer) {
        if s.mirror.state() != MirrorState::Syncing {
            continue;
        }
        let unknown = Script::notification2(
            99_999,
            PROPERTY_CHANGED,
            false,
            &changed(oca_gain::PROP_GAIN, &1.0f32.to_be_bytes()),
        );
        let bad = Script::notification2(
            4096,
            PROPERTY_CHANGED,
            false,
            &changed(oca_gain::PROP_GAIN, &[1, 2]),
        );
        let dropped = s.conn.dropped_notifications();
        assert!(!s.notify(&unknown));
        assert!(!s.notify(&bad));
        assert_eq!(s.mirror.state(), MirrorState::Syncing);
        if s.conn.dropped_notifications() == dropped {
            delivered_during_sync += 1;
        }
    }
    assert!(
        delivered_during_sync > 0,
        "both reached the mirror while syncing"
    );
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(s.mirror.object(4096).unwrap().watched);
}

/// An exception notification of PropertyChanged carries exception data,
/// not a change: even data that would read as one changes no value nor
/// label; the reader is told once, by `Change::Exception`, and that the
/// values are stale, for it ended the subscription.
#[test]
fn an_exception_notification_changes_no_value() {
    let answer = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![member(4096, OCA_GAIN.class_id)]),
        (4096, GET_ROLE) => one(&String::from("g")),
        (4096, oca_worker::GET_LABEL) => one(&String::from("Gain")),
        (4096, m) if m == oca_gain::GET_GAIN => support::mirror::gain_reply(0.0),
        _ => base(c),
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.serve(answer);
    s.changes();
    let gain = |s: &Scripted| {
        s.mirror
            .object(4096)
            .unwrap()
            .property(oca_gain::PROP_GAIN)
            .unwrap()
            .state
            .clone()
    };
    assert_eq!(gain(&s), ValueState::Current(Value::F32(0.0)));
    // Data that parses as a change of the gain to 5 dB, and of the label.
    let as_gain = changed(oca_gain::PROP_GAIN, &5.0f32.to_be_bytes());
    let as_label = changed(
        oca_worker::PROP_LABEL,
        &to_bytes(&String::from("Wrong")).unwrap(),
    );
    for data in [&as_gain, &as_label, &as_gain] {
        let pdu = Script::notification2(4096, PROPERTY_CHANGED, true, data);
        assert!(!s.notify(&pdu));
    }
    assert_eq!(gain(&s), ValueState::Stale(Value::F32(0.0)));
    assert_eq!(
        s.mirror.object(4096).unwrap().label.as_deref(),
        Some("Gain")
    );
    let changes = s.changes();
    let told = |c: &Change| changes.iter().filter(|x| *x == c).count();
    assert_eq!(told(&Change::Exception(4096)), 1, "once while unread");
    assert_eq!(told(&Change::Object(4096)), 1, "no longer followed");
    let id = oca_gain::PROP_GAIN;
    assert_eq!(told(&Change::Property { ono: 4096, id }), 1, "stale");
    // The exception ended the subscription (AES70-1-2024 9.2.3): the same
    // data without the flag no longer reaches the mirror.
    let pdu = Script::notification2(4096, PROPERTY_CHANGED, false, &as_gain);
    s.notify(&pdu);
    assert_eq!(gain(&s), ValueState::Stale(Value::F32(0.0)));
}

/// A label read per object after `Live` on a large device, the feed not
/// drained: one `Object` change per object, waiting apart from the
/// bounded changes, so labels alone never overflow the feed and a watched
/// value's change still gets in.
#[test]
fn labels_of_a_large_device_do_not_overflow_the_feed() {
    const N: u32 = 10_000;
    let list: Vec<OcaObjectIdentification> = (0..N)
        .map(|i| member(10_000 + i, OCA_GAIN.class_id))
        .collect();
    let labels = std::cell::Cell::new(0u32);
    let answer = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&list),
        (_, GET_ROLE) => one(&format!("R{}", c.target)),
        (_, oca_worker::GET_LABEL) => {
            labels.set(labels.get() + 1);
            one(&format!("L{}", c.target))
        }
        (_, m) if m == oca_gain::GET_GAIN => support::mirror::gain_reply(0.0),
        _ => base(c),
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.mirror.watch(&mut s.conn, 10_000, 0);
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    // Every object's label, the root's too (the watched one's also by its
    // watch).
    assert!(labels.get() > N, "{}", labels.get());
    // A label changed again while its first change waits is not queued
    // again.
    let pdu = Script::notification2(
        10_000,
        PROPERTY_CHANGED,
        false,
        &changed(
            oca_worker::PROP_LABEL,
            &to_bytes(&String::from("Again")).unwrap(),
        ),
    );
    s.notify(&pdu);
    let pdu = Script::notification2(
        10_000,
        PROPERTY_CHANGED,
        false,
        &changed(oca_gain::PROP_GAIN, &3.0f32.to_be_bytes()),
    );
    s.notify(&pdu);
    let changes = s.changes();
    assert!(!changes.contains(&Change::Overflow), "no overflow");
    let objects = changes
        .iter()
        .filter(|c| matches!(c, Change::Object(_)))
        .count();
    assert_eq!(objects, N as usize + 1);
    assert!(changes.contains(&Change::Property {
        ono: 10_000,
        id: oca_gain::PROP_GAIN
    }));
    assert_eq!(
        s.mirror.object(10_000).unwrap().label.as_deref(),
        Some("Again")
    );
}

/// A block's member list that timed out twice is given up; a later read
/// of it that times out is still sent again once.
#[test]
fn a_list_given_up_is_retried_again_later() {
    let mut conn = Limits::default();
    conn.keep_alive_ms = 0;
    let mut s = Scripted::with_limits(conn, MirrorLimits::default());
    let reads = std::cell::Cell::new(0);
    let mut respond = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => Some(one(&vec![member(200, OCA_BLOCK.class_id)])),
        (200, GET_MEMBERS) => {
            reads.set(reads.get() + 1);
            None
        }
        (_, GET_ROLE) => Some(one(&format!("R{}", c.target))),
        _ => Some(base(c)),
    };
    s.serve_some(&mut respond);
    // Every read of it (the sync's, and the one when the block becomes
    // followed) times out, each sent again once, until none is left.
    let mut now = 0;
    for _ in 0..10 {
        now += 5_000;
        s.time_out(now);
        s.serve_some(&mut respond);
    }
    assert_eq!(s.mirror.state(), MirrorState::Live);
    let given_up = reads.get();
    assert!(given_up >= 2, "{given_up}");
    assert!(!s.mirror.object(200).unwrap().members_read);
    // The block says its members changed: read again, and once more after
    // a timeout.
    let pdu = Script::notification2(
        200,
        PROPERTY_CHANGED,
        false,
        &changed(
            MEMBERS,
            &to_bytes(&Vec::<OcaObjectIdentification>::new()).unwrap(),
        ),
    );
    s.notify(&pdu);
    s.serve_some(&mut respond);
    assert_eq!(reads.get(), given_up + 1);
    s.time_out(now + 5_000);
    s.serve_some(&mut respond);
    assert_eq!(reads.get(), given_up + 2, "a new read is retried once too");
    s.time_out(now + 10_000);
    s.serve_some(&mut respond);
    assert_eq!(reads.get(), given_up + 2, "then given up");
}
