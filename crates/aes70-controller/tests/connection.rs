// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The connection core, against a real device joined in memory (`Link`) and
//! against a `Script` stand-in for what a real device does not do.

mod support;

use aes70_controller::{
    Answer, Call, CloseReason, CommandId, Connection, Error, Event, Limits, Notification, Token,
};
use aes70_device::controls::Gain;
use aes70_device::{Device, DeviceInfo};
use aes70_model::{oca_gain, oca_root, EventId, OcaStatus};
use aes70_ocp1::{to_bytes, DecodeError, KeepAlive, Params, Pdu, Response};
use support::{pdu, subscribe_all, Link, Script};

/// The gain's object number: the first one the device hands out.
const GAIN: u32 = 4096;

/// A device whose root block holds one gain, -80 to +12 dB, at 0 dB.
fn amp() -> Device {
    let mut dev = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    assert_eq!(gain.ono(), GAIN);
    dev
}

/// GetGain (4.1) on `GAIN`, typed.
fn get_gain() -> Call<(f32, f32, f32)> {
    Call::new(
        GAIN,
        oca_gain::GET_GAIN,
        &(),
        <(f32, f32, f32)>::decode_params,
    )
}

/// SetGain (4.2) on `GAIN`.
fn set_gain(db: f32) -> Call<()> {
    Call::new(GAIN, oca_gain::SET_GAIN, &(db,), <()>::decode_params)
}

/// Limits whose keep-alive does not fall due within a test.
fn quiet() -> Limits {
    let mut limits = Limits::default();
    limits.keep_alive_ms = 60_000;
    limits
}

/// The next event, which must be the answer to `id`.
fn answer_for(conn: &mut Connection, id: CommandId) -> Result<Answer, Error> {
    match conn.poll_event() {
        Some(Event::Answer { id: got, result }) => {
            assert_eq!(got, id);
            result
        }
        other => panic!("expected the answer to {id:?}, got {other:?}"),
    }
}

/// Finishes `token` with its answer, the next event.
fn finish<R>(conn: &mut Connection, token: Token<R>) -> Result<R, Error> {
    let answer = answer_for(conn, token.id());
    token.finish(answer)
}

/// Three floats, encoded.
fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| to_bytes(v).unwrap()).collect()
}

#[test]
fn get_gain_round_trips() {
    let mut link = Link::new(amp(), Limits::default());
    let token = link.conn.send(get_gain(), link.now).unwrap();
    link.pump();
    assert_eq!(finish(&mut link.conn, token), Ok((0.0, -80.0, 12.0)));
    assert!(link.conn.poll_event().is_none());
    assert_eq!(link.conn.closed(), None);
    assert_eq!(link.conn.dropped_answers(), 0);
}

#[test]
fn status_error_is_status() {
    let mut link = Link::new(amp(), Limits::default());
    let token = link.conn.send(set_gain(99.0), link.now).unwrap();
    link.pump();
    assert_eq!(
        finish(&mut link.conn, token),
        Err(Error::Status(OcaStatus::ParameterOutOfRange))
    );
    // The connection carries on.
    let token = link.conn.send(get_gain(), link.now).unwrap();
    link.pump();
    assert_eq!(finish(&mut link.conn, token), Ok((0.0, -80.0, 12.0)));
}

#[test]
fn unknown_status_byte_is_unknown_status() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let token = conn.send(get_gain(), 0).unwrap();
    let sent = script.read(&mut conn);
    conn.receive(&Script::answer(sent[0].handle, 200, 0, &[]), 1);
    assert_eq!(finish(&mut conn, token), Err(Error::UnknownStatus(200)));
}

