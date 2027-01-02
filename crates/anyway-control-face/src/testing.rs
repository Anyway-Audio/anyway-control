// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! [`VirtualHost`]: an in-memory host shaped like a small device, the
//! second host the face's rules are tested against. It keeps its settings
//! in a [`VirtualStore`] of two copies, each with a checksum and the
//! store's schema version, and counts the writes; saves gain lazily; holds
//! each channel's +48 V in a [`latch`](VirtualHost::latch) that a software
//! restart keeps and a power loss clears; and does what the device core
//! says of a restart, a power loss and a factory reset. [`VirtualFirmware`]
//! is its two firmware slots. `no_std`; with feature `std` the
//! [`MutexCell`](crate::MutexCell) over it is the preamp's hook.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::Ipv4Addr;

use anyway_control_device::controls::preamp::LazySaver;
use anyway_control_device::firmware::{
    ComponentVersion, ImageHeader, IMAGE_HEADER_LEN, MAIN_IMAGE,
};
use anyway_control_device::model::{OcaResetCause, OcaStatus, OcaTime};
use anyway_control_device::ocp1::Encode;
use anyway_control_device::{FirmwareHost, Refusal};

use crate::change::{Change, ChangeSource};
use crate::history::{History, Source};
use crate::host::Host;
use crate::model::*;
use crate::numbers::{caps, device_state, st};
use crate::wire::ClockEntry;

/// The store's schema version.
pub const SCHEMA: u16 = 1;

/// The input latency a virtual send states, in microseconds.
pub const INPUT_LATENCY_US: u32 = 250;

/// The link offset a new receiver plays at, in microseconds.
pub const DEFAULT_LINK_OFFSET_US: u32 = 1_000;

/// The largest link offset taken, in microseconds.
pub const MAX_LINK_OFFSET_US: u32 = 1_000_000;

/// The longest name or label kept, in bytes.
pub const MAX_NAME_LEN: usize = 63;

/// The gain step of the virtual preamp, in dB.
pub const GAIN_STEP_DB: f32 = 0.5;

/// How long +48 V takes to ramp up or down, in ms: the channel's send stays
/// muted that long after a phantom change.
pub const PHANTOM_RAMP_MS: u64 = 500;

/// How long the pad's relay takes to settle, in ms.
pub const PAD_SETTLE_MS: u64 = 20;

/// One input channel's preamp.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub pad: bool,
    /// Whether +48 V is on.
    pub phantom: bool,
    /// Whether +48 V is turned on again after a power loss (Administer).
    pub restore: bool,
    pub gain_db: f32,
    /// The channel's mute (the `Mute` object).
    pub mute: bool,
    /// The low cut switched on.
    pub low_cut: bool,
    /// The low cut's frequency, in Hz.
    pub low_cut_hz: f32,
    /// The low cut's order.
    pub low_cut_order: u16,
}

impl Default for Channel {
    /// Everything off, the low cut at 80 Hz, order 2.
    fn default() -> Channel {
        Channel {
            pad: false,
            phantom: false,
            restore: false,
            gain_db: 0.0,
            mute: false,
            low_cut: false,
            low_cut_hz: 80.0,
            low_cut_order: 2,
        }
    }
}

/// What the device keeps.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub name: String,
    pub receivers: Vec<(EndpointId, ReceiverConfig)>,
    pub senders: Vec<(EndpointId, SenderConfig)>,
    pub next_id: u32,
    pub clock: ClockSettings,
    /// Each receiver's link offset, by its endpoint.
    pub link_offsets: BTreeMap<u32, u32>,
    pub channels: Vec<Channel>,
    /// The last octet of the next group picked.
    pub next_group: u8,
    /// The Labels set on the face's objects (their SetLabel).
    pub labels: BTreeMap<FaceObject, String>,
    /// The device manager's DeviceRole.
    pub role: String,
}

impl Settings {
    fn encode_into(&self, out: &mut Vec<u8>) {
        fn text(out: &mut Vec<u8>, s: &str) {
            let _ = String::from(s).encode(out);
        }
        fn opt(out: &mut Vec<u8>, s: &Option<String>) {
            match s {
                Some(s) => {
                    out.push(1);
                    text(out, s);
                }
                None => out.push(0),
            }
        }
        text(out, &self.name);
        out.extend_from_slice(&self.next_id.to_be_bytes());
        for (id, r) in &self.receivers {
            out.extend_from_slice(&id.0.to_be_bytes());
            text(out, &r.label);
            out.push(u8::from(r.enabled));
            text(out, &r.stream.name);
            opt(out, &r.stream.identity);
            opt(out, &r.stream.sdp);
            for m in &r.map {
                out.extend_from_slice(&m.channel.to_be_bytes());
                out.extend_from_slice(&m.output.to_be_bytes());
            }
            out.extend_from_slice(&r.redundant_set.to_be_bytes());
            if let Some(p) = &r.second_path {
                out.extend_from_slice(&p.endpoint.0.to_be_bytes());
                opt(out, &p.sdp);
            }
        }
        for (id, s) in &self.senders {
            out.extend_from_slice(&id.0.to_be_bytes());
            text(out, &s.name);
            out.push(u8::from(s.enabled));
            text(out, &s.uid);
            text(out, &s.format.encoding);
            out.extend_from_slice(&s.format.sample_rate.to_be_bytes());
            out.extend_from_slice(&s.format.frames_per_packet.to_be_bytes());
            out.extend_from_slice(&s.group.octets());
            out.extend_from_slice(&s.port.to_be_bytes());
            out.extend_from_slice(&s.session.to_be_bytes());
            for n in &s.sources {
                out.extend_from_slice(&n.to_be_bytes());
            }
        }
        let c = self.clock;
        out.extend_from_slice(&[c.domain, c.priority1, c.priority2, u8::from(c.never_lead)]);
        for (id, us) in &self.link_offsets {
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&us.to_be_bytes());
        }
        for ch in &self.channels {
            out.extend_from_slice(&[
                u8::from(ch.pad),
                u8::from(ch.phantom),
                u8::from(ch.restore),
                u8::from(ch.mute),
                u8::from(ch.low_cut),
            ]);
            out.extend_from_slice(&ch.gain_db.to_bits().to_be_bytes());
            out.extend_from_slice(&ch.low_cut_hz.to_bits().to_be_bytes());
            out.extend_from_slice(&ch.low_cut_order.to_be_bytes());
        }
        out.push(self.next_group);
        for (object, label) in &self.labels {
            out.push(*object as u8);
            text(out, label);
        }
        text(out, &self.role);
    }

    /// The checksum of the settings: FNV-1a over their encoding.
    pub fn checksum(&self) -> u32 {
        let mut bytes = Vec::new();
        self.encode_into(&mut bytes);
        fnv(&bytes)
    }
}

fn fnv(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in bytes {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// One copy in the store.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredCopy {
    /// Higher is newer.
    pub seq: u32,
    pub schema: u16,
    pub settings: Settings,
    pub checksum: u32,
}

impl StoredCopy {
    fn valid(&self) -> bool {
        self.schema == SCHEMA && self.checksum == self.settings.checksum()
    }
}

/// What a boot read from the store.
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    /// Nothing was ever written: a new device.
    Fresh,
    /// The newest copy.
    Newest(Settings),
    /// The newest copy did not read; the older one did.
    Older(Settings),
    /// Neither copy read.
    Factory,
}

/// The store: two copies; a write goes to the older one.
#[derive(Clone, Debug, Default)]
pub struct VirtualStore {
    pub copies: [Option<StoredCopy>; 2],
    /// Every write since the store was made.
    pub writes: u32,
    /// Makes every write fail (a worn or full flash).
    pub fail: bool,
}

impl VirtualStore {
    fn newest_index(&self) -> Option<usize> {
        match (&self.copies[0], &self.copies[1]) {
            (Some(a), Some(b)) => Some(if a.seq >= b.seq { 0 } else { 1 }),
            (Some(_), None) => Some(0),
            (None, Some(_)) => Some(1),
            (None, None) => None,
        }
    }

    /// Writes `settings` over the older copy.
    pub fn write(&mut self, settings: &Settings) -> Result<(), Refused> {
        if self.fail {
            return Err(Refused::NotSaved);
        }
        let (slot, seq) = match self.newest_index() {
            Some(i) => (1 - i, self.copies[i].as_ref().map_or(0, |c| c.seq) + 1),
            None => (0, 1),
        };
        self.copies[slot] = Some(StoredCopy {
            seq,
            schema: SCHEMA,
            settings: settings.clone(),
            checksum: settings.checksum(),
        });
        self.writes += 1;
        Ok(())
    }

    /// Reads it as a boot does: the newest valid copy, then the other, then
    /// factory settings.
    pub fn load(&self) -> Loaded {
        let Some(newest) = self.newest_index() else {
            return Loaded::Fresh;
        };
        if let Some(c) = self.copies[newest].as_ref().filter(|c| c.valid()) {
            return Loaded::Newest(c.settings.clone());
        }
        match self.copies[1 - newest].as_ref().filter(|c| c.valid()) {
            Some(c) => Loaded::Older(c.settings.clone()),
            None => Loaded::Factory,
        }
    }

    /// Spoils the newest copy's (or the older one's) checksum, as a write
    /// cut by a power loss would.
    pub fn damage(&mut self, newest: bool) {
        if let Some(i) = self.newest_index() {
            let i = if newest { i } else { 1 - i };
            if let Some(c) = self.copies[i].as_mut() {
                c.checksum ^= 0xFFFF_FFFF;
            }
        }
    }

    /// Gives a copy another schema version, as older firmware would have
    /// written.
    pub fn set_schema(&mut self, newest: bool, schema: u16) {
        if let Some(i) = self.newest_index() {
            let i = if newest { i } else { 1 - i };
            if let Some(c) = self.copies[i].as_mut() {
                c.schema = schema;
            }
        }
    }
}

/// What the virtual hardware did, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Hw {
    /// A channel's own send muted or unmuted.
    Mute(u16, bool),
    /// The channel's mute (its `Mute` object).
    ChannelMute(u16, bool),
    /// The low cut: on, frequency, order.
    LowCut(u16, bool, f32, u16),
    Phantom(u16, bool),
    /// +48 V ramped up.
    Ramp(u16),
    Pad(u16, bool),
    Gain(u16, f32),
}

/// What a controller asked to happen after its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    Restart,
    FactoryReset,
}

