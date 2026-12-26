// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A device that stops notifying on a connection that lives on: the mirror
//! does not go on showing old values as current. Notifications turned off
//! for all and back (AES70-2-2024 Annex A, OcaSubscriptionManager 3.3 and
//! 3.4, events 3.1 and 3.2), a subscription the device ended (AES70-1-2024
//! 9.2.3; AES70-3-2024 6.2.4.7), and one that says nothing at all.

#![allow(deprecated)]

mod support;

use anyway_control_client::generated::calls::oca_subscription_manager as calls;
use anyway_control_client::mirror::{Change, MirrorLimits, MirrorState, ValueState};
use anyway_control_client::{Connection, Limits};
use anyway_control_device::SessionId;
use anyway_control_model::{
    oca_gain, oca_root, oca_subscription_manager as sm, oca_worker, OcaObjectListEventData,
    OcaStatus, OCA_GAIN,
};
use anyway_control_ocp1::{to_bytes, ExceptionData, Value};
use std::collections::BTreeMap;
use support::mirror::{
    amp, base, changed, gain_reply, member, one, refuse, subscribed_to, Channel, Reply, Rig,
    Scripted, GET_MEMBERS, GET_ROLE, PROPERTY_CHANGED, ROOT, SUBSCRIPTION_MANAGER,
};
use support::{Script, Sent};

const GAIN: anyway_control_model::PropertyId = oca_gain::PROP_GAIN;

fn db(v: f32) -> Value {
    Value::F32(v)
}

// ---------------------------------------------------------------------
// A real device, and another controller on it.

/// Another controller's connection to the rig's device.
struct Other {
    conn: Connection,
    session: SessionId,
}

impl Other {
    fn new(rig: &mut Rig) -> Other {
        let session = rig.link.dev.connect(rig.link.now).unwrap().session;
        Other {
            conn: Connection::new(Limits::default(), rig.link.now),
            session,
        }
    }

    fn off(&mut self, rig: &mut Rig) {
        let call = calls::disable_notifications(SUBSCRIPTION_MANAGER);
        self.conn.send(call, rig.link.now).unwrap();
        self.send(rig);
    }

    fn on(&mut self, rig: &mut Rig) {
        let call = calls::re_enable_notifications(SUBSCRIPTION_MANAGER);
        self.conn.send(call, rig.link.now).unwrap();
        self.send(rig);
    }

    fn send(&mut self, rig: &mut Rig) {
        let bytes = self.conn.transmit();
        rig.link.dev.receive(self.session, &bytes, rig.link.now);
        rig.pump();
    }
}

fn set_on_device(rig: &mut Rig, c: &Channel, v: f32) {
    let set = rig.link.dev.with(c.gain, |g, cx| g.set(cx, v));
    assert_eq!(set, Ok(()));
    rig.pump();
}

#[test]
fn notifications_off_make_every_value_stale_and_back_on_reads_what_changed() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let (g1, g2) = (ch[0].gain.ono(), ch[1].gain.ono());
    rig.watch(g1);
    rig.watch(g2);
    rig.changes();
    assert!(rig.mirror.notifications_on());

    let mut other = Other::new(&mut rig);
    other.off(&mut rig);
    assert!(!rig.mirror.notifications_on());
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(rig.changes(), [Change::Notifications { on: false }]);
    set_on_device(&mut rig, &ch[0], -20.0);
    assert_eq!(rig.state(g1, GAIN), ValueState::Stale(db(0.0)));
    assert_eq!(rig.state(g2, GAIN), ValueState::Stale(db(0.0)));

    // Back: the object listed is read again, the other is taken at its word.
    rig.sent.clear();
    other.on(&mut rig);
    assert!(rig.mirror.notifications_on());
    assert_eq!(rig.state(g1, GAIN), ValueState::Current(db(-20.0)));
    assert_eq!(rig.state(g2, GAIN), ValueState::Current(db(0.0)));
    assert!(rig.sent.contains(&(g1, oca_gain::GET_GAIN)));
    assert!(rig.sent.iter().all(|(o, _)| *o == g1), "{:?}", rig.sent);
    let changes = rig.changes();
    assert_eq!(changes[0], Change::Notifications { on: true });
    assert!(changes.contains(&Change::Property { ono: g1, id: GAIN }));
}

