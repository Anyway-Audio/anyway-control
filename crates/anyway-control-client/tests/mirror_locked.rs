// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Another controller's LockNoReadWrite (AES70-1-2024 clause 26 rule 5:
//! only the lockholder reads the object). The device sends this controller
//! no value of the object meanwhile, so the mirror must not go on showing
//! what it holds as current: the values are `Stale`, the object is said to
//! be locked by another controller, and everything is read again when the
//! lock ends.

mod support;

use anyway_control_client::generated::calls::oca_root as calls;
use anyway_control_client::mirror::{Change, MirrorLimits, ValueState};
use anyway_control_client::{Call, Connection, Error, Limits};
use anyway_control_device::SessionId;
use anyway_control_model::object_numbers::DEVICE_MANAGER;
use anyway_control_model::{oca_gain, OcaStatus};
use anyway_control_ocp1::Value;
use support::mirror::{amp, Channel, Rig};

const GAIN: anyway_control_model::PropertyId = oca_gain::PROP_GAIN;

fn db(v: f32) -> Value {
    Value::F32(v)
}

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

    fn call(&mut self, rig: &mut Rig, call: Call<()>) {
        self.conn.send(call, rig.link.now).unwrap();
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

fn locked(ono: u32, locked: bool) -> Change {
    Change::Locked { ono, locked }
}

#[test]
fn another_controllers_lock_makes_the_values_stale_and_its_end_reads_them_again() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let (g1, g2) = (ch[0].gain.ono(), ch[1].gain.ono());
    rig.watch(g1);
    rig.watch(g2);
    rig.changes();
    assert!(!rig.mirror.locked_by_another(g1));

    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_read_write(g1));
    assert!(rig.mirror.locked_by_another(g1));
    assert!(!rig.mirror.locked_by_another(g2));
    assert_eq!(rig.state(g1, GAIN), ValueState::Stale(db(0.0)));
    assert_eq!(rig.state(g2, GAIN), ValueState::Current(db(0.0)));
    let changes = rig.changes();
    assert_eq!(
        changes.iter().filter(|c| **c == locked(g1, true)).count(),
        1,
        "{changes:?}"
    );
    assert!(changes.contains(&Change::Property { ono: g1, id: GAIN }));

    // The device changes it: nothing is sent here, and the old value is
    // never shown as current.
    set_on_device(&mut rig, &ch[0], -20.0);
    assert_eq!(rig.state(g1, GAIN), ValueState::Stale(db(0.0)));
    assert!(!rig
        .changes()
        .contains(&Change::Property { ono: g1, id: GAIN }));

    // The lock ends: read again.
    other.call(&mut rig, calls::unlock(g1));
    assert!(!rig.mirror.locked_by_another(g1));
    assert_eq!(rig.state(g1, GAIN), ValueState::Current(db(-20.0)));
    let changes = rig.changes();
    assert!(changes.contains(&locked(g1, false)), "{changes:?}");
    assert!(changes.contains(&Change::Property { ono: g1, id: GAIN }));
    // And followed as before.
    set_on_device(&mut rig, &ch[0], -30.0);
    assert_eq!(rig.state(g1, GAIN), ValueState::Current(db(-30.0)));
}

/// The lockholder leaving ends the lock as Unlock does.
#[test]
fn the_lockholder_leaving_reads_the_values_again() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_read_write(g));
    set_on_device(&mut rig, &ch[0], -20.0);
    assert_eq!(rig.state(g, GAIN), ValueState::Stale(db(0.0)));
    rig.link.dev.disconnect(other.session);
    rig.pump();
    assert!(!rig.mirror.locked_by_another(g));
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-20.0)));
}

/// The device's own code breaking the lock (`Device::release_lock`, what
/// secure control's `Security::break_lock` calls) ends it as Unlock does:
/// what was withheld is read again.
#[test]
fn a_lock_the_device_breaks_reads_the_values_again() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_read_write(g));
    set_on_device(&mut rig, &ch[0], -20.0);
    assert_eq!(rig.state(g, GAIN), ValueState::Stale(db(0.0)));
    assert!(rig.link.dev.release_lock(g));
    rig.pump();
    assert!(!rig.mirror.locked_by_another(g));
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-20.0)));
    // The session that held it is still there, and no longer alone.
    set_on_device(&mut rig, &ch[0], -30.0);
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-30.0)));
}

/// The mirror's own connection holds the lock: it reads, it is notified,
/// nothing is stale.
#[test]
fn the_lockholders_own_mirror_stays_current() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.changes();
    let now = rig.link.now;
    rig.link
        .conn
        .send(calls::set_lock_no_read_write(g), now)
        .unwrap();
    rig.pump();
    set_on_device(&mut rig, &ch[0], -20.0);
    assert!(!rig.mirror.locked_by_another(g));
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-20.0)));
    assert!(!rig
        .changes()
        .iter()
        .any(|c| matches!(c, Change::Locked { .. })));
}

