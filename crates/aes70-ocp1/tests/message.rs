// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;
use aes70_model::{EventId, MethodId, OcaStatus, PropertyId, TypeDesc};
use aes70_ocp1::{
    decode_pdu, encode_pdu, from_bytes, to_bytes, Command, DecodeError, EncodeError, ExceptionData,
    KeepAlive, Notification1, Notification2, Params, Pdu, PropertyChangedRaw, Response, Value,
};
use common::hex;

fn enc(pdu: &Pdu<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(pdu, &mut out).unwrap();
    out
}

fn v1() -> Vec<u8> {
    hex("3b 0001 0000001a 01 0001 00000011 00000001 00002711 0004 0001 00")
}

fn v1_pdu() -> Pdu<'static> {
    Pdu::Commands {
        response_required: true,
        messages: vec![Command {
            handle: 1,
            target: 10001,
            method: MethodId { level: 4, index: 1 },
            param_count: 0,
            params: &[],
        }],
    }
}

#[test]
fn v1_command() {
    assert_eq!(enc(&v1_pdu()), v1());
    let bytes = v1();
    let d = decode_pdu(&bytes).unwrap();
    assert_eq!(d.version, 1);
    assert_eq!(d.pdu, v1_pdu());
}

#[test]
fn v2_response() {
    let bytes = hex("3b 0001 00000013 03 0001 0000000a 0000002a 00 00");
    let pdu = Pdu::Responses(vec![Response {
        handle: 42,
        status: 0,
        param_count: 0,
        params: &[],
    }]);
    assert_eq!(enc(&pdu), bytes);
    let d = decode_pdu(&bytes).unwrap();
    assert_eq!(d.pdu, pdu);
    let Pdu::Responses(r) = d.pdu else { panic!() };
    assert_eq!(r[0].oca_status(), Ok(OcaStatus::OK));
    let odd = Response {
        status: 200,
        ..r[0].clone()
    };
    assert!(odd.oca_status().is_err());
}

#[test]
fn v3_keep_alive_and_millis() {
    let bytes = hex("3b 0001 0000000b 04 0001 0005");
    let pdu = Pdu::KeepAlive(KeepAlive::Seconds(5));
    assert_eq!(enc(&pdu), bytes);
    assert_eq!(decode_pdu(&bytes).unwrap().pdu, pdu);
    let ms = hex("3b 0001 0000000d 04 0001 000005dc");
    let pdu = Pdu::KeepAlive(KeepAlive::Millis(1500));
    assert_eq!(enc(&pdu), ms);
    assert_eq!(decode_pdu(&ms).unwrap().pdu, pdu);
}

#[test]
fn v4_real_device_notification() {
    let bytes = hex("3b 0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01");
    let d = decode_pdu(&bytes).unwrap();
    assert_eq!(d.version, 4);
    let Pdu::Notifications2(n) = d.pdu else {
        panic!()
    };
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].emitter, 4115);
    assert_eq!(n[0].event, EventId { level: 1, index: 1 });
    assert!(!n[0].exception);
    assert_eq!(n[0].data, hex("0004 0001 01 01").as_slice());
    let p = PropertyChangedRaw::parse(n[0].data).unwrap();
    assert_eq!(p.property, PropertyId { level: 4, index: 1 });
    // Version 4 is not re-sent: we always speak version 1.
    let mut again = bytes.clone();
    again[2] = 1;
    assert_eq!(enc(&Pdu::Notifications2(n)), again);
}

#[test]
fn rejects_bad_headers() {
    let mut v4 = hex("3b 0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01");
    v4[1] = 0;
    v4[2] = 0;
    assert_eq!(decode_pdu(&v4), Err(DecodeError::BadVersion(0)));
    let mut b = v1();
    b[0] = 0x3c;
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadSync(0x3c)));
    let mut b = v1();
    b.pop();
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadSize));
    let mut b = v1();
    b[7] = 6;
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadPduType(6)));
    assert_eq!(decode_pdu(&v1()[..9]), Err(DecodeError::UnexpectedEnd));
}

#[test]
fn keep_alive_rules() {
    // AES70-3-2024 gives an interval of zero no meaning and no rule against
    // it, so it decodes; what it means to a session is the session's call.
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000b 04 0001 0000"))
            .unwrap()
            .pdu,
        Pdu::KeepAlive(KeepAlive::Seconds(0))
    );
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000d 04 0001 00000000"))
            .unwrap()
            .pdu,
        Pdu::KeepAlive(KeepAlive::Millis(0))
    );
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000c 04 0001 000001")),
        Err(DecodeError::BadKeepAlive)
    );
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000b 04 0002 0005")),
        Err(DecodeError::BadKeepAlive)
    );
    assert_eq!(
        decode_pdu(&hex("3b 0001 00000009 04 0001")),
        Err(DecodeError::BadKeepAlive)
    );
}

