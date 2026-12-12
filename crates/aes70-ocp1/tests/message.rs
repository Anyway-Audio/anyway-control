mod common;
use aes70_model::{EventId, MethodId, OcaStatus, PropertyId};
use aes70_ocp1::{
    decode_pdu, encode_pdu, from_bytes, to_bytes, Command, DecodeError, EncodeError, ExceptionData,
    KeepAlive, Notification1, Notification2, Params, Pdu, PropertyChangedRaw, Response,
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
    assert_eq!(r[0].status(), Ok(OcaStatus::OK));
    let odd = Response {
        status: 200,
        ..r[0].clone()
    };
    assert!(odd.status().is_err());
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
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000b 04 0001 0000")),
        Err(DecodeError::BadKeepAlive)
    );
    assert_eq!(
        decode_pdu(&hex("3b 0001 0000000d 04 0001 00000000")),
        Err(DecodeError::BadKeepAlive)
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
    let empty = Pdu::Responses(vec![]);
    assert_eq!(decode_pdu(&enc(&empty)).unwrap().pdu, empty);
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
