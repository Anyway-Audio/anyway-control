// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Writes through the live mirror: the copy follows the device, a fader
//! drag is merged, refusals are reported, bad requests are refused at once.

mod support;

use aes70_controller::mirror::{Change, MirrorLimits, MirrorState, ValueState};
use aes70_controller::{generic, Call, Error, Limits};
use aes70_model::{
    oca_gain, oca_level_sensor, oca_mute, OcaObjectIdentification, OcaStatus, PropertyId, OCA_GAIN,
};
use aes70_ocp1::{to_bytes, Value};
use std::cell::Cell;
use support::mirror::{
    amp, base, changed, gain_reply, member, ok, one, refuse, subscribed_to, Reply, Rig, Scripted,
    GET_MEMBERS, GET_ROLE, MEMBERS, PROPERTY_CHANGED, ROOT,
};
use support::{Script, Sent};

fn gain(v: f32) -> Value {
    Value::F32(v)
}

/// How many commands of `method` went to `ono`.
fn sent_to(rig: &Rig, ono: u32, method: aes70_model::MethodId) -> usize {
    rig.sent.iter().filter(|&&s| s == (ono, method)).count()
}

#[test]
fn set_updates_copy_only_after_device_confirms() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.changes();
    let reads = sent_to(&rig, g, oca_gain::GET_GAIN);
    rig.set(g, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(gain(0.0))
    );
    assert_eq!(rig.mirror.writes_in_flight(), 1);
    rig.pump();
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(gain(-6.0))
    );
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -6.0);
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: g,
            id: oca_gain::PROP_GAIN
        }]
    );
    // aes70-device answers before it notifies: the mirror reads back once.
    assert_eq!(sent_to(&rig, g, oca_gain::GET_GAIN), reads + 1);
}

#[test]
fn fader_drag_sends_few_commands_and_ends_on_the_last() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    let mut last = 0.0;
    for i in 0..1000 {
        last = -80.0 + i as f32 * 0.05;
        rig.set(g, oca_gain::PROP_GAIN, gain(last)).unwrap();
        assert!(rig.mirror.writes_in_flight() <= 1);
        if i % 50 == 49 {
            rig.pump();
            assert!(rig.mirror.writes_in_flight() <= 1);
        }
    }
    rig.pump();
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), last);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(gain(last))
    );
    let writes = sent_to(&rig, g, oca_gain::SET_GAIN);
    assert!(writes <= 41, "{writes} SetGain commands");
}

#[test]
fn newer_set_replaces_the_waiting_value() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    for v in [-6.0, -5.0, -4.0] {
        rig.set(g, oca_gain::PROP_GAIN, gain(v)).unwrap();
    }
    rig.pump();
    assert_eq!(sent_to(&rig, g, oca_gain::SET_GAIN), 2, "-6 and -4");
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -4.0);
    // A value equal to the one in flight drops the waiting one.
    for v in [-2.0, -3.0, -2.0] {
        rig.set(g, oca_gain::PROP_GAIN, gain(v)).unwrap();
    }
    rig.pump();
    assert_eq!(sent_to(&rig, g, oca_gain::SET_GAIN), 3, "-2 only");
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -2.0);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(gain(-2.0))
    );
}

#[test]
fn refused_write_reports_and_keeps_value() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.changes();
    rig.set(g, oca_gain::PROP_GAIN, gain(99.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [Change::WriteFailed {
            ono: g,
            id: oca_gain::PROP_GAIN,
            error: Error::Status(OcaStatus::ParameterOutOfRange)
        }]
    );
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(gain(0.0))
    );
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    // The property takes writes again.
    rig.set(g, oca_gain::PROP_GAIN, gain(1.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(gain(1.0))
    );
}

#[test]
fn set_on_read_only_is_no_setter() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let level = ch[0].level.ono();
    rig.watch(level);
    let before = rig.sent.len();
    assert_eq!(
        rig.set(level, oca_level_sensor::PROP_READING, gain(0.0)),
        Err(Error::NoSetter)
    );
    // A property the class does not have has no setter either.
    let none = PropertyId { level: 9, index: 9 };
    assert_eq!(rig.set(level, none, gain(0.0)), Err(Error::NoSetter));
    rig.pump();
    assert_eq!(rig.sent.len(), before, "nothing sent");
    assert_eq!(
        rig.changes()
            .iter()
            .filter(|c| matches!(c, Change::WriteFailed { .. }))
            .count(),
        0
    );
}