/// The in-memory host.
#[derive(Debug)]
pub struct VirtualHost {
    aid: [u8; 16],
    caps: u32,
    state: u32,
    settings: Settings,
    factory: Settings,
    store: VirtualStore,
    latch: Vec<bool>,
    statuses: BTreeMap<u32, ReceiverStatus>,
    send_statuses: BTreeMap<u32, SenderStatus>,
    device_states: Vec<DeviceState>,
    history: History,
    notices: Vec<Notice>,
    now_ms: u64,
    booted_ms: u64,
    time_of_day: Option<OcaTime>,
    boot_counter: u32,
    restart_count: u32,
    instance: Option<[u8; 16]>,
    lazy: LazySaver<u16>,
    hardware: Vec<Hw>,
    pending: Option<Pending>,
    outputs: Vec<String>,
    more_outputs: Vec<(u16, String)>,
    inputs: Vec<String>,
    limits: DeviceLimits,
    phantom_onos: Vec<u32>,
    reset_cause: OcaResetCause,
    takes_address: bool,
    takes_unicast: bool,
    control: ControlNetworkFacts,
    refuse: bool,
    clock: ClockEntry,
    /// Sends muted until their ramp or settle ends: channel, when.
    unmute_at: Vec<(u16, u64)>,
    lock_holder: Option<anyway_control_device::SessionId>,
    updating: bool,
    /// What it answers of the members that came with the sets.
    pub shapes: VirtualShapes,
    #[cfg(feature = "engine")]
    engine: Option<VirtualEngine>,
}

/// What a [`VirtualHost`] does beside the older members: nothing by
/// default, so that it is a device of before them.
#[derive(Clone, Debug, Default)]
pub struct VirtualShapes {
    pub checks: Option<Vec<crate::wire::CheckEntry>>,
    /// What its texts say, by the text.
    pub texts: Option<BTreeMap<String, Vec<crate::wire::PartEntry>>>,
    /// Why it refuses what it refuses.
    pub reason: Option<crate::wire::ReasonEntry>,
    pub report: Option<crate::wire::ReportEntry>,
    /// The Identify object's Label.
    pub identify: Option<String>,
    pub send_gaps: bool,
    pub moves_sends: bool,
    #[cfg(feature = "engine")]
    pub routes: Option<VirtualRoutes>,
}

/// The AnywayRoutes object's facts, in memory, with what a page needs to
/// be built against: a Take answers "done" for every output there is and
/// changes none of the receivers; a set is kept and its number goes up; a
/// place is given, and taking one is noted in its state.
#[cfg(feature = "engine")]
#[derive(Clone, Debug, Default)]
pub struct VirtualRoutes {
    pub takes: bool,
    /// The Takes answered, the newest last.
    pub taken: Vec<(crate::wire::TakeEntry, crate::wire::TakeAnswerEntry)>,
    /// How often the list of sets changed.
    pub sets_number: u32,
    /// `None`: it keeps none.
    pub sets: Option<Vec<crate::wire::SetEntry>>,
    pub place: Option<crate::wire::PlaceEntry>,
    pub place_state: Option<crate::wire::PlaceStateEntry>,
}

#[cfg(feature = "engine")]
impl crate::routes::RoutesFacts for VirtualRoutes {
    fn takes(&self) -> bool {
        self.takes
    }
    fn sets(&self) -> Option<(u32, Vec<crate::wire::SetHeadEntry>)> {
        let heads = self.sets.as_ref()?.iter().map(|s| s.head()).collect();
        Some((self.sets_number, heads))
    }
    fn set(&self, id: &[u8; 16]) -> Option<crate::wire::SetEntry> {
        self.sets.as_ref()?.iter().find(|s| s.id == *id).cloned()
    }
    fn place(&self, _src: &ChangeSource) -> Result<crate::wire::PlaceEntry, Refused> {
        self.place.clone().ok_or(Refused::NotImplemented)
    }
    fn place_state(&self) -> Option<crate::wire::PlaceStateEntry> {
        self.place_state.clone()
    }
}

#[cfg(feature = "engine")]
impl VirtualRoutes {
    fn take(
        &mut self,
        take: crate::wire::TakeEntry,
        outputs: usize,
    ) -> Result<crate::wire::TakeAnswerEntry, Refused> {
        use crate::numbers::{source_match, take_result};
        if !self.takes {
            return Err(Refused::NotImplemented);
        }
        if let Some((_, a)) = self.taken.iter().find(|(t, _)| t.number == take.number) {
            return Ok(a.clone());
        }
        let there = |output: u16| usize::from(output) <= outputs;
        let applied = take.lines.iter().all(|l| there(l.output));
        let results = take
            .lines
            .iter()
            .map(|l| crate::wire::TakeResultEntry {
                output: l.output,
                result: match (there(l.output), applied) {
                    (false, _) => take_result::NO_SUCH_OUTPUT,
                    (true, true) => take_result::DONE,
                    (true, false) => take_result::NOT_DONE,
                },
                matched: source_match::NONE,
            })
            .collect();
        let answer = crate::wire::TakeAnswerEntry {
            format: crate::wire::FORMAT,
            applied,
            undo: [0; 16],
            results,
        };
        self.taken.push((take, answer.clone()));
        let too_many = self
            .taken
            .len()
            .saturating_sub(crate::numbers::limits::TAKES_KEPT);
        self.taken.drain(..too_many);
        Ok(answer)
    }

    fn put(&mut self, set: crate::wire::SetEntry) -> Result<(), Refused> {
        let sets = self.sets.as_mut().ok_or(Refused::NotImplemented)?;
        match sets.iter().position(|s| s.id == set.id) {
            Some(i) => sets[i] = set,
            None if sets.len() < crate::numbers::limits::SETS => sets.push(set),
            None => return Err(Refused::TooMany),
        }
        self.sets_number += 1;
        Ok(())
    }
}

/// The default name: "Virtual device" and the last 4 hex digits of the
/// device ID, so that two new devices never share a name.
pub fn default_name(aid: &[u8; 16]) -> String {
    format!("Virtual device {:02x}{:02x}", aid[14], aid[15])
}

impl VirtualHost {
    /// A new device with device ID `aid`, `inputs` input channels (each a
    /// preamp channel and an input port) and `outputs` output ports. Its
    /// capabilities are sends, receives and preamp; its limits a small
    /// device's.
    pub fn new(aid: [u8; 16], inputs: u16, outputs: u16) -> VirtualHost {
        let factory = Settings {
            name: default_name(&aid),
            receivers: Vec::new(),
            senders: Vec::new(),
            next_id: 1,
            clock: ClockSettings::SMALL_DEVICE,
            link_offsets: BTreeMap::new(),
            channels: (0..inputs).map(|_| Channel::default()).collect(),
            next_group: 1,
            labels: BTreeMap::new(),
            role: String::new(),
        };
        let mut host = VirtualHost {
            aid,
            caps: (1 << caps::SENDS) | (1 << caps::RECEIVES) | (1 << caps::PREAMP),
            state: 1 << st::UNCLAIMED,
            settings: factory.clone(),
            factory,
            store: VirtualStore::default(),
            latch: (0..inputs).map(|_| false).collect(),
            statuses: BTreeMap::new(),
            send_statuses: BTreeMap::new(),
            device_states: Vec::new(),
            history: History::new(usize::from(DeviceLimits::SMALL.history_size)),
            notices: Vec::new(),
            now_ms: 0,
            booted_ms: 0,
            time_of_day: None,
            boot_counter: 0,
            restart_count: 0,
            instance: None,
            lazy: LazySaver::new(),
            hardware: Vec::new(),
            pending: None,
            outputs: (1..=outputs).map(|n| format!("Output {n}")).collect(),
            more_outputs: Vec::new(),
            inputs: (1..=inputs).map(|n| format!("Input {n}")).collect(),
            limits: DeviceLimits::SMALL,
            phantom_onos: Vec::new(),
            reset_cause: OcaResetCause::PowerOn,
            takes_address: false,
            takes_unicast: false,
            control: ControlNetworkFacts::default(),
            refuse: false,
            clock: ClockEntry::default(),
            unmute_at: Vec::new(),
            lock_holder: None,
            updating: false,
            shapes: VirtualShapes::default(),
            #[cfg(feature = "engine")]
            engine: None,
        };
        host.boot(false);
        host
    }

    /// Says that something changed ([`Host::take_notices`]), after a test
    /// set it.
    pub fn notify(&mut self, notice: Notice) {
        self.notices.push(notice);
    }

    /// The settings as they are now.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The store.
    pub fn store(&self) -> &VirtualStore {
        &self.store
    }

    /// The store, to spoil it.
    pub fn store_mut(&mut self) -> &mut VirtualStore {
        &mut self.store
    }

    /// The +48 V latches, channel 1 first.
    pub fn latch(&self) -> &[bool] {
        &self.latch
    }

    /// What the hardware did since last taken.
    pub fn take_hardware(&mut self) -> Vec<Hw> {
        core::mem::take(&mut self.hardware)
    }

    /// What a controller asked to happen after its answer, taken.
    pub fn take_pending(&mut self) -> Option<Pending> {
        self.pending.take()
    }

    /// Why the device last started.
    pub fn reset_cause(&self) -> OcaResetCause {
        self.reset_cause
    }

    /// Sets the time: monotonic milliseconds, and the time of day if known.
    pub fn set_now(&mut self, now_ms: u64, time_of_day: Option<OcaTime>) {
        self.now_ms = now_ms;
        self.time_of_day = time_of_day;
    }

