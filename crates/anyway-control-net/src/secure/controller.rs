// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The controller's end of the secure transport: connecting to a device
//! whose key is known, and pairing with one that is not.
//!
//! The rule against a silent downgrade is in the types: nothing here ever
//! connects in clear, and [`connect_known`] gives a [`Client`] only when
//! the device proved the key it paired with (or one that key signed for).
//! A program that keeps approved devices must not fall back to
//! [`connect_tcp`](crate::controller::connect_tcp) for one of them without
//! asking the person.

use super::object as o;
use super::trust::{
    Challenge, Channel, Code, Decision, DeviceKey, Fingerprint, Invite, Pairing, PairingError,
    Part, PeerBook, Purpose, Requester, Rotation, ShownCode, Use, WireError,
};
use super::{channel, rng, Identity};
use crate::controller::{connect_stream, Client};
use anyway_control_client::ocp1::Params;
use anyway_control_client::{Call, Caller, Error, Limits};
use std::fmt;
use std::io;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

/// How long a connection may take to be made and proved.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the device is asked whether the digits were typed.
const ASK_EVERY: Duration = Duration::from_millis(500);

/// Why a secure connection or a pairing failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum SecureError {
    /// The network, or the other end is not a secure listener.
    Io(io::Error),
    /// The device proved another key than the one it paired with, and
    /// nothing signed by the old one explains it. It was reset, or
    /// something else answers in its place: never write to it; ask the
    /// person to pair again.
    IdentityChanged {
        /// The key it proved.
        found: Fingerprint,
    },
    /// The pairing did not go on.
    Pairing(PairingError),
    /// The device answered a call with an error.
    Device(Error),
}

impl fmt::Display for SecureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecureError::Io(e) => e.fmt(f),
            SecureError::IdentityChanged { .. } => f.write_str(
                "this device's identity changed: if it was reset, forget it and pair again",
            ),
            SecureError::Pairing(e) => e.fmt(f),
            SecureError::Device(e) => write!(f, "the device refused: {e}"),
        }
    }
}

impl std::error::Error for SecureError {}

impl From<io::Error> for SecureError {
    fn from(e: io::Error) -> SecureError {
        SecureError::Io(e)
    }
}

impl From<PairingError> for SecureError {
    fn from(e: PairingError) -> SecureError {
        SecureError::Pairing(e)
    }
}

impl From<WireError> for SecureError {
    fn from(_: WireError) -> SecureError {
        SecureError::Pairing(PairingError::Broken)
    }
}

/// Connects and has both ends prove their keys. **The device's key is not
/// checked against anything**: compare [`Channel::peer`] before trusting
/// the stream. For [`mirror`](crate::controller::mirror())'s connect
/// closure and the like; a program usually wants [`connect_known`].
pub async fn connect_unverified(
    addr: impl ToSocketAddrs,
    key: &DeviceKey,
) -> io::Result<(TlsStream<TcpStream>, Channel)> {
    let connecting = async {
        let stream = TcpStream::connect(addr).await?;
        let _ = stream.set_nodelay(true);
        prove(stream, key).await
    };
    timeout(CONNECT_TIMEOUT, connecting)
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// As [`connect_unverified`], over a stream already connected: a WebSocket
/// that asked for [`SECURE_SUBPROTOCOL`](crate::ws::SECURE_SUBPROTOCOL),
/// say.
pub async fn prove_over<S>(stream: S, key: &DeviceKey) -> io::Result<(TlsStream<S>, Channel)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    timeout(CONNECT_TIMEOUT, prove(stream, key))
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

async fn prove<S>(stream: S, key: &DeviceKey) -> io::Result<(TlsStream<S>, Channel)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let identity = Identity::new(key)?;
    let tls = {
        // The name is not sent (no SNI) and not checked: the key is.
        let name = rustls::pki_types::ServerName::try_from("anyway.invalid").expect("a name");
        TlsConnector::from(identity.client()?)
            .connect(name, stream)
            .await?
    };
    let channel = channel(identity.fingerprint(), tls.get_ref().1).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "not an Anyway secure listener")
    })?;
    Ok((tls, channel))
}

async fn call<P: Params, R: Params + Send + 'static>(
    client: &Client,
    method: anyway_control_client::model::MethodId,
    params: &P,
) -> Result<R, Error> {
    let call = Call::new(o::SECURITY_ONO, method, params, |n, b| {
        R::decode_params(n, b)
    });
    client.call(call).await
}