/// The controller that turned them off goes: the device turns them on.
#[test]
fn the_other_controller_leaving_brings_notifications_back() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    let mut other = Other::new(&mut rig);
    other.off(&mut rig);
    set_on_device(&mut rig, &ch[0], -20.0);
    rig.link.dev.disconnect(other.session);
    rig.pump();
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-20.0)));
}

/// Turned off before this controller came: nothing says so, but the list
/// given when they are back is read, and a write is read back as ever.
#[test]
fn notifications_off_before_the_connection_are_recovered_from() {
    let (dev, ch) = amp();
    let mut rig = Rig::new(dev, MirrorLimits::default());
    let mut other = Other::new(&mut rig);
    other.off(&mut rig);
    rig.start();
    rig.pump();
    let g = ch[0].gain.ono();
    rig.watch(g);
    set_on_device(&mut rig, &ch[0], -20.0);
    assert_eq!(
        rig.state(g, GAIN),
        ValueState::Current(db(0.0)),
        "the limit"
    );
    other.on(&mut rig);
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-20.0)));
}

/// A value read or written while notifications are off is shown, `Stale`;
/// a loss and recovery start over.
#[test]
fn values_read_while_off_are_stale_and_a_recovery_starts_over() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    let mut other = Other::new(&mut rig);
    other.off(&mut rig);
    rig.watch(g);
    assert_eq!(rig.state(g, GAIN), ValueState::Stale(db(0.0)));
    rig.set(g, GAIN, db(-3.0)).unwrap();
    rig.pump();
    assert_eq!(rig.state(g, GAIN), ValueState::Stale(db(-3.0)));
    rig.lose();
    assert!(rig.mirror.notifications_on());
    assert_eq!(rig.mirror.next_timeout(), None);
    other.on(&mut rig);
    rig.reconnect();
    rig.start();
    rig.pump();
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-3.0)));
}

// ---------------------------------------------------------------------
// A scripted device, with time.

/// One round of events at `now`, every command answered by `respond`,
/// until nothing moves; the commands sent. After it the mirror has nothing
/// due in the past.
fn serve_at(s: &mut Scripted, now: u64, mut respond: impl FnMut(&Sent) -> Reply) -> Vec<Sent> {
    let mut all = Vec::new();
    loop {
        s.mirror.turn(&mut s.conn, now);
        let sent = s.script.read(&mut s.conn);
        for c in &sent {
            let (status, count, params) = respond(c);
            s.conn
                .receive(&Script::answer(c.handle, status, count, &params), now);
        }
        let mut events = false;
        while let Some(e) = s.conn.poll_event() {
            events = true;
            s.mirror.handle(&mut s.conn, &e, now);
        }
        if sent.is_empty() && !events {
            let next = s.mirror.next_timeout();
            assert!(next.is_none_or(|t| t > now), "{next:?} at {now}");
            return all;
        }
        all.extend(sent);
    }
}

fn notify_at(s: &mut Scripted, now: u64, pdu: &[u8]) {
    s.conn.receive(pdu, now);
    while let Some(e) = s.conn.poll_event() {
        s.mirror.handle(&mut s.conn, &e, now);
    }
}

/// `n` gains from 4096 on, all at `value`.
fn gains(n: u32, value: f32) -> impl Fn(&Sent) -> Reply {
    let list: Vec<_> = (0..n)
        .map(|i| member(4096 + i, OCA_GAIN.class_id))
        .collect();
    move |c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&list),
        (o, GET_ROLE) if o != ROOT => one(&format!("g{o}")),
        (o, oca_gain::GET_GAIN) if o >= 4096 => gain_reply(value),
        _ => base(c),
    }
}

/// A live mirror of `n` gains, all watched, no keep-alives.
fn watched(n: u32, limits: MirrorLimits) -> Scripted {
    let mut conn = Limits::default();
    conn.keep_alive_ms = 0;
    let mut s = Scripted::with_limits(conn, limits);
    s.mirror.watch_all(&mut s.conn, 0);
    serve_at(&mut s, 0, gains(n, 0.0));
    assert_eq!(s.mirror.state(), MirrorState::Live);
    s.changes();
    s
}

