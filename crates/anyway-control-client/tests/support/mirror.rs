// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Helpers for the mirror tests: a `Rig` (a mirror on a `Link` to a real
//! device, recording every command) and `Scripted` (a mirror on a
//! connection to a `Script`).

use super::{Link, Script, Sent};
use anyway_control_client::mirror::{Change, Mirror, MirrorLimits, ValueState};
use anyway_control_client::{Connection, Error, Limits};
use anyway_control_device::controls::{Gain, LevelSensor, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Handle};
use anyway_control_model::{
    oca_device_manager, oca_root, MethodId, OcaClassID, OcaClassIdentification,
    OcaManagerDescriptor, OcaObjectIdentification, OcaStatus, PropertyId,
};
use anyway_control_ocp1::{decode_pdu, to_bytes, Encode, Framer, Pdu, Value};

pub const GET_ROLE: MethodId = oca_root::GET_ROLE;
pub const GET_MEMBERS: MethodId = MethodId { level: 3, index: 5 };
pub const MEMBERS: PropertyId = PropertyId { level: 3, index: 2 };
pub const SUBSCRIPTION_MANAGER: u32 = 4;
pub const ROOT: u32 = 100;
/// The subscriptions a mirror makes for itself: the subscription manager's
/// NotificationsDisabled and SynchronizeState.
pub const OWN_SUBSCRIPTIONS: usize = 2;

// ---------------------------------------------------------------------
// A mirror on a real device.

/// One channel's objects in the amp.
#[derive(Clone, Copy)]
pub struct Channel {
    pub block: Handle<Block>,
    pub gain: Handle<Gain>,
    pub level: Handle<LevelSensor>,
}

/// Who the virtual amp is.
pub fn amp_info() -> DeviceInfo {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Anyway Audio".into();
    info.serial = "0001".into();
    info.name = "Virtual Amp".into();
    info.version = "1.0".into();
    info
}

