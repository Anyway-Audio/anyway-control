// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The real engine: a thin adapter over `anyway_dns::driver::Mdns`.

use std::io;
use std::net::Ipv4Addr;
use std::string::{String, ToString};
use std::time::{Duration, Instant};
use std::vec::Vec;

use anyway_dns::browser::{BrowseEvent, ServiceInfo};
use anyway_dns::driver::{list_interfaces, BrowseHandle, Mdns, MdnsConfig, Registration};
use anyway_dns::responder::ServiceSpec;
use anyway_dns::sd::{IfIndex, ServiceType};

use super::engine::{
    Engine, EngineBrowse, EngineError, EngineEvent, EngineRegistration, Interface, Resolved,
    ServiceAd,
};
use crate::Transport;

/// The mDNS engine of `anyway-dns`: one driver thread and one socket
/// (port 5353, beside the system's responder; see that crate's README),
/// its responder and its browses. Cloning shares the driver; it stops
/// with the last clone, its registrations and its browses.
///
/// **Dropping the last handle blocks** the thread that drops it while the
/// driver sends its goodbyes and joins its thread: about 300 ms measured
/// by anyway-dns, at most `anyway_dns::driver::SHUTDOWN_LIMIT`
/// (1.5 s). The async types of this module ([`Announcement`](super::Announcement),
/// [`DeviceBrowser`](super::DeviceBrowser), [`Connector`](super::Connector),
/// [`find`](super::find)) hold their clones on threads of their own, so
/// that drop never lands on a runtime thread; in async code, drop your own
/// last clone off the runtime too (`tokio::task::spawn_blocking`).
#[derive(Clone, Debug)]
pub struct AnywayEngine {
    mdns: Mdns,
    origin: Instant,
}

impl AnywayEngine {
    /// Starts a driver with `config` (`MdnsConfig::default()`: every
    /// IPv4 interface that is up and can multicast, without loopback).
    ///
    /// # Errors
    ///
    /// As `Mdns::start`: the socket cannot be opened or bound, or the
    /// configuration cannot work.
    pub fn start(config: MdnsConfig) -> io::Result<AnywayEngine> {
        Mdns::start(config).map(AnywayEngine::new)
    }

    /// Wraps a driver already started (shared with other users of it, a
    /// RAVENNA browse say).
    pub fn new(mdns: Mdns) -> AnywayEngine {
        AnywayEngine {
            mdns,
            origin: Instant::now(),
        }
    }

    /// The driver.
    pub fn mdns(&self) -> &Mdns {
        &self.mdns
    }
}

fn refused(e: impl ToString) -> EngineError {
    EngineError::Refused(e.to_string())
}

fn driver_error(e: anyway_dns::driver::MdnsError) -> EngineError {
    match e {
        anyway_dns::driver::MdnsError::Stopped => EngineError::Stopped,
        other => refused(other),
    }
}

fn service_type(t: Transport) -> Result<ServiceType, EngineError> {
    ServiceType::new(t.service_type(), "local").map_err(refused)
}

impl Engine for AnywayEngine {
    type Registration = AnywayRegistration;
    type Browse = AnywayBrowse;

    /// The interfaces the driver uses now, with the loopback flag from
    /// the system's list (else an address in 127.0.0.0/8).
    fn interfaces(&self) -> Result<Vec<Interface>, EngineError> {
        let used = self.mdns.stats().map_err(driver_error)?.interfaces;
        let listed = list_interfaces().unwrap_or_default();
        Ok(used
            .into_iter()
            .map(|(index, addresses)| {
                let loopback = listed.iter().find(|i| i.index == index).map_or_else(
                    || addresses.iter().any(Ipv4Addr::is_loopback),
                    |i| i.loopback,
                );
                Interface::new(index.0, addresses).with_loopback(loopback)
            })
            .collect())
    }

    fn register(&self, ad: ServiceAd) -> Result<AnywayRegistration, EngineError> {
        // The instance is one label, as it is: ServiceSpec takes free text
        // and the responder makes it one label (Name::instance), so a dot
        // or a backslash in it is never read as a separator or an escape.
        let mut spec = ServiceSpec::new(ad.instance, service_type(ad.transport)?, ad.port);
        spec.txt = anyway_dns::Txt::new(&ad.txt).map_err(refused)?;
        spec.interfaces = ad
            .interfaces
            .map(|list| list.into_iter().map(IfIndex).collect());
        let registration = self.mdns.register(spec).map_err(driver_error)?;
        Ok(AnywayRegistration(registration))
    }

    fn browse(&self, types: &[Transport]) -> Result<AnywayBrowse, EngineError> {
        let types = types
            .iter()
            .map(|&t| service_type(t))
            .collect::<Result<Vec<_>, _>>()?;
        let handle = self.mdns.browse(types).map_err(driver_error)?;
        Ok(AnywayBrowse {
            handle,
            mdns: self.mdns.clone(),
        })
    }

    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    /// Asks the driver (one round trip to its thread): stopped once
    /// `Mdns::stats` says so.
    fn check(&self) -> Result<(), EngineError> {
        match self.mdns.stats() {
            Err(anyway_dns::driver::MdnsError::Stopped) => Err(EngineError::Stopped),
            _ => Ok(()),
        }
    }
}

