// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A scripted device for tests: on 127.0.0.1, it answers each (object,
//! method) as the script says and everything else `NotImplemented`, and
//! echoes keep-alives.

#![allow(dead_code)]

use anyway_control_client::model::{
    MethodId, OcaClassID, OcaClassIdentification, OcaObjectIdentification, OcaStatus,
};
use anyway_control_client::ocp1::{
    decode_pdu, encode_pdu, Framer, Params, Pdu, Response, DEFAULT_MAX_PDU_LEN,
};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// An address that nothing listens on, for a test of "unreachable". Keep
/// the first of the pair until the test ends.
///
/// Elsewhere than on macOS: a socket bound there and kept bound, and never
/// listening, for as long as the returned socket lives. A port bound and let
/// go can be given to another test's server before the connect (the test then
/// sees a device); a socket that is bound and does not listen refuses the
/// connect as a free port does.
///
/// On macOS a connect to such a socket is not refused: it waits for 7.8 s and
/// times out, so there the port is one that was free a moment ago (a new one
/// is tried when a connect to it is not refused at once, because another test
/// has taken it meanwhile), and the first of the pair is `None`.
pub fn nobody_there() -> (Option<tokio::net::TcpSocket>, std::net::SocketAddr) {
    if cfg!(target_os = "macos") {
        for _ in 0..50 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .expect("a free port")
                .local_addr()
                .expect("a bound address")
                .port();
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let refused =
                std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
            if refused {
                return (None, addr);
            }
        }
        panic!("no port that refuses a connect");
    }
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .expect("a free port");
    let addr = socket.local_addr().expect("a bound address");
    (Some(socket), addr)
}

/// `OcaRoot.GetRole`.
pub const GET_ROLE: MethodId = MethodId { level: 1, index: 5 };
/// `OcaBlock.GetActionObjects`.
pub const GET_MEMBERS: MethodId = MethodId { level: 3, index: 5 };
/// `OcaDeviceManager` getters.
pub const GET_SERIAL_NUMBER: MethodId = MethodId { level: 3, index: 3 };
pub const GET_DEVICE_NAME: MethodId = MethodId { level: 3, index: 4 };
pub const GET_MODEL_DESCRIPTION: MethodId = MethodId { level: 3, index: 6 };
pub const GET_MANUFACTURER: MethodId = MethodId {
    level: 3,
    index: 21,
};
pub const GET_PRODUCT: MethodId = MethodId {
    level: 3,
    index: 22,
};

/// `OcaRoot.GetClassIdentification`.
pub const CLASS_IDENTIFICATION: MethodId = MethodId { level: 1, index: 1 };
/// `OcaWorker.GetLabel`.
pub const GET_LABEL: MethodId = MethodId { level: 2, index: 8 };
/// `OcaGain.GetGain` and `SetGain`.
pub const GET_GAIN: MethodId = MethodId { level: 4, index: 1 };
pub const SET_GAIN: MethodId = MethodId { level: 4, index: 2 };
/// `OcaBlockFactory.DefineProtoControlObject`.
pub const DEFINE_PROTO_CONTROL_OBJECT: MethodId = MethodId { level: 3, index: 4 };
/// `OcaTimeSource.SetTimeDeliveryMechanism`.
pub const SET_TIME_DELIVERY: MethodId = MethodId { level: 3, index: 3 };

pub const BLOCK: &[u16] = &[1, 1, 3];
pub const GAIN: &[u16] = &[1, 1, 1, 5];

#[derive(Clone, Debug)]
enum Reply {
    Ok(u8, Vec<u8>),
    Status(u8),
    /// Closes the connection instead of answering.
    HangUp,
    /// Never answered.
    Silent,
    /// Answered OK after a pause of this long (which holds up the
    /// connection's later answers too).
    Slow(Duration, u8, Vec<u8>),
}

/// What the device answers.
#[derive(Clone, Debug, Default)]
pub struct Script {
    replies: HashMap<(u32, MethodId), Reply>,
    /// (object, method) of every command received, in order.
    log: Arc<Mutex<Vec<(u32, MethodId)>>>,
}

impl Script {
    pub fn new() -> Script {
        Script::default()
    }

    /// Answers `method` of `ono` OK with `params`.
    pub fn answer<P: Params>(mut self, ono: u32, method: MethodId, params: &P) -> Script {
        let mut bytes = Vec::new();
        params
            .encode_params(&mut bytes)
            .expect("the parameters encode");
        self.replies
            .insert((ono, method), Reply::Ok(P::COUNT, bytes));
        self
    }

