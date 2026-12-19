// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Announcing a device: one DNS-SD service per listener.

use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::string::String;
use std::time::Duration;
use std::vec::Vec;

use super::engine::{Engine, EngineError, EngineRegistration, Interface, ServiceAd, Wake};
use crate::{
    instance_name, numbered_instance, AnywayKeyError, AnywayKeys, PathError, Transport, Txt,
};

/// How many numbers past the current one [`Announcer::poll`] tries
/// when matching a name the engine chose to this crate's rule.
const RENAME_LOOKAHEAD: u32 = 64;

/// RFC 6762 §8.4: no more than ten updates of a record a minute.
pub const MAX_UPDATES_PER_MINUTE: usize = 10;

/// The minute of [`MAX_UPDATES_PER_MINUTE`].
const UPDATE_WINDOW: Duration = Duration::from_secs(60);

/// One listener of a device, as bound: what it speaks, its address and
/// port (with the port the system chose), and for WebSocket its path.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Listener {
    /// [`Transport::Tcp`] or [`Transport::WebSocket`]; any other is
    /// skipped ([`SkipReason::Unsupported`]).
    pub transport: Transport,
    /// The bound address: a specific IPv4 address (announced on its
    /// interface only) or 0.0.0.0 (on every interface the engine uses).
    pub addr: SocketAddr,
    /// For WebSocket, the path (`None` or `/` for the root).
    pub path: Option<String>,
}

impl Listener {
    /// An OCP.1-over-TCP listener.
    pub fn tcp(addr: SocketAddr) -> Listener {
        Listener {
            transport: Transport::Tcp,
            addr,
            path: None,
        }
    }

    /// An OCP.1-over-WebSocket listener at `path` (`None` for the root).
    pub fn websocket(addr: SocketAddr, path: Option<&str>) -> Listener {
        Listener {
            transport: Transport::WebSocket,
            addr,
            path: path.map(String::from),
        }
    }
}

/// Why a listener is not announced.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkipReason {
    /// An IPv6 address: IPv4 only this round.
    NotIpv4,
    /// Port 0: not bound yet.
    PortZero,
    /// A service type this crate does not announce (only TCP and
    /// WebSocket).
    Unsupported(Transport),
    /// The path cannot go in the TXT record ([`Txt::for_service`]).
    BadPath(PathError),
    /// Bound to an address that is on no interface the engine uses (or
    /// the interfaces could not be listed).
    NoInterface,
    /// Another listener of the same service type is announced under the
    /// device's name, on another port (or path): one instance name of a
    /// type carries one port. The port kept is given.
    OnePortPerType {
        /// The port announced for that type.
        kept: u16,
    },
    /// The Anyway keys do not fit the record of this listener
    /// ([`Txt::with_anyway`]).
    BadKeys(AnywayKeyError),
    /// The engine refused the registration.
    Refused(EngineError),
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkipReason::NotIpv4 => f.write_str("not IPv4 (IPv4 only for now)"),
            SkipReason::PortZero => f.write_str("port 0"),
            SkipReason::Unsupported(t) => write!(f, "{t} is not announced"),
            SkipReason::BadPath(e) => write!(f, "{e}"),
            SkipReason::BadKeys(e) => write!(f, "{e}"),
            SkipReason::NoInterface => {
                f.write_str("bound to an address on no interface the engine uses")
            }
            SkipReason::OnePortPerType { kept } => write!(
                f,
                "another listener of the same type is announced (port {kept})"
            ),
            SkipReason::Refused(e) => write!(f, "{e}"),
        }
    }
}

/// A listener not announced, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Skipped {
    /// The listener.
    pub listener: Listener,
    /// Why.
    pub reason: SkipReason,
}

/// One service announced, as [`Announcer::services`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AnnouncedService {
    /// The service type.
    pub transport: Transport,
    /// The port.
    pub port: u16,
    /// The interfaces it is published on; `None` for every one the
    /// engine uses.
    pub interfaces: Option<Vec<u32>>,
    /// The instance name the engine claims for it now.
    pub instance: String,
    /// Whether the engine has it announced (probing done).
    pub live: bool,
}

