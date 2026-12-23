// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "websocket")]

//! `WsStream` over an in-memory pipe, a tungstenite client at the other
//! end (no handshake: both ends are made from the raw pipe): the bytes of
//! binary messages as one stream, empty messages, text, oversize, ping,
//! close, and the device server answering through it.

use anyway_control_device::model::{oca_device_manager, OcaStatus};
use anyway_control_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Pdu};
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::{DeviceHandle, Server};
use anyway_control_net::ws::{
    WsStream, BAD_DATA_CLOSE_CODE, IDLE_FRAMES, IDLE_FRAMES_KEPT, MAX_MESSAGE_BYTES, SUBPROTOCOL,
    TEXT_CLOSE_CODE,
};
use futures_util::{SinkExt, StreamExt};
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_tungstenite::WebSocketStream;

/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

async fn soon<F: Future>(fut: F) -> F::Output {
    tokio::time::timeout(PATIENCE, fut)
        .await
        .expect("no outcome within 30 s")
}

type Client = WebSocketStream<DuplexStream>;

/// A `WsStream` (the server's side, made with `from_raw`, the stable
/// constructor) and a client WebSocket, joined by a pipe of `pipe` bytes.
async fn pair(pipe: usize) -> (WsStream<DuplexStream>, Client) {
    let (a, b) = tokio::io::duplex(pipe);
    let client = WebSocketStream::from_raw_socket(b, Role::Client, None).await;
    (WsStream::from_raw(a), client)
}

/// The next message that is not a ping or a pong; `None` at the end.
async fn next_data(client: &mut Client) -> Option<Message> {
    loop {
        match soon(client.next()).await {
            None => return None,
            Some(Err(_)) => return None,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(m)) => return Some(m),
        }
    }
}

/// The close frame's code the client gets next, once the server's side is
/// shut down.
async fn close_code(client: &mut Client) -> Option<u16> {
    match next_data(client).await {
        Some(Message::Close(Some(frame))) => Some(u16::from(frame.code)),
        Some(Message::Close(None)) => Some(1005),
        other => panic!("expected a close, got {other:?}"),
    }
}

/// Reads `ws` to its end, giving the bytes.
async fn read_to_end(ws: &mut WsStream<DuplexStream>) -> Vec<u8> {
    let mut out = Vec::new();
    soon(ws.read_to_end(&mut out)).await.expect("read");
    out
}

#[test]
fn the_constants() {
    assert_eq!(SUBPROTOCOL, "AES70-OCP.1");
    assert_eq!(MAX_MESSAGE_BYTES, 65536);
    assert_eq!(TEXT_CLOSE_CODE, 1011);
    assert_eq!(BAD_DATA_CLOSE_CODE, 1007);
    #[cfg(feature = "unstable-tungstenite")]
    {
        let c = anyway_control_net::ws::config();
        assert_eq!(c.max_message_size, Some(65536));
        assert_eq!(c.max_frame_size, Some(65536));
    }
}

/// `new` and `into_inner` (feature `unstable-tungstenite`): a WebSocket in,
/// the same WebSocket out.
#[cfg(feature = "unstable-tungstenite")]
#[tokio::test]
async fn new_and_into_inner() {
    let (a, b) = tokio::io::duplex(1 << 16);
    let server =
        WebSocketStream::from_raw_socket(a, Role::Server, Some(anyway_control_net::ws::config()))
            .await;
    let mut client = WebSocketStream::from_raw_socket(b, Role::Client, None).await;
    let mut ws = WsStream::new(server);
    soon(client.send(Message::Binary(Bytes::from_static(b"ab"))))
        .await
        .unwrap();
    let mut buf = [0u8; 2];
    soon(ws.read_exact(&mut buf)).await.unwrap();
    assert_eq!(&buf, b"ab");
    let mut inner = ws.into_inner();
    soon(inner.send(Message::Binary(Bytes::from_static(b"cd"))))
        .await
        .unwrap();
    let m = soon(client.next()).await.unwrap().unwrap();
    assert_eq!(m, Message::Binary(Bytes::from_static(b"cd")));
}

