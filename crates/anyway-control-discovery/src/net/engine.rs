// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the network side needs of an mDNS engine, as a small trait: the
//! real one is [`AnywayEngine`](super::AnywayEngine); tests use a
//! simulated one, with no sockets and simulated time.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
use std::string::String;
use std::sync::Arc;
use std::time::Duration;
use std::vec::Vec;

use crate::Transport;

/// An interface the engine uses, as it numbers them.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Interface {
    /// Its index, the same for the same interface every time.
    pub index: u32,
    /// Its IPv4 addresses.
    pub addresses: Vec<Ipv4Addr>,
    /// A loopback interface (the system's flag, else an address in
    /// 127.0.0.0/8).
    pub loopback: bool,
}

impl Interface {
    /// An interface that is not loopback.
    pub fn new(index: u32, addresses: Vec<Ipv4Addr>) -> Interface {
        Interface {
            index,
            addresses,
            loopback: false,
        }
    }

    /// The same, marked loopback or not.
    pub fn with_loopback(self, loopback: bool) -> Interface {
        Interface { loopback, ..self }
    }
}

/// One DNS-SD service to register.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServiceAd {
    /// The instance name, free text of 1 to 63 bytes: one DNS label,
    /// dots and backslashes included as they are (the engine must not
    /// read them as label separators or escapes).
    pub instance: String,
    /// The service type.
    pub transport: Transport,
    /// The port.
    pub port: u16,
    /// The TXT record's strings, in order, each without its length byte.
    pub txt: Vec<Vec<u8>>,
    /// The interfaces to publish on, by [`Interface::index`]; `None` for
    /// every interface the engine uses.
    pub interfaces: Option<Vec<u32>>,
}

/// A service instance resolved by a browse: what [`crate::Seen`] is made
/// of.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resolved {
    /// The service type, as on the wire (`_oca._tcp`).
    pub service_type: String,
    /// The instance name, the first label as text, unescaped.
    pub instance: String,
    /// The interface it was seen on.
    pub interface: u32,
    /// The SRV record's target host.
    pub host: String,
    /// The SRV record's port.
    pub port: u16,
    /// The host's addresses on that interface.
    pub addresses: Vec<IpAddr>,
    /// The TXT record's strings, in order.
    pub txt: Vec<Vec<u8>>,
}

impl Resolved {
    /// A service with no addresses and an empty TXT record.
    pub fn new(
        service_type: impl Into<String>,
        instance: impl Into<String>,
        interface: u32,
        host: impl Into<String>,
        port: u16,
    ) -> Resolved {
        Resolved {
            service_type: service_type.into(),
            instance: instance.into(),
            interface,
            host: host.into(),
            port,
            addresses: Vec::new(),
            txt: Vec::new(),
        }
    }

    /// With these addresses.
    pub fn with_addresses(self, addresses: Vec<IpAddr>) -> Resolved {
        Resolved { addresses, ..self }
    }

    /// With these TXT strings.
    pub fn with_txt(self, txt: Vec<Vec<u8>>) -> Resolved {
        Resolved { txt, ..self }
    }
}

/// What a browse reports.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineEvent {
    /// An instance can be reached on an interface.
    Found(Resolved),
    /// Something of an instance found changed.
    Updated(Resolved),
    /// An instance can no longer be reached on an interface: a goodbye,
    /// its records expired, or the interface went.
    Lost {
        /// The service type, as on the wire.
        service_type: String,
        /// The instance name, unescaped.
        instance: String,
        /// The interface.
        interface: u32,
    },
}

/// Called by an engine when a registration's name or live state has
/// changed, or the engine has stopped ([`EngineRegistration::wake_on_change`]).
/// It must not block, and may be called from any thread.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Why an engine call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineError {
    /// The engine has stopped.
    Stopped,
    /// The engine refused the call; the text says why.
    Refused(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Stopped => f.write_str("the mDNS engine has stopped"),
            EngineError::Refused(why) => write!(f, "the mDNS engine refused: {why}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// An mDNS engine: registers services and browses. Cloning shares it.
///
/// Time is the engine's own ([`Engine::now`]): real for
/// [`AnywayEngine`](super::AnywayEngine), simulated in a test
/// engine, so that the waits of [`find`](super::find) and
/// [`DeviceBrowser::next`](super::DeviceBrowser::next) are simulated too.
pub trait Engine: Clone + Send + Sync + 'static {
    /// A registered service; dropping it withdraws the service (its
    /// goodbye goes out).
    type Registration: EngineRegistration;
    /// A running browse; dropping it stops it.
    type Browse: EngineBrowse;

    /// The interfaces the engine uses now.
    ///
    /// # Errors
    ///
    /// When they cannot be listed, or the engine has stopped.
    fn interfaces(&self) -> Result<Vec<Interface>, EngineError>;

    /// Registers a service: probed, then announced; renamed by the engine
    /// on a conflict ([`EngineRegistration::instance`] says the name it
    /// now claims).
    ///
    /// # Errors
    ///
    /// When the engine refuses it (an instance name of the same type
    /// already registered here, a TXT record too long, too many) or has
    /// stopped.
    fn register(&self, ad: ServiceAd) -> Result<Self::Registration, EngineError>;

    /// Starts browsing for these service types on every interface used.
    ///
    /// # Errors
    ///
    /// When the engine refuses (too many browses) or has stopped.
    fn browse(&self, types: &[Transport]) -> Result<Self::Browse, EngineError>;

    /// The engine's monotonic time, from an origin of its own.
    fn now(&self) -> Duration;

    /// Whether the engine still runs.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] once it has stopped. The default says it
    /// runs.
    fn check(&self) -> Result<(), EngineError> {
        Ok(())
    }
}

/// A service registered with an [`Engine`]. Dropped, it is withdrawn.
pub trait EngineRegistration: Send {
    /// The instance name it claims now: the one registered, or the one a
    /// conflict renamed it to.
    fn instance(&self) -> String;
    /// Whether it has finished probing and is announced under
    /// [`EngineRegistration::instance`].
    fn is_live(&self) -> bool;

    /// Changes the TXT record in place, announced again with no goodbye
    /// and no new probe (RFC 6762 §8.4), so that browsers see the
    /// service change and never go. Returns whether it did: the default
    /// does not (false), and the caller then registers the service again
    /// (a goodbye and a probe). An engine that does it owes RFC 6762
    /// §8.4's limit of ten a minute to nobody: the [`Announcer`](super::Announcer)
    /// keeps it.
    ///
    /// # Errors
    ///
    /// When the engine refuses the record (too long) or has stopped; the
    /// caller then registers the service again.
    fn update_txt(&mut self, txt: Vec<Vec<u8>>) -> Result<bool, EngineError> {
        let _ = txt;
        Ok(false)
    }

    /// Asks the engine to call `wake` whenever this registration's name
    /// or live state changes, and when the engine stops, for as long as
    /// the registration lives. Returns whether it will; the default does
    /// not (false), and the caller then looks for itself, now and then.
    fn wake_on_change(&mut self, wake: Wake) -> bool {
        let _ = wake;
        false
    }
}

/// A browse started by [`Engine::browse`]. Dropped, it stops.
pub trait EngineBrowse: Send {
    /// The next event, waiting at most `wait` of the engine's time (an
    /// engine may return `Ok(None)` sooner, but must not spin: it waits
    /// unless an event or the engine's end comes first). `Ok(None)` when
    /// none came.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] once the engine has stopped: for good,
    /// every later call too.
    fn recv(&mut self, wait: Duration) -> Result<Option<EngineEvent>, EngineError>;
}