/// The limits without the slow re-reads.
fn no_recheck() -> MirrorLimits {
    let mut limits = MirrorLimits::default();
    limits.recheck_ms = 0;
    limits.quiet_recheck_ms = 0;
    limits
}

fn gain(s: &Scripted, ono: u32) -> ValueState {
    let object = s.mirror.object(ono).unwrap();
    object.property(GAIN).unwrap().state.clone()
}

fn exception(ono: u32, try_again: bool) -> Vec<u8> {
    let data = to_bytes(&ExceptionData {
        kind: ExceptionData::CANCELLED_BY_DEVICE,
        try_again,
        data: Vec::new(),
    });
    Script::notification2(ono, PROPERTY_CHANGED, true, &data.unwrap())
}

#[test]
fn an_ended_subscription_is_made_again() {
    let mut s = watched(2, no_recheck());
    notify_at(&mut s, 10_000, &exception(4096, true));
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(0.0)));
    assert_eq!(gain(&s, 4097), ValueState::Current(db(0.0)));
    assert!(!s.mirror.object(4096).unwrap().followed);
    assert_eq!(s.mirror.next_timeout(), Some(11_000));
    assert!(serve_at(&mut s, 10_999, gains(2, -9.0)).is_empty());
    let sent = serve_at(&mut s, 11_000, gains(2, -9.0));
    assert_eq!(subscribed_to(&sent[0]), Some(4096));
    assert!(sent[1..].iter().all(|c| c.target == 4096));
    assert_eq!(gain(&s, 4096), ValueState::Current(db(-9.0)));
    assert!(s.mirror.object(4096).unwrap().followed);
    assert_eq!(s.mirror.next_timeout(), None);
    // It is followed in fact.
    let data = changed(GAIN, &4.0f32.to_be_bytes());
    let pdu = Script::notification2(4096, PROPERTY_CHANGED, false, &data);
    notify_at(&mut s, 11_001, &pdu);
    assert_eq!(gain(&s, 4096), ValueState::Current(db(4.0)));
}

/// A device that refuses for ever is asked after 1 s, then after waits
/// doubling to a minute; every object ended is asked for in the same round.
#[test]
fn subscribing_again_backs_off() {
    let mut s = watched(3, no_recheck());
    for o in 4096..4099 {
        notify_at(&mut s, 0, &exception(o, true));
    }
    let refuse_all = |c: &Sent| match subscribed_to(c) {
        Some(_) => refuse(OcaStatus::BufferOverflow),
        None => gains(3, 1.0)(c),
    };
    let mut rounds = Vec::new();
    while rounds.len() < 9 {
        let now = s.mirror.next_timeout().unwrap();
        let sent = serve_at(&mut s, now, refuse_all);
        let asked: Vec<u32> = sent.iter().filter_map(subscribed_to).collect();
        assert_eq!(asked, [4096, 4097, 4098]);
        assert_eq!(gain(&s, 4096), ValueState::Stale(db(1.0)), "read, stale");
        rounds.push(now / 1000);
    }
    assert_eq!(rounds, [1, 3, 7, 15, 31, 63, 123, 183, 243]);
    // Taken at last, and well for a minute: the next starts at 1 s again.
    let now = s.mirror.next_timeout().unwrap();
    serve_at(&mut s, now, gains(3, 2.0));
    assert_eq!(gain(&s, 4098), ValueState::Current(db(2.0)));
    assert_eq!(s.mirror.next_timeout(), None);
    notify_at(&mut s, now + 60_000, &exception(4097, true));
    assert_eq!(s.mirror.next_timeout(), Some(now + 61_000));
    // Unwatched meanwhile: nothing is asked.
    s.mirror.unwatch(&mut s.conn, 4097, now + 60_001);
    let sent = serve_at(&mut s, now + 61_000, gains(3, 2.0));
    assert!(sent.is_empty(), "{sent:?}");
}