    /// Moves the time on and writes what the lazy saver says is due (one
    /// write for every setting due). Returns whether it wrote.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        self.now_ms = now_ms;
        // Ramps and relays that have settled: their sends unmute.
        let mut i = 0;
        while i < self.unmute_at.len() {
            let (ch, at) = self.unmute_at[i];
            if now_ms >= at {
                self.unmute_at.remove(i);
                self.hardware.push(Hw::Mute(ch, false));
            } else {
                i += 1;
            }
        }
        if self.lazy.due(now_ms).is_empty() {
            return false;
        }
        self.store.write(&self.settings).is_ok()
    }

    /// Keeps the send of `channel` muted until `ms` from now (the latest
    /// asked wins).
    fn settle(&mut self, channel: u16, ms: u64) {
        let at = self.now_ms + ms;
        match self.unmute_at.iter_mut().find(|(c, _)| *c == channel) {
            Some(e) => e.1 = e.1.max(at),
            None => self.unmute_at.push((channel, at)),
        }
    }

    /// Whether a firmware update is under way (the operational state
    /// reads Updating).
    pub fn set_updating(&mut self, on: bool) {
        if self.updating != on {
            self.updating = on;
            self.notices.push(Notice::DeviceInfo);
        }
    }

    /// The state bits the firmware sets ([`VirtualFirmware::state_bits`]:
    /// failsafe, trial, unofficial firmware, owner-install window).
    pub fn set_firmware_bits(&mut self, bits: u32) {
        let mask = (1 << st::FAILSAFE)
            | (1 << st::FIRMWARE_TRIAL)
            | (1 << st::UNOFFICIAL_FIRMWARE)
            | (1 << st::OWNER_INSTALL_OPEN);
        let before = self.state;
        self.state = (self.state & !mask) | (bits & mask);
        if before != self.state {
            self.notices.push(Notice::DeviceInfo);
        }
    }

    /// A receiver's status, as its stream would set it.
    pub fn set_status(&mut self, id: EndpointId, status: ReceiverStatus) {
        self.statuses.insert(id.0, status);
        self.notices.push(Notice::Status);
    }

    /// A send's status.
    pub fn set_send_status(&mut self, id: EndpointId, status: SenderStatus) {
        self.send_statuses.insert(id.0, status);
        self.notices.push(Notice::Status);
    }

    /// Outputs beside those it was made with, by number and name
    /// ([`Host::more_outputs`]), in ascending order.
    pub fn set_more_outputs(&mut self, outputs: Vec<(u16, String)>) {
        self.more_outputs = outputs;
        self.notices.push(Notice::Ports);
    }

    /// The device states, besides the store's own.
    pub fn set_device_states(&mut self, states: Vec<DeviceState>) {
        let store: Vec<DeviceState> = self
            .device_states
            .drain(..)
            .filter(|s| {
                matches!(
                    s.code,
                    device_state::STORE_OLDER_COPY | device_state::STORE_FACTORY
                )
            })
            .collect();
        self.device_states = store;
        self.device_states.extend(states);
        self.device_states.sort_by_key(|s| s.code);
        self.notices.push(Notice::DeviceStates);
    }

    /// Turns the device lock (state bit 1) on or off, held on the unit.
    pub fn set_locked(&mut self, on: bool) {
        self.lock_holder = None;
        self.set_state_bit(st::LOCKED, on);
    }

    /// Turns the device lock on, held by `session`: it alone may then
    /// change phantom power.
    pub fn lock_for(&mut self, session: anyway_control_device::SessionId) {
        self.lock_holder = Some(session);
        self.set_state_bit(st::LOCKED, true);
    }

    fn set_state_bit(&mut self, bit: u32, on: bool) {
        let before = self.state;
        if on {
            self.state |= 1 << bit;
        } else {
            self.state &= !(1 << bit);
        }
        if before != self.state {
            self.notices.push(Notice::DeviceInfo);
        }
    }

    /// Sets the capability bits.
    pub fn set_caps(&mut self, caps: u32) {
        if caps != self.caps {
            self.caps = caps;
            self.notices.push(Notice::DeviceInfo);
        }
    }

    /// Whether the host's authorize hook refuses every change.
    pub fn set_refuse(&mut self, refuse: bool) {
        self.refuse = refuse;
    }

    /// Whether the host takes a send's address from its adaptation data.
    pub fn set_takes_send_address(&mut self, on: bool) {
        self.takes_address = on;
    }

    /// Whether the host takes only a unicast address from a send's
    /// adaptation data ([`Host::takes_unicast_send_address`]).
    pub fn set_takes_unicast_send_address(&mut self, on: bool) {
        self.takes_unicast = on;
    }

    /// Sets the name as it is, with no check and no save, to try what
    /// reads it with names a rename would refuse.
    pub fn set_name_unchecked(&mut self, name: &str) {
        self.settings.name = name.to_string();
    }

    /// Sets what [`Host::control_network`] answers.
    pub fn set_control_network(&mut self, facts: ControlNetworkFacts) {
        self.control = facts;
    }

    /// Phantom switch of channel `channel` (from 1) is object `ono`.
    pub fn set_phantom_ono(&mut self, channel: u16, ono: u32) {
        let i = usize::from(channel.saturating_sub(1));
        if self.phantom_onos.len() <= i {
            self.phantom_onos.resize(i + 1, 0);
        }
        self.phantom_onos[i] = ono;
    }

    /// The clock as it runs.
    pub fn set_clock(&mut self, entry: ClockEntry) {
        self.clock = entry;
        self.notices.push(Notice::Clock);
    }

    fn save(&mut self) -> Result<(), Refused> {
        self.store.write(&self.settings)?;
        // A whole write carries what waited to be saved lazily.
        let _ = self.lazy.flush();
        Ok(())
    }

    fn line(&mut self, endpoint: u32, line: impl Into<String>, source: Source) {
        let now = self.now();
        self.history.push(now, endpoint, line, source);
        self.notices.push(Notice::History);
    }

    /// Starts the device: reads the store (newest valid copy, then the
    /// other, then factory settings, said by state bit 3 and a device
    /// state), then the phantom power: mirrored from the latch after a
    /// software restart; after a power loss off, or turned on again with
    /// mute and ramp where restore is set and it was on.
    fn boot(&mut self, latch_kept: bool) {
        let (settings, fell) = match self.store.load() {
            Loaded::Fresh => (self.factory.clone(), None),
            Loaded::Newest(s) => (s, None),
            Loaded::Older(s) => (s, Some(device_state::STORE_OLDER_COPY)),
            Loaded::Factory => (self.factory.clone(), Some(device_state::STORE_FACTORY)),
        };
        self.settings = settings;
        self.statuses.clear();
        self.send_statuses.clear();
        self.history.clear();
        self.lazy = LazySaver::new();
        self.boot_counter += 1;
        self.booted_ms = self.now_ms;
        self.device_states.retain(|s| {
            !matches!(
                s.code,
                device_state::STORE_OLDER_COPY | device_state::STORE_FACTORY
            )
        });
        if let Some(code) = fell {
            let text = match code {
                device_state::STORE_OLDER_COPY => "settings from the older copy",
                _ => "factory settings: the store did not read",
            };
            self.device_states.push(DeviceState {
                code,
                text: text.to_string(),
            });
            self.device_states.sort_by_key(|s| s.code);
        }
        self.set_state_bit(st::STORE_FELL_BACK, fell.is_some());
        self.notices
            .extend([Notice::Endpoints, Notice::Status, Notice::DeviceStates]);
        // A boot starts with no send held muted.
        self.unmute_at.clear();
        let mut changed = false;
        for i in 0..self.settings.channels.len() {
            let n = i as u16 + 1;
            if latch_kept {
                self.settings.channels[i].phantom = self.latch[i];
                continue;
            }
            let (phantom, restore) = {
                let ch = &self.settings.channels[i];
                (ch.phantom, ch.restore)
            };
            if phantom && restore {
                self.hardware
                    .extend([Hw::Mute(n, true), Hw::Phantom(n, true), Hw::Ramp(n)]);
                self.settle(n, PHANTOM_RAMP_MS);
                self.latch[i] = true;
                self.line(
                    0,
                    format!("phantom power restored after a power loss on Input {n}"),
                    Source::device(),
                );
            } else {
                self.latch[i] = false;
                if phantom {
                    self.settings.channels[i].phantom = false;
                    changed = true;
                }
            }
        }
        if changed {
            let _ = self.store.write(&self.settings);
        }
    }

    /// A software restart (Restart, a crash, the watchdog): what waited to
    /// be saved lazily is written first; the latch is kept.
    pub fn restart(&mut self, cause: OcaResetCause) {
        if !self.lazy.is_empty() {
            let _ = self.lazy.flush();
            let _ = self.store.write(&self.settings);
        }
        self.restart_count += 1;
        self.reset_cause = cause;
        self.boot(true);
    }

    /// The instance GetInstance answers; none by default. A test that
    /// starts the device anew gives another.
    pub fn set_instance(&mut self, instance: Option<[u8; 16]>) {
        self.instance = instance;
    }

    /// A power loss and the power back: what waited to be saved lazily is
    /// lost; the latch is cleared.
    pub fn power_loss(&mut self) {
        self.latch.fill(false);
        self.reset_cause = OcaResetCause::PowerOn;
        self.boot(false);
    }

    /// A factory reset: factory settings written, phantom off and every
    /// restore flag cleared, the device ID kept; then a restart.
    /// The firmware is apart: a device's factory reset also calls
    /// [`VirtualFirmware::factory_reset`], which clears the owner key.
    pub fn factory_reset(&mut self) {
        self.settings = self.factory.clone();
        for (i, l) in self.latch.iter_mut().enumerate() {
            if *l {
                self.hardware.push(Hw::Phantom(i as u16 + 1, false));
            }
            *l = false;
        }
        let _ = self.store.write(&self.settings);
        self.restart_count += 1;
        self.reset_cause = OcaResetCause::ExternalRequest;
        self.boot(true);
    }

    /// Recalls a preset of channel settings: pad, gain and mute are taken,
    /// and phantom only to turn it off. Phantom is never turned on by a
    /// preset. Returns how many channels asked for phantom on and were not
    /// given it.
    pub fn recall_preset(&mut self, preset: &[Channel]) -> usize {
        let mut refused = 0;
        for (i, p) in preset.iter().enumerate().take(self.settings.channels.len()) {
            let n = i as u16 + 1;
            let ch = &mut self.settings.channels[i];
            ch.gain_db = p.gain_db;
            ch.mute = p.mute;
            ch.low_cut = p.low_cut;
            ch.low_cut_hz = p.low_cut_hz;
            ch.low_cut_order = p.low_cut_order;
            let pad = (ch.pad != p.pad).then_some(p.pad);
            ch.pad = p.pad;
            let phantom_on = ch.phantom;
            if p.phantom && !phantom_on {
                refused += 1;
            }
            // A pad change and a phantom change are made with the send
            // muted, and it unmutes when the relay or the ramp settles.
            if let Some(on) = pad {
                self.hardware.extend([Hw::Mute(n, true), Hw::Pad(n, on)]);
                self.settle(n, PAD_SETTLE_MS);
            }
            if !p.phantom && phantom_on {
                self.settings.channels[i].phantom = false;
                self.latch[i] = false;
                self.hardware
                    .extend([Hw::Mute(n, true), Hw::Phantom(n, false)]);
                self.settle(n, PHANTOM_RAMP_MS);
            }
        }
        let _ = self.save();
        refused
    }

    /// The preamp's hook, by hand: `PreampHook::mute_send`. The send stays
    /// muted until what follows settles; [`VirtualHost::tick`] unmutes it.
    pub fn preamp_mute_send(&mut self, channel: u16) {
        self.hardware.push(Hw::Mute(channel, true));
        self.settle(channel, 0);
    }

    /// `PreampHook::set_pad`: the send unmutes once the relay settled.
    pub fn preamp_set_pad(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus> {
        let ch = self.channel_mut(channel)?;
        ch.pad = on;
        self.hardware.push(Hw::Pad(channel, on));
        self.settle(channel, PAD_SETTLE_MS);
        Ok(())
    }

    /// `PreampHook::set_phantom`: the latch follows, +48 V ramps up or
    /// down, and the send unmutes when the ramp ends.
    pub fn preamp_set_phantom(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus> {
        self.channel_mut(channel)?.phantom = on;
        self.latch[usize::from(channel - 1)] = on;
        self.hardware.push(Hw::Phantom(channel, on));
        if on {
            self.hardware.push(Hw::Ramp(channel));
        }
        self.settle(channel, PHANTOM_RAMP_MS);
        Ok(())
    }

    /// `PreampHook::set_mute`.
    pub fn preamp_set_mute(&mut self, channel: u16, muted: bool) -> Result<(), OcaStatus> {
        self.channel_mut(channel)?.mute = muted;
        self.hardware.push(Hw::ChannelMute(channel, muted));
        Ok(())
    }

    /// `PreampHook::set_low_cut`.
    pub fn preamp_set_low_cut(
        &mut self,
        channel: u16,
        on: bool,
        hz: f32,
        order: u16,
    ) -> Result<(), OcaStatus> {
        let ch = self.channel_mut(channel)?;
        ch.low_cut = on;
        ch.low_cut_hz = hz;
        ch.low_cut_order = order;
        self.hardware.push(Hw::LowCut(channel, on, hz, order));
        Ok(())
    }

    /// `PreampHook::set_gain`: the nearest half-dB step.
    pub fn preamp_set_gain(&mut self, channel: u16, db: f32) -> Result<f32, OcaStatus> {
        // No f32::round without std: half away from zero, by hand.
        let steps = db / GAIN_STEP_DB;
        let whole = if steps >= 0.0 {
            (steps + 0.5) as i32
        } else {
            (steps - 0.5) as i32
        };
        let step = whole as f32 * GAIN_STEP_DB;
        self.channel_mut(channel)?.gain_db = step;
        self.hardware.push(Hw::Gain(channel, step));
        Ok(step)
    }

    /// `PreampHook::save`: before the answer.
    pub fn preamp_save(&mut self) -> Result<(), OcaStatus> {
        self.save().map_err(|r| r.status())
    }

    /// `PreampHook::save_lazy`: at most 2 s after the first unwritten
    /// change of that channel.
    pub fn preamp_save_lazy(&mut self, channel: u16) {
        self.lazy.note(channel, self.now_ms);
    }

    fn channel_mut(&mut self, channel: u16) -> Result<&mut Channel, OcaStatus> {
        usize::from(channel)
            .checked_sub(1)
            .and_then(|i| self.settings.channels.get_mut(i))
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    fn receiver_mut(&mut self, id: EndpointId) -> Result<&mut ReceiverConfig, Refused> {
        self.settings
            .receivers
            .iter_mut()
            .find(|(r, _)| *r == id)
            .map(|(_, c)| c)
            .ok_or(Refused::Unknown)
    }

    fn sender_mut(&mut self, id: EndpointId) -> Result<&mut SenderConfig, Refused> {
        self.settings
            .senders
            .iter_mut()
            .find(|(s, _)| *s == id)
            .map(|(_, c)| c)
            .ok_or(Refused::Unknown)
    }

    fn is_sender(&self, id: EndpointId) -> bool {
        self.settings.senders.iter().any(|(s, _)| *s == id)
    }

    fn take_id(&mut self) -> EndpointId {
        let id = self.settings.next_id;
        self.settings.next_id += 1;
        EndpointId(id)
    }

    fn pick_group(&mut self) -> Ipv4Addr {
        let n = self.settings.next_group;
        self.settings.next_group = n.wrapping_add(1).max(1);
        Ipv4Addr::new(239, 69, self.aid[15], n)
    }

    /// Makes the change, unsaved; returns what it made and the history
    /// line.
    fn make(&mut self, change: Change) -> Result<(Applied, u32, String), Refused> {
        fn check_text(s: &str) -> Result<(), Refused> {
            if s.trim().is_empty() || s.chars().any(char::is_control) {
                return Err(Refused::BadText);
            }
            if s.len() > MAX_NAME_LEN {
                return Err(Refused::TooLong);
            }
            Ok(())
        }
        Ok(match change {
            Change::Rename(name) => {
                check_text(&name)?;
                let line = format!("renamed to {name}");
                self.settings.name = name;
                (Applied::Done, 0, line)
            }
            Change::SetDeviceRole(role) => {
                if !role.is_empty()
                    && (role.trim().is_empty() || role.chars().any(char::is_control))
                {
                    return Err(Refused::BadText);
                }
                if role.len() > anyway_control_device::MAX_TEXT_LEN {
                    return Err(Refused::TooLong);
                }
                let line = if role.is_empty() {
                    String::from("role cleared")
                } else {
                    format!("role set to \"{role}\"")
                };
                self.settings.role = role;
                (Applied::Done, 0, line)
            }
            Change::AddReceiver(config) => {
                if self.settings.receivers.len() >= usize::from(self.limits.max_receivers) {
                    return Err(Refused::TooMany);
                }
                if config.label.len() > MAX_NAME_LEN || config.stream.name.len() > MAX_NAME_LEN {
                    return Err(Refused::TooLong);
                }
                let id = self.take_id();
                let line = format!("receives {}", config.stream.name);
                self.settings.receivers.push((id, config));
                self.settings
                    .link_offsets
                    .insert(id.0, DEFAULT_LINK_OFFSET_US);
                (Applied::Endpoint(id), id.0, line)
            }
            Change::AddPath { id, sdp } => {
                let endpoint = EndpointId(self.settings.next_id);
                let r = self.receiver_mut(id)?;
                if r.second_path.is_some() {
                    return Err(Refused::TooMany);
                }
                r.second_path = Some(SecondPath { endpoint, sdp });
                self.settings.next_id += 1;
                (
                    Applied::Endpoint(endpoint),
                    id.0,
                    String::from("second path added"),
                )
            }
            Change::Remove(id) => {
                let before = self.settings.receivers.len() + self.settings.senders.len();
                self.settings.receivers.retain(|(r, _)| *r != id);
                self.settings.senders.retain(|(s, _)| *s != id);
                if self.settings.receivers.len() + self.settings.senders.len() == before {
                    return Err(Refused::Unknown);
                }
                self.settings.link_offsets.remove(&id.0);
                self.statuses.remove(&id.0);
                self.send_statuses.remove(&id.0);
                (Applied::Done, id.0, String::from("removed"))
            }
            Change::RemovePath(endpoint) => {
                let r = self
                    .settings
                    .receivers
                    .iter_mut()
                    .find(|(_, c)| {
                        c.second_path
                            .as_ref()
                            .is_some_and(|p| p.endpoint == endpoint)
                    })
                    .ok_or(Refused::Unknown)?;
                r.1.second_path = None;
                (Applied::Done, r.0 .0, String::from("second path removed"))
            }
            Change::SetMap { id, map } => {
                self.receiver_mut(id)?.map = map;
                (Applied::Done, id.0, String::from("map changed"))
            }
            Change::SetEnabled { id, on } => {
                let line = String::from(if on { "enabled" } else { "disabled" });
                if self.is_sender(id) {
                    self.sender_mut(id)?.enabled = on;
                } else {
                    self.receiver_mut(id)?.enabled = on;
                }
                (Applied::Done, id.0, line)
            }
            Change::SetLabel { id, label } => {
                if self.is_sender(id) {
                    check_text(&label)?;
                    if self
                        .settings
                        .senders
                        .iter()
                        .any(|(s, c)| *s != id && c.name == label)
                    {
                        return Err(Refused::BadText);
                    }
                    self.sender_mut(id)?.name = label.clone();
                } else {
                    if label.len() > MAX_NAME_LEN {
                        return Err(Refused::TooLong);
                    }
                    self.receiver_mut(id)?.label = label.clone();
                }
                (Applied::Done, id.0, format!("labelled {label}"))
            }
            Change::SetSource { id, stream } => {
                if stream.name.len() > MAX_NAME_LEN {
                    return Err(Refused::TooLong);
                }
                let line = format!("receives {}", stream.name);
                self.receiver_mut(id)?.stream = stream;
                (Applied::Done, id.0, line)
            }
            Change::AddSender { sender, at } => {
                if self.settings.senders.len() >= usize::from(self.limits.max_senders) {
                    return Err(Refused::TooMany);
                }
                check_text(&sender.name)?;
                if self
                    .settings
                    .senders
                    .iter()
                    .any(|(_, c)| c.name == sender.name)
                {
                    return Err(Refused::BadText);
                }
                let id = self.take_id();
                let group = match at.group {
                    Some(g) => g,
                    None => self.pick_group(),
                };
                let uid: String = self.aid[..8]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .chain([format!("{:08x}", id.0)])
                    .collect();
                let line = format!("sends {}", sender.name);
                self.settings.senders.push((
                    id,
                    SenderConfig {
                        name: sender.name,
                        enabled: sender.enabled,
                        uid,
                        format: SendFormat::default(),
                        group,
                        port: at.port.unwrap_or(5004),
                        session: at.session.unwrap_or(id.0),
                        sources: sender.sources,
                    },
                ));
                (Applied::Endpoint(id), id.0, line)
            }
            Change::SetSenderSources { id, sources } => {
                self.sender_mut(id)?.sources = sources;
                (Applied::Done, id.0, String::from("sources changed"))
            }
            Change::RepickGroup(id) => {
                self.sender_mut(id)?;
                let group = self.pick_group();
                let s = self.sender_mut(id)?;
                s.group = group;
                let at = format!("{}:{}", s.group, s.port);
                let line = format!("sends to {at}");
                (Applied::Destination(at), id.0, line)
            }
            Change::SetSenderAddress { id, at } => {
                if !self.shapes.moves_sends {
                    return Err(Refused::NotImplemented);
                }
                let s = self.sender_mut(id)?;
                s.group = at.group.unwrap_or(s.group);
                s.port = at.port.unwrap_or(s.port);
                let to = format!("{}:{}", s.group, s.port);
                let line = format!("sends to {to}");
                (Applied::Destination(to), id.0, line)
            }
            #[cfg(feature = "engine")]
            Change::Take(take) => {
                let outputs = self.outputs.len();
                let routes = self.shapes.routes.as_mut();
                let routes = routes.ok_or(Refused::NotImplemented)?;
                let line = format!("take {}", take.name);
                (Applied::Take(routes.take(take, outputs)?), 0, line)
            }
            #[cfg(feature = "engine")]
            Change::PutSet { set, .. } => {
                let routes = self.shapes.routes.as_mut();
                let line = format!("set {} saved", set.name);
                routes.ok_or(Refused::NotImplemented)?.put(set)?;
                self.notices.push(Notice::Sets);
                (Applied::Done, 0, line)
            }
            #[cfg(feature = "engine")]
            Change::TakePlace { place, known } => {
                let routes = self.shapes.routes.as_mut();
                let state = routes.and_then(|r| r.place_state.as_mut());
                let state = state.ok_or(Refused::NotImplemented)?;
                state.device_id = place.device_id;
                state.number = place.number.max(known) + 1;
                state.state = crate::numbers::place_state::LOOKS;
                (Applied::Done, 0, String::from("takes a place"))
            }
            #[cfg(feature = "engine")]
            Change::SetPlacePlays(plays) => {
                use crate::numbers::place_state;
                let routes = self.shapes.routes.as_mut();
                let state = routes.and_then(|r| r.place_state.as_mut());
                let state = state.ok_or(Refused::NotImplemented)?;
                state.state = if plays {
                    place_state::PLAYS
                } else {
                    place_state::SILENT
                };
                (Applied::Done, 0, String::from("place"))
            }
            Change::SetLinkOffset { id, us } => {
                self.receiver_mut(id)?;
                if us > MAX_LINK_OFFSET_US {
                    return Err(Refused::OutOfRange);
                }
                self.settings.link_offsets.insert(id.0, us);
                (Applied::Done, id.0, format!("link offset {us} us"))
            }
            Change::SetClock(c) => {
                self.settings.clock = c;
                self.notices.push(Notice::Clock);
                let line = format!(
                    "clock: domain {}, priority1 {}, priority2 {}{}",
                    c.domain,
                    c.priority1,
                    c.priority2,
                    if c.never_lead { ", never leads" } else { "" }
                );
                (Applied::Done, 0, line)
            }
            Change::SetPowerLossRestore { ono, on } => {
                let i = self
                    .phantom_onos
                    .iter()
                    .position(|o| *o == ono && ono != 0)
                    .ok_or(Refused::Unknown)?;
                self.settings.channels[i].restore = on;
                self.notices.push(Notice::PowerLossRestore);
                let line = format!(
                    "Input {}: phantom power {} after a power loss",
                    i + 1,
                    if on { "restored" } else { "not restored" }
                );
                (Applied::Done, 0, line)
            }
            Change::SetPortName { port, name } => {
                check_text(&name)?;
                let (names, line) = match port {
                    PortRef::Output(n) => (&mut self.outputs, format!("output {n} named {name}")),
                    PortRef::Input(n) => (&mut self.inputs, format!("input {n} named {name}")),
                };
                let (PortRef::Output(n) | PortRef::Input(n)) = port;
                let more = self.more_outputs.iter_mut();
                let more = more.filter(|_| matches!(port, PortRef::Output(_)));
                let slot = usize::from(n)
                    .checked_sub(1)
                    .and_then(|i| names.get_mut(i))
                    .or(more.filter(|(m, _)| *m == n).map(|(_, name)| name).next())
                    .ok_or(Refused::Unknown)?;
                *slot = name;
                self.notices.push(Notice::Ports);
                (Applied::Done, 0, line)
            }
            Change::AddPort { port, name } => {
                let (names, kind, n) = match port {
                    PortRef::Output(n) => (&mut self.outputs, "Output", n),
                    PortRef::Input(n) => (&mut self.inputs, "Input", n),
                };
                if usize::from(n) != names.len() + 1 {
                    return Err(Refused::Unknown);
                }
                let name = if name.is_empty() {
                    format!("{kind} {n}")
                } else {
                    check_text(&name)?;
                    name
                };
                let line = format!("{} {n} added, named {name}", kind.to_lowercase());
                names.push(name);
                self.notices.push(Notice::Ports);
                (Applied::Done, 0, line)
            }
            Change::DeletePort(port) => {
                let (names, kind, n) = match port {
                    PortRef::Output(n) => (&mut self.outputs, "output", n),
                    PortRef::Input(n) => (&mut self.inputs, "input", n),
                };
                if n == 0 || usize::from(n) != names.len() {
                    return Err(Refused::Unknown);
                }
                names.pop();
                self.notices.push(Notice::Ports);
                (Applied::Done, 0, format!("{kind} {n} removed"))
            }
            Change::SetObjectLabel { object, label } => {
                if label.len() > MAX_NAME_LEN {
                    return Err(Refused::TooLong);
                }
                let line = format!("{} labelled {label}", object.role());
                self.settings.labels.insert(object, label);
                (Applied::Done, 0, line)
            }
            Change::Restart => {
                self.pending = Some(Pending::Restart);
                return Ok((Applied::Done, 0, String::from("restart asked")));
            }
            Change::FactoryReset => {
                self.pending = Some(Pending::FactoryReset);
                return Ok((Applied::Done, 0, String::from("factory reset asked")));
            }
            #[cfg(feature = "engine")]
            Change::SetTrustedLeaders(list) => {
                let e = self.engine.as_mut().ok_or(Refused::NotImplemented)?;
                let line = match &list {
                    Some(l) => format!("trusted leaders set: {}", l.len()),
                    None => String::from("trusted leaders off"),
                };
                e.trusted_leaders = list;
                self.notices.push(Notice::ClockGuards);
                (Applied::Done, 0, line)
            }
            #[cfg(feature = "engine")]
            Change::MoveSpeakers { id } => {
                let e = self.engine.as_mut().ok_or(Refused::NotImplemented)?;
                let speakers = e.output_groups.iter_mut().find(|g| g.kind == 1);
                let speakers = speakers.ok_or(Refused::Unknown)?;
                if speakers.next_id != id {
                    return Err(Refused::OutOfRange);
                }
                speakers.now = speakers.next.clone();
                speakers.state = 1;
                self.notices.push(Notice::Ports);
                (Applied::Done, 0, String::from("speakers moved"))
            }
            #[cfg(feature = "engine")]
            change @ (Change::AddDanteLine { .. }
            | Change::RemoveDanteLine { .. }
            | Change::SetDanteRoute { .. }
            | Change::AcceptDanteReceiver { .. }
            | Change::SetDanteDelay { .. }
            | Change::SetDanteChain(_)
            | Change::PutDanteDocument(_)
            | Change::SetDanteSetUp { .. }
            | Change::AddDanteBlock { .. }
            | Change::RenameDanteBlock { .. }
            | Change::SetDanteLabel { .. }
            | Change::SetDanteBlockDelay { .. }
            | Change::SetDanteBlockHome { .. }
            | Change::TakeOverDanteBlocks(_)
            | Change::SetDanteBlockChain(_)
            | Change::SetDanteBlockOrder { .. }
            | Change::RebalanceDanteBlocks) => {
                let e = self.engine.as_mut().ok_or(Refused::NotImplemented)?;
                let applied = e.edit_dante(change)?;
                self.notices.push(Notice::DanteLines);
                (applied, 0, String::from("Dante lines changed"))
            }
            #[cfg(feature = "engine")]
            Change::AcceptStep { by_ns } => {
                let e = self.engine.as_mut().ok_or(Refused::NotImplemented)?;
                if e.step_held != Some(by_ns) {
                    return Err(Refused::Unknown);
                }
                e.step_held = None;
                self.notices.push(Notice::ClockGuards);
                (
                    Applied::Done,
                    0,
                    format!("held step of {by_ns} ns accepted"),
                )
            }
            // The face keeps counter offsets itself: never applied here.
            _ => return Err(Refused::NotImplemented),
        })
    }
}

#[cfg(feature = "engine")]
impl VirtualHost {
    /// Makes the device an engine (capability bit 4) with these facts, or
    /// no longer one.
    pub fn set_engine(&mut self, engine: Option<VirtualEngine>) {
        let on = engine.is_some();
        self.engine = engine;
        let caps = if on {
            self.caps | (1 << caps::ENGINE_FACTS)
        } else {
            self.caps & !(1 << caps::ENGINE_FACTS)
        };
        self.set_caps(caps);
    }

    /// The engine's facts, to change them; a change of a list raises its
    /// generation and is told at the next announce.
    pub fn engine_mut(&mut self) -> Option<&mut VirtualEngine> {
        let e = self.engine.as_mut()?;
        self.notices.extend([
            Notice::StreamsSeen,
            Notice::DevicesFound,
            Notice::Alerts,
            Notice::Event,
            Notice::ClockGuards,
            Notice::Ports,
            Notice::DanteLines,
        ]);
        Some(e)
    }
}

/// An engine's facts, in memory.
#[cfg(feature = "engine")]
#[derive(Clone, Debug, Default)]
pub struct VirtualEngine {
    pub streams_seen: Vec<crate::wire::StreamSeenEntry>,
    pub streams_generation: u32,
    pub devices_found: Vec<crate::wire::FoundDeviceEntry>,
    pub devices_generation: u32,
    pub web_url: String,
    pub alerts: Vec<crate::wire::AlertEntry>,
    pub health: crate::wire::HealthEntry,
    /// Oldest first.
    pub clock_points: Vec<crate::wire::ClockPointEntry>,
    /// Oldest first.
    pub events: Vec<crate::wire::EventEntry>,
    pub events_generation: u32,
    pub metrics_url: String,
    /// The trusted-leader list ([`Change::SetTrustedLeaders`]); `None`,
    /// off.
    pub trusted_leaders: Option<Vec<String>>,
    /// The step the step guard holds, in nanoseconds.
    pub step_held: Option<i64>,
    /// The groups of its outputs; [`Change::MoveSpeakers`] opens the one of
    /// kind 1.
    pub output_groups: Vec<crate::wire::OutputGroupEntry>,
    /// The Dante lines it carries; `None`, it does not do them.
    pub dante: Option<crate::wire::DanteLinesEntry>,
    /// Its Dante document. [`Change::PutDanteDocument`] keeps the longer of
    /// two: the real rule is a host's own.
    pub dante_document: Option<Vec<u8>>,
    /// The Dante output blocks it has (class version 7); `None`, it has
    /// none. An engine with them answers NotImplemented to the lines' own
    /// members, and the members kept work on them.
    pub dante_blocks: Option<crate::wire::DanteBlocksEntry>,
    /// What it tells another engine of the chain (GetDantePresence); `None`,
    /// it answers NotImplemented.
    pub dante_presence: Option<crate::wire::DantePresenceEntry>,
    /// What its alerts say as numbers and details; `None`, it numbers
    /// nothing.
    pub alert_details: Option<Vec<crate::wire::AlertDetailsEntry>>,
    /// The PTP clocks it hears; `None`, it does not look.
    pub clocks_heard: Option<Vec<crate::wire::ClockHeardEntry>>,
}

#[cfg(feature = "engine")]
impl VirtualEngine {
    fn edit_dante(&mut self, change: Change) -> Result<Applied, Refused> {
        use crate::numbers::{
            dante_document, dante_line, dante_line_flags, dante_receiver, dante_source,
        };
        use crate::wire::{DanteCarrierEntry, DanteChannelEntry, DanteLineEntry};

        if self.dante_blocks.is_some() {
            return self.edit_blocks(change);
        }
        let d = self.dante.as_mut().ok_or(Refused::NotImplemented)?;
        let at = |d: &crate::wire::DanteLinesEntry, uid: [u8; 16]| {
            let found = d.lines.iter().position(|l| l.uid == uid);
            found.ok_or(Refused::Unknown)
        };
        match change {
            Change::AddDanteLine { receiver, channels } => {
                if d.lines.len() >= usize::from(d.max_lines) {
                    return Err(Refused::TooMany);
                }
                let taken = |n: u16| d.lines.iter().any(|l| l.number == n);
                let number = (1..=u16::MAX).find(|n| !taken(*n));
                let number = number.ok_or(Refused::TooMany)?;
                let mut uid = [0xda; 16];
                uid[14..].copy_from_slice(&number.to_be_bytes());
                let silent = DanteChannelEntry {
                    state: dante_source::NONE,
                    ..Default::default()
                };
                d.lines.push(DanteLineEntry {
                    uid,
                    number,
                    name: format!("Anyway Out {number}"),
                    group: format!("239.69.200.{number}"),
                    port: 5004,
                    channels: alloc::vec![silent; usize::from(channels)],
                    receiver,
                    receiver_state: dante_receiver::HERE,
                    changes: 1,
                    state: dante_line::SENDING,
                    ..Default::default()
                });
                return Ok(Applied::DanteLine(uid));
            }
            Change::RemoveDanteLine { uid } => {
                let i = at(d, uid)?;
                d.lines.remove(i);
            }
            Change::SetDanteRoute {
                uid,
                channel,
                source,
            } => {
                let i = at(d, uid)?;
                let line = &mut d.lines[i];
                let c = usize::from(channel).checked_sub(1);
                let c = c.and_then(|c| line.channels.get_mut(c));
                *c.ok_or(Refused::OutOfRange)? = DanteChannelEntry {
                    state: match source {
                        Some(_) => dante_source::SENT,
                        None => dante_source::NONE,
                    },
                    source: source.unwrap_or_default(),
                    text: String::new(),
                };
                line.changes += 1;
            }
            Change::AcceptDanteReceiver { uid, device_id } => {
                let i = at(d, uid)?;
                let line = &mut d.lines[i];
                line.receiver.device_id = device_id;
                line.receiver_state = dante_receiver::HERE;
                line.heard = [0; 16];
                line.changes += 1;
            }
            Change::SetDanteSetUp { uid, set_up } => {
                let i = at(d, uid)?;
                let line = &mut d.lines[i];
                match set_up {
                    true => line.flags |= dante_line_flags::SET_UP,
                    false => line.flags &= !dante_line_flags::SET_UP,
                }
                line.changes += 1;
            }
            Change::SetDanteDelay { ms } => d.delay_ms = ms,
            Change::SetDanteChain(ids) => {
                if ids.len() > 1 {
                    return Err(Refused::OutOfRange);
                }
                let carrier = |device_id| DanteCarrierEntry {
                    device_id,
                    ..Default::default()
                };
                d.chain = ids.into_iter().map(carrier).collect();
            }
            Change::PutDanteDocument(given) => {
                let here = self.dante_document.as_ref().map_or(0, Vec::len);
                if given.len() <= here {
                    return Ok(Applied::DanteDocument(dante_document::KEPT));
                }
                self.dante_document = Some(given);
                return Ok(Applied::DanteDocument(dante_document::GIVEN));
            }
            _ => return Err(Refused::NotImplemented),
        }
        Ok(Applied::Done)
    }

    /// The blocks' part of [`Self::edit_dante`]: sizes 1, 2, 4 and 8, and
    /// as many blocks as the home's `max_blocks` (an engine of the chain).
    fn edit_blocks(&mut self, change: Change) -> Result<Applied, Refused> {
        use crate::numbers::{dante_document, dante_line, dante_line_flags, dante_source};
        use crate::wire::{DanteBlockChannelEntry, DanteBlockEntry, DanteEngineEntry};

        let d = self.dante_blocks.as_mut().ok_or(Refused::NotImplemented)?;
        let at = |d: &crate::wire::DanteBlocksEntry, uid: [u8; 16]| {
            let found = d.blocks.iter().position(|b| b.uid == uid);
            found.ok_or(Refused::Unknown)
        };
        let away = |b: &mut DanteBlockEntry| match b.sender != b.home {
            true => b.flags |= dante_line_flags::AWAY_FROM_HOME,
            false => b.flags &= !dante_line_flags::AWAY_FROM_HOME,
        };
        match change {
            Change::AddDanteBlock {
                name,
                channels,
                home,
            } => {
                if ![1, 2, 4, 8].contains(&channels) {
                    return Err(Refused::OutOfRange);
                }
                let engine = d.chain.iter().find(|e| e.device_id == home);
                let engine = engine.ok_or(Refused::Unknown)?;
                let homed = d.blocks.iter().filter(|b| b.home == home).count();
                if homed >= usize::from(engine.max_blocks) {
                    return Err(Refused::TooMany);
                }
                let taken = |n: u16| d.blocks.iter().any(|b| b.number == n);
                let number = (1..=u16::MAX).find(|n| !taken(*n));
                let number = number.ok_or(Refused::TooMany)?;
                let mut uid = [0xdb; 16];
                uid[14..].copy_from_slice(&number.to_be_bytes());
                let silent = DanteBlockChannelEntry {
                    state: dante_source::NONE,
                    ..Default::default()
                };
                d.blocks.push(DanteBlockEntry {
                    uid,
                    number,
                    name,
                    group: format!("239.69.201.{number}"),
                    port: 5004,
                    channels: alloc::vec![silent; usize::from(channels)],
                    delay_ms: 5,
                    home,
                    sender: home,
                    changes: 1,
                    state: dante_line::SENDING,
                    ..Default::default()
                });
                return Ok(Applied::DanteLine(uid));
            }
            Change::RemoveDanteLine { uid } => {
                let i = at(d, uid)?;
                d.blocks.remove(i);
            }
            Change::RenameDanteBlock { uid, name } => {
                let i = at(d, uid)?;
                d.blocks[i].name = name;
                d.blocks[i].changes += 1;
            }
            Change::SetDanteLabel {
                uid,
                channel,
                label,
            } => {
                let i = at(d, uid)?;
                let c = usize::from(channel).checked_sub(1);
                let c = c.and_then(|c| d.blocks[i].channels.get_mut(c));
                c.ok_or(Refused::OutOfRange)?.label = label;
                d.blocks[i].changes += 1;
            }
            Change::SetDanteRoute {
                uid,
                channel,
                source,
            } => {
                let i = at(d, uid)?;
                let block = &mut d.blocks[i];
                let c = usize::from(channel).checked_sub(1);
                let c = c.and_then(|c| block.channels.get_mut(c));
                let c = c.ok_or(Refused::OutOfRange)?;
                c.state = match source {
                    Some(_) => dante_source::SENT,
                    None => dante_source::NONE,
                };
                c.source = source.unwrap_or_default();
                c.text = String::new();
                block.changes += 1;
            }
            Change::SetDanteBlockDelay { uid, ms } => {
                let i = at(d, uid)?;
                d.blocks[i].delay_ms = ms;
                d.blocks[i].changes += 1;
            }
            Change::SetDanteBlockHome { uid, home } => {
                let i = at(d, uid)?;
                let block = &mut d.blocks[i];
                block.home = home;
                block.changes += 1;
                away(block);
            }
            // The engine `id` sends what it is home of.
            Change::TakeOverDanteBlocks(id) => {
                if !d.chain.iter().any(|e| e.device_id == id) {
                    return Err(Refused::Unknown);
                }
                for b in d.blocks.iter_mut().filter(|b| b.home == id) {
                    b.sender = id;
                    away(b);
                }
            }
            // The blocks named come first, in that order; the others keep
            // theirs after them.
            Change::SetDanteBlockOrder { uids, .. } => {
                if uids.iter().any(|u| at(d, *u).is_err()) {
                    return Err(Refused::Unknown);
                }
                let mut first = Vec::new();
                for u in &uids {
                    first.push(d.blocks.remove(at(d, *u)?));
                }
                first.append(&mut d.blocks);
                d.blocks = first;
            }
            // Each block back with its home.
            Change::RebalanceDanteBlocks => {
                for b in d.blocks.iter_mut() {
                    b.sender = b.home;
                    away(b);
                }
            }
            Change::SetDanteBlockChain(ranked) => {
                if ranked.len() > 2 {
                    return Err(Refused::OutOfRange);
                }
                let engine = |(device_id, rank)| DanteEngineEntry {
                    device_id,
                    rank,
                    max_blocks: 16,
                    max_channels: 128,
                    ..Default::default()
                };
                d.chain = ranked.into_iter().map(engine).collect();
            }
            Change::PutDanteDocument(given) => {
                let here = self.dante_document.as_ref().map_or(0, Vec::len);
                if given.len() <= here {
                    return Ok(Applied::DanteDocument(dante_document::KEPT));
                }
                self.dante_document = Some(given);
                return Ok(Applied::DanteDocument(dante_document::GIVEN));
            }
            _ => return Err(Refused::NotImplemented),
        }
        Ok(Applied::Done)
    }
}

#[cfg(feature = "engine")]
fn page<T: Clone>(
    all: &[T],
    start: u32,
    count: u16,
    out: &mut Vec<T>,
    generation: u32,
) -> crate::engine::Page {
    let start = (start as usize).min(all.len());
    let end = start.saturating_add(usize::from(count)).min(all.len());
    out.extend_from_slice(&all[start..end]);
    crate::engine::Page {
        total: all.len() as u32,
        generation,
    }
}

#[cfg(feature = "engine")]
impl crate::engine::EngineFacts for VirtualEngine {
    fn streams_seen(
        &self,
        start: u32,
        count: u16,
        out: &mut Vec<crate::wire::StreamSeenEntry>,
    ) -> crate::engine::Page {
        page(
            &self.streams_seen,
            start,
            count,
            out,
            self.streams_generation,
        )
    }

    fn devices_found(
        &self,
        start: u32,
        count: u16,
        out: &mut Vec<crate::wire::FoundDeviceEntry>,
    ) -> crate::engine::Page {
        page(
            &self.devices_found,
            start,
            count,
            out,
            self.devices_generation,
        )
    }

    fn web_url(&self) -> &str {
        &self.web_url
    }

    fn alerts(&self, out: &mut Vec<crate::wire::AlertEntry>) {
        out.extend_from_slice(&self.alerts);
    }

    fn health(&self) -> crate::wire::HealthEntry {
        self.health.clone()
    }

    fn clock_history(&self, count: u16, out: &mut Vec<crate::wire::ClockPointEntry>) {
        out.extend(
            self.clock_points
                .iter()
                .rev()
                .take(usize::from(count))
                .cloned(),
        );
    }

    fn events(
        &self,
        start: u32,
        count: u16,
        out: &mut Vec<crate::wire::EventEntry>,
    ) -> crate::engine::Page {
        let newest_first: Vec<_> = self.events.iter().rev().cloned().collect();
        page(&newest_first, start, count, out, self.events_generation)
    }

    fn events_since(&self, seq: u64, out: &mut Vec<crate::wire::EventEntry>) {
        out.extend(self.events.iter().filter(|e| e.seq > seq).cloned());
    }

    fn metrics_url(&self) -> &str {
        &self.metrics_url
    }

    fn trusted_leaders(&self, out: &mut Vec<String>) -> bool {
        match &self.trusted_leaders {
            Some(list) => {
                out.extend_from_slice(list);
                true
            }
            None => false,
        }
    }

    fn step_held(&self) -> Option<i64> {
        self.step_held
    }

    fn output_groups(&self, out: &mut Vec<crate::wire::OutputGroupEntry>) {
        out.extend_from_slice(&self.output_groups);
    }

    fn dante_lines(&self) -> Option<crate::wire::DanteLinesEntry> {
        self.dante.clone()
    }

    fn dante_document(&self) -> Option<Vec<u8>> {
        self.dante_document.clone()
    }

    fn dante_blocks(&self) -> Option<crate::wire::DanteBlocksEntry> {
        self.dante_blocks.clone()
    }

    fn dante_presence(&self) -> Option<crate::wire::DantePresenceEntry> {
        self.dante_presence.clone()
    }

    fn clocks_heard(
        &self,
        start: u32,
        count: u16,
        out: &mut Vec<crate::wire::ClockHeardEntry>,
    ) -> Option<crate::engine::Page> {
        Some(page(self.clocks_heard.as_ref()?, start, count, out, 0))
    }

    fn alert_details(&self) -> Option<Vec<crate::wire::AlertDetailsEntry>> {
        self.alert_details.clone()
    }
}

/// A minimal reading of a description: each `a=rtpmap:` line's encoding,
/// rate and channels, and `a=ptime:`.
pub fn read_sdp(sdp: &str) -> Option<StreamFacts> {
    let mut first: Option<StreamFacts> = None;
    let mut widest = 0u16;
    let mut ptime_us = 1_000u32;
    for line in sdp.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("a=rtpmap:") {
            let (_, format) = rest.split_once(' ')?;
            let mut parts = format.split('/');
            let encoding = parts.next()?.to_string();
            let rate: u32 = parts.next()?.parse().ok()?;
            let channels: u16 = match parts.next() {
                Some(c) => c.parse().ok()?,
                None => 1,
            };
            widest = widest.max(channels);
            if first.is_none() {
                first = Some(StreamFacts {
                    channels,
                    widest: 0,
                    encoding,
                    sample_rate: rate,
                    packet_time_us: 0,
                });
            }
        } else if let Some(ms) = line.strip_prefix("a=ptime:") {
            let (whole, frac) = ms.split_once('.').unwrap_or((ms, ""));
            let whole: u32 = whole.parse().ok()?;
            let mut us = whole * 1_000;
            let mut scale = 100;
            for d in frac.bytes().take(3) {
                us += u32::from(d.checked_sub(b'0')?) * scale;
                scale /= 10;
            }
            ptime_us = us;
        }
    }
    first.map(|f| StreamFacts {
        widest,
        packet_time_us: ptime_us,
        ..f
    })
}

impl Host for VirtualHost {
    fn takes_send_gaps(&self) -> bool {
        self.shapes.send_gaps
    }
    fn moves_sends(&self) -> bool {
        self.shapes.moves_sends
    }
    fn checks(&self) -> Option<Vec<crate::wire::CheckEntry>> {
        self.shapes.checks.clone()
    }
    fn report(&self) -> Result<crate::wire::ReportEntry, Refused> {
        self.shapes.report.clone().ok_or(Refused::NotImplemented)
    }
    fn identifies(&self) -> Option<String> {
        self.shapes.identify.clone()
    }
    #[cfg(feature = "engine")]
    fn routes(&self) -> Option<&dyn crate::routes::RoutesFacts> {
        let routes = self.shapes.routes.as_ref()?;
        Some(routes)
    }
    fn instance(&self) -> Option<[u8; 16]> {
        self.instance
    }
    fn info(&self) -> DeviceFacts {
        DeviceFacts {
            aid: self.aid,
            caps: self.caps,
            state: self.state,
            boot_counter: self.boot_counter,
            restart_count: self.restart_count,
            uptime_s: self.now_ms.saturating_sub(self.booted_ms) / 1000,
            limits: self.limits,
            updating: self.updating,
        }
    }

    fn now(&self) -> FaceTime {
        match self.time_of_day.clone() {
            Some(time) => FaceTime {
                mono_ms: self.now_ms,
                time,
                source: TimeSource::System,
            },
            None => FaceTime::mono(self.now_ms),
        }
    }

    fn name(&self) -> &str {
        &self.settings.name
    }

    fn receivers(&self, f: &mut dyn FnMut(EndpointId, &ReceiverConfig, Option<&ReceiverStatus>)) {
        for (id, c) in &self.settings.receivers {
            f(*id, c, self.statuses.get(&id.0));
        }
    }

    fn senders(&self, f: &mut dyn FnMut(EndpointId, &SenderConfig, Option<&SenderStatus>)) {
        for (id, c) in &self.settings.senders {
            f(*id, c, self.send_statuses.get(&id.0));
        }
    }

    fn ports(&self) -> Ports<'_> {
        Ports {
            outputs: &self.outputs,
            inputs: &self.inputs,
        }
    }

    fn more_outputs(&self, f: &mut dyn FnMut(u16, &str)) {
        for (n, name) in &self.more_outputs {
            f(*n, name);
        }
    }

    fn device_states(&self) -> &[DeviceState] {
        &self.device_states
    }

    fn clock(&self) -> Option<ClockStatus> {
        let c = self.settings.clock;
        Some(ClockStatus {
            entry: ClockEntry {
                domain: c.domain,
                ..self.clock.clone()
            },
            settings: c,
        })
    }

    fn latencies(&self, f: &mut dyn FnMut(EndpointId, Latency)) {
        for (id, _) in &self.settings.receivers {
            let us = self
                .settings
                .link_offsets
                .get(&id.0)
                .copied()
                .unwrap_or(DEFAULT_LINK_OFFSET_US);
            f(*id, Latency::LinkOffset(us));
        }
        for (id, _) in &self.settings.senders {
            f(*id, Latency::Input(INPUT_LATENCY_US));
        }
    }

    fn power_loss_restore(&self, f: &mut dyn FnMut(u32, bool)) {
        for (i, ono) in self.phantom_onos.iter().enumerate() {
            if *ono != 0 {
                f(
                    *ono,
                    self.settings.channels.get(i).is_some_and(|c| c.restore),
                );
            }
        }
    }

    fn stream_facts(&self, sdp: &str) -> Option<StreamFacts> {
        read_sdp(sdp)
    }

    fn takes_send_address(&self) -> bool {
        self.takes_address
    }

    fn takes_unicast_send_address(&self) -> bool {
        self.takes_unicast
    }

    fn control_network(&self) -> ControlNetworkFacts {
        self.control.clone()
    }

    fn device_role(&self) -> &str {
        &self.settings.role
    }

    fn object_label(&self, object: FaceObject) -> Option<String> {
        self.settings.labels.get(&object).cloned()
    }

    fn text_details(&self, texts: &[String]) -> Option<Vec<Vec<crate::wire::PartEntry>>> {
        let known = self.shapes.texts.as_ref()?;
        let parts = |t| known.get(t).cloned().unwrap_or_default();
        Some(texts.iter().map(parts).collect())
    }

    fn refusal(&mut self) -> Option<crate::wire::ReasonEntry> {
        self.shapes.reason.clone()
    }

    fn apply(
        &mut self,
        _now: FaceTime,
        src: &ChangeSource,
        change: Change,
    ) -> Result<Applied, Refused> {
        let endpoints = !matches!(
            change,
            Change::Rename(_)
                | Change::SetDeviceRole(_)
                | Change::SetClock(_)
                | Change::SetPowerLossRestore { .. }
                | Change::SetLinkOffset { .. }
                | Change::Restart
                | Change::FactoryReset
                | Change::SetPortName { .. }
                | Change::AddPort { .. }
                | Change::DeletePort(_)
                | Change::SetObjectLabel { .. }
                | Change::SetTrustedLeaders(_)
                | Change::MoveSpeakers { .. }
                | Change::AddDanteLine { .. }
                | Change::RemoveDanteLine { .. }
                | Change::SetDanteRoute { .. }
                | Change::AcceptDanteReceiver { .. }
                | Change::SetDanteDelay { .. }
                | Change::SetDanteChain(_)
                | Change::PutDanteDocument(_)
                | Change::SetDanteSetUp { .. }
                | Change::AddDanteBlock { .. }
                | Change::RenameDanteBlock { .. }
                | Change::SetDanteLabel { .. }
                | Change::SetDanteBlockDelay { .. }
                | Change::SetDanteBlockHome { .. }
                | Change::TakeOverDanteBlocks(_)
                | Change::SetDanteBlockChain(_)
                | Change::SetDanteBlockOrder { .. }
                | Change::RebalanceDanteBlocks
                | Change::AcceptStep { .. }
        );
        #[cfg(feature = "engine")]
        let endpoints = endpoints
            && !matches!(
                change,
                Change::Take(_)
                    | Change::PutSet { .. }
                    | Change::TakePlace { .. }
                    | Change::SetPlacePlays(_)
            );
        let before = self.settings.clone();
        #[cfg(feature = "engine")]
        let routes = self.shapes.routes.clone();
        let names = (self.outputs.clone(), self.inputs.clone());
        let told = self.notices.len();
        let pending = matches!(change, Change::Restart | Change::FactoryReset);
        let (applied, endpoint, line) = self.make(change)?;
        if !pending {
            if let Err(e) = self.save() {
                self.settings = before;
                #[cfg(feature = "engine")]
                {
                    self.shapes.routes = routes;
                }
                (self.outputs, self.inputs) = names;
                self.notices.truncate(told);
                return Err(e);
            }
        }
        if endpoints {
            self.notices.push(Notice::Endpoints);
        }
        self.line(endpoint, line, src.source());
        Ok(applied)
    }

    fn take_notices(&mut self, out: &mut Vec<Notice>) {
        out.append(&mut self.notices);
    }

    fn authorize(&self, _src: &ChangeSource, _change: &Change) -> Result<(), Refusal> {
        if self.refuse {
            Err(Refusal::PermissionDenied)
        } else {
            Ok(())
        }
    }

    fn history(&self) -> &History {
        &self.history
    }

    #[cfg(feature = "engine")]
    fn engine(&self) -> Option<&dyn crate::engine::EngineFacts> {
        self.engine
            .as_ref()
            .map(|e| e as &dyn crate::engine::EngineFacts)
    }
}