/// A rename after a conflict, as [`Announcer::poll`] reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Renamed {
    /// The instance name given up.
    pub from: String,
    /// The instance name now announced.
    pub to: String,
}

/// One service planned from one or more listeners.
#[derive(Clone, Debug)]
struct Plan {
    transport: Transport,
    port: u16,
    txt: Vec<Vec<u8>>,
    interfaces: Option<Vec<u32>>,
    /// The listeners it stands for.
    listeners: Vec<Listener>,
}

/// The blocking, caller-driven core of [`Announcement`](super::Announcement): a device
/// announced, one DNS-SD service per listener (listeners of the same
/// type and port merged into one, published on their interfaces
/// together). Dropped, every service is withdrawn (goodbye).
///
/// Nothing drives it: the caller must call [`Announcer::poll`] for the
/// services to stay under one name after a conflict. [`Announcement`](super::Announcement)
/// owns one on a thread of its own and does that itself; use this type
/// only where that thread is not wanted (and in tests).
///
/// The instance name is [`instance_name`] of the device name and the
/// model name; after a conflict it is [`numbered_instance`] of that
/// name, counting, and the device name is not changed. Every service of
/// the device goes under the same name: when one is renamed,
/// [`Announcer::poll`] moves the others to it.
pub struct Announcer<E: Engine> {
    engine: E,
    device_name: String,
    model_name: String,
    /// `instance_name(device_name, model_name)`.
    base: String,
    /// The number of the name now announced (1: the base itself).
    attempt: u32,
    plans: Vec<Plan>,
    /// The Anyway keys added to every service's TXT record.
    anyway: Option<AnywayKeys>,
    /// Keys given and not yet sent (the rate limit): the latest.
    wanted: Option<Option<AnywayKeys>>,
    /// When (by the engine's clock) the TXT updates of the last minute
    /// were sent.
    updates: VecDeque<Duration>,
    registrations: Vec<Option<E::Registration>>,
    skipped: Vec<Skipped>,
    /// Given to every registration ([`EngineRegistration::wake_on_change`]).
    wake: Option<Wake>,
    /// Every registration so far took the wake.
    woken: bool,
}

impl<E: Engine> fmt::Debug for Announcer<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Announcer")
            .field("device_name", &self.device_name)
            .field("instance", &self.instance())
            .field("skipped", &self.skipped)
            .finish_non_exhaustive()
    }
}

impl<E: Engine> Announcer<E> {
    /// Announces a device named `device_name` (else `model_name`) with
    /// these listeners. A listener that cannot be announced is skipped,
    /// with the reason ([`Announcer::skipped`]); none is an error.
    ///
    /// A listener bound to a specific address is published on the
    /// interface holding that address only, one bound to 0.0.0.0 on every
    /// interface the engine uses. The interfaces are read once, here and
    /// at each rename; an address that moves to another interface later
    /// is not followed.
    pub fn start(
        engine: &E,
        device_name: &str,
        model_name: &str,
        listeners: &[Listener],
    ) -> Announcer<E> {
        Announcer::start_waking(engine, device_name, model_name, listeners, None, None)
    }

    /// As [`Announcer::start`], with the Anyway keys (A.2 of the device
    /// core) added to every service's TXT record after `txtvers`,
    /// `protovers` and `path`: see [`Txt::with_anyway`]. `None` is
    /// [`Announcer::start`]. A listener whose record cannot take them is
    /// skipped ([`SkipReason::BadKeys`]).
    ///
    /// # Errors
    ///
    /// [`AnywayKeyError::Fw`], from [`AnywayKeys::validate`]: nothing is
    /// announced.
    pub fn start_with(
        engine: &E,
        device_name: &str,
        model_name: &str,
        listeners: &[Listener],
        anyway: Option<&AnywayKeys>,
    ) -> Result<Announcer<E>, AnywayKeyError> {
        if let Some(k) = anyway {
            k.validate()?;
        }
        Ok(Announcer::start_waking(
            engine,
            device_name,
            model_name,
            listeners,
            anyway.cloned(),
            None,
        ))
    }

    /// The Anyway keys announced now.
    pub fn anyway(&self) -> Option<&AnywayKeys> {
        self.anyway.as_ref()
    }

