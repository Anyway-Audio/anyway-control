// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A page's end of the secure transport inside a WebSocket (feature
//! `secure`): bytes in, bytes out, no I/O and no clock. It opens the
//! WebSocket itself with the subprotocol [`PROTOCOL`] **and no other**, gives
//! the payload of each binary message to [`Link::receive`], and sends what
//! [`Link::message`] gives, each a binary message of its own. What
//! [`Link::receive`] returns is OCP.1 for its [`crate::Engine`], and what
//! that sends goes to [`Link::send`].
//!
//! **Who the device is** is settled here before a byte of the page's goes
//! out, and not left to its script. A link made with the key a device was
//! approved under ([`Link::new`]) is [`Standing::Known`] when the device
//! proves that key, or a newer one that the known one signed for: then
//! [`Link::moved_to`] is what to keep instead. With any other key it is
//! [`Standing::Changed`], and [`Link::send`] refuses for good. A link made
//! without a key is [`Standing::Stranger`]: the device lets it read, and ask.
//!
//! **Asking to be approved**: [`Link::ask`], [`Link::challenge`],
//! [`Link::digits`], [`Link::decision`], [`Link::confirm`], whose messages go
//! through the methods of the device's security object
//! (docs/design/secure-control.md). Show the digits only while
//! [`Link::digits`] gives them, and confirm only when the person says that
//! the other screen said yes: that is what finds somebody in the middle.
//!
//! The cryptography is rustls' and ring's, as at the device's end; this
//! module chooses the algorithms and writes the certificate that shows the
//! key. The page's secret key is made and used by ring alone; `anyway-trust`'s
//! `p256`, which has had no independent audit, only checks the signatures of
//! a device's key changes and reads public keys. No outside body has audited
//! how these parts are put together. **A page that came over plain HTTP can have been
//! changed on its way**: nothing in it can prevent that.

use anyway_control_client::model::MethodId;
use anyway_control_client::ocp1::{decode_pdu, encode_pdu, Command, Framer, Params, Pdu};
use anyway_trust::{
    rand_core, Challenge, Channel, Decision, Fingerprint, Pairing, PairingError, PublicKey,
    Purpose, Requester, Rotation, ShownCode, CODE_LIFE_MS,
};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair as _, ECDSA_P256_SHA256_ASN1_SIGNING};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring as provided, CryptoProvider, GetRandomFailed, KeyProvider};
use rustls::crypto::{verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::sign::SigningKey;
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error as TlsError,
    SignatureScheme,
};
use std::fmt;
use std::io::{Read as _, Write as _};
use std::sync::Arc;

/// The WebSocket subprotocol: offer it alone.
pub const PROTOCOL: &str = "x-anyway-ocp1-tls";
/// The most bytes in one message: the device closes a longer one.
pub const MAX_MESSAGE_BYTES: usize = 20 * 1024;
/// The device's security object, and its method that gives the changes of
/// the device's key.
const SECURITY_ONO: u32 = 64_000;
const GET_KEY_CHANGES: MethodId = MethodId {
    level: 3,
    index: 14,
};
/// The one command of the link's own.
const HANDLE: u32 = 1;
/// The most a device may answer to it, in bytes.
const MAX_ANSWER_BYTES: usize = 16 * 1024;
const ALPN: &[u8] = b"anyway-ocp1/1";
const EXPORTER: &[u8] = b"EXPORTER-anyway-pairing-v1";

/// Who the device at the other end is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standing {
    /// Not known yet: nothing may be sent.
    Opening,
    /// The page holds no key for it.
    Stranger,
    /// It proved the key the page holds.
    Known,
    /// It proved another key, which the known one did not sign for: it was
    /// reset, or is another device. Nothing can be sent.
    Changed,
    /// It ended, or broke the rules: nothing can be sent.
    Closed,
}

/// Why something was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkError {
    /// The key given is none.
    BadKey,
    /// The browser gave no random numbers.
    NoRandom,
    /// The other end did not speak the secure transport.
    NotSecure,
    /// It is not open, or not yet.
    NotOpen,
    /// The device's key has changed.
    KeyChanged,
    /// Not the step of the pairing that comes now.
    Order,
    /// The time given is none: digits would never run out.
    BadTime,
    /// The pairing ended.
    Pairing(PairingError),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LinkError::BadKey => "this is no key",
            LinkError::NoRandom => "this browser gives no random numbers",
            LinkError::NotSecure => "no secure connection",
            LinkError::NotOpen => "the secure connection is not open",
            LinkError::KeyChanged => "this device's key has changed",
            LinkError::Order => "not now",
            LinkError::BadTime => "this is no time",
            LinkError::Pairing(e) => return e.fmt(f),
        })
    }
}

impl std::error::Error for LinkError {}

