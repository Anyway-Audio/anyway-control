// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! One record per device found, across its service types and interfaces,
//! and the choice of the way to connect.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::net::IpAddr;

use crate::{ServiceTypeError, Transport, Txt, MAX_INSTANCE_LEN};

/// A service instance as a browser resolved it: the plain records a
/// DNS-SD browser hands over, with no DNS types in them.
///
/// ```
/// use std::net::{IpAddr, Ipv4Addr};
/// use aes70_discovery::Seen;
///
/// let addresses = [IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))];
/// let txt = [b"txtvers=1".to_vec(), b"protovers=1".to_vec()];
/// let seen = Seen::new("_oca._tcp.local.", "Stage Left Amp", 1, "amp.local.", 65000)
///     .with_addresses(&addresses)
///     .with_txt(&txt);
/// assert_eq!(seen.port, 65000);
/// assert!(!seen.loopback_interface);
/// ```
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Seen<'a> {
    /// The service type, as on the wire (see
    /// [`Transport::from_service_type`]).
    pub service_type: &'a str,
    /// The instance name, the first label of the service instance name,
    /// unescaped.
    pub instance: &'a str,
    /// The interface it was seen on, as the browser numbers them.
    pub interface: u32,
    /// The SRV record's target host.
    pub host: &'a str,
    /// The SRV record's port.
    pub port: u16,
    /// The host's addresses on that interface, as received; may be empty
    /// while they are not known. Only some are kept: see
    /// [`Way::addresses`].
    pub addresses: &'a [IpAddr],
    /// The TXT record's strings, in order.
    pub txt: &'a [Vec<u8>],
    /// The interface is a loopback interface, so loopback addresses
    /// (127.0.0.0/8) are kept; on any other interface they are dropped.
    /// Default false.
    pub loopback_interface: bool,
}

impl<'a> Seen<'a> {
    /// A service with no addresses and an empty TXT record yet, not on a
    /// loopback interface.
    pub fn new(
        service_type: &'a str,
        instance: &'a str,
        interface: u32,
        host: &'a str,
        port: u16,
    ) -> Seen<'a> {
        Seen {
            service_type,
            instance,
            interface,
            host,
            port,
            addresses: &[],
            txt: &[],
            loopback_interface: false,
        }
    }

    /// With these addresses.
    pub fn with_addresses(self, addresses: &'a [IpAddr]) -> Seen<'a> {
        Seen { addresses, ..self }
    }

    /// With this TXT record.
    pub fn with_txt(self, txt: &'a [Vec<u8>]) -> Seen<'a> {
        Seen { txt, ..self }
    }

    /// Whether the interface is a loopback interface (see
    /// [`Seen::loopback_interface`]).
    pub fn with_loopback_interface(self, loopback_interface: bool) -> Seen<'a> {
        Seen {
            loopback_interface,
            ..self
        }
    }
}

/// The bounds of a [`DeviceTable`], so that what peers send cannot grow
/// it without end.
///
/// ```
/// use aes70_discovery::TableLimits;
///
/// let mut limits = TableLimits::default();
/// limits.max_devices = 16;
/// assert_eq!(limits.max_ways, 16);
/// assert_eq!(limits.max_txt_bytes, 1300);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableLimits {
    /// The most devices held (default 256); a new one past it is refused
    /// with [`SeenError::Full`].
    pub max_devices: usize,
    /// The most ways held per device (default 16: the four service types
    /// on three interfaces, and one to spare); a new one past it is
    /// refused with [`SeenError::Full`].
    pub max_ways: usize,
    /// The most addresses kept per way (default 8), the first in the
    /// order of [`DeviceRecord::candidates`]; the rest are dropped.
    pub max_addresses: usize,
    /// The most bytes of TXT record kept per way, counted as on the wire
    /// (each string and its length byte). Default 1300: about what fits in
    /// one packet with the other records, and RFC 6763 §6.2 advises
    /// records far smaller. The first string that does not fit, and every
    /// one after it, is dropped and counted in [`Txt::dropped`].
    pub max_txt_bytes: usize,
}

