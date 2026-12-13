// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Test helpers, from `aes70-controller`'s `tests/support/`: the virtual
//! amp, and a `Rig` (a mirror on a `Link` to a real device, joined in
//! memory), as much of it as the mirror tests use.

#![allow(dead_code)]

use aes70_controller::mirror::{Mirror, MirrorLimits};
use aes70_controller::model::{MethodId, PropertyId};
use aes70_controller::ocp1::{decode_pdu, Framer, Pdu, Value};
use aes70_controller::{Connection, Error, Limits};
use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::{Block, Device, DeviceInfo, Handle, SessionId};

/// A connection and a device, joined in memory.
pub struct Link {
    pub conn: Connection,
    pub dev: Device,
    pub session: SessionId,
    /// The time given to both sides, in milliseconds.
    pub now: u64,
}

impl Link {
    /// A connection with `limits` on a new session of `dev`, both at time 0.
    pub fn new(mut dev: Device, limits: Limits) -> Link {
        let session = dev
            .connect(0)
            .expect("the device takes the session")
            .session;
        Link {
            conn: Connection::new(limits, 0),
            dev,
            session,
            now: 0,
        }
    }
}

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
    info.manufacturer = "Primo Mobile".into();
    info.serial = "0001".into();
    info.name = "Virtual Amp".into();
    info.version = "1.0".into();
    info
}

/// The virtual amp: "Ch 1" and "Ch 2", each a gain, a mute and a level.
pub fn amp() -> (Device, Vec<Channel>) {
    let mut dev = Device::new(amp_info(), aes70_device::Limits::default());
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
}
