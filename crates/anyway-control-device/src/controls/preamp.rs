// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A microphone preamp channel as the device core draws it (AES70-1-2024
//! Annex B.3, Figure 19): one block per channel (`Input 1`, `Input 2`, ...)
//! holding a gain, a pad switch, a phantom power switch, a low cut, a peak
//! meter and a mute, and the rules of the device core for them:
//!
//! - the device mutes its own send of the channel around a pad or phantom
//!   change, and unmutes after it ([`PreampHook::mute_send`]); ramping
//!   phantom up is the hardware's;
//! - phantom power is turned on only by a person: a controller's session
//!   ([`Need::Operate`](crate::Need), the switch's own write), refused with
//!   `Locked` while the device is locked unless the session is an admin;
//!   never by the device's own code (a preset, a keeper, an automatic
//!   actor), which may only turn it off
//!   ([`PreampSwitch::set_automatic`]); the one exception is the installer's
//!   restore after a power loss ([`PreampSwitch::restore_after_power_loss`]),
//!   which the host decides from its stored flag;
//! - pad and phantom are saved before the answer ([`PreampHook::save`]): a
//!   save that fails undoes the change and answers `DeviceError`; the gain
//!   is saved lazily ([`PreampHook::save_lazy`], see [`LazySaver`]);
//! - a stepped preamp takes its nearest step and reports the value taken.
//!
//! (Provisional.)

use super::{worker, AudioLevelSensor, Bounded, FilterClassical, Mute};
use crate::generated::{OcaActuator, OcaGain, OcaRoot, OcaSwitch};
use crate::{impl_object, impl_worker, AddError, Block, Context, Device, Handle, Role, WorkerBase};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{oca_gain, oca_switch, OcaDB, OcaStatus};
use core::ops::RangeInclusive;

/// A setting of a preamp channel, as the hook saves it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreampItem {
    /// The pad (true: -20 dB).
    Pad(bool),
    /// Phantom power (true: +48 V).
    Phantom(bool),
    /// The gain taken, in dB.
    Gain(OcaDB),
}

/// What the preamp's objects ask of the device: the hardware and the
/// store. Shared by every object of every channel (a clone each): a handle
/// to the device's own state. Called while the device handles a command:
/// return quickly.
pub trait PreampHook: Send + 'static {
    /// Whether the device lock is on.
    fn locked(&self) -> bool;
    /// Mutes (`true`) or unmutes the device's own send of `channel`.
    fn mute_send(&mut self, channel: u16, muted: bool);
    /// Switches the pad of `channel`.
    fn set_pad(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus>;
    /// Switches phantom power of `channel`; turning it on ramps it up.
    fn set_phantom(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus>;
    /// Sets the gain of `channel`: the value the hardware took (its nearest
    /// step).
    fn set_gain(&mut self, channel: u16, db: OcaDB) -> Result<OcaDB, OcaStatus>;
    /// Saves `item` before the controller is answered.
    fn save(&mut self, channel: u16, item: PreampItem) -> Result<(), OcaStatus>;
    /// Notes `item` for a lazy save (at most 2 s later; see [`LazySaver`]).
    fn save_lazy(&mut self, channel: u16, item: PreampItem);
}

/// Which switch a [`PreampSwitch`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchKind {
    /// Positions `["0 dB", "-20 dB"]`.
    Pad,
    /// Positions `["Off", "+48 V"]`.
    Phantom,
}

/// A preamp's pad or phantom switch: an `OcaSwitch` of two positions,
/// fixed names (`SetPositionName` and `SetPositionNames` answer
/// `NotImplemented`), under the rules of the [module docs](self).
pub struct PreampSwitch {
    base: WorkerBase,
    kind: SwitchKind,
    channel: u16,
    on: bool,
    hook: Box<dyn PreampHook>,
}

impl core::fmt::Debug for PreampSwitch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreampSwitch")
            .field("kind", &self.kind)
            .field("channel", &self.channel)
            .field("on", &self.on)
            .finish_non_exhaustive()
    }
}

impl PreampSwitch {
    /// The switch `kind` of `channel`, off.
    pub fn new(kind: SwitchKind, channel: u16, hook: impl PreampHook) -> PreampSwitch {
        let label = match kind {
            SwitchKind::Pad => "Pad",
            SwitchKind::Phantom => "Phantom",
        };
        PreampSwitch {
            base: worker(label),
            kind,
            channel,
            on: false,
            hook: Box::new(hook),
        }
    }

    /// Whether it is on (pad in, phantom on).
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// The names of its positions.
    pub fn names(&self) -> [&'static str; 2] {
        match self.kind {
            SwitchKind::Pad => ["0 dB", "-20 dB"],
            SwitchKind::Phantom => ["Off", "+48 V"],
        }
    }

    /// Mirrors the hardware without switching it: at boot, a phantom switch
    /// reads the latch a processor reset does not clear. Raises
    /// `PropertyChanged` when it changes.
    pub fn mirror(&mut self, cx: &mut Context<'_>, on: bool) {
        self.told(cx, on);
    }

