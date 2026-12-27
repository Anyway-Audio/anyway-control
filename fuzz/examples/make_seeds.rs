// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Writes the seed corpora, made with the crates' own writers and nothing
//! from a real network (documentation addresses and made-up names only):
//! `cargo +nightly run --example make_seeds -- corpus`.

use anyway_control_device::firmware::{ComponentVersion, ImageHeader};
use anyway_control_device::model::{
    oca_block, oca_device_manager as dm, oca_media_transport_application as mta, oca_root,
    oca_subscription_manager as sm, EventId, MethodId, OcaEvent, OcaEventID,
    OcaNotificationDeliveryMode,
};
use anyway_control_device::ocp1::{
    encode_pdu, to_bytes, Command, KeepAlive, Notification2, Params, Pdu, Response,
};
use anyway_control_face::adaptation::{self, Adaptation};
use std::fs;
use std::path::{Path, PathBuf};

#[path = "../fuzz_targets/key.rs"]
mod key;

fn pdu(p: &Pdu<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(p, &mut out).expect("the PDU is written");
    out
}

fn command<P: Params>(handle: u32, ono: u32, method: MethodId, params: &P) -> Vec<u8> {
    let mut buf = Vec::new();
    let c = Command::with_params(handle, ono, method, params, &mut buf).expect("a command");
    pdu(&Pdu::Commands {
        response_required: true,
        messages: vec![c],
    })
}

fn response(handle: u32, status: u8, count: u8, params: &[u8]) -> Vec<u8> {
    pdu(&Pdu::Responses(vec![Response {
        handle,
        status,
        param_count: count,
        params,
    }]))
}

/// A script of chunks: a length byte, then the bytes, cut at 255.
fn script(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        for chunk in part.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
    }
    out
}

/// A length byte and the bytes (the discovery target's fields).
fn field(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![bytes.len() as u8];
    out.extend_from_slice(bytes);
    out
}

struct Out(PathBuf);

impl Out {
    fn put(&self, target: &str, name: &str, bytes: &[u8]) {
        let dir = self.0.join(target);
        fs::create_dir_all(&dir).expect("the corpus directory");
        fs::write(dir.join(name), bytes).expect("the seed is written");
    }
}