#[test]
fn two_commands_round_trip() {
    let pdu = Pdu::Commands {
        response_required: false,
        messages: vec![
            Command {
                handle: 7,
                target: 5,
                method: MethodId { level: 2, index: 3 },
                param_count: 1,
                params: &[1],
            },
            Command {
                handle: 8,
                target: 6,
                method: MethodId { level: 1, index: 1 },
                param_count: 0,
                params: &[],
            },
        ],
    };
    let bytes = enc(&pdu);
    assert_eq!(decode_pdu(&bytes).unwrap().pdu, pdu);
}

#[test]
fn old_notification_with_context_round_trips() {
    let pdu = Pdu::Notifications1(vec![Notification1 {
        target: 9,
        method: MethodId { level: 3, index: 2 },
        param_count: 1,
        context: &[0xaa, 0xbb],
        emitter: 4115,
        event: EventId { level: 1, index: 1 },
        data: &[1, 2, 3],
    }]);
    let bytes = enc(&pdu);
    // 9 header bytes after the size field's start, plus a message of 23 + 2 + 3.
    assert_eq!(bytes[3..7], [0, 0, 0, 9 + 28]);
    assert_eq!(decode_pdu(&bytes).unwrap().pdu, pdu);
}

#[test]
fn new_notification_exception_and_empty_pdu() {
    let pdu = Pdu::Notifications2(vec![Notification2 {
        emitter: 1,
        event: EventId { level: 1, index: 2 },
        exception: true,
        data: &[9],
    }]);
    assert_eq!(decode_pdu(&enc(&pdu)).unwrap().pdu, pdu);
}

/// AES70-3-2024 6.2.1.2: a PDU holds at least one message.
#[test]
fn a_pdu_of_no_messages_is_refused_both_ways() {
    for kind in [0u8, 1, 2, 3, 5] {
        let b = [0x3b, 0, 1, 0, 0, 0, 9, kind, 0, 0];
        assert_eq!(decode_pdu(&b), Err(DecodeError::NoMessages), "type {kind}");
    }
    let mut out = Vec::new();
    for pdu in [
        Pdu::Commands {
            response_required: true,
            messages: vec![],
        },
        Pdu::Commands {
            response_required: false,
            messages: vec![],
        },
        Pdu::Responses(vec![]),
        Pdu::Notifications1(vec![]),
        Pdu::Notifications2(vec![]),
    ] {
        assert_eq!(encode_pdu(&pdu, &mut out), Err(EncodeError::NoMessages));
        assert!(out.is_empty());
    }
    // The keep-alive PDU has its own form (a count of 1, then the interval).
    let keep = Pdu::KeepAlive(KeepAlive::Seconds(1));
    assert_eq!(decode_pdu(&enc(&keep)).unwrap().pdu, keep);
}

#[test]
fn inner_sizes_are_checked() {
    // Message size smaller than the fixed part.
    let b = hex("3b 0001 00000013 03 0001 00000009 0000002a 00 00");
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadSize));
    // Message size larger than what is left.
    let b = hex("3b 0001 00000013 03 0001 0000000b 0000002a 00 00");
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadSize));
    // Huge count with no messages: no allocation, clean error.
    let b = hex("3b 0001 00000009 03 ffff");
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadSize));
    // Bytes left after the last message.
    let b = hex("3b 0001 00000014 03 0001 0000000a 0000002a 00 00 ff");
    assert_eq!(decode_pdu(&b), Err(DecodeError::TrailingBytes));
    // Old notification whose context length runs past its message.
    let b = hex("3b 0001 0000001d 02 0001 00000017 00000009 0003 0002 00 00ff 00001013 0001 0001");
    assert_eq!(decode_pdu(&b), Err(DecodeError::BadSize));
}

#[test]
fn params_tuples() {
    let bytes = hex("c0c00000 c2a00000 41400000");
    assert_eq!(
        <(f32, f32, f32)>::decode_params(3, &bytes),
        Ok((-6.0, -80.0, 12.0))
    );
    assert_eq!(
        <(f32, f32, f32)>::decode_params(2, &bytes),
        Err(DecodeError::ParameterCount {
            expected: 3,
            found: 2
        })
    );
    assert_eq!(<(f32,)>::decode_params(3, &bytes), Ok((-6.0,)));
    assert_eq!(
        <(f32, f32, f32)>::decode_params(3, &hex("c0c00000 c2a00000 41400000 00")),
        Err(DecodeError::TrailingBytes)
    );
    assert_eq!(
        <(f32, f32, f32)>::decode_params(3, &bytes[..11]),
        Err(DecodeError::UnexpectedEnd)
    );
    assert_eq!(<()>::COUNT, 0);
    assert_eq!(<(u8, u8)>::COUNT, 2);
    assert_eq!(
        <(u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8)>::COUNT,
        12
    );
    let mut out = Vec::new();
    (-6.0f32, -80.0f32, 12.0f32)
        .encode_params(&mut out)
        .unwrap();
    assert_eq!(out, bytes);
    assert_eq!(<()>::decode_params(0, &[]), Ok(()));
}

