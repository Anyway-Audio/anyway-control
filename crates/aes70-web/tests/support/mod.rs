// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A `Bench`: a `Session` and a real `aes70_device::Device` joined in
//! memory, the bench playing the host: it opens the transports the session
//! asks for (a device session each), moves the bytes, and keeps the time.

#![allow(dead_code)]

use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::{Block, Device, DeviceInfo, Handle, SessionId};
use aes70_web::{Event, Options, Session, TransportId};

/// One channel of the bench device.
#[derive(Clone, Copy)]
pub struct Channel {
    pub gain: Handle<Gain>,
    pub mute: Handle<Mute>,
    pub level: Handle<LevelSensor>,
}

/// A two-channel amplifier like `aes70-net`'s `virtual-amp`: "Ch 1" and
/// "Ch 2", each with "Gain" (-80 to +12 dB, at 0), "Mute" and "Level".
pub fn amp(name: &str) -> (Device, Vec<Channel>) {
    let mut info = DeviceInfo::default();
    info.name = name.into();
    info.model = "Bench Amp".into();
    info.manufacturer = "Primo Mobile".into();
    info.serial = "0001".into();
    info.version = "1.0".into();
    let mut dev = Device::new(info, aes70_device::Limits::default());
    let root = dev.root();
    let mut channels = Vec::new();
    for role in ["Ch 1", "Ch 2"] {
        let block = dev.add(root, role, Block::new()).expect("a block");
        let gain = dev
            .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .expect("a gain");
        let mute = dev
            .add(block, "Mute", Mute::new("Mute", false))
            .expect("a mute");
        let level = dev
            .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
            .expect("a level");
        channels.push(Channel { gain, mute, level });
    }
    (dev, channels)
}

pub struct Bench {
    pub s: Session,
    pub dev: Device,
    pub ch: Vec<Channel>,
    /// The open transport and its device session.
    pub link: Option<(TransportId, SessionId)>,
    pub now: u64,
    /// Every event the session gave, in order.
    pub events: Vec<Event>,
    /// Whether the host opens a transport the session asks for. Off, it
    /// leaves the request unanswered (a socket that never connects).
    pub open_transports: bool,
    /// Whether the device is reachable. Off, a transport fails as it is
    /// opened (`transport_closed`).
    pub device_up: bool,
    /// Whether the host's timer fires: off, `handle_timeout` of the
    /// session is not called (a throttled tab). The device's own timers
    /// run regardless, unless `device_timers` is off.
    pub timers: bool,
    pub device_timers: bool,
    /// Transports opened so far.
    pub opened: u32,
}

impl Bench {
    pub fn new(options: Options) -> Bench {
        let (dev, ch) = amp("Bench");
        Bench::with_device(options, dev, ch)
    }

    pub fn with_device(options: Options, dev: Device, ch: Vec<Channel>) -> Bench {
        Bench::configured(options, dev, ch, |_| {})
    }

    /// A bench set up by `configure` before the session's first call.
    pub fn configured(
        options: Options,
        dev: Device,
        ch: Vec<Channel>,
        configure: impl FnOnce(&mut Bench),
    ) -> Bench {
        let mut b = Bench {
            s: Session::new(options, 0),
            dev,
            ch,
            link: None,
            now: 0,
            events: Vec::new(),
            open_transports: true,
            device_up: true,
            timers: true,
            device_timers: true,
            opened: 0,
        };
        configure(&mut b);
        b.pump();
        b
    }

    fn collect(&mut self) {
        while let Some(e) = self.s.poll_event() {
            self.events.push(e);
        }
    }

    /// Does what a host does after a call: closes a transport the session
    /// no longer wants, opens the one it wants.
    fn transports(&mut self) {
        let want = self.s.transport();
        if let Some((id, sid)) = self.link {
            if Some(id) != want {
                self.dev.disconnect(sid);
                self.link = None;
            }
        }
        if let (Some(id), None) = (want, self.link) {
            if !self.open_transports {
                return;
            }
            if !self.device_up {
                self.s.transport_closed(id, self.now);
                return;
            }
            let sid = self.dev.connect(self.now).expect("a free session").session;
            self.link = Some((id, sid));
            self.opened += 1;
            self.s.transport_opened(id, self.now);
        }
    }

    /// Moves bytes both ways until nothing moves.
    pub fn pump(&mut self) {
        for _ in 0..10_000 {
            self.transports();
            let Some((id, sid)) = self.link else {
                self.collect();
                if self.s.transport().is_none() || !self.open_transports || !self.device_up {
                    return;
                }
                continue;
            };
            let up = self.s.transmit();
            if !up.is_empty() {
                self.dev.receive(sid, &up, self.now);
            }
            let mut down = Vec::new();
            self.dev.transmit(sid, &mut down);
            if !down.is_empty() {
                self.s.receive(id, &down, self.now);
            }
            if !self.dev.is_open(sid) {
                // The device ended the session: the socket closes.
                self.link = None;
                self.s.transport_closed(id, self.now);
                continue;
            }
            self.collect();
            if up.is_empty() && down.is_empty() && self.s.transport() == Some(id) {
                return;
            }
        }
        panic!("the bench did not settle");
    }

    /// Lets `ms` pass, stopping at every deadline on the way.
    pub fn advance(&mut self, ms: u64) {
        let end = self.now + ms;
        loop {
            let session = if self.timers {
                self.s.next_deadline()
            } else {
                None
            };
            let device = if self.device_timers {
                self.dev.next_timeout()
            } else {
                None
            };
            let next = [session, device]
                .into_iter()
                .flatten()
                .filter(|&t| t <= end)
                .min();
            let Some(t) = next else { break };
            self.now = self.now.max(t);
            self.tick();
        }
        self.now = end;
        self.tick();
    }

    fn tick(&mut self) {
        if self.timers {
            self.s.handle_timeout(self.now);
        }
        if self.device_timers {
            self.dev.handle_timeout(self.now);
        }
        self.pump();
    }

    /// Advances in steps of 10 ms until `done` or `limit_ms` passed.
    pub fn until(&mut self, limit_ms: u64, mut done: impl FnMut(&Bench) -> bool) -> bool {
        let end = self.now + limit_ms;
        while self.now < end {
            if done(self) {
                return true;
            }
            self.advance(10);
        }
        done(self)
    }

    /// The events given since `from`.
    pub fn since(&self, from: usize) -> &[Event] {
        &self.events[from..]
    }

    /// A device session is open.
    pub fn device_session(&self) -> Option<SessionId> {
        self.link.map(|(_, s)| s)
    }
}