/// Binary payloads are one byte stream: split, joined, empty; a ping adds
/// nothing and is answered; the client's close is the end of the stream.
#[tokio::test]
async fn binary_messages_are_one_byte_stream() {
    let (mut ws, mut client) = pair(1 << 20).await;
    for m in [&b"ab"[..], b"", b"c", b"", b"", b"defgh", &[0u8; 1000][..]] {
        soon(client.feed(Message::Binary(Bytes::copy_from_slice(m))))
            .await
            .unwrap();
    }
    soon(client.send(Message::Ping(Bytes::from_static(b"p"))))
        .await
        .unwrap();
    soon(client.send(Message::Binary(Bytes::from_static(b"z"))))
        .await
        .unwrap();
    soon(client.close(None)).await.unwrap();
    let got = read_to_end(&mut ws).await;
    let mut want = b"abcdefgh".to_vec();
    want.extend_from_slice(&[0u8; 1000]);
    want.push(b'z');
    assert_eq!(got, want);
    // The pong, then the close reply once the server shuts down.
    soon(ws.shutdown()).await.unwrap();
    let mut pong = false;
    loop {
        match soon(client.next()).await {
            Some(Ok(Message::Pong(p))) => {
                assert_eq!(&p[..], b"p");
                pong = true;
            }
            Some(Ok(Message::Close(_))) | None => break,
            other => panic!("{other:?}"),
        }
    }
    assert!(pong, "the ping was not answered");
}

/// A short read takes part of a message; the rest comes next.
#[tokio::test]
async fn a_message_is_read_in_parts() {
    let (mut ws, mut client) = pair(1 << 20).await;
    soon(client.send(Message::Binary(Bytes::from_static(b"0123456789"))))
        .await
        .unwrap();
    let mut buf = [0u8; 3];
    let mut got = Vec::new();
    while got.len() < 10 {
        let n = soon(ws.read(&mut buf)).await.unwrap();
        assert!(n > 0 && n <= 3);
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, b"0123456789");
}

/// A text message ends the stream and closes with 1011.
#[tokio::test]
async fn a_text_message_closes() {
    let (mut ws, mut client) = pair(1 << 20).await;
    soon(client.send(Message::Binary(Bytes::from_static(b"ok"))))
        .await
        .unwrap();
    soon(client.send(Message::text("hello"))).await.unwrap();
    soon(client.send(Message::Binary(Bytes::from_static(b"never"))))
        .await
        .unwrap();
    assert_eq!(read_to_end(&mut ws).await, b"ok");
    soon(ws.shutdown()).await.unwrap();
    assert_eq!(close_code(&mut client).await, Some(TEXT_CLOSE_CODE));
}

/// A message of exactly 64 KiB is read; one byte more closes with 1009.
#[tokio::test]
async fn an_oversize_message_closes() {
    let (mut ws, mut client) = pair(1 << 20).await;
    let full = vec![7u8; MAX_MESSAGE_BYTES];
    soon(client.send(Message::Binary(full.clone().into())))
        .await
        .unwrap();
    soon(client.send(Message::Binary(vec![8u8; MAX_MESSAGE_BYTES + 1].into())))
        .await
        .unwrap();
    assert_eq!(read_to_end(&mut ws).await, full);
    soon(ws.shutdown()).await.unwrap();
    assert_eq!(close_code(&mut client).await, Some(1009));
}

