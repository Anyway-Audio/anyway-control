// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The mirror's adapter surface, for an adapter that runs the mirror in a
//! task of its own: public, with no feature.

mod support;

use aes70_controller::mirror::{Change, MirrorLimits, MirrorState, Prepared};
use aes70_controller::{CloseReason, Error};
use aes70_model::{oca_gain, oca_level_sensor};
use aes70_ocp1::Value;
use std::collections::BTreeMap;
use support::mirror::{amp, Rig};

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
    let prepared: Prepared = rig
        .mirror
        .check_write::<()>(g, oca_gain::PROP_GAIN, &Value::F32(-6.0), &BTreeMap::new())
        .unwrap();
    let now = rig.link.now;
    rig.mirror
        .set_prepared(
            &mut rig.link.conn,
            g,
            oca_gain::PROP_GAIN,
            Value::F32(-6.0),
            prepared,
            now,
        )
        .unwrap();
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

    rig.mirror.turn(&mut rig.link.conn, now);
    rig.pump();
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
    let checked = rig
        .mirror
        .check_write::<()>(
            l,
            oca_level_sensor::PROP_READING,
            &Value::F32(0.0),
            &BTreeMap::new(),
        )
        .map(|_| ());
    let set = rig.set(l, oca_level_sensor::PROP_READING, Value::F32(0.0));
    assert_eq!(checked, Err(Error::NoSetter));
    assert_eq!(checked, set);
}
