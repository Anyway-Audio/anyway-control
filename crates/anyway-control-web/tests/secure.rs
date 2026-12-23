// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A page's end of the secure transport against the device's own, over a
//! WebSocket on 127.0.0.1. The device is told not to trust this machine, so
//! the page is a stranger's on the network.

use anyway_control_client::model::{oca_gain, MethodId, OcaStatus};
use anyway_control_client::ocp1::{decode_pdu, encode_pdu, Command, Framer, Params, Pdu};
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::Server;
use anyway_control_net::secure::object as o;
use anyway_control_net::secure::trust::{Code, DeviceKey, Fingerprint, Rotation, CODE_LIFE_MS};
use anyway_control_net::secure::{Book, Memory, Mode, Role, Security, ALPN};
use anyway_control_net::web::WebOptions;
use anyway_control_net::ws::{MAX_SECURE_MESSAGE_BYTES, SECURE_SUBPROTOCOL};
use anyway_control_web::secure::{new_key, Link, LinkError, Standing, MAX_MESSAGE_BYTES, PROTOCOL};
use futures_util::{SinkExt, StreamExt};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const PATIENCE: Duration = Duration::from_secs(20);

fn key() -> Vec<u8> {
    new_key().unwrap()
}

fn device_key() -> DeviceKey {
    DeviceKey::from_pkcs8_der(&key()).unwrap()
}

struct Rig {
    at: SocketAddr,
    gain: u32,
    security: Security,
}

async fn serve(key: DeviceKey, changes: Vec<Rotation>) -> Rig {
    let security = Security::new("Stage rack", key, changes, Book::default(), Memory)
        .unwrap()
        .trust_this_machine(false);
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap()
        .ono();
    let (server, _) = Server::secured(dev, security.clone())
        .web((Ipv4Addr::LOCALHOST, 0).into(), WebOptions::default())
        .start()
        .await
        .unwrap();
    let at = server.local_addr();
    tokio::spawn(server.run());
    Rig { at, gain, security }
}

/// A page: its WebSocket, its link, and what the link gave of OCP.1.
struct Page {
    ws: WebSocketStream<TcpStream>,
    link: Link,
    framer: Framer,
    longest: usize,
}

impl Page {
    async fn open(rig: &Rig, key: &[u8], known: Option<Fingerprint>) -> Page {
        let mut request = format!("ws://{}/", rig.at).into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert("sec-websocket-protocol", PROTOCOL.parse().unwrap());
        let tcp = TcpStream::connect(rig.at).await.unwrap();
        let (ws, answer) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
        assert_eq!(answer.headers()["sec-websocket-protocol"], PROTOCOL);
        Page {
            ws,
            link: Link::new(key, known).unwrap(),
            framer: Framer::default(),
            longest: 0,
        }
    }

    async fn flush(&mut self) {
        while let Some(m) = self.link.message() {
            self.longest = self.longest.max(m.len());
            // A device that closed is found when it is read.
            let _ = self.ws.send(Message::Binary(m.into())).await;
        }
    }