#[test]
fn exception_data_round_trips() {
    let e = ExceptionData {
        kind: 2,
        try_again: true,
        data: vec![1, 2, 3],
    };
    let b = to_bytes(&e).unwrap();
    assert_eq!(b, hex("02 01 0003 010203"));
    assert_eq!(from_bytes::<ExceptionData>(&b), Ok(e));
}

#[test]
fn encode_failure_leaves_buffer_unchanged() {
    let ctx = vec![0u8; 70000];
    let pdu = Pdu::Notifications1(vec![Notification1 {
        target: 0,
        method: MethodId { level: 1, index: 1 },
        param_count: 0,
        context: &ctx,
        emitter: 0,
        event: EventId { level: 1, index: 1 },
        data: &[],
    }]);
    let mut out = vec![1, 2];
    assert_eq!(
        encode_pdu(&pdu, &mut out),
        Err(EncodeError::TooLong {
            what: "context",
            len: 70000
        })
    );
    assert_eq!(out, vec![1, 2]);
}

#[test]
fn zero_keep_alive_is_not_encoded() {
    for keep in [KeepAlive::Seconds(0), KeepAlive::Millis(0)] {
        let mut out = vec![7];
        assert_eq!(
            encode_pdu(&Pdu::KeepAlive(keep), &mut out),
            Err(EncodeError::BadKeepAlive)
        );
        assert_eq!(out, [7]);
    }
}

#[test]
fn property_id_codec() {
    let p = PropertyId { level: 4, index: 1 };
    assert_eq!(to_bytes(&p).unwrap(), hex("0004 0001"));
    assert_eq!(from_bytes::<PropertyId>(&hex("0004 0001")), Ok(p));
    assert_eq!(
        from_bytes::<PropertyId>(&hex("0004 00")),
        Err(DecodeError::UnexpectedEnd)
    );
}

#[test]
fn errors_display_and_implement_error() {
    fn first_pdu(bytes: &[u8]) -> Result<u16, Box<dyn std::error::Error + Send + Sync>> {
        Ok(decode_pdu(bytes)?.version)
    }
    assert_eq!(
        first_pdu(&[0x3c; 10]).unwrap_err().to_string(),
        "bad sync byte 0x3c (expected 0x3b)"
    );
    fn encoded(pdu: &Pdu<'_>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut out = Vec::new();
        encode_pdu(pdu, &mut out)?;
        Ok(out)
    }
    assert_eq!(
        encoded(&Pdu::KeepAlive(KeepAlive::Seconds(0)))
            .unwrap_err()
            .to_string(),
        "keep-alive interval of zero"
    );
    let decode = [
        (DecodeError::UnexpectedEnd, "unexpected end of data"),
        (
            DecodeError::TrailingBytes,
            "bytes left over after the value",
        ),
        (DecodeError::InvalidUtf8, "invalid UTF-8 in a string"),
        (
            DecodeError::UnknownEnumValue {
                type_name: "OcaMuteState",
                value: 9,
            },
            "9 is not a value of OcaMuteState",
        ),
        (
            DecodeError::BadVariantIndex(2),
            "variant index 2 is not 0 or 1",
        ),
        (
            DecodeError::Untyped,
            "the type is not described (OcaAnyValue)",
        ),
        (
            DecodeError::BadSync(0x3c),
            "bad sync byte 0x3c (expected 0x3b)",
        ),
        (DecodeError::BadVersion(0), "bad protocol version 0"),
        (DecodeError::BadPduType(6), "unknown PDU type 6"),
        (DecodeError::BadSize, "a size field does not match the data"),
        (DecodeError::BadKeepAlive, "malformed keep-alive"),
        (DecodeError::PduTooLarge(9), "PDU size 9 is over the limit"),
        (
            DecodeError::ParameterCount {
                expected: 3,
                found: 2,
            },
            "expected 3 parameters, found 2",
        ),
        (
            DecodeError::RowsWithoutColumns,
            "a 2-D value has more than one row but no columns",
        ),
        (
            DecodeError::TooManyEmptyItems,
            "too many items that take no bytes on the wire",
        ),
    ];
    for (e, text) in decode {
        assert_eq!(e.to_string(), text);
        let _: &dyn core::error::Error = &e;
    }
    let encode = [
        (
            EncodeError::TooLong {
                what: "list",
                len: 65536,
            },
            "list too long to encode: 65536",
        ),
        (
            EncodeError::RaggedRows,
            "rows of a 2-D value differ in length",
        ),
        (
            EncodeError::Untyped,
            "the value does not match its type description",
        ),
        (EncodeError::BadKeepAlive, "keep-alive interval of zero"),
        (
            EncodeError::RowsWithoutColumns,
            "a 2-D value has more than one row but no columns",
        ),
    ];
    for (e, text) in encode {
        assert_eq!(e.to_string(), text);
        let _: &dyn core::error::Error = &e;
    }
}