#[test]
fn bad_requests_are_refused_at_once() {
    let (dev, ch) = amp();
    let g = ch[0].gain.ono();
    let mut rig = Rig::new(dev, MirrorLimits::default());
    assert_eq!(
        rig.set(g, oca_gain::PROP_GAIN, gain(0.0)),
        Err(Error::NotLive)
    );
    rig.start();
    assert_eq!(
        rig.set(g, oca_gain::PROP_GAIN, gain(0.0)),
        Err(Error::NotLive),
        "syncing"
    );
    rig.pump();
    let before = rig.sent.len();
    assert_eq!(
        rig.set(1, oca_gain::PROP_GAIN, gain(0.0)),
        Err(Error::NoSetter)
    );
    assert_eq!(
        rig.set(77_777, oca_gain::PROP_GAIN, gain(0.0)),
        Err(Error::UnknownObject)
    );
    assert!(matches!(
        rig.set(g, oca_gain::PROP_GAIN, Value::String("loud".into())),
        Err(Error::Encode(_))
    ));
    rig.pump();
    assert_eq!(rig.sent.len(), before, "nothing sent");
    assert_eq!(rig.mirror.writes_in_flight(), 0);
}

#[test]
fn waiting_writes_are_bounded() {
    let (dev, ch) = amp();
    // A gain's value is 4 bytes.
    let limits = MirrorLimits {
        max_value_bytes: 3,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    let g = ch[0].gain.ono();
    assert_eq!(
        rig.set(g, oca_gain::PROP_GAIN, gain(0.0)),
        Err(Error::TooLarge)
    );
    let (dev, ch) = amp();
    let limits = MirrorLimits {
        max_changes: 1,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    let (g, m) = (ch[0].gain.ono(), ch[1].gain.ono());
    rig.set(g, oca_gain::PROP_GAIN, gain(-1.0)).unwrap();
    rig.set(g, oca_gain::PROP_GAIN, gain(-2.0)).unwrap();
    assert_eq!(
        rig.set(m, oca_gain::PROP_GAIN, gain(-1.0)),
        Err(Error::Busy)
    );
    rig.pump();
    rig.set(m, oca_gain::PROP_GAIN, gain(-1.0)).unwrap();
    rig.pump();
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -2.0);
    assert_eq!(rig.link.dev.with(ch[1].gain, |x, _| x.get()), -1.0);
}

/// A write's failure waiting in the feed still counts against
/// `max_changes` until it is taken: the feed never has to drop one.
#[test]
fn failures_not_taken_count_as_writes() {
    let (dev, ch) = amp();
    let limits = MirrorLimits {
        max_changes: 1,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    rig.changes();
    let (g, m) = (ch[0].gain.ono(), ch[1].gain.ono());
    rig.set(g, oca_gain::PROP_GAIN, gain(99.0)).unwrap();
    rig.pump();
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    assert_eq!(
        rig.set(m, oca_gain::PROP_GAIN, gain(-1.0)),
        Err(Error::Busy)
    );
    assert_eq!(
        rig.changes(),
        [Change::WriteFailed {
            ono: g,
            id: oca_gain::PROP_GAIN,
            error: Error::Status(OcaStatus::ParameterOutOfRange)
        }]
    );
    rig.set(m, oca_gain::PROP_GAIN, gain(-1.0)).unwrap();
}

/// One property set again and again while the device refuses every write
/// and the feed is not drained: the failures waiting stay bounded, `set`
/// turning `Busy` even for the property already written.
#[test]
fn refused_writes_of_one_property_do_not_grow_the_feed() {
    let (dev, ch) = amp();
    let limits = MirrorLimits {
        max_changes: 1,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    rig.changes();
    let g = ch[0].gain.ono();
    let mut busy = 0;
    for i in 0..40 {
        // Out of range: refused.
        // Two values a round: one goes out, one waits, so the
        // property always has a write not ended.
        for v in [99.0 + i as f32, 200.0 + i as f32] {
            match rig.set(g, oca_gain::PROP_GAIN, gain(v)) {
                Ok(()) => {}
                Err(Error::Busy) => busy += 1,
                Err(e) => panic!("{e:?}"),
            }
        }
        rig.round();
    }
    rig.pump();
    let failed = rig
        .changes()
        .into_iter()
        .filter(|c| matches!(c, Change::WriteFailed { .. }))
        .count();
    assert!(busy > 0);
    assert!((1..=3).contains(&failed), "{failed} failures waiting");
    // Drained, the property takes writes again.
    rig.set(g, oca_gain::PROP_GAIN, gain(-1.0)).unwrap();
}

#[test]
fn unwatched_write_leaves_the_copy_alone() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.changes();
    rig.set(g, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    rig.pump();
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -6.0);
    // Not watched: no property entry, no read.
    let entry = rig.mirror.object(g).unwrap();
    assert!(entry.property(oca_gain::PROP_GAIN).is_none());
    assert_eq!(sent_to(&rig, g, oca_gain::GET_GAIN), 0);
    assert_eq!(rig.changes(), []);
}

#[test]
fn busy_write_is_retried() {
    let (dev, _) = amp();
    let conn = Limits {
        max_queued_commands: 1,
        ..Limits::default()
    };
    let mut rig = Rig::with(dev, conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    let m = rig.mirror.find("Ch 1/Mute").unwrap();
    // Another user fills the connection's queue.
    while rig.link.conn.send(generic::role_of(1), 0).is_ok() {}
    rig.set(m, oca_mute::PROP_STATE, Value::Enum(1)).unwrap();
    rig.pump();
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    assert_eq!(sent_to(&rig, m, oca_mute::SET_STATE), 1);
}

#[test]
fn write_past_the_output_limit_fails() {
    let (dev, _) = amp();
    let conn = Limits {
        max_output_bytes: 2048,
        ..Limits::default()
    };
    let mut rig = Rig::with(dev, conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    let m = rig.mirror.find("Ch 1/Mute").unwrap();
    rig.changes();
    // Another user's command fills the bytes not yet transmitted.
    let fill = Call::raw(1, GET_ROLE, 0, vec![0; 2000], |_, _| Ok(()));
    rig.link.conn.send(fill, 0).unwrap();
    rig.set(m, oca_mute::PROP_STATE, Value::Enum(1)).unwrap();
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    assert_eq!(
        rig.changes(),
        [Change::WriteFailed {
            ono: m,
            id: oca_mute::PROP_STATE,
            error: Error::OutputFull
        }]
    );
    assert_eq!(rig.link.conn.closed(), None);
}

#[test]
fn sync_waits_out_a_full_output_buffer() {
    let (dev, ch) = amp();
    let conn = Limits {
        // Room for a few commands between transmits, not for the sync's.
        max_output_bytes: 120,
        ..Limits::default()
    };
    let mut rig = Rig::with(dev, conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(!rig.mirror.truncated());
    assert_eq!(rig.mirror.identity().model, "Virtual Amp");
    assert_eq!(rig.mirror.identity().serial, "0001");
    assert_eq!(
        rig.state(ch[1].gain.ono(), oca_gain::PROP_GAIN),
        ValueState::Current(gain(0.0))
    );
}

/// An output limit smaller than one command: the sync does not retry
/// for ever. Each command fails for good (`PduTooLarge`), as if refused:
/// the mirror reaches `Live`, truncated.
#[test]
fn an_output_limit_below_one_command_fails_the_commands() {
    let conn = Limits {
        max_output_bytes: 20,
        ..Limits::default()
    };
    let mut s = Scripted::with_limits(conn, MirrorLimits::default());
    s.serve(base);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(s.mirror.truncated());
    assert!(!s.mirror.root().unwrap().members_read);
}

// ---------------------------------------------------------------------
// Read-back and removal, against a script.

/// A script playing one gain, 4096, under the root: SetGain sets
/// `value` without notifying, GetGain answers it. The gain's subscribe is
/// refused when `refuse_sub`.
fn gain_script(c: &Sent, value: &Cell<f32>, refuse_sub: bool, listed: bool) -> Reply {
    if refuse_sub && subscribed_to(c) == Some(4096) {
        return refuse(OcaStatus::ProcessingFailed);
    }
    match (c.target, c.method) {
        (ROOT, GET_MEMBERS) if listed => one(&vec![member(4096, OCA_GAIN.class_id)]),
        (ROOT, GET_MEMBERS) => one(&Vec::<OcaObjectIdentification>::new()),
        (4096, GET_ROLE) => one(&String::from("g")),
        (4096, m) if m == oca_gain::GET_GAIN => gain_reply(value.get()),
        (4096, m) if m == oca_gain::SET_GAIN => {
            value.set(f32::from_be_bytes(c.params[..4].try_into().unwrap()));
            ok()
        }
        _ => base(c),
    }
}

fn gain_reads(s: &Scripted) -> usize {
    s.script
        .commands
        .iter()
        .filter(|c| c.target == 4096 && c.method == oca_gain::GET_GAIN)
        .count()
}

/// A scripted mirror, Live, with 4096 watched.
fn watched_gain(value: &Cell<f32>, refuse_sub: bool) -> Scripted {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| gain_script(c, value, refuse_sub, true));
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.serve(|c| gain_script(c, value, refuse_sub, true));
    assert_eq!(s.mirror.object(4096).unwrap().followed, !refuse_sub);
    s
}

#[test]
fn ok_without_a_notification_reads_back_once() {
    let value = Cell::new(0.0);
    let mut s = watched_gain(&value, false);
    let reads = gain_reads(&s);
    s.set(4096, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    s.serve(|c| gain_script(c, &value, false, true));
    assert_eq!(gain_reads(&s), reads + 1);
    let state = &s
        .mirror
        .object(4096)
        .unwrap()
        .property(oca_gain::PROP_GAIN)
        .unwrap()
        .state;
    assert_eq!(*state, ValueState::Current(gain(-6.0)));
}

#[test]
fn ok_after_a_notification_does_not_read_back() {
    let value = Cell::new(0.0);
    let mut s = watched_gain(&value, false);
    let reads = gain_reads(&s);
    s.set(4096, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    let sent = s.script.read(&mut s.conn);
    assert_eq!(sent.len(), 1);
    let note = changed(oca_gain::PROP_GAIN, &(-6.0f32).to_be_bytes());
    s.notify(&Script::notification2(4096, PROPERTY_CHANGED, false, &note));
    s.notify(&Script::answer(sent[0].handle, 0, 0, &[]));
    s.serve(|c| gain_script(c, &value, false, true));
    assert_eq!(gain_reads(&s), reads);
    let state = &s
        .mirror
        .object(4096)
        .unwrap()
        .property(oca_gain::PROP_GAIN)
        .unwrap()
        .state;
    assert_eq!(*state, ValueState::Current(gain(-6.0)));
}

#[test]
fn not_followed_object_always_reads_back() {
    let value = Cell::new(0.0);
    let mut s = watched_gain(&value, true);
    let reads = gain_reads(&s);
    s.set(4096, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    s.serve(|c| gain_script(c, &value, true, true));
    assert_eq!(gain_reads(&s), reads + 1);
    let state = &s
        .mirror
        .object(4096)
        .unwrap()
        .property(oca_gain::PROP_GAIN)
        .unwrap()
        .state;
    assert_eq!(*state, ValueState::Current(gain(-6.0)));
}

#[test]
fn removed_object_fails_its_write() {
    let value = Cell::new(0.0);
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| gain_script(c, &value, false, true));
    s.changes();
    s.set(4096, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    let sent = s.script.read(&mut s.conn);
    // The root no longer lists the gain before the write is answered.
    let list = to_bytes(&Vec::<OcaObjectIdentification>::new()).unwrap();
    s.notify(&Script::notification2(
        ROOT,
        PROPERTY_CHANGED,
        false,
        &changed(MEMBERS, &list),
    ));
    s.serve(|c| gain_script(c, &value, false, false));
    assert!(s.mirror.object(4096).is_none());
    assert_eq!(s.mirror.writes_in_flight(), 0);
    let mut changes = s.changes();
    changes.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        changes,
        [
            Change::ObjectRemoved(4096),
            Change::WriteFailed {
                ono: 4096,
                id: oca_gain::PROP_GAIN,
                error: Error::UnknownObject
            }
        ]
    );
    // Its answer comes late, and is the mirror's, doing nothing.
    assert!(s.notify(&Script::answer(sent[0].handle, 0, 0, &[])));
    assert_eq!(s.changes(), []);
}

#[test]
fn notification_of_another_value_does_not_confirm_a_write() {
    let value = Cell::new(0.0);
    let mut s = watched_gain(&value, false);
    let reads = gain_reads(&s);
    s.set(4096, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    let sent = s.script.read(&mut s.conn);
    assert_eq!(sent.len(), 1);
    // The device takes -6 but notifies only the value it had before.
    value.set(-6.0);
    let note = changed(oca_gain::PROP_GAIN, &0.0f32.to_be_bytes());
    s.notify(&Script::notification2(4096, PROPERTY_CHANGED, false, &note));
    s.notify(&Script::answer(sent[0].handle, 0, 0, &[]));
    s.serve(|c| gain_script(c, &value, false, true));
    assert_eq!(gain_reads(&s), reads + 1, "read back");
    let state = &s
        .mirror
        .object(4096)
        .unwrap()
        .property(oca_gain::PROP_GAIN)
        .unwrap()
        .state;
    assert_eq!(*state, ValueState::Current(gain(-6.0)));
}

#[test]
fn unwatch_during_a_write_still_sends_the_waiting_value() {
    let value = Cell::new(0.0);
    let mut s = watched_gain(&value, false);
    let reads = gain_reads(&s);
    s.set(4096, oca_gain::PROP_GAIN, gain(-6.0)).unwrap();
    let sent = s.script.read(&mut s.conn);
    assert_eq!(sent.len(), 1);
    s.set(4096, oca_gain::PROP_GAIN, gain(-4.0)).unwrap();
    s.mirror.unwatch(&mut s.conn, 4096, 0);
    value.set(-6.0);
    s.notify(&Script::answer(sent[0].handle, 0, 0, &[]));
    s.serve(|c| gain_script(c, &value, false, true));
    assert_eq!(value.get(), -4.0, "the waiting value was sent");
    assert_eq!(s.mirror.writes_in_flight(), 0);
    assert_eq!(gain_reads(&s), reads, "no read-back");
    let e = s.mirror.object(4096).unwrap();
    assert!(!e.watched);
    assert!(e.property(oca_gain::PROP_GAIN).is_none());
}
