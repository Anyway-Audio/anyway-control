//! The live mirror against a real device (`Link`) and against a
//! `Script` playing a device that misbehaves.

#![allow(deprecated)]

mod support;

use aes70_controller::mirror::{Change, Mirror, MirrorLimits, MirrorState, ValueState};
use aes70_controller::{Connection, Error, Identity, Limits};
use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::generated::{OcaActuator, OcaGain, OcaRoot, OcaWorker};
use aes70_device::{impl_object, Block, Context, Device, DeviceInfo, Handle};
use aes70_model::{
    oca_gain, oca_level_sensor, oca_root, ClassInfo, MethodId, OcaClassID, OcaClassIdentification,
    OcaDB, OcaModelDescription, OcaObjectIdentification, OcaStatus, PropertyId, OCA_BLOCK,
    OCA_GAIN,
};
use aes70_ocp1::{decode_pdu, to_bytes, Encode, Framer, Pdu, Value};
use support::{Link, Script, Sent};

const GET_ROLE: MethodId = oca_root::GET_ROLE;
const GET_MEMBERS: MethodId = MethodId { level: 3, index: 5 };
const MEMBERS: PropertyId = PropertyId { level: 3, index: 2 };
const SUBSCRIPTION_MANAGER: u32 = 4;
const ROOT: u32 = 100;

// ---------------------------------------------------------------------
// A mirror on a real device.

/// One channel's objects in the amp.
#[derive(Clone, Copy)]
struct Channel {
    block: Handle<Block>,
    gain: Handle<Gain>,
    level: Handle<LevelSensor>,
}

/// The virtual amp: "Ch 1" and "Ch 2", each a gain, a mute and a level.
fn amp() -> (Device, Vec<Channel>) {
    let info = DeviceInfo {
        model: "Virtual Amp".into(),
        manufacturer: "Primo Mobile".into(),
        serial: "0001".into(),
        name: "Virtual Amp".into(),
        version: "1.0".into(),
    };
    let mut dev = Device::new(info, aes70_device::Limits::default());
    let root = dev.root();
    let mut channels = Vec::new();
    for role in ["Ch 1", "Ch 2"] {
        let block = dev.add(root, role, Block::new()).unwrap();
        let gain = dev
            .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .unwrap();
        dev.add(block, "Mute", Mute::new("Mute", false)).unwrap();
        let level = dev
            .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
            .unwrap();
        channels.push(Channel { block, gain, level });
    }
    (dev, channels)
}

/// A mirror on a link to a device, with every command the connection sent.
struct Rig {
    link: Link,
    mirror: Mirror,
    framer: Framer,
    /// (target, method) of every command sent, in order.
    sent: Vec<(u32, MethodId)>,
}

impl Rig {
    fn new(dev: Device, limits: MirrorLimits) -> Rig {
        Rig::with(dev, Limits::default(), limits)
    }

    /// A rig not yet started.
    fn with(dev: Device, conn: Limits, limits: MirrorLimits) -> Rig {
        Rig {
            link: Link::new(dev, conn),
            mirror: Mirror::new(limits),
            framer: Framer::default(),
            sent: Vec::new(),
        }
    }

    /// A rig on `dev`, started and pumped to quiet.
    fn live(dev: Device, limits: MirrorLimits) -> Rig {
        let mut rig = Rig::new(dev, limits);
        rig.start();
        rig.pump();
        rig
    }

    fn start(&mut self) {
        self.mirror.start(&mut self.link.conn, self.link.now);
    }

    fn record(&mut self, bytes: &[u8]) {
        self.framer.push(bytes);
        while let Some(pdu) = self.framer.next_pdu().unwrap() {
            if let Pdu::Commands { messages, .. } = decode_pdu(&pdu).unwrap().pdu {
                self.sent
                    .extend(messages.iter().map(|m| (m.target, m.method)));
            }
        }
    }

