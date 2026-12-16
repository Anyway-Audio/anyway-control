// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Prints test vectors for the interop check against AES70py, one per line:
//! kind, name and hex, separated by tabs. See `scripts/interop.sh`.

use aes70_model::{
    EventId, MethodId, OcaBitstring, OcaClassID, OcaClassIdentification, OcaList2D, OcaMap,
};
use aes70_ocp1::{
    encode_pdu, to_bytes, Command, Encode, KeepAlive, Notification1, Notification2, Pdu, Response,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pdu(name: &str, pdu: &Pdu<'_>, pinned: Option<&str>) {
    let mut out = Vec::new();
    encode_pdu(pdu, &mut out).expect("encode pdu");
    let got = hex(&out);
    if let Some(p) = pinned {
        assert_eq!(got, p, "{name} differs from its pinned vector");
    }
    println!("pdu\t{name}\t{got}");
}

fn value<T: Encode>(name: &str, v: &T, pinned: Option<&str>) {
    let got = hex(&to_bytes(v).expect("encode value"));
    if let Some(p) = pinned {
        assert_eq!(got, p, "{name} differs from its pinned vector");
    }
    println!("value\t{name}\t{got}");
}

fn command(handle: u32, target: u32, index: u16) -> Command<'static> {
    Command {
        handle,
        target,
        method: MethodId { level: 4, index },
        param_count: 0,
        params: &[],
    }
}

fn main() {
    pdu(
        "V1 command",
        &Pdu::Commands {
            response_required: true,
            messages: vec![command(1, 10001, 1)],
        },
        Some(
            "3b0001 0000001a 01 0001 00000011 00000001 00002711 0004 0001 00"
                .replace(' ', "")
                .as_str(),
        ),
    );
    pdu(
        "V2 response",
        &Pdu::Responses(vec![Response {
            handle: 42,
            status: 0,
            param_count: 0,
            params: &[],
        }]),
        Some(
            "3b0001 00000013 03 0001 0000000a 0000002a 00 00"
                .replace(' ', "")
                .as_str(),
        ),
    );
    pdu(
        "V3 keep-alive seconds",
        &Pdu::KeepAlive(KeepAlive::Seconds(5)),
        Some("3b0001 0000000b 04 0001 0005".replace(' ', "").as_str()),
    );
    // Real device capture: the version field says 4, which this crate does not send,
    // so the vector is written out here instead of encoded.
    println!(
        "pdu\tV4 notification (new)\t{}",
        "3b0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01".replace(' ', "")
    );
    pdu(
        "two commands",
        &Pdu::Commands {
            response_required: false,
            messages: vec![command(1, 10001, 1), command(2, 10002, 2)],
        },
        None,
    );
    pdu(
        "keep-alive milliseconds",
        &Pdu::KeepAlive(KeepAlive::Millis(1500)),
        None,
    );
    pdu(
        "notification (old)",
        &Pdu::Notifications1(vec![Notification1 {
            target: 4115,
            method: MethodId { level: 3, index: 1 },
            param_count: 2,
            context: &[0xab, 0xcd],
            emitter: 4115,
            event: EventId { level: 1, index: 1 },
            data: &[0x00, 0x04, 0x00, 0x01, 0x01, 0x01],
        }]),
        None,
    );
    pdu(
        "notification (new)",
        &Pdu::Notifications2(vec![Notification2 {
            emitter: 4115,
            event: EventId { level: 1, index: 1 },
            exception: false,
            data: &[0x00, 0x04, 0x00, 0x01, 0x01, 0x01],
        }]),
        None,
    );

    value(
        "OcaString",
        &String::from("h\u{e9}llo"),
        Some("000568c3a96c6c6f"),
    );
    value(
        "OcaList<OcaFloat32>",
        &vec![1.0f32, -0.5],
        Some("00023f800000bf000000"),
    );
    value("OcaInt64", &-4294967297i64, Some("fffffffeffffffff"));
    value(
        "OcaBitstring",
        &OcaBitstring(vec![
            true, false, true, false, false, false, false, true, true,
        ]),
        Some("0009a180"),
    );
    value(
        "OcaClassIdentification",
        &OcaClassIdentification {
            class_id: OcaClassID(vec![1, 1, 1, 5]),
            class_version: 3,
        },
        Some("0004000100010001000500 03".replace(' ', "").as_str()),
    );
    value("OcaBlob", &vec![1u8, 2, 3], Some("0003010203"));
    value(
        "OcaMap<OcaUint16,OcaUint8>",
        &OcaMap(vec![(1u16, 10u8), (2, 20)]),
        Some("00020001 0a000214".replace(' ', "").as_str()),
    );
    value(
        "OcaList2D<OcaUint8>",
        &OcaList2D(vec![vec![1u8, 2, 3], vec![4, 5, 6]]),
        // Column count, then each column as a counted list (AES70-3-2024 Table 2).
        Some("000200030102030003040506"),
    );
}