#[test]
fn silent_command_times_out_and_late_answer_is_dropped() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let token = conn.send(get_gain(), 0).unwrap();
    let sent = script.read(&mut conn);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].handle, 1);
    assert_eq!(sent[0].target, GAIN);
    assert_eq!(sent[0].method, oca_gain::GET_GAIN);
    assert_eq!(conn.next_timeout(), Some(5000));

    conn.handle_timeout(4999);
    assert!(conn.poll_event().is_none());
    conn.handle_timeout(5000);
    assert_eq!(finish(&mut conn, token), Err(Error::Timeout));

    conn.receive(&Script::answer(1, 0, 3, &floats(&[0.0, -80.0, 12.0])), 5001);
    assert_eq!(conn.dropped_answers(), 1);
    assert!(conn.poll_event().is_none());
    assert_eq!(conn.closed(), None);
    // An answer for a handle never used is dropped too.
    conn.receive(&Script::answer(77, 0, 0, &[]), 5002);
    assert_eq!(conn.dropped_answers(), 2);
    assert!(conn.poll_event().is_none());
}

#[test]
fn second_answer_for_a_handle_is_dropped() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let token = conn.send(set_gain(1.0), 0).unwrap();
    let h = script.read(&mut conn)[0].handle;
    conn.receive(&Script::answer(h, 0, 0, &[]), 1);
    assert_eq!(finish(&mut conn, token), Ok(()));
    conn.receive(&Script::answer(h, 0, 0, &[]), 2);
    assert_eq!(conn.dropped_answers(), 1);
    assert!(conn.poll_event().is_none());
}

#[test]
fn ninth_command_waits_for_a_slot() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let tokens: Vec<_> = (0..9).map(|_| conn.send(get_gain(), 0).unwrap()).collect();
    let first = script.read(&mut conn);
    assert_eq!(first.len(), 8);
    assert_eq!(
        first.iter().map(|s| s.handle).collect::<Vec<_>>(),
        (1..=8).collect::<Vec<u32>>()
    );
    assert!(script.read(&mut conn).is_empty());

    let answer = floats(&[1.0, -80.0, 12.0]);
    conn.receive(&Script::answer(3, 0, 3, &answer), 1);
    let ninth = script.read(&mut conn);
    assert_eq!(ninth.len(), 1);
    assert_eq!(ninth[0].handle, 9);

    let mut tokens = tokens.into_iter();
    let third = tokens.nth(2).unwrap();
    assert_eq!(finish(&mut conn, third), Ok((1.0, -80.0, 12.0)));
    // The ninth command, answered, finishes as its own.
    let ninth_token = tokens.last().unwrap();
    conn.receive(&Script::answer(9, 0, 3, &floats(&[2.0, -80.0, 12.0])), 2);
    assert_eq!(finish(&mut conn, ninth_token), Ok((2.0, -80.0, 12.0)));
}

#[test]
fn queue_past_limit_is_busy() {
    // One on the wire, two waiting, then no room.
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_outstanding = 1;
            limits.max_queued_commands = 2;
            limits
        },
        0,
    );
    for _ in 0..3 {
        conn.send(get_gain(), 0).unwrap();
    }
    assert!(matches!(conn.send(get_gain(), 0), Err(Error::Busy)));
    // A slot that frees makes room again.
    let mut script = Script::new();
    let h = script.read(&mut conn)[0].handle;
    conn.receive(&Script::answer(h, 0, 3, &floats(&[0.0, -80.0, 12.0])), 1);
    assert!(conn.send(get_gain(), 1).is_ok());

    // The bytes waiting are bounded too.
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_outstanding = 1;
            limits.max_queued_bytes = 100;
            limits
        },
        0,
    );
    let big = |n: usize| Call::raw(GAIN, oca_gain::SET_GAIN, 1, vec![0; n], <()>::decode_params);
    conn.send(big(500), 0).unwrap(); // goes on the wire: not queued
    conn.send(big(40), 0).unwrap();
    assert!(matches!(conn.send(big(40), 0), Err(Error::Busy)));
}

#[test]
fn encode_error_is_refused_at_send() {
    let mut conn = Connection::new(quiet(), 0);
    let too_long = "x".repeat(70_000);
    let call: Call<()> = Call::new(GAIN, oca_root::GET_ROLE, &(too_long,), <()>::decode_params);
    assert!(matches!(conn.send(call, 0), Err(Error::Encode(_))));
    let mut script = Script::new();
    assert!(script.read(&mut conn).is_empty());
}