    /// Moves bytes and events until nothing moves.
    fn pump(&mut self) {
        loop {
            let to_dev = self.link.conn.transmit();
            self.record(&to_dev);
            if !to_dev.is_empty() {
                self.link
                    .dev
                    .receive(self.link.session, &to_dev, self.link.now);
            }
            let mut to_conn = Vec::new();
            self.link.dev.transmit(self.link.session, &mut to_conn);
            if !to_conn.is_empty() {
                self.link.conn.receive(&to_conn, self.link.now);
            }
            let mut events = false;
            while let Some(e) = self.link.conn.poll_event() {
                events = true;
                self.mirror.handle(&mut self.link.conn, &e, self.link.now);
            }
            if to_dev.is_empty() && to_conn.is_empty() && !events {
                return;
            }
        }
    }

    fn watch(&mut self, ono: u32) {
        self.mirror.watch(&mut self.link.conn, ono, self.link.now);
        self.pump();
    }

    fn changes(&mut self) -> Vec<Change> {
        std::iter::from_fn(|| self.mirror.poll_change()).collect()
    }

    fn state(&self, ono: u32, id: PropertyId) -> ValueState {
        self.mirror
            .object(ono)
            .expect("the object")
            .property(id)
            .expect("the property")
            .state
            .clone()
    }
}

#[test]
fn sync_builds_the_tree() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let m = &rig.mirror;
    assert_eq!(m.state(), MirrorState::Live);
    assert_eq!(
        *m.identity(),
        Identity {
            name: "Virtual Amp".into(),
            model: "Virtual Amp".into(),
            manufacturer: "Primo Mobile".into(),
            serial: "0001".into(),
            version: "1.0".into(),
        }
    );
    assert_eq!(m.find("Ch 1/Gain"), Some(ch[0].gain.ono()));
    assert_eq!(m.find("Ch 2/Level"), Some(ch[1].level.ono()));
    assert_eq!(m.find("Ch 3/Gain"), None);
    let root = m.root().unwrap();
    assert_eq!(
        root.members.as_deref(),
        Some(&[ch[0].block.ono(), ch[1].block.ono()][..])
    );
    let gain = m.object(ch[0].gain.ono()).unwrap();
    assert_eq!(gain.class.name, "OcaGain");
    assert!(gain.exact_class);
    assert_eq!(gain.role.as_deref(), Some("Gain"));
    assert_eq!(gain.owner, Some(ch[0].block.ono()));
    assert_eq!(gain.members, None);
    // The managers, in the mirror as objects named by the device manager.
    assert!(m.managers().contains(&1) && m.managers().contains(&SUBSCRIPTION_MANAGER));
    assert_eq!(m.object(1).unwrap().role.as_deref(), Some("DeviceManager"));
    // Root, two blocks, six controls, two managers.
    assert_eq!(m.objects().count(), 11);
    assert!(!m.truncated());
    // Every block holds a subscription; nothing else does.
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), 3);
    let changes = rig.changes();
    assert_eq!(changes[0], Change::State(MirrorState::Syncing));
    let live = changes
        .iter()
        .position(|c| *c == Change::State(MirrorState::Live))
        .expect("Live");
    assert!(changes[..live].contains(&Change::Identity));
    assert_eq!(changes.len(), live + 1, "{changes:?}");
}

#[test]
fn unwatched_values_are_not_read() {
    let (dev, ch) = amp();
    let rig = Rig::live(dev, MirrorLimits::default());
    let gain = ch[0].gain.ono();
    let entry = rig.mirror.object(gain).unwrap();
    assert!(!entry.watched);
    assert!(!entry.properties.is_empty());
    assert!(entry
        .properties
        .iter()
        .all(|p| p.state == ValueState::NotRead));
    let to_gain: Vec<MethodId> = rig
        .sent
        .iter()
        .filter(|(t, _)| *t == gain)
        .map(|&(_, m)| m)
        .collect();
    assert_eq!(to_gain, [GET_ROLE]);
}