impl From<PairingError> for LinkError {
    fn from(e: PairingError) -> LinkError {
        LinkError::Pairing(e)
    }
}

fn random(out: &mut [u8]) -> Result<(), LinkError> {
    // In a browser, crypto.getRandomValues.
    let filled = SystemRandom::new().fill(out);
    filled.map_err(|_| LinkError::NoRandom)
}

/// The system's random numbers, for `anyway-trust`.
struct Random;

impl rand_core::TryRng for Random {
    type Error = LinkError;
    fn try_next_u32(&mut self) -> Result<u32, LinkError> {
        let mut b = [0; 4];
        random(&mut b).map(|()| u32::from_le_bytes(b))
    }
    fn try_next_u64(&mut self) -> Result<u64, LinkError> {
        let mut b = [0; 8];
        random(&mut b).map(|()| u64::from_le_bytes(b))
    }
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), LinkError> {
        random(out)
    }
}

impl rand_core::TryCryptoRng for Random {}

/// The generator, known to work: it is asked once here, so that nothing
/// later ends the module for want of it.
fn rng() -> Result<rand_core::UnwrapErr<Random>, LinkError> {
    random(&mut [0; 1])?;
    Ok(rand_core::UnwrapErr(Random))
}

/// A new key for this page, as PKCS #8: keep it in the storage of the
/// device's own address, where only pages from there read it.
pub fn new_key() -> Result<Vec<u8>, LinkError> {
    let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new());
    made.map(|k| k.as_ref().to_vec())
        .map_err(|_| LinkError::NoRandom)
}

// ---- What rustls is given: ring's algorithms, those the device takes. ----

static P256: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[webpki::ring::ECDSA_P256_SHA256],
    mapping: &[(
        SignatureScheme::ECDSA_NISTP256_SHA256,
        &[webpki::ring::ECDSA_P256_SHA256],
    )],
};

#[derive(Debug)]
struct RingRandom;

impl rustls::crypto::SecureRandom for RingRandom {
    fn fill(&self, out: &mut [u8]) -> Result<(), GetRandomFailed> {
        random(out).map_err(|_| GetRandomFailed)
    }
}

#[derive(Debug)]
struct EcdsaKeys;

impl KeyProvider for EcdsaKeys {
    fn load_private_key(
        &self,
        key: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn SigningKey>, TlsError> {
        provided::sign::any_ecdsa_type(&key)
    }
}

/// Only what is used, not `ring::default_provider()`: that would bring every
/// algorithm ring has into the page.
fn provider() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        cipher_suites: vec![provided::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256],
        kx_groups: vec![provided::kx_group::SECP256R1],
        signature_verification_algorithms: P256,
        secure_random: &RingRandom,
        key_provider: &EcdsaKeys,
    })
}

/// rustls asks the time for resumption and for the certificate's dates.
/// There is no resumption, and the dates are not looked at.
#[derive(Debug)]
struct NoClock;

impl rustls::time_provider::TimeProvider for NoClock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(core::time::Duration::ZERO))
    }
}

/// The key a certificate shows: P-256 or nothing.
fn key_of(certificate: &CertificateDer<'_>) -> Option<Fingerprint> {
    let certificate = webpki::EndEntityCert::try_from(certificate).ok()?;
    let key = PublicKey::from_spki_der(&certificate.subject_public_key_info());
    Some(key.ok()?.fingerprint())
}

/// Takes any certificate on a P-256 key and has the device prove that it
/// holds the key. Whether that is the right one is [`Link`]'s to say.
#[derive(Debug)]
struct AnyKey;

impl ServerCertVerifier for AnyKey {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        match (key_of(end_entity), intermediates) {
            (Some(_), []) => Ok(ServerCertVerified::assertion()),
            _ => Err(CertificateError::BadEncoding.into()),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &P256)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

/// A DER value: its tag, its length, its parts.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let length = body.len().to_be_bytes();
    let length = &length[length.iter().take_while(|b| **b == 0).count()..];
    let mut out = vec![tag];
    if body.len() < 128 {
        out.push(body.len() as u8);
    } else {
        out.push(0x80 | length.len() as u8);
        out.extend_from_slice(length);
    }
    out.extend_from_slice(&body);
    out
}