#[cfg(feature = "std")]
impl anyway_control_device::controls::preamp::PreampHook for crate::MutexCell<VirtualHost> {
    fn device_lock(&self) -> anyway_control_device::controls::preamp::DeviceLock {
        use anyway_control_device::controls::preamp::DeviceLock;
        let h = self.lock();
        match (h.info().locked(), h.lock_holder) {
            (false, _) => DeviceLock::Off,
            (true, Some(s)) => DeviceLock::Session(s),
            (true, None) => DeviceLock::Unit,
        }
    }

    fn mute_send(&mut self, channel: u16) {
        self.lock().preamp_mute_send(channel);
    }

    fn set_mute(&mut self, channel: u16, muted: bool) -> Result<(), OcaStatus> {
        self.lock().preamp_set_mute(channel, muted)
    }

    fn set_low_cut(
        &mut self,
        channel: u16,
        low_cut: anyway_control_device::controls::preamp::LowCut,
    ) -> Result<(), OcaStatus> {
        self.lock()
            .preamp_set_low_cut(channel, low_cut.enabled, low_cut.hz, low_cut.order)
    }

    fn set_pad(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus> {
        self.lock().preamp_set_pad(channel, on)
    }

    fn set_phantom(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus> {
        self.lock().preamp_set_phantom(channel, on)
    }

    fn set_gain(&mut self, channel: u16, db: f32) -> Result<f32, OcaStatus> {
        self.lock().preamp_set_gain(channel, db)
    }

    fn save(
        &mut self,
        _channel: u16,
        _item: anyway_control_device::controls::preamp::PreampItem,
    ) -> Result<(), OcaStatus> {
        self.lock().preamp_save()
    }

    fn save_lazy(
        &mut self,
        channel: u16,
        _item: anyway_control_device::controls::preamp::PreampItem,
    ) {
        self.lock().preamp_save_lazy(channel);
    }
}

/// The virtual release signature of an image: FNV-1a of the whole image,
/// header included, big-endian. A real device checks a P-256 signature by
/// the release key; the virtual one only shows where that check sits.
pub fn virtual_signature(image: &[u8]) -> [u8; 4] {
    fnv(image).to_be_bytes()
}

/// The virtual signature of an image by owner key `key`: FNV-1a of the key
/// and the image.
pub fn owner_signature(key: &[u8; 4], image: &[u8]) -> [u8; 4] {
    let mut all = Vec::with_capacity(4 + image.len());
    all.extend_from_slice(key);
    all.extend_from_slice(image);
    fnv(&all).to_be_bytes()
}

/// How long a press on the unit keeps the owner-install window open, in ms:
/// 30 s, like the claim press.
pub const OWNER_WINDOW_MS: u64 = 30_000;

/// The model code of the virtual device's images.
pub const VIRTUAL_MODEL: [u8; 4] = *b"VDEV";

/// Why an owner key was not enrolled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnrolError {
    /// No press on the unit opened the owner-install window, or its 30 s
    /// have passed.
    NoPress,
}

/// Two firmware slots: an update writes the slot not running, reboots into
/// it on trial, and the image confirms itself or the next boot returns to
/// the old slot. An image is taken when signed by the release key, or by
/// an owner key enrolled on the unit after a press on it (the owner runs
/// their own firmware): that one runs as unofficial firmware (state bit 5)
/// until an image by the release key replaces it.
#[derive(Clone, Debug)]
pub struct VirtualFirmware {
    slots: [ComponentVersion; 2],
    /// Whether each slot holds an image by an owner key.
    unofficial: [bool; 2],
    running: usize,
    image: Vec<u8>,
    staged: Option<(ComponentVersion, bool)>,
    reboot: bool,
    trial: bool,
    reverted: bool,
    /// When the owner-install window closes, while it is open.
    window: Option<u64>,
    owner_key: Option<[u8; 4]>,
    /// The device lock.
    pub locked: bool,
    /// A hosted program, updated by its operating system.
    pub hosted: bool,
    /// The largest image taken, header included.
    pub max_image: usize,
}

impl VirtualFirmware {
    /// Slot A running `version` (official), slot B empty.
    pub fn new(version: ComponentVersion) -> VirtualFirmware {
        let empty = ComponentVersion {
            component: MAIN_IMAGE,
            major: 0,
            minor: 0,
            build: 0,
        };
        VirtualFirmware {
            slots: [version, empty],
            unofficial: [false; 2],
            running: 0,
            image: Vec::new(),
            staged: None,
            reboot: false,
            trial: false,
            reverted: false,
            window: None,
            owner_key: None,
            locked: false,
            hosted: false,
            max_image: 64 * 1024,
        }
    }

