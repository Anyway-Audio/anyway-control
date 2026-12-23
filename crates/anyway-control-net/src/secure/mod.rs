// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Approved controllers only (feature `secure`): the secure transport, the
//! pairing and the rules of who may change a device, on `anyway-trust`'s
//! keys, digits and store.
//!
//! **Off by default.** A server without a [`Security`] is as it was; one
//! with a new [`Security`] is in [`Mode::Open`]: everyone who can reach it
//! controls it, as before, and controllers can already be approved. Only what
//! acts on every controller at once (silencing the device, locking a manager
//! or the root block) is an approved admin's alone already then. The
//! owner turns it on with [`Security::set_mode`], from the machine itself.
//!
//! The transport is TLS 1.3 only, both ends showing a self-signed
//! certificate on their P-256 key; the key's fingerprint is what is
//! trusted, never the certificate's names, dates or issuer. No session is
//! resumed: every connection proves both keys. It has its own port and is
//! not AES70's TLS session type (AES70-3-2024 8.4.3.2, a pre-shared key),
//! so it is never announced as `_ocasec._tcp`.
//!
//! What it stops and what it does not: `docs/design/secure-control.md`.

pub use anyway_trust as trust;
use anyway_trust::{Channel, DeviceKey, Fingerprint, PublicKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls13_signature, CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
#[cfg(feature = "controller")]
use rustls::ClientConfig;
#[cfg(feature = "device")]
use rustls::ServerConfig;
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use std::fmt;
use std::io;
use std::sync::Arc;

#[cfg(feature = "device")]
mod book;
#[cfg(feature = "controller")]
pub mod controller;
#[cfg(feature = "device")]
mod folder;
#[cfg(feature = "device")]
mod handshake;
pub mod object;
#[cfg(feature = "device")]
mod state;

#[cfg(feature = "device")]
pub use book::{Book, DeviceLock, Mode, Role, Settings, Terms};
#[cfg(feature = "device")]
pub use folder::Folder;
#[cfg(all(feature = "device", feature = "fuzzing", feature = "web"))]
#[doc(hidden)]
pub use handshake::fuzz_ws;
#[cfg(feature = "device")]
pub(crate) use handshake::{Handshakes, Way};
#[cfg(feature = "device")]
pub use state::{ChangeError, Event, Keeper, Memory, Opened, Security};

/// The protocol inside the TLS session (ALPN): OCP.1, version 1 of this
/// transport.
pub const ALPN: &[u8] = b"anyway-ocp1/1";

/// The exporter label of the pairing (RFC 8446 7.5).
const EXPORTER: &[u8] = b"EXPORTER-anyway-pairing-v1";

/// Whether a WebSocket's `Origin` is a page this machine served to itself:
/// `localhost` or a loopback address, by plain HTTP.
#[cfg(all(feature = "device", feature = "web"))]
pub(crate) fn is_own_page(origin: &str) -> bool {
    let Some(at) = origin.strip_prefix("http://") else {
        return false;
    };
    let (host, port) = match at.strip_prefix("[::1]") {
        Some(rest) => ("[::1]", rest),
        None => at.split_at(at.find(':').unwrap_or(at.len())),
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| p.parse::<u16>().is_ok());
    let v4 = |h: &str| {
        h.parse::<std::net::Ipv4Addr>()
            .is_ok_and(|a| a.is_loopback())
    };
    port_ok && (host == "[::1]" || host.eq_ignore_ascii_case("localhost") || v4(host))
}

/// The system's random numbers. Panics when the system has none, as a key
/// or a nonce made without them would be worthless.
pub(crate) fn rng() -> trust::rand_core::UnwrapErr<getrandom::SysRng> {
    trust::rand_core::UnwrapErr(getrandom::SysRng)
}

/// This end's key and the certificate that shows it.
pub struct Identity {
    fingerprint: Fingerprint,
    certificate: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identity({})", self.fingerprint.short())
    }
}