#[test]
fn watch_reads_and_follows() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    let entry = rig.mirror.object(gain).unwrap();
    assert!(entry.watched);
    let p = entry.property(oca_gain::PROP_GAIN).unwrap();
    assert_eq!(p.state, ValueState::Current(Value::F32(0.0)));
    assert_eq!(p.min, Some(Value::F32(-80.0)));
    assert_eq!(p.max, Some(Value::F32(12.0)));
    // The role, read with GetRole, is a property too.
    assert_eq!(
        rig.state(gain, PropertyId { level: 1, index: 5 }),
        ValueState::Current(Value::String("Gain".into()))
    );
    let changes = rig.changes();
    assert!(changes.contains(&Change::Property {
        ono: gain,
        id: oca_gain::PROP_GAIN
    }));
    let g = ch[0].gain;
    rig.link.dev.with(g, |g, cx| g.set(cx, -6.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: gain,
            id: oca_gain::PROP_GAIN
        }]
    );
    let p = rig
        .mirror
        .object(gain)
        .unwrap()
        .property(oca_gain::PROP_GAIN)
        .unwrap();
    assert_eq!(p.state, ValueState::Current(Value::F32(-6.0)));
    assert_eq!(p.min, Some(Value::F32(-80.0)), "the limits stay");
}

#[test]
fn unwatch_unsubscribes_and_forgets() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let held = rig.link.dev.subscriptions_held(rig.link.session);
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held + 1);
    rig.mirror.unwatch(&mut rig.link.conn, gain, rig.link.now);
    rig.pump();
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held);
    let entry = rig.mirror.object(gain).unwrap();
    assert!(!entry.watched);
    assert!(entry
        .properties
        .iter()
        .all(|p| p.state == ValueState::NotRead));
    assert!(entry.properties.iter().all(|p| p.min.is_none()));
    rig.changes();
    rig.link
        .dev
        .with(ch[0].gain, |g, cx| g.set(cx, -3.0))
        .unwrap();
    rig.pump();
    assert_eq!(rig.changes(), []);
    // A block keeps its subscription when unwatched.
    let block = ch[0].block.ono();
    rig.watch(block);
    rig.mirror.unwatch(&mut rig.link.conn, block, rig.link.now);
    rig.pump();
    assert_eq!(rig.link.dev.subscriptions_held(rig.link.session), held);
}

#[test]
fn watch_before_live_is_carried_out() {
    let (dev, ch) = amp();
    let gain = ch[0].gain.ono();
    let mut rig = Rig::new(dev, MirrorLimits::default());
    // Before the start, and while syncing.
    rig.mirror.watch(&mut rig.link.conn, gain, 0);
    rig.start();
    rig.mirror.watch(&mut rig.link.conn, ch[1].gain.ono(), 0);
    assert_eq!(rig.mirror.state(), MirrorState::Syncing);
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    for g in [gain, ch[1].gain.ono()] {
        assert!(rig.mirror.object(g).unwrap().watched);
        assert_eq!(
            rig.state(g, oca_gain::PROP_GAIN),
            ValueState::Current(Value::F32(0.0))
        );
    }
}

#[test]
fn meter_flood_merges() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let level = ch[0].level.ono();
    rig.watch(level);
    rig.changes();
    let mut last = 0.0;
    for i in 0..6000 {
        last = -100.0 + i as f32 * 0.01;
        rig.link
            .dev
            .with(ch[0].level, |l, cx| l.set_reading(cx, last));
        rig.pump();
    }
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: level,
            id: oca_level_sensor::PROP_READING
        }]
    );
    assert_eq!(
        rig.state(level, oca_level_sensor::PROP_READING),
        ValueState::Current(Value::F32(last))
    );
}

#[test]
fn feed_overflow_is_reported_once() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    let mut gains = Vec::new();
    for i in 0..20 {
        let g = dev
            .add(
                dev.root(),
                &format!("G{i}"),
                Gain::new("", -80.0..=12.0, 0.0),
            )
            .unwrap();
        gains.push(g);
    }
    let limits = MirrorLimits {
        max_changes: 4,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    rig.changes();
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    assert!(rig.mirror.objects().all(|o| o.watched));
    let changes = rig.changes();
    let overflows = changes.iter().filter(|c| **c == Change::Overflow).count();
    assert_eq!(overflows, 1, "{changes:?}");
    let properties = changes
        .iter()
        .filter(|c| matches!(c, Change::Property { .. }))
        .count();
    assert_eq!(properties, 4, "the changes queued first are kept");
    // Drained, the feed takes changes again.
    rig.link.dev.with(gains[7], |g, cx| g.set(cx, 1.0)).unwrap();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [Change::Property {
            ono: gains[7].ono(),
            id: oca_gain::PROP_GAIN
        }]
    );
}

