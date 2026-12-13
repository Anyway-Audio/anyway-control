// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The mirror's adapter surface, for an adapter that runs the mirror in a
//! task of its own: public, with no feature.

mod support;

use aes70_controller::mirror::{Change, MirrorLimits, MirrorState, Prepared};
use aes70_controller::{CloseReason, Connection, Error, Limits};
use aes70_device::controls::{Gain, Mute};
use aes70_device::{Block, Device};
use aes70_model::{oca_gain, oca_level_sensor};
use aes70_ocp1::Value;
use std::collections::BTreeMap;
use support::mirror::{amp, amp_info, Rig};

/// A write of `v` to `id` of `ono`, checked with nothing queued elsewhere.
fn check(rig: &Rig, ono: u32, id: aes70_model::PropertyId, v: f32) -> Result<Prepared, Error> {
    rig.mirror
        .check_write::<()>(ono, id, Value::F32(v), &BTreeMap::new())
}

/// Spends `p` on the rig's own connection.
fn spend(rig: &mut Rig, p: Prepared) -> Result<(), Error> {
    let now = rig.link.now;
    rig.mirror.set_prepared(&mut rig.link.conn, p, now)
}

#[test]
fn the_adapter_surface_is_public_without_any_feature() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    let g = ch[0].gain.ono();
    rig.watch(g);
    rig.changes();
    assert!(!rig.mirror.has_changes());

    let before = rig.mirror.changes_queued();
    let prepared: Prepared = check(&rig, g, oca_gain::PROP_GAIN, -6.0).unwrap();
    spend(&mut rig, prepared).unwrap();
    rig.pump();
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -6.0);
    rig.changes();

    rig.mirror
        .write_refused(g, oca_gain::PROP_GAIN, Error::Busy);
    assert!(rig.mirror.has_changes());
    assert!(rig.mirror.changes_queued() > before);
    assert_eq!(
        rig.changes(),
        [Change::WriteFailed {
            ono: g,
            id: oca_gain::PROP_GAIN,
            error: Error::Busy,
        }]
    );
    assert!(!rig.mirror.has_changes());

    let now = rig.link.now;
    rig.mirror.turn(&mut rig.link.conn, now);
    assert_eq!(rig.mirror.state(), MirrorState::Live);

    rig.mirror
        .connection_ended(Error::Closed(CloseReason::Transport));
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    rig.mirror.task_ended();
    assert_eq!(rig.changes().last(), Some(&Change::Ended));
}

#[test]
fn check_write_refuses_what_set_would_refuse() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let l = ch[0].level.ono();
    rig.watch(l);
    let checked = check(&rig, l, oca_level_sensor::PROP_READING, 0.0).map(|_| ());
    let set = rig.set(l, oca_level_sensor::PROP_READING, Value::F32(0.0));
    assert_eq!(checked, Err(Error::NoSetter));
    assert_eq!(checked, set);
}

/// A `Prepared` names what it was checked for, and `set_prepared` writes
/// exactly that: there is no other object, property or value to give it.
#[test]
fn a_prepared_write_carries_its_object_property_and_value() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g1 = ch[0].gain.ono();
    let p = check(&rig, g1, oca_gain::PROP_GAIN, -9.0).unwrap();
    assert_eq!(p.ono(), g1);
    assert_eq!(p.id(), oca_gain::PROP_GAIN);
    assert_eq!(p.value(), &Value::F32(-9.0));
    spend(&mut rig, p).unwrap();
    rig.pump();
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), -9.0);
    assert_eq!(rig.link.dev.with(ch[1].gain, |x, _| x.get()), 0.0);
}

#[test]
fn check_write_is_not_live_unless_the_mirror_is_live() {
    let (dev, ch) = amp();
    let g = ch[0].gain.ono();
    // Never started.
    let rig = Rig::new(dev, MirrorLimits::default());
    assert_eq!(
        check(&rig, g, oca_gain::PROP_GAIN, -6.0).err(),
        Some(Error::NotLive)
    );
    // Lost.
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.lose();
    assert_eq!(
        check(&rig, g, oca_gain::PROP_GAIN, -6.0).err(),
        Some(Error::NotLive)
    );
}