#[test]
fn short_answer_fails_one_command_only() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let first = conn.send(get_gain(), 0).unwrap();
    let second = conn.send(get_gain(), 0).unwrap();
    let sent = script.read(&mut conn);
    conn.receive(
        &Script::answer(sent[0].handle, 0, 3, &floats(&[0.0, -80.0])),
        1,
    );
    assert!(matches!(finish(&mut conn, first), Err(Error::Decode(_))));
    conn.receive(
        &Script::answer(sent[1].handle, 0, 3, &floats(&[0.0, -80.0, 12.0])),
        2,
    );
    assert_eq!(finish(&mut conn, second), Ok((0.0, -80.0, 12.0)));
    assert_eq!(conn.closed(), None);
}

#[test]
fn garbage_pdu_closes() {
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_outstanding = 1;
            limits
        },
        0,
    );
    let on_wire = conn.send(get_gain(), 0).unwrap();
    let waiting = conn.send(get_gain(), 0).unwrap();
    conn.receive(&[0x00, 0x01, 0x02], 1);
    let reason = CloseReason::BadPdu(DecodeError::BadSync(0x00));
    assert_eq!(
        finish(&mut conn, on_wire),
        Err(Error::Closed(reason.clone()))
    );
    assert_eq!(
        finish(&mut conn, waiting),
        Err(Error::Closed(reason.clone()))
    );
    assert_eq!(conn.poll_event(), Some(Event::Closed(reason.clone())));
    assert_eq!(conn.poll_event(), None);
    assert_eq!(conn.closed(), Some(&reason));
    assert_eq!(conn.next_timeout(), None);
    assert!(conn.transmit().is_empty());
    assert_eq!(
        conn.send(get_gain(), 2).map(|_| ()),
        Err(Error::Closed(reason.clone()))
    );

    // A PDU that frames but does not decode closes as well.
    let mut conn = Connection::new(quiet(), 0);
    let mut bad = pdu(&Pdu::Responses(vec![Response {
        handle: 1,
        status: 0,
        param_count: 0,
        params: &[],
    }]));
    bad[7] = 9; // PDU type 9
    conn.receive(&bad, 1);
    let reason = CloseReason::BadPdu(DecodeError::BadPduType(9));
    assert_eq!(conn.poll_event(), Some(Event::Closed(reason.clone())));
    assert_eq!(conn.closed(), Some(&reason));
}

#[test]
fn local_close_fails_every_command_once() {
    let mut conn = Connection::new(quiet(), 0);
    let token = conn.send(get_gain(), 0).unwrap();
    conn.close(CloseReason::Local);
    conn.close(CloseReason::Transport);
    assert_eq!(
        finish(&mut conn, token),
        Err(Error::Closed(CloseReason::Local))
    );
    assert_eq!(conn.poll_event(), Some(Event::Closed(CloseReason::Local)));
    assert_eq!(conn.poll_event(), None);
    assert_eq!(conn.closed(), Some(&CloseReason::Local));
}

#[test]
fn keep_alive_sent_and_loss_detected() {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    assert!(script.read(&mut conn).is_empty());
    assert_eq!(script.keep_alives, [KeepAlive::Seconds(1)]);
    assert_eq!(conn.next_timeout(), Some(1000));

    conn.handle_timeout(999);
    script.read(&mut conn);
    assert_eq!(script.keep_alives.len(), 1);
    conn.handle_timeout(1000);
    script.read(&mut conn);
    assert_eq!(script.keep_alives, [KeepAlive::Seconds(1); 2]);

    conn.handle_timeout(2000);
    conn.handle_timeout(2999);
    assert_eq!(conn.closed(), None);
    assert!(conn.poll_event().is_none());
    conn.handle_timeout(3000);
    assert_eq!(
        conn.poll_event(),
        Some(Event::Closed(CloseReason::KeepAliveLost))
    );
    assert_eq!(conn.closed(), Some(&CloseReason::KeepAliveLost));
}