    /// An automatic actor's change (a preset, a keeper, the device's own
    /// code): it may turn a switch off, or switch the pad, but never turn
    /// phantom power on (`PermissionDenied`).
    pub fn set_automatic(&mut self, cx: &mut Context<'_>, on: bool) -> Result<(), OcaStatus> {
        if self.kind == SwitchKind::Phantom && on && !self.on {
            return Err(OcaStatus::PermissionDenied);
        }
        self.switch(cx, on)
    }

    /// Turns phantom power back on after a power loss, as the installer's
    /// stored flag for this channel says: with the mute and the ramp of a
    /// person's change. The host calls it only when that flag is set and
    /// the channel was on before the power was lost.
    pub fn restore_after_power_loss(&mut self, cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        if self.kind != SwitchKind::Phantom {
            return Err(OcaStatus::InvalidRequest);
        }
        self.switch(cx, true)
    }

    fn told(&mut self, cx: &mut Context<'_>, on: bool) {
        if self.on != on {
            self.on = on;
            cx.property_changed(oca_switch::PROP_POSITION, &u16::from(on));
        }
    }

    /// Switches with the mute around it, saving before it answers.
    fn switch(&mut self, cx: &mut Context<'_>, on: bool) -> Result<(), OcaStatus> {
        if self.on == on {
            return Ok(());
        }
        let (ch, kind) = (self.channel, self.kind);
        self.hook.mute_send(ch, true);
        let set = |hook: &mut dyn PreampHook, on| match kind {
            SwitchKind::Pad => hook.set_pad(ch, on),
            SwitchKind::Phantom => hook.set_phantom(ch, on),
        };
        if let Err(e) = set(&mut *self.hook, on) {
            self.hook.mute_send(ch, false);
            return Err(e);
        }
        let item = match kind {
            SwitchKind::Pad => PreampItem::Pad(on),
            SwitchKind::Phantom => PreampItem::Phantom(on),
        };
        if self.hook.save(ch, item).is_err() {
            let _ = set(&mut *self.hook, !on);
            self.hook.mute_send(ch, false);
            return Err(OcaStatus::DeviceError);
        }
        self.hook.mute_send(ch, false);
        self.told(cx, on);
        Ok(())
    }
}

impl OcaRoot for PreampSwitch {}
impl_worker!(PreampSwitch, base);
impl OcaActuator for PreampSwitch {}

impl OcaSwitch for PreampSwitch {
    fn get_position(&mut self, _cx: &mut Context<'_>) -> Result<(u16, u16, u16), OcaStatus> {
        Ok((u16::from(self.on), 0, 1))
    }

    fn set_position(&mut self, cx: &mut Context<'_>, position: u16) -> Result<(), OcaStatus> {
        if position > 1 {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        let on = position == 1;
        if self.kind == SwitchKind::Phantom && on && !self.on {
            // A person's call only: a session, and an admin while locked.
            let Some(grant) = cx.grant() else {
                return Err(OcaStatus::PermissionDenied);
            };
            if self.hook.locked() && grant.role != Role::Admin {
                return Err(OcaStatus::Locked);
            }
        }
        self.switch(cx, on)
    }

    fn get_position_name(
        &mut self,
        _cx: &mut Context<'_>,
        index: u16,
    ) -> Result<String, OcaStatus> {
        self.names()
            .get(usize::from(index))
            .map(|n| String::from(*n))
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    fn get_position_names(&mut self, _cx: &mut Context<'_>) -> Result<Vec<String>, OcaStatus> {
        Ok(self.names().iter().map(|n| String::from(*n)).collect())
    }
}

impl_object!(PreampSwitch, OcaSwitch, anyway_control_model::OCA_SWITCH);

/// A preamp's gain: an `OcaGain` over the range the hardware has. A set
/// takes the hardware's nearest step ([`PreampHook::set_gain`]), raises
/// `PropertyChanged` with the value taken, and is saved lazily.
pub struct PreampGain {
    base: WorkerBase,
    channel: u16,
    gain: Bounded<OcaDB>,
    hook: Box<dyn PreampHook>,
}

impl core::fmt::Debug for PreampGain {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreampGain")
            .field("channel", &self.channel)
            .field("gain", &self.gain)
            .finish_non_exhaustive()
    }
}

impl PreampGain {
    /// The gain of `channel` over `range`, at `initial`.
    pub fn new(
        channel: u16,
        range: RangeInclusive<OcaDB>,
        initial: OcaDB,
        hook: impl PreampHook,
    ) -> PreampGain {
        PreampGain {
            base: worker("Gain"),
            channel,
            gain: Bounded::new(range, initial),
            hook: Box::new(hook),
        }
    }

    /// The gain taken, in dB.
    pub fn get(&self) -> OcaDB {
        self.gain.value
    }