/// A message in fragments larger than 64 KiB in all closes with 1009, though
/// each fragment is small.
#[tokio::test]
async fn an_oversize_fragmented_message_closes() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
    use tokio_tungstenite::tungstenite::protocol::frame::Frame;
    let (mut ws, mut client) = pair(1 << 20).await;
    let chunk = vec![1u8; 1024];
    let first = Frame::message(chunk.clone(), OpCode::Data(Data::Binary), false);
    soon(client.send(Message::Frame(first))).await.unwrap();
    for _ in 0..64 {
        let more = Frame::message(chunk.clone(), OpCode::Data(Data::Continue), false);
        soon(client.send(Message::Frame(more))).await.unwrap();
    }
    assert_eq!(read_to_end(&mut ws).await, b"");
    soon(ws.shutdown()).await.unwrap();
    assert_eq!(close_code(&mut client).await, Some(1009));
}

/// Bytes written go out as binary messages of at most 64 KiB, in order.
#[tokio::test]
async fn writes_are_binary_messages_of_at_most_64_kib() {
    let (mut ws, mut client) = pair(1 << 16).await;
    let data: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    let expected = data.clone();
    let writer = tokio::spawn(async move {
        ws.write_all(&data).await.unwrap();
        ws.flush().await.unwrap();
        ws.shutdown().await.unwrap();
    });
    let mut got = Vec::new();
    let mut messages = 0;
    loop {
        match next_data(&mut client).await {
            Some(Message::Binary(b)) => {
                assert!(b.len() <= MAX_MESSAGE_BYTES, "a message of {} B", b.len());
                assert!(!b.is_empty());
                got.extend_from_slice(&b);
                messages += 1;
            }
            Some(Message::Close(Some(f))) => {
                assert_eq!(f.code, CloseCode::Normal);
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got, expected);
    assert!(messages >= 3);
    soon(writer).await.unwrap();
}

/// A device and its handle, served by a server with no listener.
async fn device_server() -> DeviceHandle {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let (server, handle) = Server::open_to_everyone(Device::new(info, Limits::default()))
        .streams_only()
        .start()
        .await
        .unwrap();
    tokio::spawn(server.run());
    handle
}

/// GetDeviceName on the device manager, handles `handles`.
fn get_name(handles: std::ops::Range<u32>) -> Vec<u8> {
    let mut params = Vec::new();
    let template =
        Command::with_params(0, 1, oca_device_manager::GET_DEVICE_NAME, &(), &mut params).unwrap();
    let messages = handles
        .map(|handle| Command {
            handle,
            ..template.clone()
        })
        .collect();
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages,
        },
        &mut pdu,
    )
    .unwrap();
    pdu
}

/// Handles of the responses until `want` have come.
async fn answers(client: &mut Client, want: usize) -> Vec<u32> {
    let mut framer = Framer::default();
    let mut handles = Vec::new();
    while handles.len() < want {
        match next_data(client).await {
            Some(Message::Binary(b)) => framer.push(&b),
            other => panic!("{other:?}"),
        }
        while let Some(pdu) = framer.next_pdu().unwrap() {
            if let Pdu::Responses(r) = decode_pdu(&pdu).unwrap().pdu {
                for r in r {
                    assert_eq!(r.oca_status().unwrap(), OcaStatus::OK);
                    let (name,): (String,) = r.params().unwrap();
                    assert_eq!(name, "Amp 1");
                    handles.push(r.handle);
                }
            }
        }
    }
    handles
}