/// A self-signed certificate (RFC 5280) that shows the key, and says nothing
/// else: the device looks at the key only. With it, the key's fingerprint.
fn certificate(pkcs8: &[u8]) -> Result<(Vec<u8>, Fingerprint), LinkError> {
    const EC_PUBLIC_KEY: &[u8] = &[6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
    const PRIME256V1: &[u8] = &[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
    const ECDSA_WITH_SHA256: &[u8] = &[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
    const COMMON_NAME: &[u8] = &[6, 3, 0x55, 4, 3];
    let random = SystemRandom::new();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &random);
    let pair = pair.map_err(|_| LinkError::BadKey)?;
    let algorithm = der(0x30, &[ECDSA_WITH_SHA256]);
    let name = der(0x30, &[COMMON_NAME, &der(0x0c, &[b"anyway"])]);
    let name = der(0x30, &[&der(0x31, &[&name])]);
    let dates = [
        der(0x17, &[b"750101000000Z"]),
        der(0x18, &[b"40960101000000Z"]),
    ];
    let point = der(0x03, &[&[0], pair.public_key().as_ref()]);
    let key = der(0x30, &[&der(0x30, &[EC_PUBLIC_KEY, PRIME256V1]), &point]);
    let own = PublicKey::from_spki_der(&key).map_err(|_| LinkError::BadKey)?;
    let signed = der(
        0x30,
        &[
            // Version 3, serial number 1.
            &[0xa0, 3, 2, 1, 2, 2, 1, 1],
            &algorithm,
            &name,
            &der(0x30, &[&dates[0], &dates[1]]),
            &name,
            &key,
        ],
    );
    let signature = pair.sign(&random, &signed);
    let signature = signature.map_err(|_| LinkError::NoRandom)?;
    let signature = der(0x03, &[&[0], signature.as_ref()]);
    let certificate = der(0x30, &[&signed, &algorithm, &signature]);
    Ok((certificate, own.fingerprint()))
}

/// How far a pairing is.
#[derive(Debug, Default)]
enum Asking {
    #[default]
    No,
    Asked(Requester),
    Shown(ShownCode),
    Approved(Pairing),
}

/// One secure connection to a device: see the module.
pub struct Link {
    tls: ClientConnection,
    own: Fingerprint,
    /// The key the page holds for this device.
    known: Option<Fingerprint>,
    /// It proved another, and was asked for the changes of its key.
    moved: bool,
    standing: Standing,
    /// What the device answers to the link's own question.
    answer: Framer,
    asking: Asking,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Link({:?})", self.standing)
    }
}

impl Link {
    /// A link that shows `key` ([`new_key`]) to the device. `known`: the key
    /// it was approved under, when the page has one: **give it always when
    /// there is one.**
    pub fn new(key: &[u8], known: Option<Fingerprint>) -> Result<Link, LinkError> {
        rng()?;
        let (certificate, own) = certificate(key)?;
        let chain = vec![certificate.into()];
        let shown = PrivatePkcs8KeyDer::from(key.to_vec()).into();
        let bad = |_| LinkError::BadKey;
        let mut config = ClientConfig::builder_with_details(provider(), Arc::new(NoClock))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(bad)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyKey))
            .with_client_auth_cert(chain, shown)
            .map_err(bad)?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        config.enable_sni = false;
        config.resumption = rustls::client::Resumption::disabled();
        // The name is not sent and not checked: the key is.
        let name = ServerName::try_from("anyway.invalid").map_err(|_| LinkError::BadKey)?;
        let mut tls = ClientConnection::new(Arc::new(config), name).map_err(bad)?;
        // What the page gives at once is its own to bound, and is not lost.
        tls.set_buffer_limit(None);
        Ok(Link {
            tls,
            own,
            known,
            moved: false,
            standing: Standing::Opening,
            answer: Framer::new(MAX_ANSWER_BYTES),
            asking: Asking::No,
        })
    }

    /// Who the device is.
    pub fn standing(&self) -> Standing {
        self.standing
    }

    /// This page's own key.
    pub fn own(&self) -> Fingerprint {
        self.own
    }

    /// The key the device proved, once it has.
    pub fn device(&self) -> Option<Fingerprint> {
        self.channel().map(|c| c.peer)
    }

    /// The device's newer key, which the known one signed for: keep it in
    /// that one's place.
    pub fn moved_to(&self) -> Option<Fingerprint> {
        let known = self.moved && self.standing == Standing::Known;
        self.device().filter(|_| known)
    }

    fn channel(&self) -> Option<Channel> {
        if self.tls.is_handshaking() || self.tls.alpn_protocol() != Some(ALPN) {
            return None;
        }
        let [certificate] = self.tls.peer_certificates()? else {
            return None;
        };
        let exporter = self.tls.export_keying_material([0; 32], EXPORTER, None);
        Some(Channel::new(self.own, key_of(certificate)?, exporter.ok()?))
    }

    /// The next binary message to send, if there is one: ask again until
    /// there is none, after [`Link::new`], [`Link::receive`] and
    /// [`Link::send`].
    pub fn message(&mut self) -> Option<Vec<u8>> {
        let mut out = Room(Vec::new());
        // The room is never full before something was written.
        while self.tls.wants_write() && self.tls.write_tls(&mut out).is_ok_and(|n| n > 0) {}
        (!out.0.is_empty()).then_some(out.0)
    }

    /// Takes a message's payload: what was in it for the page. After an
    /// error the link is closed; what [`Link::message`] still gives tells the
    /// device why.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<u8>, LinkError> {
        if self.standing == Standing::Closed {
            return Err(LinkError::NotOpen);
        }
        let read = self.read(bytes);
        if read.is_err() && self.standing != Standing::Changed {
            self.standing = Standing::Closed;
        }
        read
    }

    fn read(&mut self, mut bytes: &[u8]) -> Result<Vec<u8>, LinkError> {
        let mut out = Vec::new();
        while !bytes.is_empty() {
            let bad = |_| LinkError::NotSecure;
            // Nothing taken: the other end had ended.
            if self
                .tls
                .read_tls(&mut bytes)
                .map_err(|_| LinkError::NotSecure)?
                == 0
            {
                return Err(LinkError::NotOpen);
            }
            let state = self.tls.process_new_packets().map_err(bad)?;
            let ended = state.peer_has_closed();
            let mut part = vec![0; state.plaintext_bytes_to_read()];
            let read = self.tls.reader().read_exact(&mut part);
            read.map_err(|_| LinkError::NotSecure)?;
            if self.standing == Standing::Opening && !self.tls.is_handshaking() {
                self.meet()?;
            }
            match self.standing {
                Standing::Opening => self.changes(&part, &mut out)?,
                // Nothing of a device that is not the one is the page's.
                Standing::Changed => return Err(LinkError::KeyChanged),
                _ => out.extend_from_slice(&part),
            }
            if ended {
                self.standing = Standing::Closed;
                break;
            }
        }
        Ok(out)
    }

    /// The handshake is done: who is it?
    fn meet(&mut self) -> Result<(), LinkError> {
        let found = self.channel().ok_or(LinkError::NotSecure)?.peer;
        match self.known {
            None => self.standing = Standing::Stranger,
            Some(known) if known == found => self.standing = Standing::Known,
            Some(_) if !self.moved => {
                // Asked of a device not trusted: only signatures by the
                // known key count in the answer.
                self.moved = true;
                let ask = Pdu::Commands {
                    response_required: true,
                    messages: vec![Command {
                        handle: HANDLE,
                        target: SECURITY_ONO,
                        method: GET_KEY_CHANGES,
                        param_count: 0,
                        params: &[],
                    }],
                };
                let mut pdu = Vec::new();
                let written = encode_pdu(&ask, &mut pdu).is_ok();
                if !written || self.tls.writer().write_all(&pdu).is_err() {
                    return Err(LinkError::NotOpen);
                }
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// Reads the answer to the link's own question, and follows the key.
    fn changes(&mut self, part: &[u8], out: &mut Vec<u8>) -> Result<(), LinkError> {
        if self.tls.is_handshaking() {
            return Ok(());
        }
        self.answer.push(part);
        loop {
            match self.answer.next_pdu() {
                Ok(Some(pdu)) if self.standing == Standing::Known => out.extend(pdu),
                Ok(Some(pdu)) => match self.follows(&pdu) {
                    Some(true) => self.standing = Standing::Known,
                    Some(false) => break,
                    None => {}
                },
                // A part after the answer: nobody asked for it.
                Ok(None) if self.standing == Standing::Known && self.answer.buffered() > 0 => {
                    return Err(LinkError::NotSecure);
                }
                Ok(None) => return Ok(()),
                Err(_) => break,
            }
        }
        self.standing = Standing::Changed;
        Err(LinkError::KeyChanged)
    }

    /// Whether the device's answer says that the known key became the one it
    /// proved; none for a sign of life, which is no answer.
    fn follows(&self, pdu: &[u8]) -> Option<bool> {
        let answered = match decode_pdu(pdu).map(|d| d.pdu) {
            Ok(Pdu::KeepAlive(_)) => return None,
            Ok(Pdu::Responses(all)) => all,
            _ => return Some(false),
        };
        let chain = answered
            .iter()
            .find(|r| r.handle == HANDLE && r.status == 0)
            .and_then(|r| <(Vec<u8>,)>::decode_params(r.param_count, r.params).ok());
        let (Some((chain,)), Some(known), Some(found)) = (chain, self.known, self.device()) else {
            return Some(false);
        };
        // Each change signed by both its keys, and one after the other: from
        // the known key on, up to the one this session proved.
        let chain = Rotation::decode_chain(&chain);
        Some(chain.is_ok_and(|chain| {
            chain.iter().any(|c| c.old() == known)
                && chain.last().is_some_and(|c| c.new_key() == found)
        }))
    }

    /// Sends OCP.1 to the device: only to one that is known, or a stranger
    /// that the page holds no key for.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
        match self.standing {
            Standing::Known | Standing::Stranger => {}
            Standing::Changed => return Err(LinkError::KeyChanged),
            Standing::Opening | Standing::Closed => return Err(LinkError::NotOpen),
        }
        let written = self.tls.writer().write_all(bytes);
        written.map_err(|_| LinkError::NotOpen)
    }

    /// Ends it: [`Link::message`] then gives the goodbye.
    pub fn close(&mut self) {
        self.tls.send_close_notify();
        // A changed key stays what is said about it.
        if self.standing != Standing::Changed {
            self.standing = Standing::Closed;
        }
    }

    // ---- Asking to be approved ----

    /// Asks to be approved under `name`: the bytes for `RequestPairing`.
    pub fn ask(&mut self, name: &str) -> Result<Vec<u8>, LinkError> {
        if !matches!(self.standing, Standing::Stranger | Standing::Known) {
            return Err(LinkError::NotOpen);
        }
        let channel = self.channel().ok_or(LinkError::NotOpen)?;
        let started = Requester::start(channel, Purpose::Control, name, None, &mut rng()?);
        let (requester, hello) = started?;
        self.asking = Asking::Asked(requester);
        Ok(hello.encode())
    }

    /// Takes the answer to `RequestPairing` at `now` (milliseconds, any
    /// clock that does not go back): the bytes for `RevealPairing`. Show
    /// [`Link::digits`] once that is answered.
    pub fn challenge(&mut self, now: u64, answer: &[u8]) -> Result<Vec<u8>, LinkError> {
        if now.checked_add(CODE_LIFE_MS).is_none() {
            return Err(LinkError::BadTime);
        }
        let Asking::Asked(requester) = std::mem::take(&mut self.asking) else {
            return Err(LinkError::Order);
        };
        let challenge = Challenge::decode(answer);
        let challenge = challenge.map_err(|_| LinkError::Pairing(PairingError::Broken))?;
        let (shown, reveal) = requester.challenge(now, &challenge);
        self.asking = Asking::Shown(shown);
        Ok(reveal.encode())
    }

    /// The six digits to show at `now`; none once they ran out: then take
    /// them off the screen.
    pub fn digits(&self, now: u64) -> Option<String> {
        match &self.asking {
            Asking::Shown(shown) => shown.code(now).map(|code| code.to_string()),
            _ => None,
        }
    }

    /// Takes the answer to `GetPairingDecision` at `now`: the device's name
    /// once it says that it approved, to ask the person about; none while it
    /// waits.
    pub fn decision(&mut self, now: u64, answer: &[u8]) -> Result<Option<String>, LinkError> {
        let Asking::Shown(shown) = &self.asking else {
            return Err(LinkError::Order);
        };
        let decision = Decision::decode(answer);
        let decision = decision.map_err(|_| LinkError::Pairing(PairingError::Broken));
        let decided = decision.and_then(|d| Ok(shown.decision(now, &d)?));
        match decided {
            Ok(None) => Ok(None),
            Ok(Some(pairing)) => {
                let name = pairing.name().to_string();
                self.asking = Asking::Approved(pairing);
                Ok(Some(name))
            }
            Err(e) => {
                self.asking = Asking::No;
                Err(e)
            }
        }
    }

    /// The person says that the other screen said yes: the device's key, to
    /// keep and to give to [`Link::new`] from now on.
    pub fn confirm(&mut self) -> Result<Fingerprint, LinkError> {
        let Asking::Approved(pairing) = std::mem::take(&mut self.asking) else {
            return Err(LinkError::Order);
        };
        let (key, _, _) = pairing.confirm();
        self.known = Some(key);
        // A connection that ended meanwhile stays ended; the key counts.
        if self.standing == Standing::Stranger {
            self.standing = Standing::Known;
        }
        Ok(key)
    }

    /// The person does not say so, or gives up.
    pub fn give_up(&mut self) {
        self.asking = Asking::No;
    }
}

/// Room for one message.
struct Room(Vec<u8>);

impl std::io::Write for Room {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = bytes.len().min(MAX_MESSAGE_BYTES - self.0.len());
        self.0.extend_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyway_control_client::ocp1::{KeepAlive, Response};
    use anyway_trust::DeviceKey;
    use rustls::{ServerConfig, ServerConnection};

    #[derive(Debug)]
    struct AnyClient;
    impl rustls::server::danger::ClientCertVerifier for AnyClient {
        fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
            &[]
        }
        fn verify_client_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: UnixTime,
        ) -> Result<rustls::server::danger::ClientCertVerified, TlsError> {
            Ok(rustls::server::danger::ClientCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, TlsError> {
            Err(TlsError::General("no".into()))
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, TlsError> {
            verify_tls13_signature(m, c, d, &P256)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ECDSA_NISTP256_SHA256]
        }
    }
    /// A device in memory that answers what the test says. It asks for the
    /// page's key, as a real one does.
    fn device(key: &[u8], alpn: &[&[u8]]) -> ServerConnection {
        let own = PrivatePkcs8KeyDer::from(key.to_vec()).into();
        let mut config = ServerConfig::builder_with_details(provider(), Arc::new(NoClock))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_client_cert_verifier(Arc::new(AnyClient))
            .with_single_cert(vec![certificate(key).unwrap().0.into()], own)
            .unwrap();
        config.alpn_protocols = alpn.iter().map(|a| a.to_vec()).collect();
        ServerConnection::new(Arc::new(config)).unwrap()
    }

    /// Carries bytes both ways until neither has any: what came for the page,
    /// and what came for the device.
    fn carry(link: &mut Link, dev: &mut ServerConnection) -> (Result<Vec<u8>, LinkError>, Vec<u8>) {
        let (mut page, mut asked) = (Vec::new(), Vec::new());
        loop {
            let mut moved = false;
            while let Some(m) = link.message() {
                moved = true;
                let mut m = &m[..];
                while !m.is_empty() {
                    dev.read_tls(&mut m).unwrap();
                    let n = dev.process_new_packets().unwrap().plaintext_bytes_to_read();
                    let at = asked.len();
                    asked.resize(at + n, 0);
                    dev.reader().read_exact(&mut asked[at..]).unwrap();
                }
            }
            while dev.wants_write() {
                moved = true;
                let mut out = Vec::new();
                dev.write_tls(&mut out).unwrap();
                match link.receive(&out) {
                    Ok(got) => page.extend(got),
                    Err(e) => return (Err(e), asked),
                }
            }
            if !moved {
                return (Ok(page), asked);
            }
        }
    }

    fn answer(handle: u32, status: u8, chain: &[Rotation]) -> Vec<u8> {
        let chain: Vec<u8> = chain.iter().flat_map(Rotation::encode).collect();
        let (mut buf, mut out) = (Vec::new(), Vec::new());
        let ok = anyway_control_client::model::OcaStatus::OK;
        let mut r = Response::with_params(handle, ok, &(chain,), &mut buf).unwrap();
        r.status = status;
        encode_pdu(&Pdu::Responses(vec![r]), &mut out).unwrap();
        out
    }

    fn alive() -> Vec<u8> {
        let mut out = Vec::new();
        encode_pdu(&Pdu::KeepAlive(KeepAlive::Seconds(1)), &mut out).unwrap();
        out
    }

    fn keys<const N: usize>() -> [DeviceKey; N] {
        std::array::from_fn(|_| DeviceKey::from_pkcs8_der(&new_key().unwrap()).unwrap())
    }

    /// A page that knows `known` meets `now`, which answers in `parts`.
    fn meet(
        known: &DeviceKey,
        now: &DeviceKey,
        parts: &[&[u8]],
    ) -> (Link, Result<Vec<u8>, LinkError>) {
        let mut dev = device(&now.to_pkcs8_der(), &[ALPN]);
        let own = new_key().unwrap();
        let mut link = Link::new(&own, Some(known.fingerprint())).unwrap();
        let (got, asked) = carry(&mut link, &mut dev);
        assert_eq!(got, Ok(Vec::new()));
        // All that a device not yet known hears: the one question.
        let Pdu::Commands { messages, .. } = decode_pdu(&asked).unwrap().pdu else {
            panic!("{asked:?}")
        };
        assert_eq!(messages.len(), 1);
        assert_eq!(
            (messages[0].target, messages[0].method),
            (SECURITY_ONO, GET_KEY_CHANGES)
        );
        assert_eq!(link.standing(), Standing::Opening);
        assert_eq!(link.moved_to(), None);
        assert_eq!(link.send(b"x"), Err(LinkError::NotOpen));
        let mut all = Vec::new();
        for part in parts {
            dev.writer().write_all(part).unwrap();
            match carry(&mut link, &mut dev).0 {
                Ok(got) => all.extend(got),
                Err(e) => return (link, Err(e)),
            }
        }
        (link, Ok(all))
    }

    #[test]
    fn a_key_change_is_followed_however_it_comes() {
        let [old, mid, new] = keys();
        let chain = [Rotation::sign(&old, &mid), Rotation::sign(&mid, &new)];
        let bytes = [alive(), answer(HANDLE, 0, &chain)].concat();
        let single: Vec<&[u8]> = bytes.chunks(1).collect();
        for known in [&old, &mid] {
            let (link, got) = meet(known, &new, &single);
            assert_eq!(got, Ok(Vec::new()));
            assert_eq!(link.standing(), Standing::Known);
            assert_eq!(link.moved_to(), Some(new.fingerprint()));
        }
        // What comes right behind the answer is the page's.
        let behind = [bytes.clone(), alive(), alive()].concat();
        let (link, got) = meet(&old, &new, &[&behind]);
        assert_eq!(got, Ok([alive(), alive()].concat()));
        assert_eq!(link.standing(), Standing::Known);
        // Half of something behind it: nothing is lost in silence.
        let half = [bytes, alive()[..5].to_vec()].concat();
        let (mut link, got) = meet(&old, &new, &[&half]);
        assert_eq!(got, Err(LinkError::NotSecure));
        assert_eq!(link.standing(), Standing::Closed);
        assert_eq!(link.moved_to(), None);
        assert_eq!(link.send(b"x"), Err(LinkError::NotOpen));
    }

    #[test]
    fn a_false_answer_is_a_changed_key() {
        let [old, new, other, last] = keys();
        let good = Rotation::sign(&old, &new);
        let mut bad = answer(HANDLE, 0, std::slice::from_ref(&good));
        let end = bad.len() - 1;
        bad[end] ^= 1;
        let mut long = answer(HANDLE, 0, &[]);
        long[3..7].copy_from_slice(&(MAX_ANSWER_BYTES as u32 * 2).to_be_bytes());
        let mut question = Vec::new();
        let back = Command {
            handle: HANDLE,
            target: 1,
            method: GET_KEY_CHANGES,
            param_count: 0,
            params: &[],
        };
        let back = Pdu::Commands {
            response_required: true,
            messages: vec![back],
        };
        encode_pdu(&back, &mut question).unwrap();
        for (what, answer) in [
            ("no changes", answer(HANDLE, 0, &[])),
            ("refused", answer(HANDLE, 3, std::slice::from_ref(&good))),
            (
                "another's answer",
                answer(HANDLE + 1, 0, std::slice::from_ref(&good)),
            ),
            (
                "not from the known key",
                answer(HANDLE, 0, &[Rotation::sign(&other, &new)]),
            ),
            (
                "not to this key",
                answer(HANDLE, 0, &[Rotation::sign(&old, &other)]),
            ),
            (
                "on past this key",
                answer(HANDLE, 0, &[good.clone(), Rotation::sign(&new, &last)]),
            ),
            (
                "a gap",
                answer(
                    HANDLE,
                    0,
                    &[Rotation::sign(&old, &other), Rotation::sign(&last, &new)],
                ),
            ),
            ("a wrong signature", bad),
            ("too long", long),
            ("a question back", question),
            ("no OCP.1", b"HTTP/1.1 200 OK\r\n\r\n".to_vec()),
        ] {
            let (mut link, got) = meet(&old, &new, &[&answer]);
            assert_eq!(got, Err(LinkError::KeyChanged), "{what}");
            assert_eq!(link.standing(), Standing::Changed, "{what}");
            assert_eq!(link.moved_to(), None, "{what}");
            assert_eq!(link.send(b"x"), Err(LinkError::KeyChanged), "{what}");
            link.close();
            assert_eq!(link.send(b"x"), Err(LinkError::KeyChanged), "{what}");
        }
    }

    #[test]
    fn another_protocol_is_not_secure() {
        for alpn in [&[][..], &[&b"h2"[..]]] {
            let mut dev = device(&new_key().unwrap(), alpn);
            let mut link = Link::new(&new_key().unwrap(), None).unwrap();
            let hello = link.message().unwrap();
            dev.read_tls(&mut &hello[..]).unwrap();
            // It refuses, or goes on without the name: neither will do.
            let _ = dev.process_new_packets();
            let mut out = Vec::new();
            while dev.wants_write() {
                dev.write_tls(&mut out).unwrap();
            }
            assert_eq!(link.receive(&out), Err(LinkError::NotSecure));
            assert_eq!(link.standing(), Standing::Closed);
        }
    }

    /// The device's goodbye closes the link, after what came before it.
    #[test]
    fn a_goodbye_closes_it() {
        let [now] = keys();
        let mut dev = device(&now.to_pkcs8_der(), &[ALPN]);
        let mut link = Link::new(&new_key().unwrap(), None).unwrap();
        carry(&mut link, &mut dev).0.unwrap();
        assert_eq!(link.standing(), Standing::Stranger);
        dev.writer().write_all(b"last").unwrap();
        dev.send_close_notify();
        assert_eq!(carry(&mut link, &mut dev).0, Ok(b"last".to_vec()));
        assert_eq!(link.standing(), Standing::Closed);
        assert_eq!(link.send(b"x"), Err(LinkError::NotOpen));
    }

    struct Rng(u64);
    impl Rng {
        fn n(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// The seeds of a random test: `runs` from `first` on; or those given,
    /// `ANYWAY_TEST_RUNS` from `ANYWAY_TEST_SEED` on (each night's are new ones; a
    /// failure names its seed).
    fn seeds(first: u64, runs: u64) -> std::ops::Range<u64> {
        let given = |name| Some(std::env::var(name).ok()?.parse::<u64>().expect("a number"));
        let first = given("ANYWAY_TEST_SEED").unwrap_or(first);
        first..first + given("ANYWAY_TEST_RUNS").unwrap_or(runs)
    }

    /// Damaged, cut, doubled and reordered bytes from the device's side: no
    /// panic, nothing of the page's to a device not settled, never Known
    /// without its key. `RUNS=60000` for more.
    #[test]
    fn damaged_bytes_never_make_it_known() {
        let runs: u64 = std::env::var("RUNS")
            .ok()
            .and_then(|r| r.parse().ok())
            .unwrap_or(300);
        let [known, other, third] = keys();
        let keyed = [known.to_pkcs8_der(), other.to_pkcs8_der()];
        let own = new_key().unwrap();
        let good = answer(HANDLE, 0, &[Rotation::sign(&known, &other)]);
        let foreign = answer(HANDLE, 0, &[Rotation::sign(&third, &other)]);
        let mut ends = std::collections::BTreeMap::new();
        for seed in seeds(1, runs) {
            let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let right = r.n(2) == 0;
            let moved = !right && r.n(2) == 0;
            let mut dev = device(&keyed[usize::from(!right)], &[ALPN]);
            let mut link = Link::new(&own, Some(known.fingerprint())).unwrap();
            let mut heard = Vec::new();
            let damage = r.n(3) > 0;
            let mut answered = false;
            'run: for _ in 0..12 {
                while let Some(m) = link.message() {
                    assert!(m.len() <= MAX_MESSAGE_BYTES);
                    let mut m = &m[..];
                    while !m.is_empty() {
                        if dev.read_tls(&mut m).unwrap_or(0) == 0 {
                            break;
                        }
                        let Ok(state) = dev.process_new_packets() else {
                            break;
                        };
                        let (n, at) = (state.plaintext_bytes_to_read(), heard.len());
                        heard.resize(at + n, 0);
                        let _ = dev.reader().read_exact(&mut heard[at..]);
                    }
                }
                if !dev.is_handshaking() && !answered && !right {
                    answered = true;
                    let _ = dev.writer().write_all(if moved { &good } else { &foreign });
                }
                let mut out = Vec::new();
                while dev.wants_write() {
                    if dev.write_tls(&mut out).is_err() {
                        break;
                    }
                }
                if damage && !out.is_empty() {
                    for _ in 0..1 + r.n(3) {
                        let at = r.n(out.len() as u64) as usize;
                        match r.n(6) {
                            0 | 1 => out[at] ^= 1 << r.n(8),
                            2 => out.truncate(at),
                            3 => {
                                let tail = out[at..].to_vec();
                                out.extend(tail);
                            }
                            4 => {
                                let junk: Vec<u8> = (0..r.n(40)).map(|_| r.n(256) as u8).collect();
                                out.splice(at..at, junk);
                            }
                            _ => {
                                out.remove(at);
                            }
                        }
                        if out.is_empty() {
                            break;
                        }
                    }
                }
                let mut rest = &out[..];
                while !rest.is_empty() {
                    let n = 1 + r.n(rest.len() as u64) as usize;
                    let got = link.receive(&rest[..n]);
                    rest = &rest[n..];
                    let ok = match link.standing() {
                        Standing::Known => right || moved,
                        Standing::Stranger => false,
                        _ => true,
                    };
                    assert!(ok, "seed {seed}: {:?} with the wrong key", link.standing());
                    let sent = link.send(b"THE PAGE'S OWN");
                    assert_eq!(
                        sent.is_ok(),
                        link.standing() == Standing::Known,
                        "seed {seed}"
                    );
                    if got.is_err() && r.n(2) == 0 {
                        break 'run;
                    }
                }
            }
            if !right && !moved {
                assert!(
                    !heard.windows(14).any(|w| w == b"THE PAGE'S OWN"),
                    "seed {seed}"
                );
            }
            *ends
                .entry(format!(
                    "right key {right}, moved {moved}, damaged {damage}: {:?}",
                    link.standing()
                ))
                .or_insert(0) += 1;
        }
        // Undamaged ones came through, so the runs say something.
        for good in [
            "right key true, moved false, damaged false: Known",
            "right key false, moved true, damaged false: Known",
            "right key false, moved false, damaged false: Changed",
        ] {
            assert!(ends.contains_key(good), "{good}: {ends:#?}");
        }
    }
}