    /// Whether keys given to [`Announcer::set_anyway`] wait for the rate
    /// limit.
    pub fn anyway_pending(&self) -> bool {
        self.wanted.is_some()
    }

    /// Changes the Anyway keys (`None` takes them off). Every service's
    /// record is updated **in place** ([`EngineRegistration::update_txt`]):
    /// no goodbye, no probe, so browsers keep the device and its name. An
    /// engine that cannot gets the service registered again, which is a
    /// goodbye.
    ///
    /// RFC 6762 §8.4 asks for at most [`MAX_UPDATES_PER_MINUTE`] updates a
    /// minute. Past that the keys wait, and the latest given wins: nothing
    /// is sent now, [`Announcer::poll`] sends them once the limit allows
    /// ([`Announcer::anyway_pending`]), and keys that equal the announced
    /// ones cancel the wait.
    ///
    /// Returns whether an update went out now.
    ///
    /// # Errors
    ///
    /// [`AnywayKeyError::Fw`], [`AnywayKeyError::Version`],
    /// [`AnywayKeyError::TooLong`] or [`AnywayKeyError::BadPath`]: nothing
    /// is changed.
    pub fn set_anyway(&mut self, anyway: Option<&AnywayKeys>) -> Result<bool, AnywayKeyError> {
        let current = self.wanted.as_ref().unwrap_or(&self.anyway);
        if current.as_ref() == anyway {
            return Ok(false);
        }
        if let Some(k) = anyway {
            k.validate()?;
        }
        // Every service's record, built before anything changes.
        for p in &self.plans {
            let path = p.listeners.first().and_then(|l| l.path.as_deref());
            service_txt(p.transport, path, anyway)?;
        }
        if self.anyway.as_ref() == anyway {
            self.wanted = None;
            return Ok(false);
        }
        self.wanted = Some(anyway.cloned());
        Ok(self.flush_anyway())
    }