    /// Answers `method` of `ono` with `status`.
    pub fn refuse(mut self, ono: u32, method: MethodId, status: OcaStatus) -> Script {
        self.replies
            .insert((ono, method), Reply::Status(status as u8));
        self
    }

    /// Never answers `method` of `ono`.
    pub fn silent(mut self, ono: u32, method: MethodId) -> Script {
        self.replies.insert((ono, method), Reply::Silent);
        self
    }

    /// Answers `method` of `ono` OK with `params`, after `pause`.
    pub fn slow<P: Params>(
        mut self,
        ono: u32,
        method: MethodId,
        pause: Duration,
        params: &P,
    ) -> Script {
        let mut bytes = Vec::new();
        params
            .encode_params(&mut bytes)
            .expect("the parameters encode");
        self.replies
            .insert((ono, method), Reply::Slow(pause, P::COUNT, bytes));
        self
    }

    /// Every (object, method) received so far, kept on after `serve`.
    pub fn log(&self) -> Arc<Mutex<Vec<(u32, MethodId)>>> {
        Arc::clone(&self.log)
    }

    /// Closes the connection when `method` of `ono` is called.
    pub fn hang_up(mut self, ono: u32, method: MethodId) -> Script {
        self.replies.insert((ono, method), Reply::HangUp);
        self
    }

    pub fn role(self, ono: u32, role: &str) -> Script {
        self.answer(ono, GET_ROLE, &(role.to_string(),))
    }

    /// `ono`'s members, each an object number and class ID.
    pub fn members(self, ono: u32, members: &[(u32, &[u16])]) -> Script {
        let list: Vec<OcaObjectIdentification> = members
            .iter()
            .map(|&(o_no, class_id)| OcaObjectIdentification {
                o_no,
                class_identification: OcaClassIdentification {
                    class_id: OcaClassID(class_id.to_vec()),
                    class_version: 2,
                },
            })
            .collect();
        self.answer(ono, GET_MEMBERS, &(list,))
    }

    fn reply(&self, ono: u32, method: MethodId) -> Reply {
        self.replies
            .get(&(ono, method))
            .cloned()
            .unwrap_or(Reply::Status(OcaStatus::NotImplemented as u8))
    }

    /// Serves the script on an ephemeral port of 127.0.0.1, a thread per
    /// connection, for the rest of the test process.
    pub fn serve(self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let addr = listener.local_addr().expect("a bound address");
        let script = Arc::new(self);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let script = Arc::clone(&script);
                thread::spawn(move || serve_one(stream, &script));
            }
        });
        addr
    }
}

fn serve_one(mut stream: TcpStream, script: &Script) {
    let mut framer = Framer::new(DEFAULT_MAX_PDU_LEN);
    let mut buf = [0u8; 4096];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        framer.push(&buf[..n]);
        while let Ok(Some(pdu)) = framer.next_pdu() {
            let Ok(decoded) = decode_pdu(&pdu) else {
                return;
            };
            let mut out = Vec::new();
            match decoded.pdu {
                Pdu::Commands { messages, .. } => {
                    script
                        .log
                        .lock()
                        .unwrap()
                        .extend(messages.iter().map(|m| (m.target, m.method)));
                    let replies: Vec<(u32, Reply)> = messages
                        .iter()
                        .map(|m| (m.handle, script.reply(m.target, m.method)))
                        .filter(|(_, r)| !matches!(r, Reply::Silent))
                        .collect();
                    for (_, r) in &replies {
                        if let Reply::Slow(pause, ..) = r {
                            thread::sleep(*pause);
                        }
                    }
                    if replies.is_empty() {
                        continue;
                    }
                    if replies.iter().any(|(_, r)| matches!(r, Reply::HangUp)) {
                        return;
                    }
                    let responses = replies
                        .iter()
                        .map(|(handle, reply)| match reply {
                            Reply::Ok(count, params) | Reply::Slow(_, count, params) => Response {
                                handle: *handle,
                                status: 0,
                                param_count: *count,
                                params,
                            },
                            Reply::HangUp | Reply::Silent => unreachable!("taken out above"),
                            Reply::Status(status) => Response {
                                handle: *handle,
                                status: *status,
                                param_count: 0,
                                params: &[],
                            },
                        })
                        .collect();
                    encode_pdu(&Pdu::Responses(responses), &mut out).expect("responses encode");
                }
                Pdu::KeepAlive(k) => {
                    encode_pdu(&Pdu::KeepAlive(k), &mut out).expect("a keep-alive encodes")
                }
                _ => {}
            }
            if stream.write_all(&out).is_err() {
                return;
            }
        }
    }
}
