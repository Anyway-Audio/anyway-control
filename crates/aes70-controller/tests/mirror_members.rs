// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The live mirror when a block's member list, or the manager list, cannot
//! be read, and when a read or a subscribe times out.

mod support;

use aes70_controller::mirror::{Change, Mirror, MirrorLimits, MirrorState, ValueState};
use aes70_controller::{Connection, Error, Limits};
use aes70_model::{
    oca_device_manager, oca_gain, oca_worker, OcaStatus, PropertyId, OCA_BLOCK, OCA_GAIN,
};
use aes70_ocp1::Value;
use std::cell::Cell;
use support::mirror::{
    base, changed, gain_reply, member, one, refuse, subscribed_to, Reply, Scripted, GET_MEMBERS,
    GET_ROLE, MEMBERS, PROPERTY_CHANGED, ROOT,
};
use support::{Script, Sent};

/// OcaWorker's Label, which the scripts refuse.
const LABEL: PropertyId = oca_worker::PROP_LABEL;

/// A started mirror on a connection without keep-alives whose commands
/// time out after 100 ms.
fn quiet() -> Scripted {
    let limits = Limits {
        keep_alive_ms: 0,
        command_timeout_ms: 100,
        ..Limits::default()
    };
    let mut s = Scripted {
        conn: Connection::new(limits, 0),
        script: Script::new(),
        mirror: Mirror::new(MirrorLimits::default()),
    };
    s.start();
    s
}

/// Answers, at `now`, the commands `respond` gives a reply for, leaving
/// the others unanswered, until nothing moves.
fn run(s: &mut Scripted, now: u64, mut respond: impl FnMut(&Sent) -> Option<Reply>) {
    loop {
        let sent = s.script.read(&mut s.conn);
        for c in &sent {
            if let Some((status, count, params)) = respond(c) {
                s.conn
                    .receive(&Script::answer(c.handle, status, count, &params), now);
            }
        }
        let mut events = false;
        while let Some(e) = s.conn.poll_event() {
            events = true;
            s.mirror.handle(&mut s.conn, &e, now);
        }
        if sent.is_empty() && !events {
            return;
        }
    }
}

/// Lets the clock reach `now`: the commands past their timeout end.
fn time_out(s: &mut Scripted, now: u64) {
    s.conn.handle_timeout(now);
    while let Some(e) = s.conn.poll_event() {
        s.mirror.handle(&mut s.conn, &e, now);
    }
}

/// The device says block `b`'s members changed.
fn members_changed(s: &mut Scripted, b: u32) {
    let note = changed(MEMBERS, &[0, 0]);
    s.notify(&Script::notification2(b, PROPERTY_CHANGED, false, &note));
}

fn truncations(changes: &[Change]) -> usize {
    changes.iter().filter(|c| **c == Change::Truncated).count()
}

/// The root lists block 200; 200 lists gain 4096 unless `members` gives
/// another answer for it.
fn tree(c: &Sent, members: Option<Reply>) -> Reply {
    match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![member(200, OCA_BLOCK.class_id)]),
        (200, GET_MEMBERS) => {
            members.unwrap_or_else(|| one(&vec![member(4096, OCA_GAIN.class_id)]))
        }
        (_, GET_ROLE) => one(&format!("R{}", c.target)),
        _ => base(c),
    }
}

