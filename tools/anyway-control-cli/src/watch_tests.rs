// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `Run` fed change lists over a mirror kept, in memory, on a real device:
//! the notes `anyway-control watch` prints, and what it prints after them.

use super::*;
use anyway_control_client::generic;
use anyway_control_client::mirror::MirrorLimits;
use anyway_control_client::model::{oca_gain::PROP_GAIN, oca_worker::PROP_LABEL};
use anyway_control_client::{Connection, Limits};
use anyway_control_device::controls::{Gain, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Handle, SessionId};

/// A mirror on a connection to a device holding "Ch 1" with a gain and a
/// mute, joined in memory, every object watched and the sync done.
struct Rig {
    mirror: Mirror,
    conn: Connection,
    dev: Device,
    session: SessionId,
    gain: Handle<Gain>,
}

impl Rig {
    fn new(limits: MirrorLimits) -> Rig {
        let mut dev = Device::new(DeviceInfo::default(), {
            let mut l = anyway_control_device::Limits::default();
            l.unique_roles = false;
            l
        });
        let block = dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
        let gain = dev
            .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .unwrap();
        dev.add(block, "Mute", Mute::new("Mute", false)).unwrap();
        Rig::on(dev, gain, limits)
    }

    /// As [`Rig::new`], on `dev`, whose gain is `gain`.
    fn on(mut dev: Device, gain: Handle<Gain>, limits: MirrorLimits) -> Rig {
        let session = dev.connect(0).unwrap().session;
        let mut rig = Rig {
            mirror: Mirror::new(limits),
            conn: Connection::new(Limits::default(), 0),
            dev,
            session,
            gain,
        };
        rig.mirror.watch_all(&mut rig.conn, 0);
        rig.mirror.start(&mut rig.conn, 0);
        rig.pump();
        assert_eq!(rig.mirror.state(), MirrorState::Live);
        rig
    }

    /// Moves bytes and events until nothing moves.
    fn pump(&mut self) {
        while self.step() {}
    }

    /// Moves bytes once each way and hands the mirror its events; false
    /// when nothing moved.
    fn step(&mut self) -> bool {
        let to_dev = self.conn.transmit();
        if !to_dev.is_empty() {
            self.dev.receive(self.session, &to_dev, 0);
        }
        let mut to_conn = Vec::new();
        self.dev.transmit(self.session, &mut to_conn);
        if !to_conn.is_empty() {
            self.conn.receive(&to_conn, 0);
        }
        let mut events = false;
        while let Some(e) = self.conn.poll_event() {
            events = true;
            self.mirror.handle(&mut self.conn, &e, 0);
        }
        !(to_dev.is_empty() && to_conn.is_empty() && !events)
    }

    /// The mirror's own changes, taken.
    fn changes(&mut self) -> Vec<Change> {
        std::iter::from_fn(|| self.mirror.poll_change()).collect()
    }

    /// Sets the gain on the device; the mirror follows, its own changes
    /// dropped (the tests give `Run` theirs).
    fn set_gain(&mut self, db: f32) {
        let set = self.dev.with(self.gain, |g, cx| g.set(cx, db));
        assert_eq!(set, Ok(()));
        self.pump();
        self.changes();
    }

    /// Gives `run` the sync's states, so it prints the starting values.
    fn started(&mut self, run: &mut Run) -> Vec<String> {
        self.changes();
        let sync = vec![
            Change::State(MirrorState::Syncing),
            Change::State(MirrorState::Live),
        ];
        texts(run.batch(&self.mirror, sync).unwrap().0)
    }
}

fn texts(lines: Vec<Line>) -> Vec<String> {
    lines.into_iter().map(|l| l.text).collect()
}

fn feed(run: &mut Run, rig: &Rig, changes: Vec<Change>) -> Vec<String> {
    texts(run.batch(&rig.mirror, changes).unwrap().0)
}

fn all() -> Run {
    Run::new(Target::All, false, false)
}