/// The virtual amp: "Ch 1" and "Ch 2", each a gain, a mute and a level.
pub fn amp() -> (Device, Vec<Channel>) {
    let mut dev = Device::new(amp_info(), anyway_control_device::Limits::default());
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
pub struct Rig {
    pub link: Link,
    pub mirror: Mirror,
    pub framer: Framer,
    /// (target, method) of every command sent, in order.
    pub sent: Vec<(u32, MethodId)>,
}

impl Rig {
    pub fn new(dev: Device, limits: MirrorLimits) -> Rig {
        Rig::with(dev, Limits::default(), limits)
    }

    /// A rig not yet started.
    pub fn with(dev: Device, conn: Limits, limits: MirrorLimits) -> Rig {
        Rig {
            link: Link::new(dev, conn),
            mirror: Mirror::new(limits),
            framer: Framer::default(),
            sent: Vec::new(),
        }
    }

    /// A rig on `dev`, started and pumped to quiet.
    pub fn live(dev: Device, limits: MirrorLimits) -> Rig {
        let mut rig = Rig::new(dev, limits);
        rig.start();
        rig.pump();
        rig
    }

    pub fn start(&mut self) {
        self.mirror.start(&mut self.link.conn, self.link.now);
    }

    pub fn record(&mut self, bytes: &[u8]) {
        self.framer.push(bytes);
        while let Some(pdu) = self.framer.next_pdu().unwrap() {
            if let Pdu::Commands { messages, .. } = decode_pdu(&pdu).unwrap().pdu {
                self.sent
                    .extend(messages.iter().map(|m| (m.target, m.method)));
            }
        }
    }

    /// Moves bytes and events until nothing moves.
    pub fn pump(&mut self) {
        while self.round() {}
    }

    /// One round of bytes both ways and the events they make; false when
    /// nothing moved.
    pub fn round(&mut self) -> bool {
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
        !to_dev.is_empty() || !to_conn.is_empty() || events
    }

    /// Writes `value` to property `id` of `ono` through the mirror (not
    /// pumped).
    pub fn set(&mut self, ono: u32, id: PropertyId, value: Value) -> Result<(), Error> {
        self.mirror
            .set(&mut self.link.conn, ono, id, value, self.link.now)
    }

    /// Tells the mirror its connection is gone.
    pub fn lose(&mut self) {
        self.mirror.connection_lost();
    }

    /// A new connection on a new session of the same device, the old
    /// session closed (the mirror is not started on it).
    pub fn reconnect(&mut self) {
        self.link.dev.disconnect(self.link.session);
        self.link.session = self
            .link
            .dev
            .connect(self.link.now)
            .expect("a session")
            .session;
        self.link.conn = Connection::new(Limits::default(), self.link.now);
        self.framer = Framer::default();
    }

    /// A new connection to `dev`, another device in place of the old one.
    pub fn replace_device(&mut self, dev: Device) {
        self.link = Link::new(dev, Limits::default());
        self.framer = Framer::default();
    }

    pub fn watch(&mut self, ono: u32) {
        self.mirror.watch(&mut self.link.conn, ono, self.link.now);
        self.pump();
    }

    pub fn changes(&mut self) -> Vec<Change> {
        std::iter::from_fn(|| self.mirror.poll_change()).collect()
    }

    pub fn state(&self, ono: u32, id: PropertyId) -> ValueState {
        self.mirror
            .object(ono)
            .expect("the object")
            .property(id)
            .expect("the property")
            .state
            .clone()
    }
}

// ---------------------------------------------------------------------
// A mirror on a scripted device.

/// What a script answers: status, parameter count, parameters.
pub type Reply = (u8, u8, Vec<u8>);

pub fn ok() -> Reply {
    (0, 0, Vec::new())
}

pub fn one<T: Encode>(v: &T) -> Reply {
    (0, 1, to_bytes(v).unwrap())
}

pub fn refuse(status: OcaStatus) -> Reply {
    (status as u8, 0, Vec::new())
}

pub fn member(ono: u32, class_id: &[u16]) -> OcaObjectIdentification {
    OcaObjectIdentification {
        o_no: ono,
        class_identification: OcaClassIdentification {
            class_id: OcaClassID(class_id.to_vec()),
            class_version: 1,
        },
    }
}

/// The answers every script gives unless told otherwise: subscriptions
/// OK, the device manager's list of managers empty, the root block's role
/// "Root", everything else NotImplemented.
pub fn base(s: &Sent) -> Reply {
    match (s.target, s.method) {
        (SUBSCRIPTION_MANAGER, _) => ok(),
        (1, oca_device_manager::GET_MANAGERS) => one(&Vec::<OcaManagerDescriptor>::new()),
        (ROOT, GET_ROLE) => one(&String::from("Root")),
        _ => refuse(OcaStatus::NotImplemented),
    }
}

/// A mirror on a connection to a script.
pub struct Scripted {
    pub conn: Connection,
    pub script: Script,
    pub mirror: Mirror,
}

impl Scripted {
    /// A started mirror.
    pub fn new(limits: MirrorLimits) -> Scripted {
        let mut s = Scripted::unstarted(limits);
        s.start();
        s
    }

    /// A mirror not yet started.
    pub fn unstarted(limits: MirrorLimits) -> Scripted {
        Scripted {
            conn: Connection::new(Limits::default(), 0),
            script: Script::new(),
            mirror: Mirror::new(limits),
        }
    }

    pub fn start(&mut self) {
        self.mirror.start(&mut self.conn, 0);
    }

    /// A new connection and script in place of the old ones (the mirror
    /// is not started on it).
    pub fn reconnect(&mut self) {
        self.conn = Connection::new(Limits::default(), 0);
        self.script = Script::new();
    }

    /// Writes through the mirror.
    pub fn set(&mut self, ono: u32, id: PropertyId, value: Value) -> Result<(), Error> {
        self.mirror.set(&mut self.conn, ono, id, value, 0)
    }

    /// Answers every command with `respond` until none comes.
    pub fn serve(&mut self, mut respond: impl FnMut(&Sent) -> Reply) {
        while self.step(&mut respond) {}
    }

    /// A started mirror on a connection with `conn` limits.
    pub fn with_limits(conn: Limits, limits: MirrorLimits) -> Scripted {
        let mut s = Scripted {
            conn: Connection::new(conn, 0),
            script: Script::new(),
            mirror: Mirror::new(limits),
        };
        s.start();
        s
    }

    /// As [`Scripted::serve`], but a command `respond` gives `None` for
    /// is never answered; each one left so is returned.
    pub fn serve_some(&mut self, mut respond: impl FnMut(&Sent) -> Option<Reply>) -> Vec<Sent> {
        let mut unanswered = Vec::new();
        loop {
            let sent = self.script.read(&mut self.conn);
            for s in sent.iter() {
                match respond(s) {
                    Some((status, count, params)) => self
                        .conn
                        .receive(&Script::answer(s.handle, status, count, &params), 0),
                    None => unanswered.push(s.clone()),
                }
            }
            let mut events = false;
            while let Some(e) = self.conn.poll_event() {
                events = true;
                self.mirror.handle(&mut self.conn, &e, 0);
            }
            if sent.is_empty() && !events {
                return unanswered;
            }
        }
    }

    /// The connection's clock reaches `now`: what timed out is given to
    /// the mirror.
    pub fn time_out(&mut self, now: u64) {
        self.conn.handle_timeout(now);
        while let Some(e) = self.conn.poll_event() {
            self.mirror.handle(&mut self.conn, &e, now);
        }
    }

    /// One round: answers the commands sent so far with `respond` and
    /// gives the events to the mirror; false when nothing moved.
    pub fn step(&mut self, mut respond: impl FnMut(&Sent) -> Reply) -> bool {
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
        !sent.is_empty() || events
    }

    /// Delivers a notification PDU and gives its events to the mirror; true
    /// when the mirror claimed one.
    pub fn notify(&mut self, pdu: &[u8]) -> bool {
        self.conn.receive(pdu, 0);
        let mut mine = false;
        while let Some(e) = self.conn.poll_event() {
            mine |= self.mirror.handle(&mut self.conn, &e, 0);
        }
        mine
    }

    pub fn changes(&mut self) -> Vec<Change> {
        std::iter::from_fn(|| self.mirror.poll_change()).collect()
    }
}

/// The emitter a subscription command names (its first parameter, an
/// OcaEvent, starts with it).
pub fn subscribed_to(c: &Sent) -> Option<u32> {
    // Level 3: the subscription manager's own methods, not the class
    // identification the mirror reads from it first.
    (c.target == SUBSCRIPTION_MANAGER && c.method.level == 3)
        .then(|| u32::from_be_bytes(c.params[..4].try_into().unwrap()))
}

/// GetGain's answer: `db`, -10 to +10.
pub fn gain_reply(db: f32) -> Reply {
    let mut p = Vec::new();
    for v in [db, -10.0, 10.0] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    (0, 3, p)
}

/// Property-changed data: property `id`, value bytes, change type 1.
pub fn changed(id: PropertyId, value: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&id.level.to_be_bytes());
    data.extend_from_slice(&id.index.to_be_bytes());
    data.extend_from_slice(value);
    data.push(1);
    data
}

pub const PROPERTY_CHANGED: anyway_control_model::EventId = oca_root::EVENT_PROPERTY_CHANGED;
