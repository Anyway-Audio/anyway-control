// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The DNS-SD service types of AES70.

use core::fmt;

/// One of the DNS-SD service types registered for AES70, by what it
/// carries.
///
/// ```
/// use aes70_discovery::Transport;
///
/// assert_eq!(Transport::Tcp.service_type(), "_oca._tcp");
/// assert_eq!(Transport::from_service_type("_OCA._tcp.local."), Ok(Transport::Tcp));
/// assert!(Transport::Tcp.usable());
/// assert!(!Transport::TcpSecure.usable());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Transport {
    /// `_oca._tcp`: OCP.1 over TCP.
    Tcp,
    /// `_ocasec._tcp`: OCP.1 over TLS.
    TcpSecure,
    /// `_oca._udp`: OCP.1 over UDP.
    Udp,
    /// `_ocasec._udp`: OCP.1 over DTLS.
    UdpSecure,
    /// `_ocaws._tcp`: OCP.1 over WebSocket.
    WebSocket,
}

impl Transport {
    /// Every service type, in the order of the table in the IANA
    /// registrations as this project lists them.
    pub const ALL: &'static [Transport] = &[
        Transport::Tcp,
        Transport::TcpSecure,
        Transport::Udp,
        Transport::UdpSecure,
        Transport::WebSocket,
    ];

    /// The service type in its one written form: two labels, lower case,
    /// with no domain and no trailing dot.
    ///
    /// ```
    /// use aes70_discovery::Transport;
    ///
    /// assert_eq!(Transport::WebSocket.service_type(), "_ocaws._tcp");
    /// ```
    pub const fn service_type(self) -> &'static str {
        match self {
            Transport::Tcp => "_oca._tcp",
            Transport::TcpSecure => "_ocasec._tcp",
            Transport::Udp => "_oca._udp",
            Transport::UdpSecure => "_ocasec._udp",
            Transport::WebSocket => "_ocaws._tcp",
        }
    }

    /// Reads a service type as it may be seen on the wire: in any ASCII
    /// case, with or without the domain `local`, with or without the
    /// trailing dot. A type that is not AES70's, a subtype, or an empty
    /// label anywhere (`_oca._tcp..`, `_oca._tcp.local..`) is
    /// [`ServiceTypeError::Unknown`]; one of AES70's types in a domain
    /// other than `local` is [`ServiceTypeError::Domain`].
    ///
    /// ```
    /// use aes70_discovery::{ServiceTypeError, Transport};
    ///
    /// for s in ["_oca._tcp", "_oca._tcp.", "_OCA._TCP.local", "_oca._tcp.LOCAL."] {
    ///     assert_eq!(Transport::from_service_type(s), Ok(Transport::Tcp));
    /// }
    /// assert_eq!(Transport::from_service_type("_http._tcp"), Err(ServiceTypeError::Unknown));
    /// assert_eq!(
    ///     Transport::from_service_type("_oca._tcp.example.com."),
    ///     Err(ServiceTypeError::Domain)
    /// );
    /// ```
    pub fn from_service_type(s: &str) -> Result<Transport, ServiceTypeError> {
        let s = s.strip_suffix('.').unwrap_or(s);
        let mut labels = s.split('.');
        let (Some(service), Some(proto)) = (labels.next(), labels.next()) else {
            return Err(ServiceTypeError::Unknown);
        };
        if s.split('.').any(str::is_empty) {
            return Err(ServiceTypeError::Unknown);
        }
        let transport = Transport::ALL
            .iter()
            .copied()
            .find(|t| {
                let (ts, tp) = t.service_type().split_once('.').unwrap_or_default();
                service.eq_ignore_ascii_case(ts) && proto.eq_ignore_ascii_case(tp)
            })
            .ok_or(ServiceTypeError::Unknown)?;
        match (labels.next(), labels.next()) {
            (None, _) => Ok(transport),
            (Some(domain), None) if domain.eq_ignore_ascii_case("local") => Ok(transport),
            _ => Err(ServiceTypeError::Domain),
        }
    }

    /// Whether this crate's picker may choose this way to connect: TCP
    /// and WebSocket, which `aes70-net` can open. Not the secure types
    /// (this project has no TLS yet) and not UDP (no UDP yet).
    pub const fn usable(self) -> bool {
        matches!(self, Transport::Tcp | Transport::WebSocket)
    }
}

impl fmt::Display for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.service_type())
    }
}

/// Why a service type string was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServiceTypeError {
    /// Not one of AES70's service types (or not a service type at all).
    Unknown,
    /// One of AES70's service types, in a domain other than `local`.
    Domain,
}

impl fmt::Display for ServiceTypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ServiceTypeError::Unknown => "not an AES70 service type",
            ServiceTypeError::Domain => "an AES70 service type outside the domain local",
        })
    }
}

impl core::error::Error for ServiceTypeError {}