impl Default for TableLimits {
    fn default() -> TableLimits {
        TableLimits {
            max_devices: 256,
            max_ways: 16,
            max_addresses: 8,
            max_txt_bytes: 1300,
        }
    }
}

/// What [`DeviceTable::seen`] or [`DeviceTable::lost`] did to the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    /// A device not held before is now held.
    Added,
    /// A device held is changed: a way added, changed or removed.
    Updated,
    /// A device's last way went, and the device with it.
    Removed,
    /// Nothing changed.
    Unchanged,
}

/// Why [`DeviceTable::seen`] refused a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SeenError {
    /// The service type is refused.
    ServiceType(ServiceTypeError),
    /// The instance name is empty, longer than [`MAX_INSTANCE_LEN`] bytes,
    /// or holds a control character.
    Instance,
    /// The host is empty, longer than 255 bytes, or holds a control
    /// character.
    Host,
    /// The port is 0.
    Port,
    /// The table holds [`TableLimits::max_devices`] devices, or the device
    /// [`TableLimits::max_ways`] ways.
    Full,
}

impl fmt::Display for SeenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeenError::ServiceType(e) => fmt::Display::fmt(e, f),
            SeenError::Instance => f.write_str("not a usable instance name"),
            SeenError::Host => f.write_str("not a usable host name"),
            SeenError::Port => f.write_str("port 0"),
            SeenError::Full => f.write_str("the device table is full"),
        }
    }
}

impl core::error::Error for SeenError {}

/// One way of reaching a device: one service type on one interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    transport: Transport,
    interface: u32,
    host: String,
    port: u16,
    addresses: Vec<IpAddr>,
    dropped_addresses: usize,
    txt: Txt,
}

impl Way {
    /// The service type.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// The interface it was seen on.
    pub fn interface(&self) -> u32 {
        self.interface
    }

    /// The SRV target host, as received.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The addresses that can be connected to, in the order of
    /// [`DeviceRecord::candidates`], none twice, at most
    /// [`TableLimits::max_addresses`]. Only IPv4 this round, and of IPv4
    /// none that names no peer on the link: 0.0.0.0/8, 240.0.0.0/4 (with
    /// the broadcast address), multicast, and loopback (127.0.0.0/8)
    /// unless [`Seen::loopback_interface`]. A peer could otherwise point a
    /// controller at its own machine.
    pub fn addresses(&self) -> &[IpAddr] {
        &self.addresses
    }

    /// How many received addresses were dropped by the rules of
    /// [`Way::addresses`] (IPv6 included); repeats and those past
    /// [`TableLimits::max_addresses`] are not counted.
    pub fn dropped_addresses(&self) -> usize {
        self.dropped_addresses
    }

    /// The TXT record, as read by [`Txt::parse`] within
    /// [`TableLimits::max_txt_bytes`].
    pub fn txt(&self) -> &Txt {
        &self.txt
    }
}

/// A device found: one instance name, and every way of reaching it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRecord {
    instance: String,
    ways: Vec<Way>,
}

/// A way to connect to a device: one address and port of one way.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Candidate {
    /// The service type, [`Transport::Tcp`] or [`Transport::WebSocket`].
    pub transport: Transport,
    /// The interface it was seen on.
    pub interface: u32,
    /// The address (IPv4 this round).
    pub address: IpAddr,
    /// The port.
    pub port: u16,
    /// For [`Transport::WebSocket`], the path (`/` at the root); `None`
    /// for TCP.
    pub path: Option<String>,
}

/// Why [`DeviceRecord::pick`] (or `pick_on`, `pick_host`) did not choose.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PickError {
    /// No way this crate can use.
    NoWay(NoWay),
    /// The ways name more than one host (see [`DeviceRecord::hosts`]):
    /// each, in that order, with its interfaces and candidates, for the
    /// caller to show and choose from.
    Ambiguous(Vec<HostChoice>),
}