    /// The version running.
    pub fn running(&self) -> ComponentVersion {
        self.slots[self.running]
    }

    /// Whether the image running is on trial (state bit 4).
    pub fn on_trial(&self) -> bool {
        self.trial
    }

    /// Whether the old slot came back after a trial (state bit 2).
    pub fn reverted(&self) -> bool {
        self.reverted
    }

    /// Whether the image running is by an owner key (state bit 5).
    pub fn unofficial(&self) -> bool {
        self.unofficial[self.running]
    }

    /// A press on the unit at `now_ms`: opens the owner-install window
    /// (state bit 6) for [`OWNER_WINDOW_MS`], or until a key is enrolled.
    pub fn press(&mut self, now_ms: u64) {
        self.window = Some(now_ms + OWNER_WINDOW_MS);
    }

    /// The time is `now_ms`: a window open for its 30 s closes.
    pub fn tick(&mut self, now_ms: u64) {
        if self.window.is_some_and(|end| now_ms >= end) {
            self.window = None;
        }
    }

    /// Enrols `key` as the owner's, on the unit, at `now_ms`: only while
    /// the window a press opened is open. Closes it.
    pub fn enrol_owner(&mut self, key: [u8; 4], now_ms: u64) -> Result<(), EnrolError> {
        self.tick(now_ms);
        if self.window.is_none() {
            return Err(EnrolError::NoPress);
        }
        self.window = None;
        self.owner_key = Some(key);
        Ok(())
    }

