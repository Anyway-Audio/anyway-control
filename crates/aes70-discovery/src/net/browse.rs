// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Browsing for devices, finding one by name, and a connector that finds
//! it again at each attempt.

use std::fmt;
use std::string::String;
use std::time::Duration;
use std::vec::Vec;

use super::engine::{Engine, EngineBrowse, EngineError, EngineEvent, Interface, Resolved};
use crate::{
    Candidate, Change, DeviceRecord, DeviceTable, HostChoice, NoWay, PickError, Seen, TableLimits,
    Transport,
};

/// How often, at most, the browser lists the interfaces again to learn
/// whether one it has not seen is a loopback interface.
const INTERFACE_REFRESH: Duration = Duration::from_secs(1);

/// How a [`DeviceBrowser`] runs.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct BrowseOptions {
    /// The service types browsed. Default: all of [`Transport::ALL`], so
    /// that a device offering only types this crate cannot use is still
    /// listed, and [`PickError::NoWay`] can say what it offered.
    pub types: Vec<Transport>,
    /// The bounds of the device table. Default [`TableLimits::default`].
    pub limits: TableLimits,
}

impl Default for BrowseOptions {
    fn default() -> BrowseOptions {
        BrowseOptions {
            types: Transport::ALL.to_vec(),
            limits: TableLimits::default(),
        }
    }
}

/// What a [`DeviceBrowser`] reports: the record as it is after the
/// change.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceEvent {
    /// A device not held before.
    Found(DeviceRecord),
    /// A device held changed: a way added, changed or lost.
    Updated(DeviceRecord),
    /// A device's last way was lost (a goodbye, or its records expired),
    /// and the device with it.
    Lost {
        /// Its instance name.
        instance: String,
    },
}

/// A browse for AES70 devices: the engine's services merged into a
/// bounded [`DeviceTable`], one [`DeviceRecord`] per instance name.
///
/// It holds no queue of its own: [`DeviceBrowser::next`] takes one
/// engine event at a time and returns the change it made, so a slow
/// consumer leaves events waiting in the engine, whose queue is bounded
/// (for [`ParadisoEngine`](super::ParadisoEngine): the driver's
/// `event_capacity` channel, and the browser's bounded, coalescing
/// queue behind it). The table is bounded by [`TableLimits`].
pub struct DeviceBrowser<E: Engine> {
    engine: E,
    browse: E::Browse,
    table: DeviceTable,
    interfaces: Vec<Interface>,
    /// When the interfaces were last listed, by the engine's clock.
    listed_at: Option<Duration>,
    refused: u64,
}

impl<E: Engine> fmt::Debug for DeviceBrowser<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceBrowser")
            .field("devices", &self.table.devices().len())
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

impl<E: Engine> DeviceBrowser<E> {
    /// Starts browsing.
    ///
    /// # Errors
    ///
    /// When the engine refuses the browse or has stopped.
    pub fn start(engine: &E, options: BrowseOptions) -> Result<DeviceBrowser<E>, EngineError> {
        let browse = engine.browse(&options.types)?;
        let mut b = DeviceBrowser {
            engine: engine.clone(),
            browse,
            table: DeviceTable::new(options.limits),
            interfaces: Vec::new(),
            listed_at: None,
            refused: 0,
        };
        b.list_interfaces();
        Ok(b)
    }

    /// The next change to the table, waiting at most `wait` of the
    /// engine's time; `None` when nothing changed meanwhile.
    pub fn next(&mut self, wait: Duration) -> Option<DeviceEvent> {
        let deadline = self.engine.now().saturating_add(wait);
        loop {
            let left = deadline.saturating_sub(self.engine.now());
            let event = self.browse.recv(left)?;
            if let Some(change) = self.apply(event) {
                return Some(change);
            }
            if self.engine.now() >= deadline {
                return None;
            }
        }
    }

    /// The devices found so far.
    pub fn table(&self) -> &DeviceTable {
        &self.table
    }

    /// Services the table refused (a bad name, host or port, an
    /// unknown type, or the table full), since the browse started.
    pub fn refused(&self) -> u64 {
        self.refused
    }

    fn apply(&mut self, event: EngineEvent) -> Option<DeviceEvent> {
        match event {
            EngineEvent::Found(r) | EngineEvent::Updated(r) => {
                let loopback = self.is_loopback(r.interface);
                match self.table.seen(&seen(&r, loopback)) {
                    Ok(Change::Added) => self.record(&r.instance).map(DeviceEvent::Found),
                    Ok(Change::Updated) => self.record(&r.instance).map(DeviceEvent::Updated),
                    Ok(_) => None,
                    Err(_) => {
                        self.refused = self.refused.saturating_add(1);
                        None
                    }
                }
            }
            EngineEvent::Lost {
                service_type,
                instance,
                interface,
            } => match self.table.lost(&service_type, &instance, interface) {
                Ok(Change::Removed) => Some(DeviceEvent::Lost { instance }),
                Ok(Change::Updated) => self.record(&instance).map(DeviceEvent::Updated),
                _ => None,
            },
        }
    }