/// What [`PickError::NoWay`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NoWay {
    /// The service types offered that this crate never picks (see
    /// [`Transport::usable`]), in the order of [`Transport::ALL`].
    pub unsupported: Vec<Transport>,
    /// Some way this crate could use has no address yet (none received).
    pub without_address: bool,
    /// Some way this crate could use has no address left because every
    /// one received was dropped (see [`Way::addresses`]).
    pub addresses_dropped: bool,
    /// Some WebSocket way has a `path` that is not a path.
    pub bad_path: bool,
}

/// One host of a [`PickError::Ambiguous`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HostChoice {
    /// The host, as first seen.
    pub host: String,
    /// The interfaces its ways were seen on, lowest first.
    pub interfaces: Vec<u32>,
    /// Its candidates, best first; may be empty.
    pub candidates: Vec<Candidate>,
}

impl fmt::Display for PickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PickError::NoWay(e) => {
                f.write_str("no way to connect that this crate can use")?;
                if !e.unsupported.is_empty() {
                    f.write_str("; offered but not supported:")?;
                    for t in &e.unsupported {
                        write!(f, " {t}")?;
                    }
                }
                if e.without_address {
                    f.write_str("; a usable way has no address yet")?;
                }
                if e.addresses_dropped {
                    f.write_str(
                        "; a usable way's addresses were all dropped (loopback, 0/8, 240/4, multicast or IPv6)",
                    )?;
                }
                if e.bad_path {
                    f.write_str("; a WebSocket way has a bad path")?;
                }
                Ok(())
            }
            PickError::Ambiguous(hosts) => {
                f.write_str("the name is claimed by more than one host:")?;
                for (i, h) in hosts.iter().enumerate() {
                    let sep = if i == 0 { " " } else { ", " };
                    write!(f, "{sep}{} (interface", h.host)?;
                    for i in &h.interfaces {
                        write!(f, " {i}")?;
                    }
                    f.write_str(")")?;
                }
                Ok(())
            }
        }
    }
}

impl core::error::Error for PickError {}

impl DeviceRecord {
    /// The instance name, as first seen.
    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// The ways, ordered by service type (as [`Transport::ALL`]) then
    /// interface.
    pub fn ways(&self) -> &[Way] {
        &self.ways
    }

    /// The hosts the ways name, each once, as first seen in the order of
    /// [`DeviceRecord::ways`]. Hosts compare ASCII-case-insensitively and
    /// with or without one trailing dot.
    pub fn hosts(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for w in &self.ways {
            if !out.iter().any(|h| same_host(h, &w.host)) {
                out.push(&w.host);
            }
        }
        out
    }

    /// Every way to connect this crate can use, best first: TCP before
    /// WebSocket; then link-local addresses (169.254/16) after the others;
    /// then the lowest address; then the lowest interface. The secure
    /// types and UDP are never in it, nor a way with no address, nor a
    /// WebSocket way whose path is not a path. It spans every host; see
    /// [`DeviceRecord::pick`] for when hosts differ.
    pub fn candidates(&self) -> Vec<Candidate> {
        candidates(self.ways.iter())
    }

    /// The first of [`DeviceRecord::candidates`], when every way names the
    /// same host.
    ///
    /// When the ways name more than one host, nothing is chosen: one name
    /// on two links may be two devices, or a peer on one link claiming the
    /// name of a device on another, and picking by address would let that
    /// peer win on every link. This is an aid for the user interface, not
    /// authentication: a peer that names the same host is not told apart.
    ///
    /// # Errors
    ///
    /// [`PickError::Ambiguous`] when the ways name more than one host (use
    /// [`DeviceRecord::pick_host`] or [`DeviceRecord::pick_on`] to
    /// choose); [`PickError::NoWay`] when there is no candidate, saying
    /// which service types were offered that this crate does not use, and
    /// whether a usable way had no address, had all its addresses
    /// dropped, or had a bad path.
    pub fn pick(&self) -> Result<Candidate, PickError> {
        pick_among(self.ways.iter().collect())
    }