#[test]
fn keep_alive_resent_only_when_idle_and_any_pdu_is_life() {
    let mut conn = Connection::new(quiet_ms(1000), 0);
    let mut script = Script::new();
    script.read(&mut conn);
    // A command at 600 counts as sending: the next keep-alive is due at 1600.
    conn.send(set_gain(0.0), 600).unwrap();
    script.read(&mut conn);
    assert_eq!(conn.next_timeout(), Some(1600));
    // A keep-alive from the device at 2500 holds the line past 3000.
    conn.receive(&Script::keep_alive(KeepAlive::Seconds(1)), 2500);
    conn.handle_timeout(3000);
    assert_eq!(conn.closed(), None);
    conn.handle_timeout(5499);
    assert_eq!(conn.closed(), None);
    conn.handle_timeout(5500);
    assert_eq!(conn.closed(), Some(&CloseReason::KeepAliveLost));
}

/// A keep-alive of interval 0 from the device is not malformed: the
/// connection stays open and the PDU is life, as any PDU is.
#[test]
fn keep_alive_of_zero_from_the_device_does_not_close() {
    let mut conn = Connection::new(quiet_ms(1000), 0);
    let mut script = Script::new();
    script.read(&mut conn);
    for zero in [
        &[0x3b, 0, 1, 0, 0, 0, 11, 4, 0, 1, 0, 0][..],
        &[0x3b, 0, 1, 0, 0, 0, 13, 4, 0, 1, 0, 0, 0, 0][..],
    ] {
        conn.receive(zero, 2500);
        conn.handle_timeout(3000);
        assert_eq!(conn.closed(), None);
    }
}

/// Default limits but a keep-alive of `ms` and a long command timeout.
fn quiet_ms(ms: u32) -> Limits {
    let mut limits = Limits::default();
    limits.keep_alive_ms = ms;
    limits.command_timeout_ms = 60_000;
    limits
}

#[test]
fn keep_alive_in_milliseconds_when_not_whole_seconds() {
    let mut conn = Connection::new(quiet_ms(1500), 0);
    let mut script = Script::new();
    script.read(&mut conn);
    assert_eq!(script.keep_alives, [KeepAlive::Millis(1500)]);
    let mut conn = Connection::new(quiet_ms(2000), 0);
    let mut script = Script::new();
    script.read(&mut conn);
    assert_eq!(script.keep_alives, [KeepAlive::Seconds(2)]);
}

#[test]
fn keep_alive_holds_with_a_real_device() {
    let mut link = Link::new(amp(), Limits::default());
    link.pump();
    link.advance(10_000);
    assert_eq!(link.conn.closed(), None);
    assert!(link.dev.is_open(link.session));
    let token = link.conn.send(get_gain(), link.now).unwrap();
    link.pump();
    assert_eq!(finish(&mut link.conn, token), Ok((0.0, -80.0, 12.0)));
}

#[test]
fn time_going_back_counts_as_no_time() {
    let mut conn = Connection::new(quiet(), 1000);
    conn.handle_timeout(500);
    let token = conn.send(get_gain(), 0).unwrap();
    assert_eq!(conn.next_timeout(), Some(6000));
    conn.handle_timeout(5999);
    assert!(conn.poll_event().is_none());
    conn.handle_timeout(6000);
    assert_eq!(finish(&mut conn, token), Err(Error::Timeout));
}