    /// Whether an owner key is enrolled.
    pub fn owner_enrolled(&self) -> bool {
        self.owner_key.is_some()
    }

    /// The device's factory reset: the owner key is cleared and the window
    /// closed, so a new owner presses again. The slots are kept.
    pub fn factory_reset(&mut self) {
        self.owner_key = None;
        self.window = None;
    }

    /// The state bits the slots set: failsafe (2), trial (4), unofficial
    /// firmware (5), owner-install window (6).
    pub fn state_bits(&self) -> u32 {
        (u32::from(self.trial) << st::FIRMWARE_TRIAL)
            | (u32::from(self.reverted) << st::FAILSAFE)
            | (u32::from(self.unofficial()) << st::UNOFFICIAL_FIRMWARE)
            | (u32::from(self.window.is_some()) << st::OWNER_INSTALL_OPEN)
    }

    /// Whether EndUpdateProcess asked for the reboot into the new slot.
    pub fn reboot_asked(&self) -> bool {
        self.reboot
    }

    /// A boot: into the new slot on trial when one is staged; else, after a
    /// trial that was not confirmed (the watchdog fired), back to the old
    /// slot. Returns the reset cause.
    pub fn boot(&mut self) -> OcaResetCause {
        if self.reboot {
            self.reboot = false;
            self.running = 1 - self.running;
            self.trial = true;
            self.reverted = false;
            return OcaResetCause::Upgrade;
        }
        if self.trial {
            self.trial = false;
            self.running = 1 - self.running;
            self.reverted = true;
            return OcaResetCause::InternalError;
        }
        OcaResetCause::PowerOn
    }