/// The device says not to try again: the mirror does not, until asked.
#[test]
fn try_again_false_is_honoured() {
    let mut s = watched(1, no_recheck());
    notify_at(&mut s, 0, &exception(4096, false));
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(0.0)));
    assert_eq!(s.mirror.next_timeout(), None);
    assert!(serve_at(&mut s, 600_000, gains(1, 1.0)).is_empty());
    s.mirror.watch(&mut s.conn, 4096, 600_001);
    serve_at(&mut s, 600_001, gains(1, 1.0));
    assert_eq!(gain(&s, 4096), ValueState::Current(db(1.0)));
    assert!(s.mirror.object(4096).unwrap().followed);
}

fn off() -> Vec<u8> {
    let event = sm::EVENT_NOTIFICATIONS_DISABLED;
    Script::notification2(SUBSCRIPTION_MANAGER, event, false, &[])
}

fn back(object_list: Vec<u32>) -> Vec<u8> {
    let data = to_bytes(&OcaObjectListEventData { object_list }).unwrap();
    let event = sm::EVENT_SYNCHRONIZE_STATE;
    Script::notification2(SUBSCRIPTION_MANAGER, event, false, &data)
}

/// A change that comes a second or more after `NotificationsDisabled` says
/// notifications are back, with no word of what was missed: all is read.
#[test]
fn a_change_after_the_grace_time_says_they_are_back() {
    let mut s = watched(2, no_recheck());
    notify_at(&mut s, 1_000, &off());
    let data = changed(GAIN, &4.0f32.to_be_bytes());
    let pdu = Script::notification2(4096, PROPERTY_CHANGED, false, &data);
    notify_at(&mut s, 1_999, &pdu);
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(4.0)), "on its way");
    notify_at(&mut s, 2_000, &pdu);
    assert!(s.mirror.notifications_on());
    serve_at(&mut s, 2_000, gains(2, 7.0));
    assert_eq!(gain(&s, 4096), ValueState::Current(db(7.0)));
    assert_eq!(gain(&s, 4097), ValueState::Current(db(7.0)));
}

/// A device flapping between off and on, its answers never coming, costs
/// neither commands without bound nor a feed without bound.
#[test]
fn flapping_is_bounded() {
    let mut limits = no_recheck();
    limits.max_changes = 50;
    let mut s = watched(10, limits);
    let all: Vec<u32> = (0..10_000).collect();
    for _ in 0..1000 {
        notify_at(&mut s, 0, &off());
        notify_at(&mut s, 0, &back(all.clone()));
        // Data that is no list at all.
        let event = sm::EVENT_SYNCHRONIZE_STATE;
        let bad = Script::notification2(SUBSCRIPTION_MANAGER, event, false, &[0xff]);
        notify_at(&mut s, 0, &bad);
    }
    let reads: usize = s
        .mirror
        .objects()
        .map(|o| {
            o.properties
                .iter()
                .filter(|p| p.info.getter.is_some())
                .count()
                + 2
        })
        .sum();
    let changes = s.changes();
    assert!(changes.len() <= 101, "{}", changes.len());
    assert!(changes.contains(&Change::Overflow));
    let sent = serve_at(&mut s, 0, gains(10, 0.0));
    // Each queued once, besides at most 32 on their way.
    assert!(sent.len() <= reads + 32, "{} of {reads}", sent.len());
    assert_eq!(gain(&s, 4096), ValueState::Current(db(0.0)));
}

/// The backstop: a device that says nothing is found out within a pass; a
/// value that has not changed gives no change.
#[test]
fn a_silent_change_is_found_by_the_slow_re_read() {
    let mut s = watched(1, MirrorLimits::default());
    let mut now = 0;
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= 1_300_000) {
        now = at;
        serve_at(&mut s, now, gains(1, 0.0));
    }
    assert!(s.changes().is_empty(), "nothing differs");
    // The gain moves, and no notification comes.
    let moved = now;
    while gain(&s, 4096) == ValueState::Current(db(0.0)) {
        now = s.mirror.next_timeout().unwrap();
        assert!(now <= moved + 601_000, "not found within a pass");
        serve_at(&mut s, now, gains(1, -20.0));
    }
    assert_eq!(gain(&s, 4096), ValueState::Current(db(-20.0)));
    let id = GAIN;
    assert_eq!(s.changes(), [Change::Property { ono: 4096, id }]);
}