    /// Sends the keys waiting, if the limit allows. Whether it did.
    fn flush_anyway(&mut self) -> bool {
        let Some(wanted) = self.wanted.clone() else {
            return false;
        };
        let now = self.engine.now();
        while self
            .updates
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= UPDATE_WINDOW)
        {
            self.updates.pop_front();
        }
        if self.updates.len() >= MAX_UPDATES_PER_MINUTE {
            return false;
        }
        self.wanted = None;
        self.anyway = wanted;
        self.updates.push_back(now);
        for i in 0..self.plans.len() {
            let p = &self.plans[i];
            let path = p.listeners.first().and_then(|l| l.path.as_deref());
            // Built and checked by set_anyway: the plan's path and the
            // keys have not changed since.
            let Ok(txt) = service_txt(p.transport, path, self.anyway.as_ref()) else {
                continue;
            };
            self.plans[i].txt = txt.clone();
            let updated = self.registrations[i]
                .as_mut()
                .is_some_and(|r| r.update_txt(txt).unwrap_or(false));
            if !updated {
                self.registrations[i] = None;
                self.register(i);
            }
        }
        self.drop_refused();
        true
    }

    /// As [`Announcer::start`], every registration asked to call `wake`
    /// on a change.
    pub(crate) fn start_waking(
        engine: &E,
        device_name: &str,
        model_name: &str,
        listeners: &[Listener],
        anyway: Option<AnywayKeys>,
        wake: Option<Wake>,
    ) -> Announcer<E> {
        let (plans, skipped) = plan(engine, listeners, anyway.as_ref());
        let base = instance_name(device_name, model_name);
        let mut a = Announcer {
            engine: engine.clone(),
            device_name: String::from(device_name),
            model_name: String::from(model_name),
            base,
            attempt: 1,
            registrations: plans.iter().map(|_| None).collect(),
            plans,
            anyway,
            wanted: None,
            updates: VecDeque::new(),
            skipped,
            woken: wake.is_some(),
            wake,
        };
        for i in 0..a.plans.len() {
            a.register(i);
        }
        a.drop_refused();
        a
    }

    /// Whether every registration took the wake given: the engine calls
    /// it on every change, and the owner need not look for itself.
    pub(crate) fn woken(&self) -> bool {
        self.woken
    }

    /// Whether the services are settled: every one live under the
    /// instance name (or none announced).
    pub(crate) fn settled(&self) -> bool {
        self.registrations.iter().all(Option::is_none) || self.is_live()
    }

    /// The model name, as last given.
    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// The device name, as last given (not changed by a rename).
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// The instance name announced now: [`instance_name`] of the device
    /// name, or after conflicts [`numbered_instance`] of it.
    pub fn instance(&self) -> String {
        numbered_instance(&self.base, self.attempt)
    }

    /// The services announced, in the order of the listeners.
    pub fn services(&self) -> Vec<AnnouncedService> {
        self.plans
            .iter()
            .zip(&self.registrations)
            .filter_map(|(p, r)| {
                let r = r.as_ref()?;
                Some(AnnouncedService {
                    transport: p.transport,
                    port: p.port,
                    interfaces: p.interfaces.clone(),
                    instance: r.instance(),
                    live: r.is_live(),
                })
            })
            .collect()
    }

    /// The listeners not announced, and why.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// Whether every service announced is live (probing done) under
    /// [`Announcer::instance`]. False when none is announced.
    pub fn is_live(&self) -> bool {
        let want = self.instance();
        let mut any = false;
        for r in self.registrations.iter().flatten() {
            any = true;
            if !r.is_live() || !r.instance().eq_ignore_ascii_case(&want) {
                return false;
            }
        }
        any
    }

    /// Follows a change of the device name: when the instance name it
    /// gives differs, every service is withdrawn (goodbye) and announced
    /// again under the new name, numbering from the start. Returns
    /// whether the services were announced again.
    pub fn set_device_name(&mut self, device_name: &str) -> bool {
        let model = self.model_name.clone();
        self.set_names(device_name, &model)
    }

    /// As [`Announcer::set_device_name`], the model name (the fallback
    /// when the device name is unusable) changed too.
    pub fn set_names(&mut self, device_name: &str, model_name: &str) -> bool {
        self.device_name = String::from(device_name);
        self.model_name = String::from(model_name);
        let base = instance_name(device_name, model_name);
        if base == self.base {
            return false;
        }
        self.base = base;
        self.attempt = 1;
        self.reregister_all();
        true
    }

    /// Looks at the names the engine claims now. When the engine renamed
    /// a service after a conflict, the device's name moves to the next
    /// number by [`numbered_instance`] (the engine's own choice where it
    /// is that, else the next number), and every service not under it is
    /// withdrawn and announced again under it. The device name is not
    /// changed. Call it now and then (every second or so).
    pub fn poll(&mut self) -> Option<Renamed> {
        self.flush_anyway();
        let want = self.instance();
        let mut next = self.attempt;
        for r in self.registrations.iter().flatten() {
            let now = r.instance();
            if now.eq_ignore_ascii_case(&want) {
                continue;
            }
            let found = (self.attempt.saturating_add(1)
                ..=self.attempt.saturating_add(RENAME_LOOKAHEAD))
                .find(|&n| numbered_instance(&self.base, n).eq_ignore_ascii_case(&now));
            next = next.max(found.unwrap_or(self.attempt.saturating_add(1)));
        }
        if next == self.attempt {
            return None;
        }
        self.attempt = next;
        let to = self.instance();
        for i in 0..self.plans.len() {
            let wrong = self.registrations[i]
                .as_ref()
                .is_some_and(|r| !r.instance().eq_ignore_ascii_case(&to));
            if wrong {
                self.registrations[i] = None;
                self.register(i);
            }
        }
        self.drop_refused();
        Some(Renamed { from: want, to })
    }

    fn reregister_all(&mut self) {
        for r in &mut self.registrations {
            *r = None;
        }
        for i in 0..self.plans.len() {
            self.register(i);
        }
        self.drop_refused();
    }

    /// Registers plan `i` under the current name; a refusal is kept as
    /// a skip for [`Announcer::drop_refused`].
    fn register(&mut self, i: usize) {
        let p = &self.plans[i];
        let ad = ServiceAd {
            instance: self.instance(),
            transport: p.transport,
            port: p.port,
            txt: p.txt.clone(),
            interfaces: p.interfaces.clone(),
        };
        match self.engine.register(ad) {
            Ok(mut r) => {
                if let Some(wake) = &self.wake {
                    self.woken &= r.wake_on_change(wake.clone());
                }
                self.registrations[i] = Some(r);
            }
            Err(e) => {
                let skipped = p.listeners.iter().map(|l| Skipped {
                    listener: l.clone(),
                    reason: SkipReason::Refused(e.clone()),
                });
                self.skipped.extend(skipped);
                self.registrations[i] = None;
            }
        }
    }

    /// Forgets the plans whose registration was refused.
    fn drop_refused(&mut self) {
        let mut i = 0;
        while i < self.plans.len() {
            if self.registrations[i].is_none() {
                self.plans.remove(i);
                self.registrations.remove(i);
            } else {
                i += 1;
            }
        }
    }
}