#[test]
fn starting_values_then_changes() {
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    let start = rig.started(&mut run);
    assert!(
        start.contains(&"Ch 1/Gain.Gain = 0".to_string()),
        "{start:?}"
    );
    assert!(
        start.contains(&"Ch 1/Mute.State = Unmuted".to_string()),
        "{start:?}"
    );
    assert!(run.started);
    rig.set_gain(-2.0);
    let gain = rig.gain.ono();
    let lines = run.batch(
        &rig.mirror,
        vec![Change::Property {
            ono: gain,
            id: PROP_GAIN,
        }],
    );
    let lines = lines.unwrap().0;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].change);
    assert_eq!(lines[0].text, "Ch 1/Gain.Gain = -2");
}

#[test]
fn lost_then_reconnected_prints_what_differs() {
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    let lost = feed(&mut run, &rig, vec![Change::State(MirrorState::Lost)]);
    assert_eq!(lost, ["# lost connection"]);
    // The device came back with the gain at -4; the mute is as it was.
    rig.set_gain(-4.0);
    let gain = rig.gain.ono();
    let recovery = vec![
        Change::State(MirrorState::Syncing),
        Change::Property {
            ono: gain,
            id: PROP_GAIN,
        },
        Change::Property {
            ono: gain + 1,
            id: anyway_control_client::model::oca_mute::PROP_STATE,
        },
        Change::State(MirrorState::Live),
    ];
    let lines = feed(&mut run, &rig, recovery);
    assert_eq!(lines, ["# reconnected", "Ch 1/Gain.Gain = -4"]);
    // JSON says the same.
    let mut run = Run::new(Target::All, true, false);
    rig.started(&mut run);
    feed(&mut run, &rig, vec![Change::State(MirrorState::Lost)]);
    let lines = feed(&mut run, &rig, vec![Change::State(MirrorState::Live)]);
    assert_eq!(lines, [r#"{"event":"reconnected"}"#]);
}

#[test]
fn missed_changes_reprints_what_differs() {
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    rig.set_gain(-7.0);
    let lines = run.batch(&rig.mirror, vec![Change::Overflow]).unwrap().0;
    let shown: Vec<(&str, bool)> = lines.iter().map(|l| (l.text.as_str(), l.change)).collect();
    assert_eq!(
        shown,
        [("# missed changes", false), ("Ch 1/Gain.Gain = -7", true)]
    );
}

#[test]
fn incomplete_is_told_once() {
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    let lines = feed(&mut run, &rig, vec![Change::Truncated, Change::Truncated]);
    assert_eq!(lines, ["# incomplete"]);
    assert!(feed(&mut run, &rig, vec![Change::Truncated]).is_empty());
}

#[test]
fn loss_before_the_first_live_fails_without_retry() {
    let rig = Rig::new(MirrorLimits::default());
    let lost = vec![
        Change::State(MirrorState::Syncing),
        Change::State(MirrorState::Lost),
    ];
    let mut run = all();
    let failure = run.batch(&rig.mirror, lost.clone()).err().unwrap();
    assert_eq!(failure.code, 2);
    assert!(
        failure.message.contains("lost the connection"),
        "{}",
        failure.message
    );
    // With --retry it waits on, quietly.
    let mut run = Run::new(Target::All, false, true);
    assert!(feed(&mut run, &rig, lost).is_empty());
}

#[test]
fn a_value_that_becomes_unreadable_is_printed_so() {
    // A label longer than the mirror keeps becomes Unreadable(TooLarge).
    let mut limits = MirrorLimits::default();
    limits.max_value_bytes = 32;
    let mut rig = Rig::new(limits);
    let mut run = all();
    let start = rig.started(&mut run);
    assert!(
        start.contains(&"Ch 1/Gain.Label = \"Gain\"".to_string()),
        "{start:?}"
    );
    let gain = rig.gain.ono();
    let class = rig.mirror.object(gain).unwrap().class;
    let label = generic::property_by_name(class, "Label").unwrap();
    let long = Value::String("x".repeat(64));
    let call = generic::write(gain, class, label, &long).unwrap();
    rig.conn.send(call, 0).unwrap();
    rig.pump();
    rig.changes();
    let changed = vec![Change::Property {
        ono: gain,
        id: PROP_LABEL,
    }];
    let lines = run.batch(&rig.mirror, changed.clone()).unwrap().0;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].change);
    assert_eq!(
        lines[0].text,
        "Ch 1/Gain.Label unreadable (the value is larger than the mirror keeps)"
    );
    // Told once; and in JSON as a field.
    assert!(feed(&mut run, &rig, changed.clone()).is_empty());
    let mut run = Run::new(Target::All, true, false);
    let start = rig.started(&mut run);
    let line = start
        .iter()
        .find(|l| l.contains("\"Ch 1/Gain\"") && l.contains("\"Label\""))
        .expect("the label's line");
    let json: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "ono": gain, "path": "Ch 1/Gain", "property": "Label",
            "unreadable": "the value is larger than the mirror keeps",
        })
    );
}