    fn record(&self, instance: &str) -> Option<DeviceRecord> {
        self.table.get(instance).cloned()
    }

    /// Whether interface `index` is a loopback interface, listing the
    /// interfaces again (at most once per [`INTERFACE_REFRESH`]) when it
    /// is not known. Not known: not loopback, so loopback addresses are
    /// dropped.
    fn is_loopback(&mut self, index: u32) -> bool {
        if let Some(i) = self.interfaces.iter().find(|i| i.index == index) {
            return i.loopback;
        }
        let due = self
            .listed_at
            .is_none_or(|t| self.engine.now().saturating_sub(t) >= INTERFACE_REFRESH);
        if due {
            self.list_interfaces();
        }
        self.interfaces
            .iter()
            .find(|i| i.index == index)
            .is_some_and(|i| i.loopback)
    }

    fn list_interfaces(&mut self) {
        self.listed_at = Some(self.engine.now());
        if let Ok(list) = self.engine.interfaces() {
            self.interfaces = list;
        }
    }
}

fn seen(r: &Resolved, loopback: bool) -> Seen<'_> {
    Seen::new(&r.service_type, &r.instance, r.interface, &r.host, r.port)
        .with_addresses(&r.addresses)
        .with_txt(&r.txt)
        .with_loopback_interface(loopback)
}

/// How [`find`] looks.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FindOptions {
    /// The longest it looks (default 3 s).
    pub timeout: Duration,
    /// Once the name is seen, how much longer it listens for other ways
    /// and other hosts claiming it before it chooses (default 250 ms:
    /// answers shared by several responders are sent 20 to 120 ms after
    /// the question, RFC 6762 §6). Provisional.
    pub settle: Duration,
    /// Only the ways naming this host ([`DeviceRecord::pick_host`]), as
    /// saved from an earlier find; `None`: any, but more than one host
    /// is [`FindError::Ambiguous`].
    pub host: Option<String>,
    /// The browse's options.
    pub browse: BrowseOptions,
}

impl Default for FindOptions {
    fn default() -> FindOptions {
        FindOptions {
            timeout: Duration::from_secs(3),
            settle: Duration::from_millis(250),
            host: None,
            browse: BrowseOptions::default(),
        }
    }
}

/// A device found by [`find`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Found {
    /// Its record, as it was when chosen.
    pub record: DeviceRecord,
    /// The way chosen ([`DeviceRecord::pick`], or `pick_host`).
    pub candidate: Candidate,
    /// The host of that way, to save for the next find
    /// ([`FindOptions::host`]).
    pub host: String,
}

/// Why [`find`] did not find a device.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FindError {
    /// No device of that name was seen; the names that were, for the
    /// user to choose from (at most the table's `max_devices`).
    NotFound {
        /// The instance names seen.
        seen: Vec<String>,
    },
    /// More than one host claims the name: each, with its ways.
    Ambiguous(Vec<HostChoice>),
    /// The saved host ([`FindOptions::host`]) was not among those
    /// claiming the name: they are listed, and none is chosen.
    HostNotSeen {
        /// The saved host.
        host: String,
        /// The hosts seen claiming the name.
        seen: Vec<String>,
    },
    /// The device was seen with no way this crate can use: secure or
    /// UDP types only, no address, or a WebSocket path that is not a path
    /// ([`NoWay::bad_path`]: such a way is never connected to at the
    /// root).
    NoWay(NoWay),
    /// The engine refused or has stopped.
    Engine(EngineError),
}

impl fmt::Display for FindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FindError::NotFound { seen } => {
                f.write_str("no device of that name was found")?;
                if !seen.is_empty() {
                    f.write_str("; found:")?;
                    for (i, s) in seen.iter().enumerate() {
                        let sep = if i == 0 { " " } else { ", " };
                        write!(f, "{sep}{s}")?;
                    }
                }
                Ok(())
            }
            FindError::Ambiguous(hosts) => {
                fmt::Display::fmt(&PickError::Ambiguous(hosts.clone()), f)
            }
            FindError::HostNotSeen { host, seen } => {
                write!(f, "the name is no longer claimed by {host}; claimed by:")?;
                for s in seen {
                    write!(f, " {s}")?;
                }
                Ok(())
            }
            FindError::NoWay(n) => fmt::Display::fmt(&PickError::NoWay(n.clone()), f),
            FindError::Engine(e) => fmt::Display::fmt(e, f),
        }
    }
}