#[test]
fn object_added_at_runtime_appears() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    let trim = rig
        .link
        .dev
        .add(ch[0].block, "Trim", Gain::new("Trim", -12.0..=12.0, 0.0))
        .unwrap()
        .ono();
    rig.pump();
    assert_eq!(rig.changes(), [Change::ObjectAdded(trim)]);
    let entry = rig.mirror.object(trim).unwrap();
    assert_eq!(entry.role.as_deref(), Some("Trim"));
    assert_eq!(entry.owner, Some(ch[0].block.ono()));
    assert_eq!(rig.mirror.find("Ch 1/Trim"), Some(trim));
    let members = rig
        .mirror
        .object(ch[0].block.ono())
        .unwrap()
        .members
        .clone();
    assert_eq!(members.unwrap().last(), Some(&trim));
    // A new block is followed too.
    let inner = rig
        .link
        .dev
        .add(ch[1].block, "Inner", Block::new())
        .unwrap();
    rig.pump();
    let deep = rig
        .link
        .dev
        .add(inner, "Deep", Mute::new("Deep", false))
        .unwrap()
        .ono();
    rig.pump();
    assert_eq!(
        rig.changes(),
        [Change::ObjectAdded(inner.ono()), Change::ObjectAdded(deep)]
    );
    assert_eq!(rig.mirror.find("Ch 2/Inner/Deep"), Some(deep));
}

#[test]
fn watch_all_covers_objects_added_later() {
    let (dev, ch) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    let trim = rig
        .link
        .dev
        .add(ch[0].block, "Trim", Gain::new("Trim", -12.0..=12.0, 3.0))
        .unwrap()
        .ono();
    rig.pump();
    assert!(rig.mirror.object(trim).unwrap().watched);
    assert_eq!(
        rig.state(trim, oca_gain::PROP_GAIN),
        ValueState::Current(Value::F32(3.0))
    );
}

#[test]
fn find_prefers_the_lower_number_and_find_all_lists_every_match() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    let a = dev.add(dev.root(), "Twin", Mute::new("", false)).unwrap();
    let b = dev.add(dev.root(), "Twin", Mute::new("", false)).unwrap();
    let blank = dev.add(dev.root(), "", Mute::new("", false)).unwrap();
    let rig = Rig::live(dev, MirrorLimits::default());
    assert_eq!(rig.mirror.find("Twin"), Some(a.ono()));
    assert_eq!(rig.mirror.find_all("Twin"), [a.ono(), b.ono()]);
    // An empty segment matches an empty role.
    assert_eq!(rig.mirror.find(""), Some(blank.ono()));
    assert_eq!(rig.mirror.find("Twin/x"), None);
}

#[test]
fn nesting_past_max_depth_truncates_once() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    let mut at = dev.root();
    let mut chain = Vec::new();
    for i in 0..6 {
        at = dev.add(at, &format!("B{i}"), Block::new()).unwrap();
        chain.push(at.ono());
    }
    let limits = MirrorLimits {
        max_depth: 3,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(rig.mirror.truncated());
    // Depths 1 to 3 are held; 4 and below are not.
    assert!(chain[..3].iter().all(|&b| rig.mirror.object(b).is_some()));
    assert!(chain[3..].iter().all(|&b| rig.mirror.object(b).is_none()));
    assert_eq!(rig.mirror.find("B0/B1/B2"), Some(chain[2]));
    let changes = rig.changes();
    assert_eq!(
        changes.iter().filter(|c| **c == Change::Truncated).count(),
        1
    );
}

/// A gain that refuses every method of its own.
struct RefusingGain;
impl OcaRoot for RefusingGain {}
impl OcaWorker for RefusingGain {}
impl OcaActuator for RefusingGain {}
impl OcaGain for RefusingGain {}
impl_object!(RefusingGain, OcaGain, aes70_model::OCA_GAIN);