/// Connects to the device approved in `known` (as [`Use::Device`]) under
/// `device`. When it proves a newer key that the known one signed for,
/// `known` is changed to it: save it. Any other key is
/// [`SecureError::IdentityChanged`], and nothing was sent to it but this
/// controller's own public key.
pub async fn connect_known<T: Part, S: Part>(
    addr: impl ToSocketAddrs,
    key: &DeviceKey,
    known: &mut PeerBook<T, S>,
    device: &Fingerprint,
    limits: Limits,
) -> Result<Client, SecureError> {
    let (stream, channel) = connect_unverified(addr, key).await?;
    let found = channel.peer;
    let changed = SecureError::IdentityChanged { found };
    let is_device = |b: &PeerBook<T, S>, k| b.get(k).is_some_and(|p| p.r#use == Use::Device {});
    if !is_device(known, device) {
        return Err(changed);
    }
    let client = connect_stream(stream, limits);
    if found == *device {
        return Ok(client);
    }
    // Asked of a device not yet trusted: only signatures by the known key
    // count in the answer.
    let answer = timeout(CONNECT_TIMEOUT, call(&client, o::GET_KEY_CHANGES, &())).await;
    let Ok(Ok((chain,))) = answer else {
        return Err(changed);
    };
    let chain: Vec<u8> = chain;
    let mut book = known.clone();
    let followed = book.rotate(&found, &chain).is_ok();
    // The very device asked for, not another one that is known too.
    if !followed || book.get(&found).is_none_or(|p| !p.was.contains(device)) {
        return Err(changed);
    }
    *known = book;
    Ok(client)
}

/// Tells a device approved under an older key of this controller about its
/// key changes (`chain`, oldest first), in a session made with the new one.
pub async fn show_key_change(client: &Client, chain: &[Rotation]) -> Result<(), SecureError> {
    let bytes: Vec<u8> = chain.iter().flat_map(Rotation::encode).collect();
    call::<_, ()>(client, o::FOLLOW_KEY_CHANGE, &(bytes,))
        .await
        .map_err(SecureError::Device)
}

/// A pairing under way: show [`Asking::code`], then [`Asking::answer`].
#[derive(Debug)]
pub struct Asking {
    client: Client,
    shown: ShownCode,
    started: Instant,
}

/// Asks the device at `addr` to approve this controller, called `name`.
/// `line`: the pairing line, when the person has one.
pub async fn ask_to_pair(
    addr: impl ToSocketAddrs,
    key: &DeviceKey,
    name: &str,
    line: Option<&Invite>,
    limits: Limits,
) -> Result<Asking, SecureError> {
    let (stream, channel) = connect_unverified(addr, key).await?;
    ask_over(stream, channel, name, line, limits).await
}

/// As [`ask_to_pair`], over a stream and what [`prove_over`] found.
pub async fn ask_over<S>(
    stream: S,
    channel: Channel,
    name: &str,
    line: Option<&Invite>,
    limits: Limits,
) -> Result<Asking, SecureError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (requester, hello) = Requester::start(channel, Purpose::Control, name, line, &mut rng())?;
    let client = connect_stream(stream, limits);
    let (challenge,): (Vec<u8>,) = call(&client, o::REQUEST_PAIRING, &(hello.encode(),))
        .await
        .map_err(SecureError::Device)?;
    let started = Instant::now();
    let (shown, reveal) = requester.challenge(0, &Challenge::decode(&challenge)?);
    call::<_, ()>(&client, o::REVEAL_PAIRING, &(reveal.encode(),))
        .await
        .map_err(SecureError::Device)?;
    Ok(Asking {
        client,
        shown,
        started,
    })
}

impl Asking {
    fn now(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// The digits to show; `None` once they lapsed.
    pub fn code(&self) -> Option<Code> {
        self.shown.code(self.now())
    }

    /// Waits until the device says the digits were typed. Then ask the
    /// person whether the other screen says so too, and only on their yes
    /// call [`Pairing::confirm`], keep the key it gives, and use the
    /// client.
    pub async fn answer(self) -> Result<(Pairing, Client), SecureError> {
        loop {
            let (decision,): (Vec<u8>,) = call(&self.client, o::GET_PAIRING_DECISION, &())
                .await
                .map_err(SecureError::Device)?;
            let decision = Decision::decode(&decision)?;
            if let Some(pairing) = self.shown.decision(self.now(), &decision)? {
                return Ok((pairing, self.client));
            }
            tokio::time::sleep(ASK_EVERY).await;
        }
    }
}