/// A members read refused (or not decoding) leaves the block marked
/// unread and the mirror truncated, with no `Change::Object` during the
/// sync; once `Live` each failure gives one, and so does the read that
/// works again.
#[test]
fn unreadable_member_list_is_marked_and_truncates() {
    let failures = [
        refuse(OcaStatus::Locked),
        refuse(OcaStatus::DeviceError),
        // A list whose count promises more than it carries.
        (0, 1, vec![0, 5, 0, 0]),
    ];
    for failure in failures {
        let failing = Cell::new(true);
        let answer = |c: &Sent| tree(c, failing.get().then(|| failure.clone()));
        let mut s = Scripted::new(MirrorLimits::default());
        s.serve(answer);
        assert_eq!(s.mirror.state(), MirrorState::Live);
        assert!(s.mirror.root().unwrap().members_read);
        let block = s.mirror.object(200).unwrap();
        assert!(!block.members_read, "{failure:?}");
        assert_eq!(block.members.as_deref(), Some(&[][..]));
        assert!(s.mirror.truncated());
        let changes = s.changes();
        assert_eq!(truncations(&changes), 1, "{changes:?}");
        assert!(!changes.contains(&Change::Object(200)), "{changes:?}");
        // Live: the device says the members changed; the read fails again.
        members_changed(&mut s, 200);
        s.serve(answer);
        assert_eq!(s.changes(), [Change::Object(200)]);
        // It works again.
        failing.set(false);
        members_changed(&mut s, 200);
        s.serve(answer);
        let block = s.mirror.object(200).unwrap();
        assert!(block.members_read);
        assert_eq!(block.members.as_deref(), Some(&[4096][..]));
        let changes = s.changes();
        assert!(changes.contains(&Change::Object(200)), "{changes:?}");
        assert!(changes.contains(&Change::ObjectAdded(4096)), "{changes:?}");
    }
}

/// A members read that times out is tried again; when that works the
/// block is read and the mirror not truncated.
#[test]
fn member_read_timeout_is_retried() {
    let mut s = quiet();
    let silent = Cell::new(true);
    let answer = |c: &Sent| {
        if (c.target, c.method) == (200, GET_MEMBERS) && silent.replace(false) {
            return None;
        }
        Some(tree(c, None))
    };
    run(&mut s, 0, answer);
    time_out(&mut s, 200);
    run(&mut s, 200, answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    let block = s.mirror.object(200).unwrap();
    assert!(block.members_read);
    assert_eq!(block.members.as_deref(), Some(&[4096][..]));
    assert!(!s.mirror.truncated());
}

/// Members reads that keep timing out: tried once more, then the block is
/// marked unread and the mirror truncated.
#[test]
fn member_read_timing_out_again_gives_up() {
    let mut s = quiet();
    let respond = |c: &Sent| ((c.target, c.method) != (200, GET_MEMBERS)).then(|| tree(c, None));
    run(&mut s, 0, respond);
    for now in [200, 400, 600] {
        time_out(&mut s, now);
        run(&mut s, now, respond);
    }
    assert_eq!(s.mirror.state(), MirrorState::Live);
    let tries = s
        .script
        .commands
        .iter()
        .filter(|c| (c.target, c.method) == (200, GET_MEMBERS))
        .count();
    assert!((2..=4).contains(&tries), "{tries} reads");
    assert!(!s.mirror.object(200).unwrap().members_read);
    assert!(s.mirror.truncated());
    assert_eq!(truncations(&s.changes()), 1);
}

/// A recovery whose members read fails keeps the list from before the
/// loss, marked unread, and says so before its `Live`.
#[test]
fn recovery_with_a_failed_member_read_marks_the_old_list() {
    let failing = Cell::new(false);
    let answer = |c: &Sent| tree(c, failing.get().then(|| refuse(OcaStatus::DeviceError)));
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert!(s.mirror.object(200).unwrap().members_read);
    assert!(!s.mirror.truncated());
    s.mirror.connection_lost();
    s.reconnect();
    s.changes();
    failing.set(true);
    s.start();
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    let block = s.mirror.object(200).unwrap();
    assert_eq!(block.members.as_deref(), Some(&[4096][..]));
    assert!(!block.members_read);
    assert!(s.mirror.truncated());
    let changes = s.changes();
    let object = changes.iter().position(|c| *c == Change::Object(200));
    let live = changes
        .iter()
        .position(|c| *c == Change::State(MirrorState::Live));
    assert!(object.unwrap() < live.unwrap(), "{changes:?}");
    assert_eq!(truncations(&changes), 1, "{changes:?}");
    // A recovery that reads it again says so.
    s.mirror.connection_lost();
    s.reconnect();
    s.changes();
    failing.set(false);
    s.start();
    s.serve(answer);
    assert!(s.mirror.object(200).unwrap().members_read);
    assert!(!s.mirror.truncated());
    let changes = s.changes();
    assert!(changes.contains(&Change::Object(200)), "{changes:?}");
}

/// A manager list that cannot be read truncates the mirror.
#[test]
fn unreadable_manager_list_truncates() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (1, oca_device_manager::GET_MANAGERS) => refuse(OcaStatus::DeviceError),
        _ => tree(c, None),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(s.mirror.truncated());
    assert_eq!(truncations(&s.changes()), 1);
}