    /// Sets the gain as `SetGain` does.
    pub fn set(&mut self, cx: &mut Context<'_>, db: OcaDB) -> Result<(), OcaStatus> {
        if !db.is_finite() || db < self.gain.min || db > self.gain.max {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        let taken = self.hook.set_gain(self.channel, db)?;
        let taken = taken.clamp(self.gain.min, self.gain.max);
        let changed = taken != self.gain.value;
        self.gain.value = taken;
        // Raised even when the value asked for was not the one taken, so
        // the controller learns the step.
        if changed || taken != db {
            cx.property_changed(oca_gain::PROP_GAIN, &taken);
        }
        if changed {
            self.hook.save_lazy(self.channel, PreampItem::Gain(taken));
        }
        Ok(())
    }
}

impl OcaRoot for PreampGain {}
impl_worker!(PreampGain, base);
impl OcaActuator for PreampGain {}

impl OcaGain for PreampGain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok(self.gain.get())
    }

    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        PreampGain::set(self, cx, gain)
    }
}

impl_object!(PreampGain, OcaGain, anyway_control_model::OCA_GAIN);

/// The objects of one preamp channel, as [`add_channel`] made them.
#[derive(Clone, Copy, Debug)]
pub struct PreampChannel {
    pub block: Handle<Block>,
    pub gain: Handle<PreampGain>,
    pub pad: Handle<PreampSwitch>,
    pub phantom: Handle<PreampSwitch>,
    pub low_cut: Handle<FilterClassical>,
    pub meter: Handle<AudioLevelSensor>,
    pub mute: Handle<Mute>,
}

/// Adds preamp channel `channel` (from 1) to `parent`: a block of role
/// `Input <channel>` holding `Gain` (over `gain`, at its low end), `Pad`,
/// `Phantom` (both off), `Low cut` (off), `Meter` (-96 to 0 dBFS) and
/// `Mute` (not muted), each sharing a clone of `hook`.
pub fn add_channel<H: PreampHook + Clone>(
    device: &mut Device,
    parent: Handle<Block>,
    channel: u16,
    gain: RangeInclusive<OcaDB>,
    hook: H,
) -> Result<PreampChannel, AddError> {
    let role = format!("Input {channel}");
    let block = device.add(parent, &role, Block::with_label(role.clone()))?;
    let low = *gain.start();
    Ok(PreampChannel {
        block,
        gain: device.add(
            block,
            "Gain",
            PreampGain::new(channel, gain, low, hook.clone()),
        )?,
        pad: device.add(
            block,
            "Pad",
            PreampSwitch::new(SwitchKind::Pad, channel, hook.clone()),
        )?,
        phantom: device.add(
            block,
            "Phantom",
            PreampSwitch::new(SwitchKind::Phantom, channel, hook),
        )?,
        low_cut: device.add(block, "Low cut", FilterClassical::low_cut("Low cut", false))?,
        meter: device.add(block, "Meter", AudioLevelSensor::new("Meter", -96.0..=0.0))?,
        mute: device.add(block, "Mute", Mute::new("Mute", false))?,
    })
}

/// How long a lazy save may wait, in ms: 2 s (Provisional).
pub const LAZY_SAVE_MS: u64 = 2_000;

/// The lazy saving class of the device core: a setting is written at most
/// [`LAZY_SAVE_MS`] after its first change not yet written, so at most one
/// write per setting per 2 s, and a power loss loses at most the last 2 s
/// of its changes; [`LazySaver::flush`] writes everything at once (before a
/// software restart). Keyed by any small ordered key; holds one entry per
/// setting changed and not written, so it is bounded by the settings a
/// device has.
#[derive(Clone, Debug)]
pub struct LazySaver<K: Ord + Copy> {
    /// Setting, and when its first unwritten change came.
    pending: BTreeMap<K, u64>,
}

impl<K: Ord + Copy> Default for LazySaver<K> {
    fn default() -> Self {
        LazySaver {
            pending: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Copy> LazySaver<K> {
    /// None pending.
    pub fn new() -> LazySaver<K> {
        LazySaver::default()
    }

    /// Setting `key` changed at `now_ms`.
    pub fn note(&mut self, key: K, now_ms: u64) {
        self.pending.entry(key).or_insert(now_ms);
    }

    /// The settings due at `now_ms`, taken off the list: the caller writes
    /// them.
    pub fn due(&mut self, now_ms: u64) -> Vec<K> {
        let due: Vec<K> = self
            .pending
            .iter()
            .filter(|(_, &at)| now_ms.saturating_sub(at) >= LAZY_SAVE_MS)
            .map(|(&k, _)| k)
            .collect();
        for k in &due {
            self.pending.remove(k);
        }
        due
    }

    /// Every setting pending, taken off the list.
    pub fn flush(&mut self) -> Vec<K> {
        let all = self.pending.keys().copied().collect();
        self.pending.clear();
        all
    }

    /// When the next one falls due, if any.
    pub fn next_due(&self) -> Option<u64> {
        self.pending.values().min().map(|at| at + LAZY_SAVE_MS)
    }

    /// Whether anything is pending.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}
