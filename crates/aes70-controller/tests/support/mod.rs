// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Test helpers: a `Link` joining a `Connection` to an `aes70_device::Device`
//! in memory, and a `Script` device stand-in that sends hand-built PDUs for
//! what a real device does not do.

#![allow(dead_code)]

pub mod mirror;

use aes70_controller::{Connection, Event, Limits};
use aes70_device::{Device, SessionId};
use aes70_model::{EventId, MethodId};
use aes70_ocp1::{
    decode_pdu, encode_pdu, Framer, KeepAlive, Notification1, Notification2, Pdu, Response,
};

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

    /// Moves bytes both ways until neither side has anything to send.
    pub fn pump(&mut self) {
        loop {
            let to_dev = self.conn.transmit();
            if !to_dev.is_empty() {
                self.dev.receive(self.session, &to_dev, self.now);
            }
            let mut to_conn = Vec::new();
            self.dev.transmit(self.session, &mut to_conn);
            if !to_conn.is_empty() {
                self.conn.receive(&to_conn, self.now);
            }
            if to_dev.is_empty() && to_conn.is_empty() {
                return;
            }
        }
    }

    /// Lets `ms` milliseconds pass, stopping at each side's timeouts on
    /// the way, and pumps after each.
    pub fn advance(&mut self, ms: u64) {
        let end = self.now + ms;
        loop {
            let next = [self.conn.next_timeout(), self.dev.next_timeout()]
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
        self.conn.handle_timeout(self.now);
        self.dev.handle_timeout(self.now);
        self.pump();
    }
}

/// A command the connection sent, as the script read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub handle: u32,
    pub target: u32,
    pub method: MethodId,
    pub param_count: u8,
    pub params: Vec<u8>,
}

/// A device stand-in: reads what the connection sends and builds the PDUs a
/// test feeds back. It never answers by itself.
#[derive(Debug, Default)]
pub struct Script {
    framer: Framer,
    /// Every command read so far, in order.
    pub commands: Vec<Sent>,
    /// Every keep-alive read so far, in order.
    pub keep_alives: Vec<KeepAlive>,
}

impl Script {
    pub fn new() -> Script {
        Script::default()
    }

    /// Takes what `conn` has to send; returns the commands among it.
    ///
    /// # Panics
    ///
    /// When the bytes are not well-formed PDUs, a command PDU holds other
    /// than one command, or does not require a response.
    pub fn read(&mut self, conn: &mut Connection) -> Vec<Sent> {
        self.framer.push(&conn.transmit());
        let mut new = Vec::new();
        while let Some(pdu) = self.framer.next_pdu().expect("the connection frames") {
            match decode_pdu(&pdu).expect("the connection's PDU decodes").pdu {
                Pdu::Commands {
                    response_required,
                    messages,
                } => {
                    assert!(response_required, "every command wants a response");
                    assert_eq!(messages.len(), 1, "one command per PDU");
                    for m in messages {
                        new.push(Sent {
                            handle: m.handle,
                            target: m.target,
                            method: m.method,
                            param_count: m.param_count,
                            params: m.params.to_vec(),
                        });
                    }
                }
                Pdu::KeepAlive(k) => self.keep_alives.push(k),
                other => panic!("a controller sent {other:?}"),
            }
        }
        self.commands.extend(new.iter().cloned());
        new
    }

    /// A response PDU answering `handle`.
    pub fn answer(handle: u32, status: u8, param_count: u8, params: &[u8]) -> Vec<u8> {
        pdu(&Pdu::Responses(vec![Response {
            handle,
            status,
            param_count,
            params,
        }]))
    }

    /// An old-style notification PDU (type 2) with `context`.
    pub fn notification1(emitter: u32, event: EventId, context: &[u8], data: &[u8]) -> Vec<u8> {
        pdu(&Pdu::Notifications1(vec![Notification1 {
            target: 0x1234,
            method: MethodId { level: 1, index: 1 },
            param_count: 2,
            context,
            emitter,
            event,
            data,
        }]))
    }

    /// A new-style notification PDU (type 5).
    pub fn notification2(emitter: u32, event: EventId, exception: bool, data: &[u8]) -> Vec<u8> {
        pdu(&Pdu::Notifications2(vec![Notification2 {
            emitter,
            event,
            exception,
            data,
        }]))
    }

    /// A keep-alive PDU.
    pub fn keep_alive(k: KeepAlive) -> Vec<u8> {
        pdu(&Pdu::KeepAlive(k))
    }
}

/// Subscribes `conn` to each (emitter, event) in `pairs`, a script
/// answering each command OK, and takes the answers.
///
/// # Panics
///
/// When a subscribe is refused or its answer is not the next event.
pub fn subscribe_all(conn: &mut Connection, pairs: &[(u32, EventId)]) {
    let mut script = Script::new();
    for &(emitter, event) in pairs {
        let id = conn
            .subscribe(emitter, event, 0)
            .expect("room to subscribe");
        let sent = script.read(conn);
        let handle = sent.last().expect("a subscribe command").handle;
        conn.receive(&Script::answer(handle, 0, 0, &[]), 0);
        match conn.poll_event() {
            Some(Event::Answer {
                id: got,
                result: Ok(_),
            }) if got == id => {}
            other => panic!("expected the subscribe answered OK, got {other:?}"),
        }
    }
}

/// The bytes of `p`.
pub fn pdu(p: &Pdu<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(p, &mut out).expect("a test PDU encodes");
    out
}