#[test]
fn notification_kind_byte_must_be_0_or_1() {
    let mut b = hex("3b 0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01");
    b[22] = 2;
    assert_eq!(
        decode_pdu(&b),
        Err(DecodeError::UnknownEnumValue {
            type_name: "NotificationKind",
            value: 2
        })
    );
}

#[test]
fn truncated_message_size_field_is_bad_size() {
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000b 03 0001 0000")),
        Err(DecodeError::BadSize)
    );
}

#[test]
fn huge_message_counts_fail_for_every_message_type() {
    for kind in [0u8, 1, 2, 3, 5] {
        let mut b = hex("3b 0001 00000009 00 ffff");
        b[7] = kind;
        assert_eq!(decode_pdu(&b), Err(DecodeError::BadSize), "type {kind}");
    }
}

#[test]
fn empty_params_ignore_extra_parameters() {
    assert_eq!(<()>::decode_params(2, &[1, 2]), Ok(()));
    assert_eq!(<()>::decode_params(1, &[]), Ok(()));
    assert_eq!(
        <()>::decode_params(0, &[1]),
        Err(DecodeError::TrailingBytes)
    );
}

#[test]
fn command_with_params_fills_count_and_bytes() {
    let mut buf = Vec::new();
    let c = Command::with_params(
        7,
        10001,
        MethodId { level: 4, index: 2 },
        &(-6.0f32,),
        &mut buf,
    )
    .unwrap();
    assert_eq!(c.param_count, 1);
    assert_eq!(c.params, &[0xC0, 0xC0, 0x00, 0x00]);
    assert_eq!(c.params::<(f32,)>().unwrap(), (-6.0,));
}

#[test]
fn with_params_clears_the_buffer_first() {
    let mut buf = vec![9, 9, 9];
    let c = Command::with_params(1, 2, MethodId { level: 1, index: 1 }, &(), &mut buf).unwrap();
    assert_eq!((c.param_count, c.params.len()), (0, 0));
}

#[test]
fn response_with_params_round_trips() {
    let mut buf = Vec::new();
    let r =
        Response::with_params(7, OcaStatus::OK, &(-6.0f32, -80.0f32, 12.0f32), &mut buf).unwrap();
    assert_eq!((r.status, r.param_count, r.params.len()), (0, 3, 12));
    assert_eq!(r.params::<(f32, f32, f32)>().unwrap(), (-6.0, -80.0, 12.0));
    assert_eq!(
        r.params::<(f32, f32, f32, f32)>(),
        Err(DecodeError::ParameterCount {
            expected: 4,
            found: 3
        })
    );
}

#[test]
fn property_changed_value_with_type() {
    // property 4.1, value f32 -6.0, change type 1 (current)
    let raw = PropertyChangedRaw::parse(&[0, 4, 0, 1, 0xC0, 0xC0, 0, 0, 1]).unwrap();
    assert_eq!(raw.value_with(&TypeDesc::F32).unwrap(), Value::F32(-6.0));
    assert_eq!(
        raw.value_with(&TypeDesc::U16),
        Err(DecodeError::TrailingBytes)
    );
}

#[test]
fn ids_print_as_level_dot_index() {
    assert_eq!(MethodId { level: 4, index: 1 }.to_string(), "4.1");
    assert_eq!(
        PropertyId {
            level: 3,
            index: 12
        }
        .to_string(),
        "3.12"
    );
    assert_eq!(EventId { level: 1, index: 1 }.to_string(), "1.1");
}

#[test]
fn framer_default_and_reader_clone() {
    let mut f = aes70_ocp1::Framer::default();
    f.push(&v1());
    assert_eq!(f.next_pdu().unwrap().unwrap(), v1());
    let r = aes70_ocp1::Reader::new(&[1, 2]);
    assert_eq!(r.clone().remaining(), 2);
    assert!(format!("{r:?}").contains("Reader"));
}