#[test]
fn both_notification_styles_arrive() {
    let mut conn = Connection::new(quiet(), 0);
    let event = EventId { level: 1, index: 1 };
    subscribe_all(
        &mut conn,
        &[(GAIN, event), (GAIN + 1, event), (GAIN + 2, event)],
    );
    conn.receive(&Script::notification1(GAIN, event, b"ctx", &[1, 2, 3]), 1);
    conn.receive(&Script::notification2(GAIN + 1, event, false, &[4, 5]), 2);
    conn.receive(&Script::notification2(GAIN + 2, event, true, &[6]), 3);
    assert_eq!(
        conn.poll_event(),
        Some(Event::Notification(Notification {
            emitter: GAIN,
            event,
            data: vec![1, 2, 3],
            exception: false,
        }))
    );
    assert_eq!(
        conn.poll_event(),
        Some(Event::Notification(Notification {
            emitter: GAIN + 1,
            event,
            data: vec![4, 5],
            exception: false,
        }))
    );
    assert_eq!(
        conn.poll_event(),
        Some(Event::Notification(Notification {
            emitter: GAIN + 2,
            event,
            data: vec![6],
            exception: true,
        }))
    );
    assert_eq!(conn.poll_event(), None);
}

#[test]
fn commands_from_the_device_are_ignored() {
    let mut conn = Connection::new(quiet(), 0);
    conn.transmit(); // the first keep-alive
    let command = pdu(&Pdu::Commands {
        response_required: true,
        messages: vec![aes70_ocp1::Command {
            handle: 1,
            target: 1,
            method: oca_root::GET_ROLE,
            param_count: 0,
            params: &[],
        }],
    });
    conn.receive(&command, 1);
    assert_eq!(conn.poll_event(), None);
    assert_eq!(conn.closed(), None);
    // Nothing answers it.
    assert!(conn.transmit().is_empty());
}

#[test]
fn event_flood_closes_with_limit() {
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_pending_events = 4;
            limits
        },
        0,
    );
    let event = EventId { level: 1, index: 1 };
    subscribe_all(&mut conn, &[(GAIN, event)]);
    let token = conn.send(get_gain(), 0).unwrap();
    for i in 0..5 {
        conn.receive(&Script::notification2(GAIN, event, false, &[i]), 1);
    }
    for i in 0..4 {
        assert_eq!(
            conn.poll_event(),
            Some(Event::Notification(Notification {
                emitter: GAIN,
                event,
                data: vec![i],
                exception: false,
            }))
        );
    }
    let reason = CloseReason::Limit("events");
    assert_eq!(finish(&mut conn, token), Err(Error::Closed(reason.clone())));
    assert_eq!(conn.poll_event(), Some(Event::Closed(reason.clone())));
    assert_eq!(conn.poll_event(), None);
    assert_eq!(conn.closed(), Some(&reason));
}

#[test]
fn calls_and_connections_are_send() {
    fn send<T: Send>() {}
    send::<Call<(f32, f32, f32)>>();
    send::<Token<(f32, f32, f32)>>();
    send::<Connection>();
    send::<Event>();
}

#[test]
fn limits_default() {
    let l = Limits::default();
    assert_eq!(l.max_pdu_len, aes70_ocp1::DEFAULT_MAX_PDU_LEN);
    assert_eq!(l.max_outstanding, 8);
    assert_eq!(l.max_queued_commands, 1024);
    assert_eq!(l.max_queued_bytes, 4 << 20);
    assert_eq!(l.max_pending_events, 4096);
    assert_eq!(l.max_pending_event_bytes, 4 << 20);
    assert_eq!(l.command_timeout_ms, 5000);
    assert_eq!(l.keep_alive_ms, 1000);
    assert_eq!(l.max_subscriptions, 65_536);
    assert_eq!(l.max_output_bytes, 1 << 20);
}

/// A call to the gain whose parameters are `n` zero bytes.
fn big(n: usize) -> Call<()> {
    Call::raw(GAIN, oca_gain::SET_GAIN, 1, vec![0; n], <()>::decode_params)
}

/// The bytes of the keep-alive a connection with `limits` queues first.
fn first_keep_alive_len(limits: &Limits) -> usize {
    Connection::new(limits.clone(), 0).transmit().len()
}