/// B-2026-12-22-d: while the device is quiet (its notifications are off, or it
/// ended a subscription) what is `Stale` is read again within
/// `quiet_recheck_ms`, not only at the pace of the slow re-read of everything
/// (10 minutes, and 5 s a value); the values that are `Current` are not.
#[test]
fn what_is_stale_because_the_device_is_quiet_is_read_again_soon() {
    // Notifications off.
    let mut s = watched(2, MirrorLimits::default());
    notify_at(&mut s, 1_000, &off());
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(0.0)));
    let mut reads = 0;
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= 40_000) {
        reads += serve_at(&mut s, at, gains(2, -5.0)).len();
    }
    assert_eq!(
        gain(&s, 4096),
        ValueState::Stale(db(-5.0)),
        "read again, still stale"
    );
    assert_eq!(gain(&s, 4097), ValueState::Stale(db(-5.0)));
    assert!(reads >= 2, "{reads}");
    // The other controller turns them on again: nothing is stale, so
    // nothing is read at that pace any more.
    notify_at(&mut s, 41_000, &back(Vec::new()));
    assert_eq!(gain(&s, 4096), ValueState::Current(db(-5.0)));
    let again: usize = (0..3)
        .map(|n| serve_at(&mut s, 41_000 + n * 30_000, gains(2, -5.0)).len())
        .sum();
    assert!(again <= 1, "{again}");
    // One object whose subscription the device ended and does not let be made
    // again: only its values are read again.
    let mut s = watched(2, MirrorLimits::default());
    notify_at(&mut s, 1_000, &exception(4096, false));
    let mut asked = Vec::new();
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= 40_000) {
        asked.extend(
            serve_at(&mut s, at, gains(2, -7.0))
                .into_iter()
                .map(|c| c.target),
        );
    }
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(-7.0)));
    assert_eq!(gain(&s, 4097), ValueState::Current(db(0.0)), "not read");
    assert!(asked.iter().all(|&o| o == 4096), "{asked:?}");
    // Off by the setting: as before.
    let mut limits = MirrorLimits::default();
    limits.quiet_recheck_ms = 0;
    let mut s = watched(2, limits);
    notify_at(&mut s, 1_000, &off());
    let mut reads = 0;
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= 40_000) {
        reads += serve_at(&mut s, at, gains(2, -5.0)).len();
    }
    assert_eq!(reads, 0);
}

/// The slow re-reads cost a small device little however many controllers
/// it has: on 300 gains one mirror sends a command every 5 s, so sixteen
/// send 3.2 a second in all; and what never changes (Lockable, Role,
/// Owner) is not read again.
#[test]
fn the_slow_re_read_is_gentle_on_an_idle_device() {
    const N: u32 = 300;
    let answer = |c: &Sent| match c.method {
        // Every getter answers, so that only the choice keeps one out.
        oca_root::GET_LOCKABLE | oca_worker::GET_ENABLED => one(&true),
        oca_root::GET_LOCK_STATE => one(&0u8),
        oca_worker::GET_OWNER if c.target != ROOT => one(&ROOT),
        oca_worker::GET_LABEL => one(&String::from("L")),
        _ => gains(N, 0.0)(c),
    };
    let mut conn = Limits::default();
    conn.keep_alive_ms = 0;
    let mut s = Scripted::with_limits(conn, MirrorLimits::default());
    s.mirror.watch_all(&mut s.conn, 0);
    serve_at(&mut s, 0, answer);
    let mut reads = BTreeMap::new();
    // One pass: 300 gains of 4 values, and the root's.
    let pass = 1_210 * 5_000;
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= pass) {
        let sent = serve_at(&mut s, at, answer);
        assert!(sent.len() <= 1, "one at a time");
        for c in sent {
            *reads.entry((c.target, c.method)).or_insert(0u32) += 1;
        }
    }
    let commands: u32 = reads.values().sum();
    let sixteen = 16.0 * f64::from(commands) / (pass as f64 / 1000.0);
    assert!(sixteen <= 3.3, "{sixteen} a second from 16 controllers");
    for o in 4096..4096 + N {
        for m in [
            oca_gain::GET_GAIN,
            oca_worker::GET_LABEL,
            oca_worker::GET_ENABLED,
            oca_root::GET_LOCK_STATE,
        ] {
            assert!(reads.contains_key(&(o, m)), "{o} {m:?} read in a pass");
        }
    }
    let fixed = [
        oca_root::GET_LOCKABLE,
        oca_root::GET_ROLE,
        oca_worker::GET_OWNER,
    ];
    assert!(reads.keys().all(|(_, m)| !fixed.contains(m)));
}