/// The root lists gain 4096, whose GetGain `gain` answers (`None`:
/// silent); every other property but Role is refused.
fn gain_tree(c: &Sent, gain: Option<Reply>) -> Option<Reply> {
    match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => Some(one(&vec![member(4096, OCA_GAIN.class_id)])),
        (4096, oca_gain::GET_GAIN) => gain,
        (_, GET_ROLE) => Some(one(&String::from("g"))),
        _ => Some(base(c)),
    }
}

/// A second watch of a watched object reads again the properties left
/// unreadable by a timeout, and only those.
#[test]
fn second_watch_rereads_what_timed_out() {
    let mut s = quiet();
    run(&mut s, 0, |c| gain_tree(c, None));
    s.mirror.watch(&mut s.conn, 4096, 0);
    run(&mut s, 0, |c| gain_tree(c, None));
    time_out(&mut s, 200);
    run(&mut s, 200, |c| gain_tree(c, None));
    let state = |s: &Scripted, id| {
        s.mirror
            .object(4096)
            .unwrap()
            .property(id)
            .unwrap()
            .state
            .clone()
    };
    assert_eq!(
        state(&s, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::Timeout)
    );
    let refused = ValueState::Unreadable(Error::Status(OcaStatus::NotImplemented));
    assert_eq!(state(&s, LABEL), refused);
    let before = s.script.commands.len();
    s.mirror.watch(&mut s.conn, 4096, 200);
    run(&mut s, 200, |c| gain_tree(c, Some(gain_reply(-3.0))));
    let again: Vec<_> = s.script.commands[before..]
        .iter()
        .map(|c| (c.target, c.method))
        .collect();
    assert_eq!(again, [(4096, oca_gain::GET_GAIN)]);
    assert_eq!(
        state(&s, oca_gain::PROP_GAIN),
        ValueState::Current(Value::F32(-3.0))
    );
    assert_eq!(state(&s, LABEL), refused);
}

/// A subscribe that times out is sent again; when that one is answered
/// the object is followed.
#[test]
fn subscribe_timeout_is_retried() {
    let mut s = quiet();
    let reply = |c: &Sent| gain_tree(c, Some(gain_reply(-1.0)));
    run(&mut s, 0, reply);
    let silent = Cell::new(true);
    let answer = |c: &Sent| {
        if subscribed_to(c) == Some(4096) && silent.replace(false) {
            return None;
        }
        reply(c)
    };
    s.mirror.watch(&mut s.conn, 4096, 0);
    run(&mut s, 0, answer);
    time_out(&mut s, 200);
    run(&mut s, 200, answer);
    let e = s.mirror.object(4096).unwrap();
    assert!(e.watched && e.followed);
    assert_eq!(
        e.property(oca_gain::PROP_GAIN).unwrap().state,
        ValueState::Current(Value::F32(-1.0))
    );
}

/// A subscribe that times out twice leaves the object watched, not
/// followed, its values read once, and says so.
#[test]
fn subscribe_timing_out_twice_is_not_followed() {
    let mut s = quiet();
    let reply = |c: &Sent| gain_tree(c, Some(gain_reply(-1.0)));
    run(&mut s, 0, reply);
    s.changes();
    let answer = |c: &Sent| {
        if subscribed_to(c) == Some(4096) {
            return None;
        }
        reply(c)
    };
    s.mirror.watch(&mut s.conn, 4096, 0);
    run(&mut s, 0, answer);
    for now in [200, 400] {
        time_out(&mut s, now);
        run(&mut s, now, answer);
    }
    let subscribes = s
        .script
        .commands
        .iter()
        .filter(|c| subscribed_to(c) == Some(4096))
        .count();
    assert_eq!(subscribes, 2);
    let e = s.mirror.object(4096).unwrap();
    assert!(e.watched && !e.followed);
    assert_eq!(
        e.property(oca_gain::PROP_GAIN).unwrap().state,
        ValueState::Current(Value::F32(-1.0))
    );
    assert!(s.changes().contains(&Change::Object(4096)));
}