#[test]
fn send_past_the_output_limit_fails_and_queues_nothing() {
    let mut limits = quiet();
    limits.max_output_bytes = 300;
    let mut conn = Connection::new(limits, 0);
    conn.send(big(200), 0).unwrap();
    // With the first one not yet transmitted, a second passes the limit.
    assert_eq!(conn.send(big(200), 0).err(), Some(Error::OutputFull));
    assert_eq!(conn.closed(), None);
    let mut script = Script::new();
    assert_eq!(script.read(&mut conn).len(), 1);
    // Once transmitted there is room again.
    conn.send(big(200), 1).unwrap();
    assert_eq!(script.read(&mut conn).len(), 1);
    assert_eq!(conn.poll_event(), None);
}

/// A command whose PDU alone is past the limit can never go: it fails
/// with its own error, not `OutputFull`, which waiting would cure; so does
/// a subscribe whose command is.
#[test]
fn a_command_larger_than_the_output_limit_is_refused_for_good() {
    let mut limits = quiet();
    limits.max_output_bytes = 100;
    let mut conn = Connection::new(limits, 0);
    Script::new().read(&mut conn);
    assert_eq!(conn.send(big(200), 0).err(), Some(Error::PduTooLarge));
    conn.send(big(10), 0).unwrap();
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_output_bytes = 20;
            limits
        },
        0,
    );
    Script::new().read(&mut conn);
    let event = EventId { level: 1, index: 1 };
    assert_eq!(
        conn.subscribe(GAIN, event, 0).err(),
        Some(Error::PduTooLarge)
    );
    assert_eq!(conn.subscriptions(), 0);
    assert_eq!(conn.closed(), None);
}

#[test]
fn subscribe_past_the_output_limit_fails_and_queues_nothing() {
    let event = EventId { level: 1, index: 1 };
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_output_bytes = 300;
            limits
        },
        0,
    );
    conn.send(big(250), 0).unwrap();
    assert_eq!(
        conn.subscribe(GAIN, event, 0).err(),
        Some(Error::OutputFull)
    );
    assert_eq!(conn.subscriptions(), 0);
    assert_eq!(conn.closed(), None);
    let mut script = Script::new();
    assert_eq!(script.read(&mut conn).len(), 1);
    // Transmitted: the subscribe goes now.
    conn.subscribe(GAIN, event, 1).unwrap();
    assert_eq!(conn.subscriptions(), 1);
    assert_eq!(script.read(&mut conn).len(), 1);
}

#[test]
fn keep_alives_are_queued_over_the_output_limit_then_it_closes() {
    // Exactly the first keep-alive fits: each later one takes the bytes
    // not transmitted over the limit.
    let base = quiet_ms(1000);
    let mut limits = base.clone();
    limits.max_output_bytes = first_keep_alive_len(&base);
    let mut conn = Connection::new(limits, 0);
    let device_alive = Script::keep_alive(KeepAlive::Seconds(1));
    // The device keeps talking, so silence never closes the connection.
    conn.receive(&device_alive, 500);
    conn.handle_timeout(1000);
    assert_eq!(conn.closed(), None);
    // Over the limit since 1000: it closes at 1000 + 3 intervals.
    assert_eq!(conn.next_timeout(), Some(2000));
    for t in [1500, 2000, 2500, 3000, 3500] {
        conn.receive(&device_alive, t);
        conn.handle_timeout(t);
    }
    assert_eq!(conn.closed(), None);
    conn.receive(&device_alive, 3999);
    conn.handle_timeout(3999);
    assert_eq!(conn.closed(), None);
    assert_eq!(conn.next_timeout(), Some(4000));
    conn.handle_timeout(4000);
    let reason = CloseReason::Limit("output bytes");
    assert_eq!(conn.closed(), Some(&reason));
    assert_eq!(conn.poll_event(), Some(Event::Closed(reason)));
}