/// LockNoWrite leaves reads: nothing is stale.
#[test]
fn another_controllers_no_write_lock_leaves_the_values_current() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_write(g));
    set_on_device(&mut rig, &ch[0], -20.0);
    assert!(!rig.mirror.locked_by_another(g));
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(-20.0)));
}

/// A lock on the device manager locks every object. With the device
/// manager watched its lock state is notified, and every watched object is
/// read again at once, at the lock and at its end.
#[test]
fn a_lock_on_the_watched_device_manager_covers_every_object() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let (g1, g2) = (ch[0].gain.ono(), ch[1].gain.ono());
    rig.watch(DEVICE_MANAGER);
    rig.watch(g1);
    rig.watch(g2);
    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_read_write(DEVICE_MANAGER));
    for g in [g1, g2] {
        assert!(rig.mirror.locked_by_another(g));
        assert_eq!(rig.state(g, GAIN), ValueState::Stale(db(0.0)));
    }
    set_on_device(&mut rig, &ch[1], -20.0);
    other.call(&mut rig, calls::unlock(DEVICE_MANAGER));
    assert!(!rig.mirror.locked_by_another(g1));
    assert!(!rig.mirror.locked_by_another(g2));
    assert_eq!(rig.state(g1, GAIN), ValueState::Current(db(0.0)));
    assert_eq!(rig.state(g2, GAIN), ValueState::Current(db(-20.0)));
}

/// Runs the mirror's timed work (the slow re-reads) until `until` holds,
/// for at most an hour of the mirror's clock.
fn recheck_until(rig: &mut Rig, until: impl Fn(&Rig) -> bool) {
    let end = rig.link.now + 3_600_000;
    while !until(rig) {
        let at = rig.mirror.next_timeout().expect("timed work");
        assert!(at <= end, "not within an hour");
        rig.link.now = rig.link.now.max(at);
        let now = rig.link.now;
        rig.mirror.turn(&mut rig.link.conn, now);
        rig.pump();
    }
}

/// The device manager is not watched, so nothing says it was locked: the
/// slow re-reads find the lock (a read answered Locked) and its end. An
/// object first watched under the lock has no value to show: its reads are
/// `Unreadable`, and read again when the lock has ended.
#[test]
fn a_lock_nothing_announced_is_found_by_the_slow_re_reads() {
    let (dev, ch) = amp();
    let mut limits = MirrorLimits::default();
    limits.recheck_ms = 10_000;
    let mut rig = Rig::live(dev, limits);
    let (g1, g2) = (ch[0].gain.ono(), ch[1].gain.ono());
    rig.watch(g1);
    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_read_write(DEVICE_MANAGER));
    set_on_device(&mut rig, &ch[0], -20.0);
    // Not known yet: the value held is the last one sent.
    assert_eq!(rig.state(g1, GAIN), ValueState::Current(db(0.0)));
    recheck_until(&mut rig, |r| r.mirror.locked_by_another(g1));
    assert_eq!(rig.state(g1, GAIN), ValueState::Stale(db(0.0)));

    rig.watch(g2);
    rig.pump();
    assert!(rig.mirror.locked_by_another(g2));
    assert_eq!(
        rig.state(g2, GAIN),
        ValueState::Unreadable(Error::Status(OcaStatus::Locked))
    );

    other.call(&mut rig, calls::unlock(DEVICE_MANAGER));
    recheck_until(&mut rig, |r| {
        !r.mirror.locked_by_another(g1) && !r.mirror.locked_by_another(g2)
    });
    rig.pump();
    assert_eq!(rig.state(g1, GAIN), ValueState::Current(db(-20.0)));
    assert_eq!(rig.state(g2, GAIN), ValueState::Current(db(0.0)));
}

/// A connection lost under a lock: the new connection starts over, and
/// finds the lock again by its reads.
#[test]
fn a_recovery_under_the_lock_finds_it_again() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.watch(g);
    let mut other = Other::new(&mut rig);
    other.call(&mut rig, calls::set_lock_no_read_write(g));
    assert!(rig.mirror.locked_by_another(g));
    rig.lose();
    assert!(!rig.mirror.locked_by_another(g));
    rig.reconnect();
    rig.start();
    rig.pump();
    assert!(rig.mirror.locked_by_another(g));
    assert_eq!(rig.state(g, GAIN), ValueState::Stale(db(0.0)));
    other.call(&mut rig, calls::unlock(g));
    assert_eq!(rig.state(g, GAIN), ValueState::Current(db(0.0)));
}