#[test]
fn refused_getter_is_unreadable_not_fatal() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    let g = dev.add(dev.root(), "Refuser", RefusingGain).unwrap().ono();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.watch(g);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::Status(OcaStatus::NotImplemented))
    );
    // The root methods the device answers itself still read.
    assert_eq!(
        rig.state(g, PropertyId { level: 1, index: 5 }),
        ValueState::Current(Value::String("Refuser".into()))
    );
}

/// A maker's own subclass of OcaGain, unknown to the model.
static MAKER_GAIN: ClassInfo = ClassInfo {
    name: "MakerGain",
    class_id: &[1, 1, 1, 5, 0xFFFF, 1, 1],
    version: 1,
    parent: Some(&OCA_GAIN),
    is_abstract: false,
    deprecated: false,
    properties: &[],
    methods: &[],
    events: &[],
};

struct MakerGain;
impl OcaRoot for MakerGain {}
impl OcaWorker for MakerGain {}
impl OcaActuator for MakerGain {}
impl OcaGain for MakerGain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((-3.0, -40.0, 6.0))
    }
}
impl_object!(MakerGain, OcaGain, MAKER_GAIN);

#[test]
fn unknown_subclass_uses_ancestor() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    let g = dev.add(dev.root(), "Odd", MakerGain).unwrap().ono();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let entry = rig.mirror.object(g).unwrap();
    assert_eq!(entry.class.name, "OcaGain");
    assert!(!entry.exact_class);
    assert_eq!(entry.class_id, [1, 1, 1, 5, 0xFFFF, 1, 1]);
    rig.watch(g);
    assert_eq!(
        rig.state(g, oca_gain::PROP_GAIN),
        ValueState::Current(Value::F32(-3.0))
    );
}

#[test]
fn value_past_max_value_bytes_is_too_large() {
    let (dev, ch) = amp();
    let limits = MirrorLimits {
        max_value_bytes: 2,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    let gain = ch[0].gain.ono();
    rig.watch(gain);
    assert_eq!(
        rig.state(gain, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::TooLarge)
    );
    // A notification past it too.
    rig.link
        .dev
        .with(ch[0].gain, |g, cx| g.set(cx, -1.0))
        .unwrap();
    rig.pump();
    assert_eq!(
        rig.state(gain, oca_gain::PROP_GAIN),
        ValueState::Unreadable(Error::TooLarge)
    );
}

#[test]
fn total_bytes_budget_truncates() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    for i in 0..50 {
        dev.add(
            dev.root(),
            &format!("Mute number {i}"),
            Mute::new("", false),
        )
        .unwrap();
    }
    let limits = MirrorLimits {
        max_total_bytes: 300,
        ..MirrorLimits::default()
    };
    let mut rig = Rig::live(dev, limits);
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert!(rig.mirror.truncated());
    let changes = rig.changes();
    assert_eq!(
        changes.iter().filter(|c| **c == Change::Truncated).count(),
        1
    );
    // What is held fits the budget: class IDs and roles.
    let held: usize = rig
        .mirror
        .objects()
        .map(|o| o.class_id.len() * 2 + o.role.as_ref().map_or(0, String::len))
        .sum();
    assert!(held <= 300, "{held}");
}

#[test]
fn thousands_of_objects_reach_live_through_busy() {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    for b in 0..30 {
        let block = dev.add(dev.root(), &format!("B{b}"), Block::new()).unwrap();
        for i in 0..100 {
            dev.add(block, &format!("M{i}"), Mute::new("", false))
                .unwrap();
        }
    }
    // A connection with little room: the mirror meets Busy often.
    let conn = Limits {
        max_outstanding: 2,
        max_queued_commands: 3,
        ..Limits::default()
    };
    let mut rig = Rig::with(dev, conn, MirrorLimits::default());
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    // Root, 30 blocks, 3000 mutes, 2 managers.
    assert_eq!(rig.mirror.objects().count(), 3033);
    assert!(rig.mirror.objects().all(|o| o.role.is_some()));
    rig.mirror.watch_all(&mut rig.link.conn, rig.link.now);
    rig.pump();
    let read = rig
        .mirror
        .objects()
        .filter(|o| o.properties.iter().any(|p| p.state != ValueState::NotRead))
        .count();
    assert_eq!(read, 3033);
}