fn other(e: impl fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Identity {
    /// The identity of `key`, with a new certificate. The certificate says
    /// nothing about this device: strangers see it.
    pub fn new(key: &DeviceKey) -> io::Result<Identity> {
        let der = PrivatePkcs8KeyDer::from(key.to_pkcs8_der().to_vec());
        let pair =
            rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&der, &rcgen::PKCS_ECDSA_P256_SHA256)
                .map_err(other)?;
        let mut params = rcgen::CertificateParams::new(Vec::new()).map_err(other)?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "anyway");
        let certificate = params.self_signed(&pair).map_err(other)?.into();
        Ok(Identity {
            fingerprint: key.fingerprint(),
            certificate,
            key: der,
        })
    }

    /// The key's fingerprint.
    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    #[cfg(feature = "device")]
    pub(crate) fn server(&self) -> io::Result<Arc<ServerConfig>> {
        let mut config = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(other)?
            .with_client_cert_verifier(Arc::new(AnyKey))
            .with_single_cert(vec![self.certificate.clone()], self.key.clone_key().into())
            .map_err(other)?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        // Nothing is resumed: a removed controller has nothing to come
        // back with.
        config.send_tls13_tickets = 0;
        config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        config.max_early_data_size = 0;
        Ok(Arc::new(config))
    }

    #[cfg(feature = "controller")]
    pub(crate) fn client(&self) -> io::Result<Arc<ClientConfig>> {
        let mut config = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(other)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyKey))
            .with_client_auth_cert(vec![self.certificate.clone()], self.key.clone_key().into())
            .map_err(other)?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        config.enable_sni = false;
        config.resumption = rustls::client::Resumption::disabled();
        Ok(Arc::new(config))
    }
}

/// Bytes that are wiped when dropped (a key file's).
#[cfg(feature = "device")]
fn trust_zeroizing(bytes: Vec<u8>) -> trust::Zeroizing<Vec<u8>> {
    trust::Zeroizing::new(bytes)
}

/// ring, as ruled for the first version. rustls marks its default provider
/// deprecated for having no post-quantum key exchange: that would matter to
/// someone who records traffic now to read it in years, not to who may
/// change a device. Weigh it again before keys for audio cross this
/// channel (docs/design/secure-control.md, "Open points").
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The key a certificate shows: P-256 or nothing.
fn key_of(certificate: &CertificateDer<'_>) -> Result<Fingerprint, Error> {
    let bad = || Error::InvalidCertificate(CertificateError::BadEncoding);
    let certificate = webpki::EndEntityCert::try_from(certificate).map_err(|_| bad())?;
    PublicKey::from_spki_der(&certificate.subject_public_key_info())
        .map(|k| k.fingerprint())
        .map_err(|_| bad())
}

/// Takes any certificate on a P-256 key and has the other end prove it
/// holds the key. Whether that key is trusted is decided above, where an
/// unknown one may still ask to pair. The chain, names and dates of the
/// certificate are not looked at: they carry nothing.
#[derive(Debug)]
struct AnyKey;

impl AnyKey {
    fn schemes() -> WebPkiSupportedAlgorithms {
        provider().signature_verification_algorithms
    }

    fn look(certificate: &CertificateDer<'_>, more: &[CertificateDer<'_>]) -> Result<(), Error> {
        if !more.is_empty() {
            return Err(Error::InvalidCertificate(CertificateError::BadEncoding));
        }
        key_of(certificate).map(|_| ())
    }

    fn proved(
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if signature.scheme != SignatureScheme::ECDSA_NISTP256_SHA256 {
            return Err(Error::InvalidCertificate(CertificateError::BadSignature));
        }
        verify_tls13_signature(message, certificate, signature, &AnyKey::schemes())
    }
}

/// TLS 1.2 is never offered, so its signatures are never asked about.
fn no_tls12() -> Error {
    Error::General("TLS 1.3 only".into())
}

impl ClientCertVerifier for AnyKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        AnyKey::look(end_entity, intermediates).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(no_tls12())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        AnyKey::proved(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

impl ServerCertVerifier for AnyKey {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        AnyKey::look(end_entity, intermediates).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(no_tls12())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        AnyKey::proved(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

/// What a finished handshake proved: the keys and the exporter, as the
/// pairing takes them. `None` when the other end did not speak
/// [`ALPN`] or showed no key.
fn channel<D>(own: Fingerprint, tls: &rustls::ConnectionCommon<D>) -> Option<Channel> {
    if tls.alpn_protocol() != Some(ALPN) {
        return None;
    }
    let [certificate] = tls.peer_certificates()? else {
        return None;
    };
    let exporter = tls.export_keying_material([0; 32], EXPORTER, None).ok()?;
    Some(Channel::new(own, key_of(certificate).ok()?, exporter))
}

#[cfg(all(test, feature = "device", feature = "web"))]
mod tests {
    use super::is_own_page;

    #[test]
    fn own_pages() {
        for own in [
            "http://localhost",
            "http://LocalHost:8080",
            "http://127.0.0.1:8080",
            "http://127.1.2.3",
            "http://[::1]:80",
        ] {
            assert!(is_own_page(own), "{own}");
        }
        for not in [
            "null",
            "",
            "https://localhost",
            "http://localhost.evil.example:8080",
            "http://evil.example",
            "http://127.0.0.1.evil.example",
            "http://192.0.2.7:8080",
            "http://localhost:x",
            "http://localhost@evil.example",
            "http://[::1]evil.example",
        ] {
            assert!(!is_own_page(not), "{not}");
        }
    }
}