/// The TXT strings of a service: [`Txt::for_service`], then the Anyway keys.
fn service_txt(
    transport: Transport,
    path: Option<&str>,
    anyway: Option<&AnywayKeys>,
) -> Result<Vec<Vec<u8>>, AnywayKeyError> {
    let txt = Txt::for_service(transport, path).map_err(AnywayKeyError::BadPath)?;
    let txt = match anyway {
        Some(k) => txt.with_anyway(k)?,
        None => txt,
    };
    Ok(txt.to_strings())
}

/// The services to register for `listeners`, and the listeners skipped.
fn plan<E: Engine>(
    engine: &E,
    listeners: &[Listener],
    anyway: Option<&AnywayKeys>,
) -> (Vec<Plan>, Vec<Skipped>) {
    let mut plans: Vec<Plan> = Vec::new();
    let mut skipped = Vec::new();
    // Read only when a listener is bound to a specific address.
    let mut interfaces: Option<Option<Vec<Interface>>> = None;
    for l in listeners {
        let skip = |reason| Skipped {
            listener: l.clone(),
            reason,
        };
        let SocketAddr::V4(v4) = l.addr else {
            skipped.push(skip(SkipReason::NotIpv4));
            continue;
        };
        if v4.port() == 0 {
            skipped.push(skip(SkipReason::PortZero));
            continue;
        }
        if !matches!(l.transport, Transport::Tcp | Transport::WebSocket) {
            skipped.push(skip(SkipReason::Unsupported(l.transport)));
            continue;
        }
        let txt = match service_txt(l.transport, l.path.as_deref(), anyway) {
            Ok(t) => t,
            Err(AnywayKeyError::BadPath(e)) => {
                skipped.push(skip(SkipReason::BadPath(e)));
                continue;
            }
            Err(e) => {
                skipped.push(skip(SkipReason::BadKeys(e)));
                continue;
            }
        };
        let on = if v4.ip().is_unspecified() {
            None
        } else {
            let listed = interfaces.get_or_insert_with(|| engine.interfaces().ok());
            let index = listed
                .iter()
                .flatten()
                .find(|i| i.addresses.contains(v4.ip()))
                .map(|i| i.index);
            match index {
                Some(index) => Some(index),
                None => {
                    skipped.push(skip(SkipReason::NoInterface));
                    continue;
                }
            }
        };
        match plans.iter_mut().find(|p| p.transport == l.transport) {
            Some(p) if p.port == v4.port() && p.txt == txt => {
                // The same service on one more interface.
                p.listeners.push(l.clone());
                match (&mut p.interfaces, on) {
                    (Some(list), Some(index)) => {
                        if !list.contains(&index) {
                            list.push(index);
                            list.sort_unstable();
                        }
                    }
                    (all, _) => *all = None,
                }
            }
            // ENGINE LIMIT (anyway-dns 0.1.0-beta.2): one registration
            // per instance name and type, whatever the interfaces. When it
            // allows the same name and type on interface sets that do not
            // overlap, a listener here whose interfaces are disjoint from
            // `p`'s gets a plan of its own instead of this skip (overlapping
            // ones stay skipped: one SRV per name on an interface).
            Some(p) => skipped.push(skip(SkipReason::OnePortPerType { kept: p.port })),
            None => plans.push(Plan {
                transport: l.transport,
                port: v4.port(),
                txt,
                interfaces: on.map(|i| std::vec![i]),
                listeners: std::vec![l.clone()],
            }),
        }
    }
    (plans, skipped)
}