/// The object a printed path names, as `anyway-control watch` and `anyway-control get` would
/// read it back.
fn read_back(m: &Mirror, printed: &str) -> Result<u32, String> {
    match target(Some(printed)) {
        Target::Number(ono) => Ok(ono),
        Target::Path(p) => m.find(&p).map_err(|e| format!("{p}: {e}")),
        Target::All => Err("nothing".into()),
    }
}

#[test]
fn same_role_siblings_print_as_object_numbers() {
    let mut dev = Device::new(DeviceInfo::default(), {
        let mut l = anyway_control_device::Limits::default();
        l.unique_roles = false;
        l
    });
    let root = dev.root();
    let sensors = dev.add(root, "Sensors", Block::new()).unwrap();
    let a = dev
        .add(sensors, "Level Meter", Mute::new("", false))
        .unwrap();
    let b = dev
        .add(sensors, "Level Meter", Mute::new("", false))
        .unwrap();
    let gain = dev
        .add(sensors, "Peak", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let ch_a = dev.add(root, "Ch", Block::new()).unwrap();
    let in_a = dev.add(ch_a, "Mute", Mute::new("", false)).unwrap();
    let ch_b = dev.add(root, "Ch", Block::new()).unwrap();
    let in_b = dev.add(ch_b, "Mute", Mute::new("", false)).unwrap();
    // A role anyway-control would read as an object number.
    let numeric = dev.add(root, "4097", Mute::new("", false)).unwrap();
    let mut rig = Rig::on(dev, gain, MirrorLimits::default());
    let mut run = all();
    let start = rig.started(&mut run);
    let state = |ono: u32| format!("#{ono}.State = Unmuted");
    for o in [a.ono(), b.ono(), in_a.ono(), in_b.ono(), numeric.ono()] {
        assert!(start.contains(&state(o)), "#{o}: {start:?}");
    }
    assert!(
        start.contains(&"Sensors/Peak.Gain = 0".to_string()),
        "{start:?}"
    );
    assert!(!start.iter().any(|l| l.starts_with("Sensors/Level Meter.")));
    assert!(!start.iter().any(|l| l.starts_with("Ch/")));
    // Every printed path reads back as the object it was printed for.
    let mut run = Run::new(Target::All, true, false);
    let start = rig.started(&mut run);
    assert!(!start.is_empty());
    for line in &start {
        let json: serde_json::Value = serde_json::from_str(line).unwrap();
        let ono = json["ono"].as_u64().unwrap() as u32;
        let path = json["path"].as_str().expect("a path, always");
        assert_eq!(read_back(&rig.mirror, path), Ok(ono), "{line}");
    }
    let path_of = |ono: u32| {
        start
            .iter()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .find(|j| j["ono"] == ono)
            .unwrap()["path"]
            .clone()
    };
    assert_eq!(path_of(a.ono()), format!("#{}", a.ono()));
    assert_eq!(path_of(in_b.ono()), format!("#{}", in_b.ono()));
    assert_eq!(path_of(gain.ono()), "Sensors/Peak");
}

/// The printed paths are built once per tree, not per line: a big dump
/// and a change build them once, a tree change once more. And an object
/// whose path a new same-role sibling makes ambiguous prints by number
/// from then on.
#[test]
fn printed_paths_are_built_once_per_tree_change() {
    let mut dev = Device::new(DeviceInfo::default(), {
        let mut l = anyway_control_device::Limits::default();
        l.unique_roles = false;
        l
    });
    let root = dev.root();
    let gain = dev
        .add(root, "Peak", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    for i in 0..300 {
        dev.add(root, &format!("M{i}"), Mute::new("", false))
            .unwrap();
    }
    let mut rig = Rig::on(dev, gain, MirrorLimits::default());
    let mut run = all();
    let start = rig.started(&mut run);
    assert!(start.len() > 3000, "{}", start.len());
    assert_eq!(run.path_builds, 1);
    rig.set_gain(-2.0);
    let changed = vec![Change::Property {
        ono: gain.ono(),
        id: PROP_GAIN,
    }];
    assert_eq!(feed(&mut run, &rig, changed.clone()), ["Peak.Gain = -2"]);
    assert_eq!(run.path_builds, 1);
    // A second "Peak" arrives: the gain's path is ambiguous from now on.
    let twin = rig
        .dev
        .add(rig.dev.root(), "Peak", Mute::new("", false))
        .unwrap();
    rig.pump();
    let added = rig.changes();
    assert!(
        added.contains(&Change::ObjectAdded(twin.ono())),
        "{added:?}"
    );
    feed(&mut run, &rig, added);
    rig.set_gain(-3.0);
    let lines = feed(&mut run, &rig, changed);
    assert_eq!(lines, [format!("#{}.Gain = -3", gain.ono())]);
    assert_eq!(run.path_builds, 2);
}

/// Labels are no part of a role path: 10,000 labels changing on the
/// device, each an `Object` change (and a value change: labels are
/// watched too), arriving between changes of a value, build the printed
/// paths no more than the starting dump did.
#[test]
fn labels_arriving_with_value_changes_do_not_rebuild_paths() {
    use anyway_control_device::generated::OcaWorker;
    let mut limits = anyway_control_device::Limits::default();
    limits.max_subscriptions_per_session = 20_000;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let root = dev.root();
    let gain = dev
        .add(root, "Peak", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let mutes: Vec<_> = (0..10_000)
        .map(|i| {
            dev.add(root, &format!("M{i}"), Mute::new("", false))
                .unwrap()
        })
        .collect();
    let mut rig = Rig::on(dev, gain, MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    assert_eq!(run.path_builds, 1);
    let mut objects = 0;
    let mut db = 0.0;
    for (round, chunk) in mutes.chunks(100).enumerate() {
        for (i, &m) in chunk.iter().enumerate() {
            let label = format!("L{round}.{i}");
            assert_eq!(rig.dev.with(m, |m, cx| m.set_label(cx, label)), Ok(()));
            if i % 10 == 0 {
                db = if db < -70.0 { 0.0 } else { db - 0.5 };
                assert_eq!(rig.dev.with(rig.gain, |g, cx| g.set(cx, db)), Ok(()));
            }
        }
        rig.pump();
        let changes = rig.changes();
        objects += changes
            .iter()
            .filter(|c| matches!(c, Change::Object(_)))
            .count();
        let lines = feed(&mut run, &rig, changes);
        assert!(lines.len() > 100, "round {round}: {lines:?}");
        assert_eq!(run.path_builds, 1, "round {round}");
    }
    assert_eq!(objects, 10_000);
    // A tree change still builds them again.
    rig.dev
        .add(rig.dev.root(), "Late", Mute::new("", false))
        .unwrap();
    rig.pump();
    let added = rig.changes();
    rig.set_gain(-1.0);
    feed(&mut run, &rig, added);
    let changed = vec![Change::Property {
        ono: gain.ono(),
        id: PROP_GAIN,
    }];
    assert_eq!(feed(&mut run, &rig, changed), ["Peak.Gain = -1"]);
    assert_eq!(run.path_builds, 2);
}

/// The mirror's task ending (only by a panic, reconnecting being on)
/// ends `anyway-control watch` with exit 2 instead of a wait for good.
#[test]
fn the_mirror_task_ending_fails() {
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    let Err(failure) = run.batch(&rig.mirror, vec![Change::Ended]) else {
        panic!("watch goes on after the mirror's task ended");
    };
    assert_eq!(failure.code, 2);
    assert!(failure.message.contains("ended"), "{}", failure.message);
}

/// Another controller turns notifications off for all, the gain moves,
/// and they come back: both are told, and the value once it is known.
#[test]
fn notifications_off_and_back_are_told() {
    use anyway_control_client::generated::calls::oca_subscription_manager as sm;
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    let session = rig.dev.connect(0).unwrap().session;
    let mut other = Connection::new(Limits::default(), 0);
    let mut turn = |rig: &mut Rig, call| {
        other.send(call, 0).unwrap();
        rig.dev.receive(session, &other.transmit(), 0);
    };
    turn(&mut rig, sm::disable_notifications(4));
    rig.dev.with(rig.gain, |g, cx| g.set(cx, -7.0)).unwrap();
    rig.pump();
    let changes = rig.changes();
    assert_eq!(feed(&mut run, &rig, changes), ["# notifications off"]);
    turn(&mut rig, sm::re_enable_notifications(4));
    rig.pump();
    let changes = rig.changes();
    let lines = feed(&mut run, &rig, changes);
    assert_eq!(lines, ["# notifications back", "Ch 1/Gain.Gain = -7"]);
}

/// Another controller locks the gain against reading: it is told, nothing
/// printed for it meanwhile, and the value once the lock has ended.
#[test]
fn another_controllers_lock_is_told_and_its_end() {
    use anyway_control_client::generated::calls::oca_root as root;
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    let session = rig.dev.connect(0).unwrap().session;
    let mut other = Connection::new(Limits::default(), 0);
    let mut turn = |rig: &mut Rig, call| {
        other.send(call, 0).unwrap();
        rig.dev.receive(session, &other.transmit(), 0);
    };
    let gain = rig.gain.ono();
    turn(&mut rig, root::set_lock_no_read_write(gain));
    rig.dev.with(rig.gain, |g, cx| g.set(cx, -7.0)).unwrap();
    rig.pump();
    let changes = rig.changes();
    let lines = feed(&mut run, &rig, changes);
    assert!(
        lines.contains(&"# locked by another controller: Ch 1/Gain".to_string()),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("Gain.Gain")), "{lines:?}");
    turn(&mut rig, root::unlock(gain));
    rig.pump();
    let changes = rig.changes();
    let lines = feed(&mut run, &rig, changes);
    let ended = lines.iter().position(|l| l == "# lock ended: Ch 1/Gain");
    let value = lines.iter().position(|l| l == "Ch 1/Gain.Gain = -7");
    assert!(ended.is_some() && ended < value, "{lines:?}");
}

/// The device ends the gain's subscription, and lets it be made again.
#[test]
fn an_ended_subscription_is_told_and_its_return() {
    use anyway_control_client::ocp1::{encode_pdu, Notification2, Pdu};
    let mut rig = Rig::new(MirrorLimits::default());
    let mut run = all();
    rig.started(&mut run);
    let mut pdu = Vec::new();
    let notification = Notification2 {
        emitter: rig.gain.ono(),
        event: anyway_control_client::model::oca_root::EVENT_PROPERTY_CHANGED,
        exception: true,
        data: &[1, 1, 0, 0],
    };
    encode_pdu(&Pdu::Notifications2(vec![notification]), &mut pdu).unwrap();
    rig.conn.receive(&pdu, 0);
    rig.pump();
    let changes = rig.changes();
    let lines = feed(&mut run, &rig, changes);
    assert_eq!(lines, ["# notifications ended: Ch 1/Gain"]);
    // A second later the mirror asks for it again.
    rig.mirror.turn(&mut rig.conn, 1_000);
    rig.pump();
    let changes = rig.changes();
    let lines = feed(&mut run, &rig, changes);
    assert_eq!(lines, ["# notifications back: Ch 1/Gain"]);
}