    /// As [`DeviceRecord::pick`], among the ways seen on interface
    /// `interface` only.
    ///
    /// # Errors
    ///
    /// As [`DeviceRecord::pick`]; [`PickError::NoWay`] when no way was
    /// seen there.
    pub fn pick_on(&self, interface: u32) -> Result<Candidate, PickError> {
        pick_among(
            self.ways
                .iter()
                .filter(|w| w.interface == interface)
                .collect(),
        )
    }

    /// As [`DeviceRecord::pick`], among the ways naming host `host` only
    /// (compared as [`DeviceRecord::hosts`] compares them).
    ///
    /// # Errors
    ///
    /// [`PickError::NoWay`] when no way names it or none can be used.
    pub fn pick_host(&self, host: &str) -> Result<Candidate, PickError> {
        pick_among(
            self.ways
                .iter()
                .filter(|w| same_host(&w.host, host))
                .collect(),
        )
    }
}

fn candidates<'a>(ways: impl Iterator<Item = &'a Way>) -> Vec<Candidate> {
    let mut out = Vec::new();
    for way in ways.filter(|w| w.transport.usable()) {
        let path = match way.transport {
            Transport::WebSocket => match way.txt.ws_path() {
                Ok(p) => Some(String::from(p)),
                Err(_) => continue,
            },
            _ => None,
        };
        out.extend(way.addresses.iter().map(|&address| Candidate {
            transport: way.transport,
            interface: way.interface,
            address,
            port: way.port,
            path: path.clone(),
        }));
    }
    out.sort_by_key(|c| (preference(c.transport), address_key(c.address), c.interface));
    out
}

fn pick_among(ways: Vec<&Way>) -> Result<Candidate, PickError> {
    let mut hosts: Vec<&str> = Vec::new();
    for w in &ways {
        if !hosts.iter().any(|h| same_host(h, &w.host)) {
            hosts.push(&w.host);
        }
    }
    if hosts.len() > 1 {
        let choices = hosts
            .iter()
            .map(|&host| {
                let mine = || ways.iter().copied().filter(|w| same_host(&w.host, host));
                let mut interfaces: Vec<u32> = mine().map(|w| w.interface).collect();
                interfaces.sort_unstable();
                interfaces.dedup();
                HostChoice {
                    host: String::from(host),
                    interfaces,
                    candidates: candidates(mine()),
                }
            })
            .collect();
        return Err(PickError::Ambiguous(choices));
    }
    if let Some(c) = candidates(ways.iter().copied()).into_iter().next() {
        return Ok(c);
    }
    let usable_empty = |dropped: bool| {
        ways.iter().any(|w| {
            w.transport.usable() && w.addresses.is_empty() && (w.dropped_addresses > 0) == dropped
        })
    };
    Err(PickError::NoWay(NoWay {
        unsupported: Transport::ALL
            .iter()
            .copied()
            .filter(|&t| !t.usable() && ways.iter().any(|w| w.transport == t))
            .collect(),
        without_address: usable_empty(false),
        addresses_dropped: usable_empty(true),
        bad_path: ways
            .iter()
            .any(|w| w.transport == Transport::WebSocket && w.txt.ws_path().is_err()),
    }))
}

