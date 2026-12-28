// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A device fed a hostile controller: `Device::receive` on a device that
//! has the face's objects (media transport, AnywayDevice, AnywayEngine,
//! the control network) and a few controls, so every decoded command
//! reaches a real method. The input is a script of chunks, each a length
//! byte and that many bytes; time moves on between them and the device's
//! timeouts run. Whatever comes, the device holds a bounded amount for
//! the session, and a second, well-behaved session still gets an answer
//! (OK, or Locked while the first holds a lock on the whole device).

#![no_main]

use anyway_control_device::controls::{Gain, Mute};
use anyway_control_device::model::oca_device_manager;
use anyway_control_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Pdu};
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_face::testing::{VirtualEngine, VirtualHost, VirtualRoutes};
use anyway_control_face::wire::{AlertDetailsEntry, DanteLinesEntry, PartEntry};
use anyway_control_face::{build, FaceOptions, MutexCell};
use libfuzzer_sys::fuzz_target;

fn device() -> Device {
    let mut limits = Limits::small();
    limits.max_queued_bytes = 16 << 10;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let mut virtual_host = VirtualHost::new([7; 16], 2, 2);
    // An engine that does the Dante lines and numbers its alerts, so that
    // GetDanteLines, AddDanteLine, SetDanteRoute, the Dante document and
    // GetAlertDetails reach their code and do not answer NotImplemented.
    virtual_host.set_engine(Some(VirtualEngine {
        dante: Some(DanteLinesEntry {
            delay_ms: 5,
            max_lines: 4,
            ..Default::default()
        }),
        dante_document: Some(vec![1, 2, 3]),
        alert_details: Some(vec![AlertDetailsEntry {
            seq: 1,
            text: "An alert".into(),
            parts: vec![PartEntry {
                message: 1004,
                details: Vec::new(),
            }],
        }]),
        ..VirtualEngine::default()
    }));
    // The sets, the Take, the place, the checks and Identify likewise.
    virtual_host.shapes.routes = Some(VirtualRoutes {
        takes: true,
        sets: Some(Vec::new()),
        place: Some(Default::default()),
        place_state: Some(Default::default()),
        ..Default::default()
    });
    virtual_host.shapes.checks = Some(vec![Default::default()]);
    virtual_host.shapes.report = Some(Default::default());
    virtual_host.shapes.identify = Some("Screen".into());
    virtual_host.shapes.send_gaps = true;
    virtual_host.shapes.moves_sends = true;
    let host = MutexCell::new(virtual_host);
    // Every object lockable, the mode with the most to reach: one session
    // may then lock the whole device.
    let mut options = FaceOptions::default();
    options.lock_everything = true;
    build(&mut dev, host, options).expect("the face is built");
    let root = dev.root();
    dev.add(root, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .expect("a gain");
    dev.add(root, "Mute", Mute::new("Mute", false))
        .expect("a mute");
    dev
}

/// What one session's output may come to between two transmits: its queue
/// and the answers to one PDU.
const MAX_OUT: usize = 4 << 20;

fuzz_target!(|data: &[u8]| {
    let mut dev = device();
    let good = dev.connect(0).expect("a seat").session;
    let bad = dev.connect(0).expect("a seat").session;
    let mut now = 0u64;
    let mut out = Vec::new();
    let mut rest = data;
    while let Some((&n, tail)) = rest.split_first() {
        let n = usize::from(n).min(tail.len());
        let (chunk, tail) = tail.split_at(n);
        rest = tail;
        dev.receive(bad, chunk, now);
        out.clear();
        dev.transmit(bad, &mut out);
        assert!(out.len() <= MAX_OUT, "{} bytes for one chunk", out.len());
        // What the device sends frames and decodes.
        let mut framer = Framer::default();
        framer.push(&out);
        while let Some(pdu) = framer.next_pdu().expect("the device's bytes frame") {
            decode_pdu(&pdu).expect("the device's PDU decodes");
        }
        now += n as u64 * 7;
        dev.handle_timeout(now);
        let mut datagrams = Vec::new();
        dev.take_datagrams(&mut datagrams);
        assert!(datagrams.len() <= 4096);
    }
    // The other session is still served.
    // It has no keep-alive, lock or subscription, so nothing closes it:
    // not time, and nothing the other session does.
    assert!(dev.is_open(good), "the quiet session was closed");
    let mut params = Vec::new();
    let command = Command::with_params(1, 1, oca_device_manager::GET_OCA_VERSION, &(), &mut params)
        .expect("a command");
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages: vec![command],
        },
        &mut pdu,
    )
    .expect("a PDU");
    dev.receive(good, &pdu, now);
    out.clear();
    dev.transmit(good, &mut out);
    let mut framer = Framer::default();
    framer.push(&out);
    // Answered: OK, or Locked when the other session, an admin as every
    // peer is by default, locked the device manager and so the whole
    // device (AES70-1-2024 clause 26 rule 10). Nothing else.
    let mut answer = None;
    while let Some(pdu) = framer.next_pdu().expect("frames") {
        if let Pdu::Responses(r) = decode_pdu(&pdu).expect("decodes").pdu {
            answer = answer.or(r.iter().find(|r| r.handle == 1).map(|r| r.status));
        }
    }
    assert!(
        matches!(answer, Some(0 | 3)),
        "the good session was answered {answer:?}"
    );
});