impl std::error::Error for FindError {}

/// Finds the device named `instance` (ASCII case aside): browses for at
/// most `options.timeout`; once the name is seen, listens
/// `options.settle` longer for other ways and hosts, then chooses.
///
/// # Errors
///
/// [`FindError`]: not found (with the names seen), ambiguous (with every
/// host), the saved host not seen, no usable way, or the engine's error.
pub fn find<E: Engine>(
    engine: &E,
    instance: &str,
    options: &FindOptions,
) -> Result<Found, FindError> {
    let mut browser =
        DeviceBrowser::start(engine, options.browse.clone()).map_err(FindError::Engine)?;
    let start = engine.now();
    let end = start.saturating_add(options.timeout);
    let mut until = end;
    loop {
        if until == end && browser.table().get(instance).is_some() {
            until = engine.now().saturating_add(options.settle).min(end);
        }
        let now = engine.now();
        if now >= until {
            break;
        }
        browser.next(until - now);
    }
    choose(browser.table(), instance, options.host.as_deref())
}

fn choose(table: &DeviceTable, instance: &str, host: Option<&str>) -> Result<Found, FindError> {
    let Some(record) = table.get(instance) else {
        return Err(FindError::NotFound {
            seen: table
                .devices()
                .iter()
                .map(|d| String::from(d.instance()))
                .collect(),
        });
    };
    let picked = match host {
        Some(h) => {
            if !record.hosts().iter().any(|s| same_host(s, h)) {
                return Err(FindError::HostNotSeen {
                    host: String::from(h),
                    seen: record.hosts().into_iter().map(String::from).collect(),
                });
            }
            record.pick_host(h)
        }
        None => record.pick(),
    };
    let candidate = match picked {
        Ok(c) => c,
        Err(PickError::Ambiguous(hosts)) => return Err(FindError::Ambiguous(hosts)),
        Err(PickError::NoWay(n)) => return Err(FindError::NoWay(n)),
    };
    let host = record
        .ways()
        .iter()
        .find(|w| w.transport() == candidate.transport && w.interface() == candidate.interface)
        .map(|w| String::from(w.host()))
        .unwrap_or_default();
    Ok(Found {
        record: record.clone(),
        candidate,
        host,
    })
}

/// As the table compares hosts: ASCII case aside, one trailing dot
/// aside.
fn same_host(a: &str, b: &str) -> bool {
    let a = a.strip_suffix('.').unwrap_or(a);
    let b = b.strip_suffix('.').unwrap_or(b);
    a.eq_ignore_ascii_case(b)
}

/// Finds a device by name again at each attempt to connect: nothing is
/// cached between attempts, so a device that moved to another address
/// is followed. With a saved host ([`Connector::with_host`]) only that
/// host's ways are taken ([`DeviceRecord::pick_host`]), so another host
/// that comes to claim the name is not connected to.
///
/// [`Connector::resolve`] blocks for up to the find's timeout (on the
/// engine's clock): from async code, run it with
/// `tokio::task::spawn_blocking`, as `aes70_net::controller::mirror`
/// asks of blocking work in its connect closure.
#[derive(Clone, Debug)]
pub struct Connector<E: Engine> {
    engine: E,
    instance: String,
    options: FindOptions,
}

impl<E: Engine> Connector<E> {
    /// A connector for the device named `instance`, with the find's
    /// default options.
    pub fn new(engine: &E, instance: &str) -> Connector<E> {
        Connector {
            engine: engine.clone(),
            instance: String::from(instance),
            options: FindOptions::default(),
        }
    }

    /// The device found before: its name and its host saved.
    pub fn from_found(engine: &E, found: &Found) -> Connector<E> {
        Connector::new(engine, found.record.instance()).with_host(&found.host)
    }

    /// Only the ways of this host.
    pub fn with_host(mut self, host: &str) -> Connector<E> {
        self.options.host = Some(String::from(host));
        self
    }

    /// With these find options (the host among them).
    pub fn with_options(mut self, options: FindOptions) -> Connector<E> {
        self.options = options;
        self
    }

    /// The instance name looked for.
    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// The saved host, if any.
    pub fn host(&self) -> Option<&str> {
        self.options.host.as_deref()
    }

    /// Finds the device now, with a browse of its own, and returns the
    /// way to connect.
    ///
    /// # Errors
    ///
    /// As [`find`].
    pub fn resolve(&self) -> Result<Candidate, FindError> {
        find(&self.engine, &self.instance, &self.options).map(|f| f.candidate)
    }
}
