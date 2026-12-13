// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The live mirror's `followed`: subscriptions the device refuses, members
//! read before a block's subscription is confirmed, and its own answers
//! after a close.

mod support;

use aes70_controller::mirror::{Change, MirrorLimits, MirrorState, ValueState};
use aes70_model::{oca_gain, OcaObjectIdentification, OcaStatus, OCA_BLOCK, OCA_GAIN};
use aes70_ocp1::Value;
use support::mirror::{
    base, gain_reply, member, one, refuse, subscribed_to, Scripted, GET_MEMBERS, GET_ROLE, ROOT,
};
use support::Sent;

#[test]
fn refused_subscribe_of_a_watched_object_is_not_followed() {
    let refuse_4096 = std::cell::Cell::new(true);
    let gain_reads = std::cell::Cell::new(0);
    let answer = |c: &Sent| {
        if subscribed_to(c) == Some(4096) && refuse_4096.get() {
            return refuse(OcaStatus::ProcessingFailed);
        }
        match (c.target, c.method) {
            (ROOT, GET_MEMBERS) => one(&vec![member(4096, OCA_GAIN.class_id)]),
            (4096, GET_ROLE) => one(&String::from("g")),
            (4096, m) if m == oca_gain::GET_GAIN => {
                gain_reads.set(gain_reads.get() + 1);
                gain_reply(0.0)
            }
            _ => base(c),
        }
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    s.changes();
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.serve(answer);
    let e = s.mirror.object(4096).unwrap();
    assert!(e.watched);
    assert!(!e.followed);
    assert_eq!(
        e.property(oca_gain::PROP_GAIN).unwrap().state,
        ValueState::Current(Value::F32(0.0)),
        "read once"
    );
    let changes = s.changes();
    assert!(changes.contains(&Change::Object(4096)), "{changes:?}");
    assert!(!changes.contains(&Change::Truncated));
    assert!(!s.mirror.truncated());
    assert_eq!(gain_reads.get(), 1);
    // A later watch tries again, and reads again once it is answered.
    refuse_4096.set(false);
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.serve(answer);
    assert!(s.mirror.object(4096).unwrap().followed);
    assert!(s.changes().contains(&Change::Object(4096)));
    assert_eq!(gain_reads.get(), 2);
}

#[test]
fn refused_subscribe_of_a_block_is_not_followed() {
    let answer = |c: &Sent| {
        if subscribed_to(c) == Some(200) {
            return refuse(OcaStatus::ProcessingFailed);
        }
        match (c.target, c.method) {
            (ROOT, GET_MEMBERS) => one(&vec![member(200, OCA_BLOCK.class_id)]),
            (200, GET_MEMBERS) => one(&vec![member(300, OCA_GAIN.class_id)]),
            (_, GET_ROLE) => one(&format!("R{}", c.target)),
            _ => base(c),
        }
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(s.mirror.root().unwrap().followed);
    let block = s.mirror.object(200).unwrap();
    assert!(!block.followed);
    assert_eq!(block.members.as_deref(), Some(&[300][..]), "still walked");
    // Read from objects() at Live: no Change::Object during the sync.
    let changes = s.changes();
    assert!(!changes.contains(&Change::Object(200)), "{changes:?}");
    assert!(!changes.contains(&Change::Truncated));
}

#[test]
fn block_followed_after_a_refusal_reads_its_members_again() {
    let refusing = std::cell::Cell::new(true);
    let added = std::cell::Cell::new(false);
    let answer = |c: &Sent| {
        if subscribed_to(c) == Some(200) && refusing.get() {
            return refuse(OcaStatus::ProcessingFailed);
        }
        match (c.target, c.method) {
            (ROOT, GET_MEMBERS) => one(&vec![member(200, OCA_BLOCK.class_id)]),
            (200, GET_MEMBERS) if added.get() => one(&vec![member(300, OCA_GAIN.class_id)]),
            (200, GET_MEMBERS) => one(&Vec::<OcaObjectIdentification>::new()),
            (_, GET_ROLE) => one(&format!("R{}", c.target)),
            _ => base(c),
        }
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(!s.mirror.object(200).unwrap().followed);
    // A member is added while nothing follows the block; a later watch
    // gets the subscription.
    added.set(true);
    refusing.set(false);
    s.mirror.watch(&mut s.conn, 200, 0);
    s.serve(answer);
    assert!(s.mirror.object(200).unwrap().followed);
    assert_eq!(s.mirror.find("R200/R300"), Some(300));
    let changes = s.changes();
    assert!(changes.contains(&Change::Object(200)), "{changes:?}");
    assert!(changes.contains(&Change::ObjectAdded(300)), "{changes:?}");
}

#[test]
fn refusals_during_the_sync_cannot_overflow_the_feed() {
    let members: Vec<_> = (0..50)
        .map(|i| member(4096 + i, OCA_BLOCK.class_id))
        .collect();
    let answer = |c: &Sent| {
        if subscribed_to(c).is_some() {
            return refuse(OcaStatus::ProcessingFailed);
        }
        match (c.target, c.method) {
            (ROOT, GET_MEMBERS) => one(&members),
            (_, GET_MEMBERS) => one(&Vec::<OcaObjectIdentification>::new()),
            (_, GET_ROLE) => one(&format!("R{}", c.target)),
            _ => base(c),
        }
    };
    let limits = MirrorLimits {
        max_changes: 10,
        ..MirrorLimits::default()
    };
    let mut s = Scripted::new(limits);
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.objects().filter(|o| o.followed).count(), 0);
    let changes = s.changes();
    assert_eq!(changes.last(), Some(&Change::State(MirrorState::Live)));
    assert!(
        changes
            .iter()
            .all(|c| !matches!(c, Change::Overflow | Change::Object(_))),
        "{changes:?}"
    );
}

#[test]
fn member_added_before_the_subscription_is_confirmed_is_found() {
    // The block's first member read answers before the device takes its
    // subscription; a member is added in between.
    let reads = std::cell::Cell::new(0);
    let answer = |c: &Sent| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![member(200, OCA_BLOCK.class_id)]),
        (200, GET_MEMBERS) => {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                one(&Vec::<OcaObjectIdentification>::new())
            } else {
                one(&vec![member(300, OCA_GAIN.class_id)])
            }
        }
        (_, GET_ROLE) => one(&format!("R{}", c.target)),
        _ => base(c),
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.find("R200/R300"), Some(300));
    assert_eq!(reads.get(), 2, "read again once, not more");
}

#[test]
fn every_answer_after_a_close_is_the_mirrors() {
    let mut s = Scripted::new(MirrorLimits::default());
    let sent = s.script.read(&mut s.conn);
    assert!(sent.len() > 1);
    s.conn.close(aes70_controller::CloseReason::Local);
    let mut answers = 0;
    while let Some(e) = s.conn.poll_event() {
        let mine = s.mirror.handle(&mut s.conn, &e, 0);
        match e {
            aes70_controller::Event::Answer { .. } => {
                answers += 1;
                assert!(mine, "an answer to the mirror's command");
            }
            _ => assert!(!mine),
        }
    }
    assert!(answers > 1);
    assert_eq!(s.mirror.state(), MirrorState::Lost);
}