    /// Sends what there is and takes one message.
    async fn step(&mut self) -> Result<(), LinkError> {
        self.flush().await;
        loop {
            match timeout(PATIENCE, self.ws.next()).await.expect("no answer") {
                Some(Ok(Message::Binary(b))) => {
                    let got = self.link.receive(&b)?;
                    self.framer.push(&got);
                    return Ok(());
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(LinkError::NotOpen),
                Some(Ok(_)) => {}
            }
        }
    }

    async fn settle(&mut self) -> Result<Standing, LinkError> {
        while self.link.standing() == Standing::Opening {
            self.step().await?;
        }
        Ok(self.link.standing())
    }

    async fn call<P: Params, R: Params>(
        &mut self,
        target: u32,
        method: MethodId,
        params: &P,
    ) -> Result<R, OcaStatus> {
        let mut buf = Vec::new();
        let command = Command::with_params(7, target, method, params, &mut buf).unwrap();
        let mut pdu = Vec::new();
        let commands = Pdu::Commands {
            response_required: true,
            messages: vec![command],
        };
        encode_pdu(&commands, &mut pdu).unwrap();
        self.link.send(&pdu).unwrap();
        self.flush().await;
        loop {
            if let Some(pdu) = self.framer.next_pdu().unwrap() {
                if let Pdu::Responses(all) = decode_pdu(&pdu).unwrap().pdu {
                    let r = &all[0];
                    assert_eq!(r.handle, 7);
                    return match OcaStatus::try_from(r.status) {
                        Ok(OcaStatus::OK) => Ok(R::decode_params(r.param_count, r.params).unwrap()),
                        Ok(status) => Err(status),
                        Err(_) => panic!("status {}", r.status),
                    };
                }
                continue;
            }
            self.step().await.unwrap();
        }
    }

    async fn set(&mut self, rig: &Rig) -> Result<(), OcaStatus> {
        self.call(rig.gain, oca_gain::SET_GAIN, &(-6.0f32,)).await
    }

    /// Up to the digits.
    async fn ask(&mut self, now: u64) -> String {
        let hello = self.link.ask("Kitchen phone").unwrap();
        let (challenge,): (Vec<u8>,) = self
            .call(o::SECURITY_ONO, o::REQUEST_PAIRING, &(hello,))
            .await
            .unwrap();
        let reveal = self.link.challenge(now, &challenge).unwrap();
        let () = self
            .call(o::SECURITY_ONO, o::REVEAL_PAIRING, &(reveal,))
            .await
            .unwrap();
        self.link.digits(now).unwrap()
    }

    async fn decision(&mut self, now: u64) -> Result<Option<String>, LinkError> {
        let (answer,): (Vec<u8>,) = self
            .call(o::SECURITY_ONO, o::GET_PAIRING_DECISION, &())
            .await
            .unwrap();
        self.link.decision(now, &answer)
    }
}

fn digits(text: &str) -> Code {
    text.parse().unwrap()
}

#[test]
fn both_ends_say_the_same() {
    assert_eq!(PROTOCOL, SECURE_SUBPROTOCOL);
    assert_eq!(MAX_MESSAGE_BYTES, MAX_SECURE_MESSAGE_BYTES);
    assert_eq!(ALPN, b"anyway-ocp1/1");
}

/// A browser asks, is approved by six digits, changes things, and is known
/// the next time; removed, it is a stranger to the device again.
#[tokio::test]
async fn a_page_asks_once() {
    let rig = serve(device_key(), Vec::new()).await;
    let phone = key();
    let mut page = Page::open(&rig, &phone, None).await;
    assert_eq!(page.link.send(b"x"), Err(LinkError::NotOpen));
    assert_eq!(page.link.ask("Kitchen phone"), Err(LinkError::NotOpen));
    assert_eq!(page.settle().await, Ok(Standing::Stranger));
    assert_eq!(page.link.device(), Some(rig.security.fingerprint()));

    let shown = page.ask(1000).await;
    assert_eq!(shown.chars().filter(char::is_ascii_digit).count(), 6);
    assert_eq!(page.decision(1100).await, Ok(None));
    assert_eq!(page.link.confirm(), Err(LinkError::Order));
    let mut page2 = Page::open(&rig, &phone, None).await;
    page2.settle().await.unwrap();
    rig.security.approve(&digits(&shown), Role::Admin).unwrap();
    // `confirm` above gave the asking up: it is asked again.
    let shown = page2.ask(2000).await;
    rig.security.approve(&digits(&shown), Role::Admin).unwrap();
    assert_eq!(page2.decision(2100).await, Ok(Some("Stage rack".into())));
    let known = page2.link.confirm().unwrap();
    assert_eq!(known, rig.security.fingerprint());
    assert_eq!(page2.link.standing(), Standing::Known);
    rig.security.set_mode(Mode::Secure).unwrap();
    page2.set(&rig).await.unwrap();

    let mut back = Page::open(&rig, &phone, Some(known)).await;
    assert_eq!(back.settle().await, Ok(Standing::Known));
    assert_eq!(back.link.moved_to(), None);
    back.set(&rig).await.unwrap();
    // Another browser only looks.
    let mut other = Page::open(&rig, &key(), None).await;
    other.settle().await.unwrap();
    assert_eq!(other.set(&rig).await, Err(OcaStatus::PermissionDenied));

    // It ends as TLS says.
    back.link.close();
    assert_eq!(back.link.send(b"x"), Err(LinkError::NotOpen));
    back.flush().await;
    assert!(back.step().await.is_err());
}

/// The person says yes after the connection ended: the key is kept, the
/// connection stays closed.
#[tokio::test]
async fn a_late_yes_opens_nothing() {
    let rig = serve(device_key(), Vec::new()).await;
    let phone = key();
    let mut page = Page::open(&rig, &phone, None).await;
    page.settle().await.unwrap();
    let shown = page.ask(0).await;
    rig.security.approve(&digits(&shown), Role::Admin).unwrap();
    page.decision(10).await.unwrap().unwrap();
    page.link.close();
    let known = page.link.confirm().unwrap();
    assert_eq!(page.link.standing(), Standing::Closed);
    assert_eq!(page.link.send(b"x"), Err(LinkError::NotOpen));
    let mut back = Page::open(&rig, &phone, Some(known)).await;
    assert_eq!(back.settle().await, Ok(Standing::Known));
}

/// A device that proves another key: nothing of the page's goes to it, and
/// nothing of its comes to the page.
#[tokio::test]
async fn a_changed_key_gets_nothing() {
    let known = device_key().fingerprint();
    // One with no word on it, and one whose keys changed, but from another.
    let (old, new) = (device_key(), device_key());
    let change = Rotation::sign(&old, &new);
    for rig in [
        serve(device_key(), Vec::new()).await,
        serve(new, vec![change]).await,
    ] {
        let mut page = Page::open(&rig, &key(), Some(known)).await;
        assert_eq!(page.settle().await, Err(LinkError::KeyChanged));
        assert_eq!(page.link.standing(), Standing::Changed);
        assert_eq!(page.link.moved_to(), None);
        assert_eq!(page.link.device(), Some(rig.security.fingerprint()));
        assert_eq!(page.link.send(b"x"), Err(LinkError::KeyChanged));
        assert_eq!(page.link.ask("Kitchen phone"), Err(LinkError::NotOpen));
        // Whatever comes yet.
        assert!(page.link.receive(&[0x17, 3, 3, 0, 1, 0]).is_err());
        assert_eq!(page.link.standing(), Standing::Changed);
        assert_eq!(page.link.send(b"x"), Err(LinkError::KeyChanged));
    }
}

/// A device whose new key the known one signed for is the same device: its
/// new key is what to keep.
#[tokio::test]
async fn a_key_that_moved_is_followed() {
    let (old, between, new) = (device_key(), device_key(), device_key());
    let known = old.fingerprint();
    let now = new.fingerprint();
    let changes = vec![
        Rotation::sign(&old, &between),
        Rotation::sign(&between, &new),
    ];
    let rig = serve(new, changes).await;
    let mut page = Page::open(&rig, &key(), Some(known)).await;
    assert_eq!(page.settle().await, Ok(Standing::Known));
    assert_eq!(page.link.moved_to(), Some(now));
    page.set(&rig).await.unwrap();
}

/// The digits are shown for as long as they are good, and refused is said.
#[tokio::test]
async fn an_asking_that_comes_to_nothing() {
    let rig = serve(device_key(), Vec::new()).await;
    let mut page = Page::open(&rig, &key(), None).await;
    page.settle().await.unwrap();
    page.ask(0).await;
    assert!(page.link.digits(CODE_LIFE_MS - 1).is_some());
    assert_eq!(page.link.digits(CODE_LIFE_MS), None);
    assert!(page.decision(CODE_LIFE_MS).await.is_err());
    assert_eq!(page.link.decision(0, &[]), Err(LinkError::Order));

    page.ask(0).await;
    let request = rig.security.requests()[0].id;
    assert!(rig.security.deny(request));
    let refused = page.decision(10).await.unwrap_err();
    assert!(matches!(refused, LinkError::Pairing(_)), "{refused}");
    assert_eq!(page.link.digits(10), None);
    page.link.give_up();
    // What is no name, and what is no answer.
    assert!(page.link.ask("").is_err());
    page.link.ask("Kitchen phone").unwrap();
    // A time that is none would leave the digits standing for ever.
    assert_eq!(page.link.challenge(u64::MAX, b""), Err(LinkError::BadTime));
    assert!(page.link.challenge(0, b"nonsense").is_err());
}

/// Messages are never longer than the device takes, whatever is sent at
/// once, and however what comes is cut.
#[tokio::test]
async fn messages_have_room() {
    let rig = serve(device_key(), Vec::new()).await;
    let mut page = Page::open(&rig, &key(), None).await;
    page.settle().await.unwrap();
    // Many whole commands at once: more than TLS keeps by itself.
    let mut buf = Vec::new();
    let mut all = Vec::new();
    for handle in 100..4100 {
        let get = Command::with_params(handle, rig.gain, oca_gain::GET_GAIN, &(), &mut buf);
        let get = Pdu::Commands {
            response_required: true,
            messages: vec![get.unwrap()],
        };
        encode_pdu(&get, &mut all).unwrap();
    }
    assert!(all.len() > 65_536);
    page.link.send(&all).unwrap();
    page.flush().await;
    assert!(page.longest <= MAX_MESSAGE_BYTES);
    assert!(page.longest > MAX_MESSAGE_BYTES / 2, "{}", page.longest);
    let mut answered = 0;
    while answered < 4000 {
        while let Some(pdu) = page.framer.next_pdu().unwrap() {
            if let Pdu::Responses(all) = decode_pdu(&pdu).unwrap().pdu {
                answered += all.len();
            }
        }
        if answered < 4000 {
            page.step().await.unwrap();
        }
    }
}

/// What is not the secure transport closes the link for good.
#[test]
fn nonsense_closes_it() {
    for nonsense in [
        &b"HTTP/1.1 400 Bad Request\r\n\r\n"[..],
        b"\x3b\x00\x01\x00\x00\x00\x09\x04\x00\x00",
        &[0x16; 600],
    ] {
        let mut link = Link::new(&key(), None).unwrap();
        while link.message().is_some() {}
        assert!(link.receive(nonsense).is_err(), "{nonsense:?}");
        assert_eq!(link.standing(), Standing::Closed);
        assert_eq!(link.receive(&[]), Err(LinkError::NotOpen));
        assert_eq!(link.send(b"x"), Err(LinkError::NotOpen));
    }
    assert_eq!(Link::new(b"no key", None).unwrap_err(), LinkError::BadKey);
    assert_ne!(key(), key());
}