/// The device answers a PDU split across messages (one byte, then empty,
/// then the rest), and two PDUs in one message.
#[tokio::test]
async fn the_device_answers_through_it() {
    let handle = device_server().await;
    let (ws, mut client) = pair(1 << 16).await;
    assert!(handle.accept_stream(ws).await);

    let pdu = get_name(1..2);
    for part in [&pdu[..1], &[][..], &pdu[1..5], &pdu[5..]] {
        soon(client.send(Message::Binary(Bytes::copy_from_slice(part))))
            .await
            .unwrap();
    }
    assert_eq!(answers(&mut client, 1).await, [1]);

    let mut two = get_name(2..3);
    two.extend_from_slice(&get_name(3..4));
    soon(client.send(Message::Binary(two.into())))
        .await
        .unwrap();
    assert_eq!(answers(&mut client, 2).await, [2, 3]);

    // A text message: the device's session ends, the client sees 1011.
    soon(client.send(Message::text("no"))).await.unwrap();
    assert_eq!(close_code(&mut client).await, Some(TEXT_CLOSE_CODE));
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while handle.with(|d| d.sessions_open()).await != Some(0) {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Bytes that are not OCP.1 close the connection with 1007 (AES70-3-2024
/// 8.4.3.4.4), then the end of the stream.
#[tokio::test]
async fn malformed_ocp1_closes_with_1007() {
    let handle = device_server().await;
    let (ws, mut client) = pair(1 << 16).await;
    assert!(handle.accept_ws_stream(ws).await);
    // Bytes that do not frame: the device closes the session.
    soon(client.send(Message::Binary(Bytes::from_static(&[0u8; 16]))))
        .await
        .unwrap();
    assert_eq!(close_code(&mut client).await, Some(BAD_DATA_CLOSE_CODE));
    assert!(next_data(&mut client).await.is_none());
    // A PDU that frames but does not decode (no messages), in a second
    // session.
    let (ws, mut client) = pair(1 << 16).await;
    assert!(handle.accept_ws_stream(ws).await);
    let empty = [0x3b, 0, 1, 0, 0, 0, 9, 1, 0, 0];
    soon(client.send(Message::Binary(Bytes::copy_from_slice(&empty))))
        .await
        .unwrap();
    assert_eq!(close_code(&mut client).await, Some(1007));
}

/// A session that ends for another reason closes normally (1000), and a
/// `WsStream` given to `accept_stream` (which cannot be told why) always does.
#[tokio::test]
async fn other_ends_close_with_1000() {
    let handle = device_server().await;
    let (ws, mut client) = pair(1 << 16).await;
    assert!(handle.accept_stream(ws).await);
    soon(client.send(Message::Binary(Bytes::from_static(&[0u8; 16]))))
        .await
        .unwrap();
    assert_eq!(close_code(&mut client).await, Some(1000));
    assert!(next_data(&mut client).await.is_none());
}

/// Frames that carry nothing cost their receiver work: a new connection has
/// so many, and earns more as time passes. What waited while the receiver
/// stood still closes nobody. Messages with bytes in them are not counted.
#[tokio::test(start_paused = true)]
async fn frames_with_nothing_in_them_have_a_rate() {
    let kinds = [
        Message::Ping(Bytes::from_static(b"p")),
        Message::Pong(Bytes::new()),
        Message::Binary(Bytes::new()),
    ];
    for kind in &kinds {
        // Of a new one; and after a while, though that was long.
        for (pause, many) in [(0, IDLE_FRAMES), (3600, IDLE_FRAMES_KEPT)] {
            for over in [0, 1] {
                let (mut ws, mut client) = pair(1 << 20).await;
                tokio::time::sleep(Duration::from_secs(pause)).await;
                for _ in 0..many + over {
                    client.feed(kind.clone()).await.unwrap();
                }
                let last = Message::Binary(Bytes::from_static(b"end"));
                client.feed(last).await.unwrap();
                client.flush().await.unwrap();
                let mut got = [0; 3];
                let read = ws.read(&mut got).await.unwrap();
                assert_eq!(read, if over == 0 { 3 } else { 0 }, "{kind:?} {many}");
                if over == 1 {
                    ws.shutdown().await.unwrap();
                    assert_eq!(close_code(&mut client).await, Some(1008));
                }
            }
        }
    }
    // A client that pings ten times a second does so for as long as it likes.
    let (mut ws, mut client) = pair(1 << 20).await;
    for _ in 0..3000 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        client.send(kinds[0].clone()).await.unwrap();
        client
            .send(Message::Binary(Bytes::from_static(b"x")))
            .await
            .unwrap();
        assert_eq!(ws.read_u8().await.unwrap(), b'x');
        ws.flush().await.unwrap();
        while client.next().await.is_some_and(|m| !m.unwrap().is_pong()) {}
    }
}