/// The devices found: one [`DeviceRecord`] per instance name, holding one
/// [`Way`] per service type and interface it was seen on. A browser feeds
/// it what it finds and loses; it does no I/O and keeps no time.
///
/// When full, it refuses: a new name past [`TableLimits::max_devices`],
/// or a new way past [`TableLimits::max_ways`], is refused with
/// [`SeenError::Full`] and counted ([`DeviceTable::full_refusals`]);
/// nothing held is evicted, and ways held still update. Room comes back
/// only through [`DeviceTable::lost`]: the browser feeding it must bound
/// itself and call `lost` when a record expires.
///
/// ```
/// use std::net::{IpAddr, Ipv4Addr};
/// use aes70_discovery::{Change, DeviceTable, Seen, TableLimits, Transport};
///
/// let mut table = DeviceTable::new(TableLimits::default());
/// let addresses = [IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))];
/// let tcp = Seen::new("_oca._tcp", "Stage Left Amp", 1, "amp.local", 65000)
///     .with_addresses(&addresses);
/// let ws = Seen::new("_ocaws._tcp", "Stage Left Amp", 1, "amp.local", 65001)
///     .with_addresses(&addresses);
/// assert_eq!(table.seen(&ws), Ok(Change::Added));
/// assert_eq!(table.seen(&tcp), Ok(Change::Updated));
///
/// let amp = table.get("Stage Left Amp").unwrap();
/// assert_eq!(amp.ways().len(), 2);
/// assert_eq!(amp.pick().unwrap().transport, Transport::Tcp);
///
/// assert_eq!(table.lost("_oca._tcp", "Stage Left Amp", 1), Ok(Change::Updated));
/// assert_eq!(table.lost("_ocaws._tcp", "Stage Left Amp", 1), Ok(Change::Removed));
/// assert!(table.get("Stage Left Amp").is_none());
/// ```
#[derive(Clone, Debug)]
pub struct DeviceTable {
    limits: TableLimits,
    devices: Vec<DeviceRecord>,
    full_refusals: u64,
}

impl DeviceTable {
    /// An empty table.
    pub fn new(limits: TableLimits) -> DeviceTable {
        DeviceTable {
            limits,
            devices: Vec::new(),
            full_refusals: 0,
        }
    }

    /// A service found or changed: adds or replaces its way (service type
    /// and interface) in the record of its instance name, adding the
    /// record if needed.
    ///
    /// # Errors
    ///
    /// [`SeenError`]; the table is then unchanged (but for the count of
    /// [`DeviceTable::full_refusals`]).
    pub fn seen(&mut self, seen: &Seen<'_>) -> Result<Change, SeenError> {
        let r = self.seen_inner(seen);
        if r == Err(SeenError::Full) {
            self.full_refusals = self.full_refusals.saturating_add(1);
        }
        r
    }

    fn seen_inner(&mut self, seen: &Seen<'_>) -> Result<Change, SeenError> {
        let transport =
            Transport::from_service_type(seen.service_type).map_err(SeenError::ServiceType)?;
        let instance = seen.instance;
        if instance.is_empty()
            || instance.len() > MAX_INSTANCE_LEN
            || instance.chars().any(char::is_control)
        {
            return Err(SeenError::Instance);
        }
        let host = seen.host;
        if host.is_empty() || host.len() > MAX_HOST_LEN || host.chars().any(char::is_control) {
            return Err(SeenError::Host);
        }
        if seen.port == 0 {
            return Err(SeenError::Port);
        }
        let mut addresses: Vec<IpAddr> = Vec::new();
        let mut dropped_addresses = 0;
        for &a in seen.addresses {
            if keep_address(a, seen.loopback_interface) {
                addresses.push(a);
            } else {
                dropped_addresses += 1;
            }
        }
        addresses.sort_by_key(|&a| address_key(a));
        addresses.dedup();
        addresses.truncate(self.limits.max_addresses);
        let way = Way {
            transport,
            interface: seen.interface,
            host: String::from(host),
            port: seen.port,
            addresses,
            dropped_addresses,
            txt: Txt::parse_within(seen.txt, self.limits.max_txt_bytes),
        };

        let limits = self.limits;
        let Some(device) = self.find_mut(instance) else {
            if self.devices.len() >= limits.max_devices || limits.max_ways == 0 {
                return Err(SeenError::Full);
            }
            self.devices.push(DeviceRecord {
                instance: String::from(instance),
                ways: alloc::vec![way],
            });
            return Ok(Change::Added);
        };
        let key = way_key(&way);
        match device.ways.binary_search_by_key(&key, way_key) {
            Ok(i) if device.ways[i] == way => Ok(Change::Unchanged),
            Ok(i) => {
                device.ways[i] = way;
                Ok(Change::Updated)
            }
            Err(_) if device.ways.len() >= limits.max_ways => Err(SeenError::Full),
            Err(i) => {
                device.ways.insert(i, way);
                Ok(Change::Updated)
            }
        }
    }