/// A service registered with [`AnywayEngine`]; dropped, its goodbye
/// goes out.
#[derive(Debug)]
pub struct AnywayRegistration(Registration);

impl EngineRegistration for AnywayRegistration {
    fn instance(&self) -> String {
        // The events are not needed: the driver keeps the name and the
        // live flag current. Emptied so they do not sit in the channel.
        while self.0.next_event().is_some() {}
        self.0.instance()
    }

    fn is_live(&self) -> bool {
        self.0.is_live()
    }

    /// Through `Registration::update`: both records announced again, no
    /// probe and no goodbye (RFC 6762 §8.4).
    fn update_txt(&mut self, txt: Vec<Vec<u8>>) -> Result<bool, EngineError> {
        let txt = anyway_dns::Txt::new(&txt).map_err(refused)?;
        self.0.update(Some(txt), None).map_err(driver_error)?;
        Ok(true)
    }

    // No `wake_on_change`: anyway-dns 0.1.0-beta.2 hands a
    // registration's events to a channel of its own, which only a thread
    // blocked on it would hear, and none can also wait for the
    // announcement's commands. The announcement looks for itself
    // (`ANNOUNCE_TICK` while probing, `IDLE_TICK` after).
}

/// A browse of [`AnywayEngine`]; dropped, it stops.
#[derive(Debug)]
pub struct AnywayBrowse {
    handle: BrowseHandle,
    /// To tell a closed channel from a wait that ran out.
    mdns: Mdns,
}

impl EngineBrowse for AnywayBrowse {
    fn recv(&mut self, wait: Duration) -> Result<Option<EngineEvent>, EngineError> {
        let end = deadline(Instant::now(), wait);
        loop {
            let now = Instant::now();
            if now >= end {
                return Ok(None);
            }
            match self.handle.recv_timeout(end - now) {
                Some(event) => {
                    if let Some(e) = convert(event) {
                        return Ok(Some(e));
                    }
                }
                // `recv_timeout` says `None` both when the wait is over
                // and, at once, when the driver has gone (its channel
                // closed). Back before the end: ask the driver.
                None if Instant::now() < end => {
                    if self.mdns.stats().is_err() {
                        return Err(EngineError::Stopped);
                    }
                    // Not seen to happen; never a spin if it does.
                    let left = end.saturating_duration_since(Instant::now());
                    std::thread::sleep(left.min(Duration::from_millis(10)));
                }
                None => return Ok(None),
            }
        }
    }
}

/// The longest one wait lasts: `Instant` cannot hold every `Duration`
/// past now, so a longer wait (`Duration::MAX`, say) ends after this one,
/// as `EngineBrowse::recv` allows.
const LONGEST_WAIT: Duration = Duration::from_secs(24 * 3600);

/// `now + wait`, never past what `Instant` holds: [`LONGEST_WAIT`] at
/// most, and less if even that does not fit.
fn deadline(now: Instant, wait: Duration) -> Instant {
    let mut wait = wait.min(LONGEST_WAIT);
    loop {
        if let Some(end) = now.checked_add(wait) {
            return end;
        }
        wait /= 2;
    }
}

/// The instance's label as text, unescaped (`ServiceInfo::instance`),
/// and the service type and host as names displayed (with `\.` and
/// `\\` escapes where a label holds them).
fn resolved(info: ServiceInfo) -> Resolved {
    Resolved::new(
        info.service.service().to_string(),
        info.instance,
        info.interface.0,
        info.host.to_string(),
        info.port,
    )
    .with_addresses(info.addresses)
    .with_txt(info.txt.strings().map(<[u8]>::to_vec).collect())
}

fn convert(event: BrowseEvent) -> Option<EngineEvent> {
    match event {
        BrowseEvent::Found(info) => Some(EngineEvent::Found(resolved(info))),
        BrowseEvent::Updated(info) => Some(EngineEvent::Updated(resolved(info))),
        BrowseEvent::Lost {
            instance,
            service,
            interface,
            ..
        } => Some(EngineEvent::Lost {
            service_type: service.service().to_string(),
            instance,
            interface: interface.0,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use anyway_dns::Name;

    use super::*;

    /// An instance name with a dot and a backslash stays one label: the
    /// responder builds the name as `Name::instance` does, and shows it
    /// escaped.
    #[test]
    fn instance_dots_and_backslashes_stay_one_label() {
        let parent = service_type(Transport::Tcp).unwrap();
        let name = Name::instance("Rack 1.2 \\ A", parent.instance_parent()).unwrap();
        assert_eq!(name.first_label(), Some(&b"Rack 1.2 \\ A"[..]));
        assert_eq!(name.label_count(), 4);
        assert_eq!(name.to_string(), "Rack 1\\.2 \\\\ A._oca._tcp.local");
    }

    #[test]
    fn a_wait_of_any_length_is_a_deadline() {
        let now = Instant::now();
        assert_eq!(
            deadline(now, Duration::from_millis(5)),
            now + Duration::from_millis(5)
        );
        assert_eq!(deadline(now, Duration::MAX), now + LONGEST_WAIT);
        assert_eq!(deadline(now, Duration::ZERO), now);
    }

    #[test]
    fn every_transport_is_a_service_type() {
        for &t in Transport::ALL {
            let s = service_type(t).unwrap();
            assert_eq!(s.service().to_string(), t.service_type());
        }
    }
}