#[test]
fn transmitting_ends_the_time_over_the_output_limit() {
    let base = quiet_ms(1000);
    let mut limits = base.clone();
    limits.max_output_bytes = first_keep_alive_len(&base);
    let mut conn = Connection::new(limits, 0);
    let device_alive = Script::keep_alive(KeepAlive::Seconds(1));
    conn.receive(&device_alive, 500);
    conn.handle_timeout(1000); // over the limit from here
    conn.receive(&device_alive, 3500);
    assert!(!conn.transmit().is_empty());
    // Under it again: no close at 4000. The keep-alive due then fits; the
    // one at 5000 does not, so it closes three intervals after that.
    conn.handle_timeout(4000);
    assert_eq!(conn.closed(), None);
    for t in (4500..8000).step_by(500) {
        conn.receive(&device_alive, t);
        conn.handle_timeout(t);
    }
    assert_eq!(conn.closed(), None);
    assert_eq!(conn.next_timeout(), Some(8000));
    conn.handle_timeout(8000);
    assert_eq!(conn.closed(), Some(&CloseReason::Limit("output bytes")));
}

#[test]
fn without_keep_alives_the_output_limit_never_closes() {
    let mut conn = Connection::new(
        {
            let mut limits = Limits::default();
            limits.max_output_bytes = 300;
            limits.keep_alive_ms = 0;
            limits.command_timeout_ms = 60_000;
            limits
        },
        0,
    );
    conn.send(big(250), 0).unwrap();
    assert_eq!(conn.send(big(250), 0).err(), Some(Error::OutputFull));
    assert_eq!(conn.next_timeout(), Some(60_000));
    assert_eq!(conn.closed(), None);
}

#[test]
fn event_bytes_flood_closes_with_limit() {
    // 1000 bytes allowed: ten notifications of 100 fit, the eleventh does not.
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_pending_event_bytes = 1000;
            limits
        },
        0,
    );
    let event = EventId { level: 1, index: 1 };
    subscribe_all(&mut conn, &[(GAIN, event)]);
    let token = conn.send(get_gain(), 0).unwrap();
    for i in 0..20 {
        conn.receive(&Script::notification2(GAIN, event, false, &[i; 100]), 1);
    }
    let mut held = 0;
    let mut count = 0;
    for _ in 0..10 {
        match conn.poll_event() {
            Some(Event::Notification(n)) => {
                held += n.data.len();
                count += 1;
            }
            other => panic!("expected a notification, got {other:?}"),
        }
    }
    assert_eq!(count, 10);
    assert!(held <= 1000);
    let reason = CloseReason::Limit("event bytes");
    assert_eq!(finish(&mut conn, token), Err(Error::Closed(reason.clone())));
    assert_eq!(conn.poll_event(), Some(Event::Closed(reason.clone())));
    assert_eq!(conn.poll_event(), None);
    assert_eq!(conn.closed(), Some(&reason));
}

#[test]
fn answer_past_event_bytes_ends_closed() {
    // A pending notification holds 60 of 100 bytes; an answer of 50 more
    // cannot be queued, so its command ends with Closed, not silently.
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_pending_event_bytes = 100;
            limits
        },
        0,
    );
    let event = EventId { level: 1, index: 1 };
    subscribe_all(&mut conn, &[(GAIN, event)]);
    let mut script = Script::new();
    let token = conn.send(get_gain(), 0).unwrap();
    let h = script.read(&mut conn)[0].handle;
    conn.receive(&Script::notification2(GAIN, event, false, &[0; 60]), 1);
    conn.receive(&Script::answer(h, 0, 3, &[0; 50]), 2);
    assert!(matches!(conn.poll_event(), Some(Event::Notification(_))));
    let reason = CloseReason::Limit("event bytes");
    assert_eq!(finish(&mut conn, token), Err(Error::Closed(reason.clone())));
    assert_eq!(conn.poll_event(), Some(Event::Closed(reason)));
    assert_eq!(conn.dropped_answers(), 0);
}

#[test]
fn taking_events_frees_their_bytes() {
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_pending_event_bytes = 100;
            limits
        },
        0,
    );
    let event = EventId { level: 1, index: 1 };
    subscribe_all(&mut conn, &[(GAIN, event)]);
    for _ in 0..10 {
        conn.receive(&Script::notification2(GAIN, event, false, &[0; 80]), 1);
        assert!(matches!(conn.poll_event(), Some(Event::Notification(_))));
    }
    assert_eq!(conn.closed(), None);
}