#[test]
fn set_prepared_is_not_live_once_lost_or_on_a_foreign_connection() {
    let (dev, ch) = amp();
    let g = ch[0].gain.ono();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    // A connection the mirror was not started on: refused, nothing sent.
    let mut foreign = Connection::new(Limits::default(), 0);
    // What a new connection sends of its own (its keep-alive).
    foreign.transmit();
    let p = check(&rig, g, oca_gain::PROP_GAIN, -6.0).unwrap();
    assert_eq!(
        rig.mirror.set_prepared(&mut foreign, p, 0),
        Err(Error::NotLive)
    );
    assert!(foreign.transmit().is_empty());
    assert_eq!(rig.mirror.writes_in_flight(), 0);
    // Checked while Live, spent once Lost.
    let p = check(&rig, g, oca_gain::PROP_GAIN, -6.0).unwrap();
    rig.lose();
    assert_eq!(spend(&mut rig, p), Err(Error::NotLive));
    rig.pump();
    assert_eq!(rig.link.dev.with(ch[0].gain, |x, _| x.get()), 0.0);
}

/// Checked against one device, spent after a recovery onto another whose
/// object of that number is of another class: refused, nothing sent.
#[test]
fn set_prepared_refuses_an_object_whose_class_changed() {
    let (dev, ch) = amp();
    let g = ch[0].gain.ono();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let p = check(&rig, g, oca_gain::PROP_GAIN, -6.0).unwrap();
    rig.lose();
    // The same tree, but the first channel's "Gain" is a mute.
    let mut other = Device::new(amp_info(), aes70_device::Limits::default());
    let root = other.root();
    let block = other.add(root, "Ch 1", Block::new()).unwrap();
    let mute = other.add(block, "Gain", Mute::new("Gain", false)).unwrap();
    assert_eq!(mute.ono(), g);
    other
        .add(block, "Gain 2", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    rig.replace_device(other);
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    let sent = rig.sent.len();
    assert_eq!(spend(&mut rig, p), Err(Error::UnknownObject));
    rig.pump();
    assert_eq!(rig.sent.len(), sent);
    assert!(!rig.link.dev.with(mute, |x, _| x.is_muted()));
}

#[test]
fn task_ended_twice_gives_one_ended() {
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    rig.mirror.connection_ended(Error::TaskEnded);
    rig.mirror.task_ended();
    rig.mirror.task_ended();
    let all = rig.changes();
    assert_eq!(
        all.iter().filter(|c| **c == Change::Ended).count(),
        1,
        "{all:?}"
    );
    assert_eq!(all.last(), Some(&Change::Ended));
    rig.mirror.task_ended();
    assert!(rig.changes().is_empty());
}

#[test]
fn the_wrong_state_calls_do_nothing() {
    let (dev, _) = amp();
    // Never started: connection_ended and turn do nothing.
    let mut rig = Rig::new(dev, MirrorLimits::default());
    let state = rig.mirror.state();
    rig.link.conn.transmit();
    rig.mirror.connection_ended(Error::TaskEnded);
    assert_eq!(rig.mirror.state(), state);
    let now = rig.link.now;
    rig.mirror.turn(&mut rig.link.conn, now);
    assert!(rig.link.conn.transmit().is_empty());
    assert!(rig.changes().is_empty());
    // Lost: a second connection_ended changes nothing more.
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.mirror.connection_ended(Error::TaskEnded);
    rig.changes();
    rig.mirror.connection_ended(Error::TaskEnded);
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    assert!(rig.changes().is_empty());
    // turn on a connection the mirror was not started on sends nothing.
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let mut foreign = Connection::new(Limits::default(), 0);
    // What a new connection sends of its own (its keep-alive).
    foreign.transmit();
    rig.mirror.watch(&mut foreign, ch[0].gain.ono(), 0);
    rig.mirror.turn(&mut foreign, 0);
    assert!(foreign.transmit().is_empty());
    assert_eq!(rig.mirror.state(), MirrorState::Live);
}
