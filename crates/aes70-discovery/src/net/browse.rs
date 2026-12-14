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

/// How a [`BlockingBrowser`] runs.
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

/// What a [`BlockingBrowser`] reports: the record as it is after the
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
/// The blocking face, on the caller's thread: [`DeviceBrowser`](super::DeviceBrowser)
/// runs one on a thread of its own for async code.
///
/// It holds no queue of its own: [`BlockingBrowser::next`] takes one
/// engine event at a time and returns the change it made, so a slow
/// consumer leaves events waiting in the engine, whose queue is bounded
/// (for [`ParadisoEngine`](super::ParadisoEngine): the driver's
/// `event_capacity` channel, and the browser's bounded, coalescing
/// queue behind it). The table is bounded by [`TableLimits`].
pub struct BlockingBrowser<E: Engine> {
    engine: E,
    browse: E::Browse,
    table: DeviceTable,
    interfaces: Vec<Interface>,
    /// When the interfaces were last listed, by the engine's clock.
    listed_at: Option<Duration>,
    refused: u64,
    /// The engine's error that ended the browse.
    ended: Option<EngineError>,
}

impl<E: Engine> fmt::Debug for BlockingBrowser<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlockingBrowser")
            .field("devices", &self.table.devices().len())
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

impl<E: Engine> BlockingBrowser<E> {
    /// Starts browsing.
    ///
    /// # Errors
    ///
    /// When the engine refuses the browse or has stopped.
    pub fn start(engine: &E, options: BrowseOptions) -> Result<BlockingBrowser<E>, EngineError> {
        let browse = engine.browse(&options.types)?;
        let mut b = BlockingBrowser {
            engine: engine.clone(),
            browse,
            table: DeviceTable::new(options.limits),
            interfaces: Vec::new(),
            listed_at: None,
            refused: 0,
            ended: None,
        };
        b.list_interfaces();
        Ok(b)
    }

    /// The next change to the table, waiting at most `wait` of the
    /// engine's time (any `Duration`, `Duration::MAX` included); `Ok(None)`
    /// when nothing changed meanwhile.
    ///
    /// # Errors
    ///
    /// [`EngineError::Stopped`] once the engine has stopped, at once and
    /// at every later call: never a loop that spins.
    pub fn next(&mut self, wait: Duration) -> Result<Option<DeviceEvent>, EngineError> {
        if let Some(e) = &self.ended {
            return Err(e.clone());
        }
        let deadline = self.engine.now().saturating_add(wait);
        loop {
            let left = deadline.saturating_sub(self.engine.now());
            let event = match self.browse.recv(left) {
                Ok(Some(event)) => event,
                Ok(None) => return Ok(None),
                Err(e) => {
                    self.ended = Some(e.clone());
                    return Err(e);
                }
            };
            if let Some(change) = self.apply(event) {
                return Ok(Some(change));
            }
            if self.engine.now() >= deadline {
                return Ok(None);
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

/// How [`find_blocking`] looks.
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

/// A device found by [`find_blocking`].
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

/// Why [`find_blocking`] did not find a device.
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

/// Finds the device named `instance` (ASCII case aside), blocking the
/// caller's thread (async code: [`find`](super::find)): browses for at
/// most `options.timeout`; once the name is seen, listens
/// `options.settle` longer for other ways and hosts, then chooses.
///
/// # Errors
///
/// [`FindError`]: not found (with the names seen), ambiguous (with every
/// host), the saved host not seen, no usable way, or the engine's error.
pub fn find_blocking<E: Engine>(
    engine: &E,
    instance: &str,
    options: &FindOptions,
) -> Result<Found, FindError> {
    find_unless(engine, instance, options, None)
        .unwrap_or(Err(FindError::Engine(EngineError::Stopped)))
}

/// The longest a find waits in the engine before it asks whether it is
/// still wanted (the engine's time).
pub(crate) const FIND_SLICE: Duration = Duration::from_millis(100);

/// [`find_blocking`], given up (`None`) within [`FIND_SLICE`] of
/// `cancelled` saying so; without it, each wait is as long as it needs.
pub(crate) fn find_unless<E: Engine>(
    engine: &E,
    instance: &str,
    options: &FindOptions,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Option<Result<Found, FindError>> {
    let slice = if cancelled.is_some() {
        FIND_SLICE
    } else {
        Duration::MAX
    };
    let mut browser = match BlockingBrowser::start(engine, options.browse.clone()) {
        Ok(b) => b,
        Err(e) => return Some(Err(FindError::Engine(e))),
    };
    let start = engine.now();
    let end = start.saturating_add(options.timeout);
    let mut until = end;
    loop {
        if cancelled.is_some_and(|c| c()) {
            return None;
        }
        if until == end && browser.table().get(instance).is_some() {
            // Seen: settle (once; `end` is never moved).
            until = engine.now().saturating_add(options.settle).min(end);
        }
        let now = engine.now();
        if now >= until {
            break;
        }
        if let Err(e) = browser.next((until - now).min(slice)) {
            return Some(Err(FindError::Engine(e)));
        }
    }
    Some(choose(browser.table(), instance, options.host.as_deref()))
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