    /// The new image's self-check passed: it stays.
    pub fn confirm(&mut self) {
        self.trial = false;
    }
}

impl FirmwareHost for VirtualFirmware {
    fn versions(&self) -> Vec<ComponentVersion> {
        alloc::vec![self.running()]
    }

    fn model_code(&self) -> [u8; 4] {
        VIRTUAL_MODEL
    }

    fn locked(&self) -> bool {
        self.locked
    }

    fn hosted(&self) -> bool {
        self.hosted
    }

    fn start(&mut self) -> Result<(), OcaStatus> {
        self.image.clear();
        self.staged = None;
        Ok(())
    }

    fn begin(&mut self, component: u16) -> Result<(), OcaStatus> {
        if component != MAIN_IMAGE {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        self.image.clear();
        Ok(())
    }

    fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), OcaStatus> {
        if offset != self.image.len() as u64 {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        if self.image.len() + data.len() > self.max_image {
            return Err(OcaStatus::BufferOverflow);
        }
        self.image.extend_from_slice(data);
        Ok(())
    }

    fn verify(&mut self, signature: &[u8]) -> Result<(), OcaStatus> {
        let header = ImageHeader::parse(&self.image).map_err(|_| OcaStatus::ProcessingFailed)?;
        let body = self.image.len() - IMAGE_HEADER_LEN;
        if header.length as usize != body || header.version.component != MAIN_IMAGE {
            return Err(OcaStatus::ProcessingFailed);
        }
        let unofficial = if signature == virtual_signature(&self.image) {
            false
        } else if self
            .owner_key
            .is_some_and(|k| signature == owner_signature(&k, &self.image))
        {
            true
        } else {
            return Err(OcaStatus::ProcessingFailed);
        };
        self.staged = Some((header.version, unofficial));
        Ok(())
    }

    fn finish(&mut self) -> Result<(), OcaStatus> {
        let (version, unofficial) = self.staged.ok_or(OcaStatus::InvalidRequest)?;
        let slot = 1 - self.running;
        self.slots[slot] = version;
        self.unofficial[slot] = unofficial;
        Ok(())
    }

    fn end(&mut self) -> Result<(), OcaStatus> {
        if self.staged.take().is_some() {
            self.reboot = true;
        }
        Ok(())
    }

    fn abandon(&mut self) {
        self.image.clear();
        self.staged = None;
    }
}