    /// A service lost (a goodbye, or its records expired): removes that
    /// way, and the record with its last way. [`Change::Unchanged`] when
    /// no such way is held.
    ///
    /// # Errors
    ///
    /// [`ServiceTypeError`] for a service type refused.
    pub fn lost(
        &mut self,
        service_type: &str,
        instance: &str,
        interface: u32,
    ) -> Result<Change, ServiceTypeError> {
        let transport = Transport::from_service_type(service_type)?;
        let Some(d) = self
            .devices
            .iter()
            .position(|d| d.instance.eq_ignore_ascii_case(instance))
        else {
            return Ok(Change::Unchanged);
        };
        let ways = &mut self.devices[d].ways;
        let Ok(i) = ways.binary_search_by_key(&(type_order(transport), interface), way_key) else {
            return Ok(Change::Unchanged);
        };
        ways.remove(i);
        if ways.is_empty() {
            self.devices.remove(d);
            return Ok(Change::Removed);
        }
        Ok(Change::Updated)
    }

    /// The record of instance name `instance` (ASCII case aside).
    pub fn get(&self, instance: &str) -> Option<&DeviceRecord> {
        // RFC 6762 §16: ASCII letters compare case-insensitively, every
        // other byte exactly.
        self.devices
            .iter()
            .find(|d| d.instance.eq_ignore_ascii_case(instance))
    }

    /// Every record, in the order they were first seen.
    pub fn devices(&self) -> &[DeviceRecord] {
        &self.devices
    }

    /// Whether the table holds [`TableLimits::max_devices`] devices, so
    /// that a new name is refused.
    pub fn is_full(&self) -> bool {
        self.devices.len() >= self.limits.max_devices
    }

    /// How many times [`DeviceTable::seen`] refused with
    /// [`SeenError::Full`] since the table was made.
    pub fn full_refusals(&self) -> u64 {
        self.full_refusals
    }

    fn find_mut(&mut self, instance: &str) -> Option<&mut DeviceRecord> {
        self.devices
            .iter_mut()
            .find(|d| d.instance.eq_ignore_ascii_case(instance))
    }
}

/// The longest host name: a DNS name is at most 255 bytes on the wire.
const MAX_HOST_LEN: usize = 255;

/// Whether a received address is kept (see [`Way::addresses`]).
fn keep_address(a: IpAddr, loopback_interface: bool) -> bool {
    match a {
        // IPv4 only this round (the owner's ruling).
        IpAddr::V6(_) => false,
        IpAddr::V4(a) => {
            let first = a.octets()[0];
            first != 0
                && first < 240
                && !a.is_multicast()
                && (!a.is_loopback() || loopback_interface)
        }
    }
}

/// Hosts compare ASCII-case-insensitively, with or without one trailing
/// dot.
fn same_host(a: &str, b: &str) -> bool {
    let a = a.strip_suffix('.').unwrap_or(a);
    let b = b.strip_suffix('.').unwrap_or(b);
    a.eq_ignore_ascii_case(b)
}

/// The position of a service type in [`Transport::ALL`], which orders a
/// record's ways.
fn type_order(t: Transport) -> usize {
    Transport::ALL
        .iter()
        .position(|&a| a == t)
        .unwrap_or(usize::MAX)
}

/// The order of a record's ways: by service type, then interface.
fn way_key(w: &Way) -> (usize, u32) {
    (type_order(w.transport), w.interface)
}

/// How much the picker prefers a service type: TCP, then WebSocket; the
/// others are never picked.
fn preference(t: Transport) -> usize {
    match t {
        Transport::Tcp => 0,
        Transport::WebSocket => 1,
        other => 2 + type_order(other),
    }
}

/// The order of addresses: IPv4 before IPv6, link-local (169.254/16)
/// after the others, then by value.
fn address_key(a: IpAddr) -> (bool, bool, u128) {
    match a {
        IpAddr::V4(a) => (false, a.is_link_local(), u128::from(u32::from(a))),
        IpAddr::V6(a) => (true, false, u128::from(a)),
    }
}