/// `SynchronizeState` while a new connection is being read, with no
/// `NotificationsDisabled` on it before: what was known before the loss
/// stays `Stale` until it is read, and nothing says "on".
#[test]
fn a_back_during_a_recovery_makes_nothing_current() {
    let mut s = watched(2, no_recheck());
    s.mirror.connection_lost();
    s.reconnect();
    s.start();
    // Subscribed to the manager; the values are not read yet.
    let sent = s.script.read(&mut s.conn);
    for c in sent.iter().filter(|c| c.target == SUBSCRIPTION_MANAGER) {
        s.conn.receive(&Script::answer(c.handle, 0, 0, &[]), 0);
    }
    s.changes();
    notify_at(&mut s, 0, &back(vec![]));
    assert_eq!(s.mirror.state(), MirrorState::Syncing);
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(0.0)));
    assert!(!s.changes().contains(&Change::Notifications { on: true }));
}

/// Off and back within a recovery: every value is read before it is
/// `Current`, whatever the list says, for the old ones are from before the
/// loss.
#[test]
fn off_and_back_during_a_recovery_reads_everything() {
    let mut s = watched(2, no_recheck());
    s.mirror.connection_lost();
    s.reconnect();
    s.start();
    let sent = s.script.read(&mut s.conn);
    for c in sent.iter() {
        let (status, count, params) = gains(2, 7.0)(c);
        s.conn
            .receive(&Script::answer(c.handle, status, count, &params), 0);
    }
    notify_at(&mut s, 0, &off());
    notify_at(&mut s, 0, &back(vec![]));
    assert_eq!(s.mirror.state(), MirrorState::Syncing);
    assert_eq!(gain(&s, 4096), ValueState::Stale(db(0.0)));
    serve_at(&mut s, 0, gains(2, 7.0));
    assert_eq!(s.mirror.state(), MirrorState::Live);
    for o in [4096, 4097] {
        assert_eq!(gain(&s, o), ValueState::Current(db(7.0)));
    }
}

/// A re-read not answered in time leaves the value as it was, and one the
/// device now refuses shows so.
#[test]
fn a_re_read_that_fails() {
    let mut s = watched(1, MirrorLimits::default());
    let mut now = 0;
    let mut waiting = 0;
    while waiting == 0 {
        now = s.mirror.next_timeout().unwrap();
        s.mirror.turn(&mut s.conn, now);
        let sent = s.script.read(&mut s.conn);
        assert!(sent.len() <= 1, "one at a time");
        waiting = sent
            .iter()
            .filter(|c| c.method == oca_gain::GET_GAIN)
            .count();
        for c in sent.iter().filter(|c| c.method != oca_gain::GET_GAIN) {
            let (status, count, params) = gains(1, 0.0)(c);
            let answer = Script::answer(c.handle, status, count, &params);
            notify_at(&mut s, now, &answer);
        }
    }
    assert_eq!(s.mirror.next_timeout(), None, "none while one is out");
    s.time_out(now + 5_000);
    assert_eq!(gain(&s, 4096), ValueState::Current(db(0.0)));
    // The next went out as that one timed out.
    now += 5_000;
    while matches!(gain(&s, 4096), ValueState::Current(_)) {
        serve_at(&mut s, now, |c| match c.method {
            oca_gain::GET_GAIN => refuse(OcaStatus::DeviceError),
            _ => gains(1, 0.0)(c),
        });
        now = s.mirror.next_timeout().unwrap();
    }
    assert!(matches!(gain(&s, 4096), ValueState::Unreadable(_)));
}