/// The first message of a controller, as the secure transport sends it.
fn client_hello() -> Vec<u8> {
    use anyway_control_net::secure::controller::prove_over;
    use tokio::io::AsyncReadExt;
    let key = key::made_up();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (ours, mut theirs) = tokio::io::duplex(1 << 16);
        let first = async {
            let mut head = [0; 5];
            theirs.read_exact(&mut head).await.expect("a record");
            let mut rest = vec![0; usize::from(u16::from_be_bytes([head[3], head[4]]))];
            theirs.read_exact(&mut rest).await.expect("all of it");
            [&head[..], &rest].concat()
        };
        tokio::select! {
            hello = first => hello,
            _ = prove_over(ours, &key) => panic!("nobody answers"),
        }
    })
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "corpus".into());
    let out = Out(Path::new(&dir).to_path_buf());

    // --- OCP.1 -----------------------------------------------------------
    let root_changed = OcaEvent {
        emitter_o_no: 100,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let subscribe = command(
        3,
        4,
        sm::ADD_SUBSCRIPTION2,
        &(
            root_changed.clone(),
            OcaNotificationDeliveryMode::Normal,
            Vec::<u8>::new(),
        ),
    );
    let pdus: Vec<(&str, Vec<u8>)> = vec![
        ("keep_alive_s", pdu(&Pdu::KeepAlive(KeepAlive::Seconds(1)))),
        (
            "keep_alive_ms",
            pdu(&Pdu::KeepAlive(KeepAlive::Millis(500))),
        ),
        ("get_version", command(1, 1, dm::GET_OCA_VERSION, &())),
        (
            "get_class",
            command(2, 1, oca_root::GET_CLASS_IDENTIFICATION, &()),
        ),
        ("subscribe", subscribe.clone()),
        (
            "members",
            command(4, 100, oca_block::GET_ACTION_OBJECTS, &()),
        ),
        ("endpoints", command(5, 4096, mta::GET_ENDPOINTS, &())),
        ("lock", command(6, 1, oca_root::SET_LOCK_NO_WRITE, &())),
        (
            "name",
            command(7, 1, dm::SET_DEVICE_NAME, &(String::from("Rack 3"),)),
        ),
        ("response", response(1, 0, 1, &to_bytes(&3u16).unwrap())),
        ("refusal", response(2, 8, 0, &[])),
        (
            "notification",
            pdu(&Pdu::Notifications2(vec![Notification2 {
                emitter: 100,
                event: EventId { level: 1, index: 1 },
                exception: false,
                data: &[0, 3, 0, 2, 0, 0, 1],
            }])),
        ),
        (
            "exception",
            pdu(&Pdu::Notifications2(vec![Notification2 {
                emitter: 100,
                event: EventId { level: 1, index: 1 },
                exception: true,
                data: &[1, 1, 0, 0],
            }])),
        ),
    ];
    for (name, bytes) in &pdus {
        out.put("ocp1_pdu", name, bytes);
        // The same as a stream, in chunks of 8.
        let mut stream = vec![7u8];
        stream.extend_from_slice(bytes);
        stream.extend_from_slice(bytes);
        out.put("ocp1_pdu", &format!("{name}_stream"), &stream);
    }

    // A class, a member of it, then a value's bytes.
    for (name, bytes) in [
        ("zeros", vec![0u8; 16]),
        ("string", to_bytes(&String::from("Gain")).unwrap()),
        ("list", to_bytes(&vec![1u32, 2, 3]).unwrap()),
        ("event", to_bytes(&root_changed).unwrap()),
    ] {
        for class in [0u8, 3, 40, 90, 150] {
            let mut seed = vec![class, 1, 0];
            seed.extend_from_slice(&bytes);
            out.put("ocp1_value", &format!("{name}_{class}"), &seed);
        }
    }

    // --- The device and the controller, as scripts ------------------------
    let commands: Vec<Vec<u8>> = pdus[..9].iter().map(|(_, b)| b.clone()).collect();
    out.put("device_session", "session", &script(&commands));
    out.put(
        "device_session",
        "subscribe_then_silence",
        &script(&[subscribe]),
    );
    // A lock on the device manager locks the whole device; then half a
    // PDU, so the session stays and holds it.
    let lock_all = command(8, 1, oca_root::SET_LOCK_NO_READ_WRITE, &());
    out.put(
        "device_session",
        "lock_device_then_stall",
        &script(&[pdus[0].1.clone(), lock_all, pdus[5].1[..12].to_vec()]),
    );
    for (name, bytes) in &pdus[..9] {
        out.put("device_session", name, &script(&[bytes.clone()]));
    }
    // The engine's Dante lines and alert details (the target's engine does
    // both): read, add a line, route a channel, put a document, read the
    // alerts as numbers.
    {
        use anyway_control_device::model::OcaLongBlob;
        use anyway_control_face::numbers::{engine as eng, objects};
        use anyway_control_face::wire::{DanteReceiverEntry, DanteSourceEntry};
        let engine = objects::ENGINE;
        let receiver = DanteReceiverEntry {
            device_id: [3; 16],
            name: "Stage left amp".into(),
            model: "Example".into(),
        };
        let source = DanteSourceEntry {
            stream: "Stage box : 1".into(),
            origin: "192.0.2.20".into(),
            session: 77,
            channel: 2,
        };
        let steps: Vec<(&str, Vec<u8>)> = vec![
            (
                "dante_lines",
                command(10, engine, eng::GET_DANTE_LINES, &(0u32, 16u16)),
            ),
            (
                "dante_add",
                command(11, engine, eng::ADD_DANTE_LINE, &(receiver, 2u16)),
            ),
            (
                "dante_route",
                command(12, engine, eng::SET_DANTE_ROUTE, &([0u8; 16], 1u16, source)),
            ),
            (
                "dante_remove",
                command(13, engine, eng::REMOVE_DANTE_LINE, &([0u8; 16],)),
            ),
            (
                "dante_delay",
                command(14, engine, eng::SET_DANTE_DELAY, &(10u16,)),
            ),
            (
                "dante_get_document",
                command(15, engine, eng::GET_DANTE_DOCUMENT, &()),
            ),
            (
                "dante_put_document",
                command(
                    16,
                    engine,
                    eng::PUT_DANTE_DOCUMENT,
                    &(OcaLongBlob(vec![1, 2, 3, 4]),),
                ),
            ),
            (
                "alert_details",
                command(17, engine, eng::GET_ALERT_DETAILS, &(0u32, 16u16)),
            ),
        ];
        for (name, bytes) in &steps {
            out.put("device_session", name, &script(&[bytes.clone()]));
        }
        let all: Vec<Vec<u8>> = steps.iter().map(|(_, b)| b.clone()).collect();
        out.put("device_session", "engine_session", &script(&all));
    }
    // What a device answers a mirror's first commands (handles from 1).
    let answers: Vec<Vec<u8>> = (1..12)
        .map(|h| {
            response(
                h,
                if h % 4 == 0 { 8 } else { 0 },
                1,
                &to_bytes(&3u16).unwrap(),
            )
        })
        .chain([pdus[11].1.clone(), pdus[12].1.clone()])
        .collect();
    out.put("controller_session", "answers", &script(&answers));
    out.put(
        "controller_session",
        "keep_alive",
        &script(&[pdus[0].1.clone()]),
    );

    // --- The web listener -------------------------------------------------
    let get = b"GET / HTTP/1.1\r\nHost: localhost\r\nAccept-Encoding: gzip\r\n\r\n".to_vec();
    let head = b"HEAD /index.html HTTP/1.1\r\nHost: 192.0.2.10\r\n\r\n".to_vec();
    let upgrade = b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
        Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
        Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: AES70-OCP.1\r\n\
        Origin: http://localhost\r\n\r\n"
        .to_vec();
    let foreign = b"GET / HTTP/1.1\r\nHost: device.example\r\nOrigin: https://page.example\r\n\
        Upgrade: websocket\r\nConnection: Upgrade\r\n\
        Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        .to_vec();
    for (name, bytes) in [
        ("get", &get),
        ("head", &head),
        ("upgrade", &upgrade),
        ("foreign", &foreign),
    ] {
        for pick in [0u8, 3, 4] {
            let mut seed = vec![pick];
            seed.extend_from_slice(bytes);
            out.put("web_head", &format!("{name}_{pick}"), &seed);
        }
        let mut seed = vec![63u8];
        seed.extend_from_slice(bytes);
        out.put("web_connection", name, &seed);
    }
    out.put("web_head", "origin", b"\x00https://Page.Example:443");
    // An upgrade, then one masked binary frame holding a keep-alive, then
    // a close frame (RFC 6455 5.2: FIN, opcode, MASK and length, the key,
    // the payload XOR the key).
    let frame = |opcode: u8, payload: &[u8]| {
        let key = [0x11u8, 0x22, 0x33, 0x44];
        let mut f = vec![0x80 | opcode, 0x80 | payload.len() as u8];
        f.extend_from_slice(&key);
        f.extend(payload.iter().zip(key.iter().cycle()).map(|(b, k)| b ^ k));
        f
    };
    let mut session = vec![255u8];
    session.extend_from_slice(&upgrade);
    session.extend_from_slice(&frame(2, &pdus[0].1));
    session.extend_from_slice(&frame(2, &pdus[2].1));
    session.extend_from_slice(&frame(9, b"ping"));
    session.extend_from_slice(&frame(8, &[0x03, 0xe8]));
    out.put("web_connection", "session", &session);

    // The secure transport in a WebSocket: a real first message, whole and
    // in part, framed by the target or here. (Its random numbers make these
    // differ from run to run.)
    let hello = client_hello();
    let start = |frames: u8, bytes: &[u8]| [&[255, frames][..], bytes].concat();
    out.put("secure_web", "hello", &start(2, &hello));
    out.put("secure_web", "hello_cut", &[&[0, 2][..], &hello].concat());
    out.put(
        "secure_web",
        "hello_part",
        &start(2, &hello[..hello.len() / 2]),
    );
    out.put("secure_web", "hello_twice", &start(2, &hello.repeat(2)));
    out.put("secure_web", "hello_body", &start(1, &hello[5..]));
    let mut frames = frame(9, b"ping");
    for part in hello.chunks(100) {
        frames.extend(frame(2, part));
    }
    frames.extend(frame(8, &[0x03, 0xe8]));
    out.put("secure_web", "frames", &start(0, &frames));
    out.put("secure_web", "plain", &start(2, &pdus[0].1));

    // --- Stored data ------------------------------------------------------
    let sdp = "v=0\r\no=- 1 1 IN IP4 192.0.2.10\r\ns=Desk\r\nc=IN IP4 239.69.1.1/32\r\n\
        t=0 0\r\nm=audio 5004 RTP/AVP 96\r\na=rtpmap:96 L24/48000/2\r\na=ptime:1\r\n";
    let receiver = adaptation::write(&Adaptation {
        name: String::from("Desk"),
        identity: Some(String::from("unit-1")),
        sdp: Some(sdp.to_string()),
    });
    let send = adaptation::write_send("Mix", "unit-2", "239.69.1.2:5004", Some(sdp));
    let header = ImageHeader {
        model_code: *b"AMP1",
        version: ComponentVersion::new(0, 1, 2, 3),
        length: 16,
        digest: [0x5a; 32],
    }
    .to_bytes();
    for (pick, name, bytes) in [
        (0u8, "receiver", &receiver[..]),
        (1, "send", &send[..]),
        (2, "text", "Desk\nidentity: forged".as_bytes()),
        (3, "header", &header[..]),
    ] {
        let mut seed = vec![pick];
        seed.extend_from_slice(bytes);
        out.put("stored_data", name, &seed);
    }

    // --- Discovery --------------------------------------------------------
    // One service: [pick, interface, port] as a field, then the service
    // type, the instance, the host, the TXT strings and the addresses.
    let service = |pick: u8, instance: &str, txt: &[&str], addresses: &[&[u8]]| {
        let pick = (pick & 0xc0) | ((addresses.len() as u8) << 3) | txt.len() as u8;
        let mut s = field(&[pick, 2, 0xfd, 0xe8]);
        s.extend(field(b"_oca._tcp.local."));
        s.extend(field(instance.as_bytes()));
        s.extend(field(b"amp.example."));
        for t in txt {
            s.extend(field(t.as_bytes()));
        }
        for a in addresses {
            s.extend(field(a));
        }
        s
    };
    let v6 = [
        0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let one = service(
        0,
        "Stage Left Amp",
        &["txtvers=1", "protovers=3"],
        &[&[192, 0, 2, 10], &v6],
    );
    let named = service(
        0x80,
        "Stage Left Amp",
        &["txtvers=1", "protovers=3", "path=/ocp1"],
        &[&[192, 0, 2, 11]],
    );
    out.put("discovery", "one", &one);
    out.put("discovery", "named", &named);
    out.put("discovery", "two", &[one, named].concat());

    // --- JSON -------------------------------------------------------------
    for (name, text) in [
        ("number", "1"),
        ("float", "-12.5"),
        ("bool", "true"),
        ("text", "\"Gain \\u00e9\""),
        ("list", "[1, 2, 3]"),
        ("object", "{\"Ref\": -80, \"Value\": 0.5}"),
        ("nested", "[[1, 2], [3, 4]]"),
        ("null", "null"),
    ] {
        for (class, member) in [(0u8, 0u8), (3, 0), (40, 1), (90, 2)] {
            let mut seed = vec![class, member, 0];
            seed.extend_from_slice(text.as_bytes());
            out.put("json", &format!("{name}_{class}"), &seed);
        }
    }
}