#[test]
fn waiting_command_goes_out_after_a_timeout() {
    let mut conn = Connection::new(
        {
            let mut limits = quiet();
            limits.max_outstanding = 1;
            limits
        },
        0,
    );
    let mut script = Script::new();
    let first = conn.send(get_gain(), 0).unwrap();
    let second = conn.send(get_gain(), 0).unwrap();
    let sent = script.read(&mut conn);
    assert_eq!(sent.len(), 1);
    conn.handle_timeout(5000);
    assert_eq!(finish(&mut conn, first), Err(Error::Timeout));
    let sent = script.read(&mut conn);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].handle, 2);
    // The second's own deadline runs from when it went out.
    assert_eq!(conn.next_timeout(), Some(10_000));
    conn.receive(&Script::answer(2, 0, 3, &floats(&[3.0, -80.0, 12.0])), 5001);
    assert_eq!(finish(&mut conn, second), Ok((3.0, -80.0, 12.0)));
    assert_eq!(conn.closed(), None);
}

#[test]
fn answer_with_trailing_bytes_fails_one_command_only() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let first = conn.send(get_gain(), 0).unwrap();
    let second = conn.send(get_gain(), 0).unwrap();
    let sent = script.read(&mut conn);
    let mut long = floats(&[0.0, -80.0, 12.0]);
    long.push(0xff);
    conn.receive(&Script::answer(sent[0].handle, 0, 3, &long), 1);
    assert_eq!(
        finish(&mut conn, first),
        Err(Error::Decode(DecodeError::TrailingBytes))
    );
    conn.receive(
        &Script::answer(sent[1].handle, 0, 3, &floats(&[0.0, -80.0, 12.0])),
        2,
    );
    assert_eq!(finish(&mut conn, second), Ok((0.0, -80.0, 12.0)));
    assert_eq!(conn.closed(), None);
}

#[test]
fn garbage_answer_fails_one_command_only() {
    let mut conn = Connection::new(quiet(), 0);
    let mut script = Script::new();
    let role = |c: &mut Connection| {
        c.send(
            Call::new(GAIN, oca_root::GET_ROLE, &(), <(String,)>::decode_params),
            0,
        )
        .unwrap()
    };
    let first = role(&mut conn);
    let second = role(&mut conn);
    let sent = script.read(&mut conn);
    // A string claiming 200 characters with 2 bytes present.
    conn.receive(
        &Script::answer(sent[0].handle, 0, 1, &[0, 200, b'h', b'i']),
        1,
    );
    assert!(matches!(finish(&mut conn, first), Err(Error::Decode(_))));
    let good = to_bytes(&String::from("Gain")).unwrap();
    conn.receive(&Script::answer(sent[1].handle, 0, 1, &good), 2);
    assert_eq!(finish(&mut conn, second), Ok((String::from("Gain"),)));
    assert_eq!(conn.closed(), None);
}

#[test]
fn silence_wins_over_a_deadline_at_the_same_tick() {
    let mut conn = Connection::new(
        {
            let mut limits = Limits::default();
            limits.command_timeout_ms = 3000;
            limits
        },
        0,
    );
    let token = conn.send(get_gain(), 0).unwrap();
    conn.handle_timeout(3000);
    assert_eq!(
        finish(&mut conn, token),
        Err(Error::Closed(CloseReason::KeepAliveLost))
    );
    assert_eq!(
        conn.poll_event(),
        Some(Event::Closed(CloseReason::KeepAliveLost))
    );
}

#[test]
fn every_connection_has_its_own_id() {
    let a = Connection::new(Limits::default(), 0);
    let b = Connection::new(Limits::default(), 0);
    assert_ne!(a.id(), b.id());
    assert_eq!(a.id(), a.id());
}