/// One subscription the device ended for good must not end the slow re-read
/// of the other values: a silent change of another object is still found by
/// the pass over everything (`recheck_ms`), while the stale one is read at
/// its own pace.
#[test]
fn one_lapse_for_good_does_not_end_the_slow_re_read_of_the_rest() {
    let mut s = watched(2, MirrorLimits::default());
    notify_at(&mut s, 1_000, &exception(4096, false));
    let (mut stale_reads, mut other_reads) = (0, 0);
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= 3_600_000) {
        for c in serve_at(&mut s, at, gains(2, -7.0)) {
            if c.target == 4096 {
                stale_reads += 1;
            } else {
                other_reads += 1;
            }
        }
    }
    assert_eq!(
        gain(&s, 4097),
        ValueState::Current(db(-7.0)),
        "never read in 1 h"
    );
    assert!(other_reads >= 5, "{other_reads} reads of the other in 1 h");
    assert!(stale_reads >= 100, "{stale_reads} reads of the stale one");
}

/// Neither pass starves the other when both are due all the time: many
/// stale values and many others.
#[test]
fn the_quiet_pass_does_not_starve_the_slow_one_either() {
    let mut s = watched(60, MirrorLimits::default());
    for o in 4096..4126 {
        notify_at(&mut s, 1_000, &exception(o, false));
    }
    let mut seen = std::collections::BTreeSet::new();
    while let Some(at) = s.mirror.next_timeout().filter(|&t| t <= 3_600_000) {
        for c in serve_at(&mut s, at, gains(60, -7.0)) {
            if c.target >= 4126 {
                seen.insert(c.target);
            }
        }
    }
    assert_eq!(seen.len(), 30, "the others read in 1 h: {}", seen.len());
}

/// Many quiet devices on one controller: with a budget shared by their
/// mirrors the quiet re-reads of all of them together stay at its rate, and a
/// pass over all devices takes devices / rate.
#[test]
fn the_quiet_re_reads_of_many_devices_share_one_budget() {
    use anyway_control_client::mirror::QuietBudget;
    use std::sync::Arc;
    for (devices, per_second) in [(10usize, 20u32), (100, 20), (500, 20)] {
        let mut limits = MirrorLimits::default();
        limits.recheck_ms = 0;
        limits.quiet_budget = Some(Arc::new(QuietBudget::new(per_second)));
        let mut all: Vec<_> = (0..devices).map(|_| watched(3, limits.clone())).collect();
        for s in &mut all {
            notify_at(s, 1_000, &off());
        }
        let mut per_second_reads = std::collections::BTreeMap::<u64, u32>::new();
        let mut first_read: Vec<Option<u64>> = vec![None; devices];
        loop {
            let Some(at) = all
                .iter()
                .filter_map(|s| s.mirror.next_timeout())
                .min()
                .filter(|&t| t <= 61_000)
            else {
                break;
            };
            for (i, s) in all.iter_mut().enumerate() {
                if s.mirror.next_timeout().is_some_and(|t| t <= at) {
                    let n = serve_at(s, at, gains(3, -5.0)).len() as u32;
                    if n > 0 {
                        *per_second_reads.entry(at / 1_000).or_default() += n;
                        first_read[i].get_or_insert(at);
                    }
                }
            }
        }
        let busiest = per_second_reads.values().max().copied().unwrap_or(0);
        let last_first = first_read
            .iter()
            .map(|t| t.unwrap_or(u64::MAX))
            .max()
            .unwrap();
        println!(
            "{devices} devices: busiest second {busiest} reads, all read once by {last_first} ms"
        );
        assert!(
            busiest <= per_second + 1,
            "{devices}: {busiest} reads in one second"
        );
        // Each device is read after 1 s + its own spacing (10 s for 3 values)
        // at the soonest; the budget adds devices / rate to the last.
        let bound = 1_000 + 10_000 + 1_000 * devices as u64 / u64::from(per_second) + 1_000;
        assert!(
            last_first <= bound,
            "{devices}: the last device read at {last_first} ms, bound {bound}"
        );
    }
}
