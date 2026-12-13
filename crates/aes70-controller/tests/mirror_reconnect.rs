// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The live mirror and its connections: nothing goes on a connection
//! while the mirror is lost, events of an old connection do nothing once
//! a new one is started, and a recovery re-reads the managers.

mod support;

use aes70_controller::mirror::{Change, MirrorLimits, MirrorState};
use aes70_controller::{CloseReason, Connection, Error, Limits};
use aes70_model::{
    oca_device_manager, oca_gain, OcaClassID, OcaManagerDescriptor, OCA_DEVICE_MANAGER,
    OCA_FIRMWARE_MANAGER, OCA_GAIN, OCA_POWER_MANAGER, OCA_SECURITY_MANAGER,
};
use aes70_ocp1::Value;
use std::cell::Cell;
use support::mirror::{amp, base, member, one, Rig, Scripted, GET_MEMBERS, GET_ROLE, ROOT};
use support::{Script, Sent};

#[test]
fn watch_while_lost_is_carried_out_by_the_recovery() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let g = ch[0].gain.ono();
    rig.lose();
    rig.reconnect();
    // Asked on the new connection before the mirror is started on it.
    rig.watch(g);
    rig.start();
    rig.pump();
    let e = rig.mirror.object(g).unwrap();
    assert!(e.watched && e.followed);
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), 4);
    rig.mirror.unwatch(&mut rig.link.conn, g, rig.link.now);
    rig.pump();
    assert_eq!(
        rig.link.dev.subscriptions_held(rig.link.session),
        3,
        "the gain's subscription is gone"
    );
}

/// A root holding gain 4096.
fn answer(c: &Sent) -> support::mirror::Reply {
    match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&vec![member(4096, OCA_GAIN.class_id)]),
        (4096, GET_ROLE) => one(&String::from("g")),
        _ => base(c),
    }
}

#[test]
fn old_connection_events_do_nothing_after_a_new_start() {
    let mut s = Scripted::new(MirrorLimits::default());
    let sent = s.script.read(&mut s.conn);
    s.mirror.connection_lost();
    let mut old = std::mem::replace(&mut s.conn, Connection::new(Limits::default(), 0));
    s.script = Script::new();
    s.start();
    // The old connection answers its first command OK (its command ID
    // is one the new connection uses too), then closes.
    old.receive(&Script::answer(sent[0].handle, 0, 0, &[]), 0);
    old.close(CloseReason::Local);
    let mut events = 0;
    while let Some(e) = old.poll_event() {
        events += 1;
        assert!(!s.mirror.handle(&mut old, &e, 0), "{e:?}");
    }
    assert!(events > 1);
    assert_eq!(s.mirror.state(), MirrorState::Syncing);
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.find("g"), Some(4096));
    // Nor do writes and watches through it.
    let v = Value::F32(-1.0);
    assert_eq!(
        s.mirror.set(&mut old, 4096, oca_gain::PROP_GAIN, v, 0),
        Err(Error::NotLive)
    );
    s.mirror.watch(&mut old, 4096, 0);
    assert!(s.mirror.object(4096).unwrap().watched, "recorded");
    s.mirror.watch(&mut s.conn, 4096, 0);
    s.serve(answer);
    assert!(
        s.mirror.object(4096).unwrap().followed,
        "carried out on the new one"
    );
}

fn manager(ono: u32, name: &str, class_id: &[u16]) -> OcaManagerDescriptor {
    OcaManagerDescriptor {
        object_number: ono,
        name: name.into(),
        class_id: OcaClassID(class_id.to_vec()),
        class_version: 1,
    }
}

#[test]
fn recovery_removes_managers_gone_or_changed() {
    let before = Cell::new(true);
    let answer = |c: &Sent| match (c.target, c.method) {
        (1, oca_device_manager::GET_MANAGERS) if before.get() => one(&vec![
            manager(1, "DeviceManager", OCA_DEVICE_MANAGER.class_id),
            manager(5, "Power", OCA_POWER_MANAGER.class_id),
            manager(6, "Firmware", OCA_FIRMWARE_MANAGER.class_id),
        ]),
        (1, oca_device_manager::GET_MANAGERS) => one(&vec![
            manager(1, "DeviceManager", OCA_DEVICE_MANAGER.class_id),
            manager(6, "Security", OCA_SECURITY_MANAGER.class_id),
        ]),
        _ => base(c),
    };
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(answer);
    assert_eq!(s.mirror.managers(), [1, 5, 6]);
    s.mirror.connection_lost();
    s.reconnect();
    s.changes();
    before.set(false);
    s.start();
    s.serve(answer);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.managers(), [1, 6]);
    assert!(s.mirror.object(5).is_none());
    assert_eq!(s.mirror.object(6).unwrap().class.name, "OcaSecurityManager");
    assert_eq!(
        s.mirror.object(6).unwrap().role.as_deref(),
        Some("Security")
    );
    let changes = s.changes();
    let removed = changes.iter().position(|c| *c == Change::ObjectRemoved(6));
    let added = changes.iter().position(|c| *c == Change::ObjectAdded(6));
    assert!(removed.unwrap() < added.unwrap(), "{changes:?}");
    assert!(changes.contains(&Change::ObjectRemoved(5)));
    assert!(!changes.contains(&Change::ObjectRemoved(1)));
}

/// A loss told with its reason fails the writes with that reason;
/// `connection_lost()` tells `Transport`.
#[test]
fn connection_lost_with_carries_the_reason() {
    for (reason, lose) in [
        (CloseReason::KeepAliveLost, true),
        (CloseReason::Transport, false),
    ] {
        let mut s = Scripted::new(MirrorLimits::default());
        s.serve(answer);
        s.changes();
        s.set(4096, oca_gain::PROP_GAIN, Value::F32(-1.0)).unwrap();
        if lose {
            s.mirror.connection_lost_with(reason.clone());
        } else {
            s.mirror.connection_lost();
        }
        assert_eq!(s.mirror.state(), MirrorState::Lost);
        let failed = Change::WriteFailed {
            ono: 4096,
            id: oca_gain::PROP_GAIN,
            error: Error::Closed(reason),
        };
        assert!(s.changes().contains(&failed));
    }
}