#[test]
fn closed_connection_is_lost() {
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    rig.changes();
    rig.link.conn.close(aes70_controller::CloseReason::Local);
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Lost);
    assert_eq!(rig.changes(), [Change::State(MirrorState::Lost)]);
}

// ---------------------------------------------------------------------
// A mirror on a scripted device.

/// What a script answers: status, parameter count, parameters.
type Reply = (u8, u8, Vec<u8>);

fn ok() -> Reply {
    (0, 0, Vec::new())
}

fn one<T: Encode>(v: &T) -> Reply {
    (0, 1, to_bytes(v).unwrap())
}

fn refuse(status: OcaStatus) -> Reply {
    (status as u8, 0, Vec::new())
}

fn member(ono: u32, class_id: &[u16]) -> OcaObjectIdentification {
    OcaObjectIdentification {
        o_no: ono,
        class_identification: OcaClassIdentification {
            class_id: OcaClassID(class_id.to_vec()),
            class_version: 1,
        },
    }
}

/// The answers every script gives unless told otherwise: subscriptions
/// OK, the root block's role "Root", everything else NotImplemented.
fn base(s: &Sent) -> Reply {
    match (s.target, s.method) {
        (SUBSCRIPTION_MANAGER, _) => ok(),
        (ROOT, GET_ROLE) => one(&String::from("Root")),
        _ => refuse(OcaStatus::NotImplemented),
    }
}

/// A mirror on a connection to a script.
struct Scripted {
    conn: Connection,
    script: Script,
    mirror: Mirror,
}

impl Scripted {
    fn new(limits: MirrorLimits) -> Scripted {
        let mut s = Scripted {
            conn: Connection::new(Limits::default(), 0),
            script: Script::new(),
            mirror: Mirror::new(limits),
        };
        s.mirror.start(&mut s.conn, 0);
        s
    }

    /// Answers every command with `respond` until none comes.
    fn serve(&mut self, mut respond: impl FnMut(&Sent) -> Reply) {
        loop {
            let sent = self.script.read(&mut self.conn);
            for s in &sent {
                let (status, count, params) = respond(s);
                self.conn
                    .receive(&Script::answer(s.handle, status, count, &params), 0);
            }
            let mut events = false;
            while let Some(e) = self.conn.poll_event() {
                events = true;
                self.mirror.handle(&mut self.conn, &e, 0);
            }
            if sent.is_empty() && !events {
                return;
            }
        }
    }

    /// Delivers a notification PDU and gives its events to the mirror; true
    /// when the mirror claimed one.
    fn notify(&mut self, pdu: &[u8]) -> bool {
        self.conn.receive(pdu, 0);
        let mut mine = false;
        while let Some(e) = self.conn.poll_event() {
            mine |= self.mirror.handle(&mut self.conn, &e, 0);
        }
        mine
    }

    fn changes(&mut self) -> Vec<Change> {
        std::iter::from_fn(|| self.mirror.poll_change()).collect()
    }
}

/// Property-changed data: property `id`, value bytes, change type 1.
fn changed(id: PropertyId, value: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&id.level.to_be_bytes());
    data.extend_from_slice(&id.index.to_be_bytes());
    data.extend_from_slice(value);
    data.push(1);
    data
}

const PROPERTY_CHANGED: aes70_model::EventId = oca_root::EVENT_PROPERTY_CHANGED;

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
    assert_eq!(s.mirror.find("Stays"), Some(4097));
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
    assert_eq!(s.mirror.find_all(""), [4097]);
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
    assert_eq!(s.mirror.find("R4096/R4097"), Some(4097));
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
    let limits = MirrorLimits {
        max_objects: 50,
        ..MirrorLimits::default()
    };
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
