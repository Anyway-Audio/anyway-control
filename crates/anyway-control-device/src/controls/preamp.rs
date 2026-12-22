// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A microphone preamp channel as the device core draws it (AES70-1-2024
//! Annex B.3, Figure 19): one block per channel (`Input 1`, `Input 2`, ...)
//! holding a gain, a pad switch, a phantom power switch, a low cut, a peak
//! meter and a mute, and the rules of the device core for them:
//!
//! - the device mutes its own send of the channel before a pad or phantom
//!   change ([`PreampHook::mute_send`]); the host unmutes it, never the
//!   preamp: after +48 V has ramped up or down, after the pad's relay has
//!   settled, also when the switch failed or was switched back. So the
//!   order is mute, switch, ramp or settle (the host's), unmute (the
//!   host's);
//! - phantom power is changed only by a person: a controller's session
//!   ([`Need::Operate`](crate::Need), the switch's own write); while the
//!   device lock is on, by the normal lock rules: only the session that
//!   holds it ([`DeviceLock::Session`]), with that role, may change it, on
//!   or off, and every other session gets `Locked`; a lock held on the unit
//!   itself ([`DeviceLock::Unit`]) refuses every session; never turned on by the device's
//!   own code (a preset, a keeper, an automatic actor), which may only
//!   turn it off ([`PreampSwitch::set_automatic`]); the one exception is
//!   the installer's restore after a power loss
//!   ([`PreampSwitch::restore_after_power_loss`]), which the host decides
//!   from its stored flag;
//! - the low cut's on/off, like its frequency and order, is an operator's
//!   ([`Need::Operate`](crate::Need), not the worker's usual Administer);
//! - pad, phantom, mute and the low cut's on/off are saved before the
//!   answer ([`PreampHook::save`]): a save that fails undoes the change and
//!   answers `DeviceError`; the gain and the low cut's frequency and order
//!   are saved lazily ([`PreampHook::save_lazy`], see [`LazySaver`]);
//! - a stepped preamp takes its nearest step and reports the value taken.
//!
//! (Provisional.)

use super::{worker, AudioLevelSensor, Bounded, FilterClassical};
use crate::generated::{
    OcaActuator, OcaFilterClassical, OcaGain, OcaMute, OcaRoot, OcaSwitch, OcaWorker,
};
use crate::{
    impl_object, impl_worker, AddError, Block, Context, Device, Handle, SessionId, WorkerBase,
};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{
    oca_gain, oca_mute, oca_switch, OcaClassicalFilterShape, OcaDB, OcaFilterPassband,
    OcaMuteState, OcaParameterMask, OcaStatus,
};
use core::ops::RangeInclusive;

/// A setting of a preamp channel, as the hook saves it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum PreampItem {
    /// The pad (true: -20 dB).
    Pad(bool),
    /// Phantom power (true: +48 V).
    Phantom(bool),
    /// The gain taken, in dB.
    Gain(OcaDB),
    /// The channel's mute (true: muted).
    Mute(bool),
    /// The low cut switched on.
    LowCut(bool),
    /// The low cut's frequency, in Hz.
    LowCutFrequency(f32),
    /// The low cut's order.
    LowCutOrder(u16),
}

/// What the low cut is set to, as the hook applies it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LowCut {
    pub enabled: bool,
    pub hz: f32,
    pub order: u16,
}

/// Who holds the device lock (state bit 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceLock {
    /// Off.
    #[default]
    Off,
    /// Held by this session: it alone may change what the lock guards.
    Session(SessionId),
    /// Held on the unit (a front panel or a key switch): no session may.
    Unit,
}

impl DeviceLock {
    /// Whether `session` may change what the lock guards.
    pub fn allows(self, session: Option<SessionId>) -> bool {
        match self {
            DeviceLock::Off => true,
            DeviceLock::Session(holder) => session == Some(holder),
            DeviceLock::Unit => false,
        }
    }
}

/// What the preamp's objects ask of the device: the hardware and the
/// store. Shared by every object of every channel (a clone each): a handle
/// to the device's own state. Called while the device handles a command:
/// return quickly.
pub trait PreampHook: Send + 'static {
    /// The device lock: off, held by a session, or held on the unit.
    fn device_lock(&self) -> DeviceLock;
    /// Mutes the device's own send of `channel` before a pad or phantom
    /// change. The host unmutes it itself, once the hardware has settled
    /// from what followed: the ramp of +48 V up or down, the pad relay
    /// (also after a failed switch or a switch back). The preamp never
    /// unmutes.
    fn mute_send(&mut self, channel: u16);
    /// Switches the pad of `channel`; returns at once (the relay settles
    /// while the send stays muted).
    fn set_pad(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus>;
    /// Switches phantom power of `channel`; returns at once, the ramp
    /// running on while the send stays muted.
    fn set_phantom(&mut self, channel: u16, on: bool) -> Result<(), OcaStatus>;
    /// Sets the gain of `channel`: the value the hardware took (its nearest
    /// step).
    fn set_gain(&mut self, channel: u16, db: OcaDB) -> Result<OcaDB, OcaStatus>;
    /// Mutes or unmutes `channel` (the channel's `Mute` object).
    fn set_mute(&mut self, channel: u16, muted: bool) -> Result<(), OcaStatus>;
    /// Sets the low cut of `channel`.
    fn set_low_cut(&mut self, channel: u16, low_cut: LowCut) -> Result<(), OcaStatus>;
    /// Saves `item` before the controller is answered.
    fn save(&mut self, channel: u16, item: PreampItem) -> Result<(), OcaStatus>;
    /// Notes `item` for a lazy save (at most 2 s later; see [`LazySaver`]).
    fn save_lazy(&mut self, channel: u16, item: PreampItem);
}

/// Which switch a [`PreampSwitch`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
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

    /// Switches with the send muted first, saving before it answers; the
    /// host unmutes when the hardware has settled.
    fn switch(&mut self, cx: &mut Context<'_>, on: bool) -> Result<(), OcaStatus> {
        if self.on == on {
            return Ok(());
        }
        let (ch, kind) = (self.channel, self.kind);
        self.hook.mute_send(ch);
        let set = |hook: &mut dyn PreampHook, on| match kind {
            SwitchKind::Pad => hook.set_pad(ch, on),
            SwitchKind::Phantom => hook.set_phantom(ch, on),
        };
        set(&mut *self.hook, on)?;
        let item = match kind {
            SwitchKind::Pad => PreampItem::Pad(on),
            SwitchKind::Phantom => PreampItem::Phantom(on),
        };
        if self.hook.save(ch, item).is_err() {
            let _ = set(&mut *self.hook, !on);
            return Err(OcaStatus::DeviceError);
        }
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
        if self.kind == SwitchKind::Phantom && on != self.on {
            // A person's call only: a session; while the device lock is
            // on, only its holder (whose role the dispatch has checked),
            // on or off.
            if cx.grant().is_none() {
                return Err(OcaStatus::PermissionDenied);
            }
            if !self.hook.device_lock().allows(cx.session()) {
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

/// A preamp's mute: an `OcaMute` that sets the hardware
/// ([`PreampHook::set_mute`]) and saves before it answers (a failed save
/// switches it back and answers `DeviceError`).
pub struct PreampMute {
    base: WorkerBase,
    channel: u16,
    muted: bool,
    hook: Box<dyn PreampHook>,
}

impl core::fmt::Debug for PreampMute {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreampMute")
            .field("channel", &self.channel)
            .field("muted", &self.muted)
            .finish_non_exhaustive()
    }
}

impl PreampMute {
    /// The mute of `channel`, muted when `muted`.
    pub fn new(channel: u16, muted: bool, hook: impl PreampHook) -> PreampMute {
        PreampMute {
            base: worker("Mute"),
            channel,
            muted,
            hook: Box::new(hook),
        }
    }

    /// Whether it is muted.
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// Mirrors a value the host read from its store, at boot: sets nothing,
    /// saves nothing, raises `PropertyChanged` when it changes.
    pub fn mirror(&mut self, cx: &mut Context<'_>, muted: bool) {
        if self.muted != muted {
            self.muted = muted;
            cx.property_changed(oca_mute::PROP_STATE, &state_of(muted));
        }
    }

    /// Mutes or unmutes as `SetState` does.
    pub fn set(&mut self, cx: &mut Context<'_>, muted: bool) -> Result<(), OcaStatus> {
        if self.muted == muted {
            return Ok(());
        }
        let ch = self.channel;
        self.hook.set_mute(ch, muted)?;
        if self.hook.save(ch, PreampItem::Mute(muted)).is_err() {
            let _ = self.hook.set_mute(ch, !muted);
            return Err(OcaStatus::DeviceError);
        }
        self.mirror(cx, muted);
        Ok(())
    }
}

fn state_of(muted: bool) -> OcaMuteState {
    if muted {
        OcaMuteState::Muted
    } else {
        OcaMuteState::Unmuted
    }
}

impl OcaRoot for PreampMute {}
impl_worker!(PreampMute, base);
impl OcaActuator for PreampMute {}

impl OcaMute for PreampMute {
    fn get_state(&mut self, _cx: &mut Context<'_>) -> Result<OcaMuteState, OcaStatus> {
        Ok(state_of(self.muted))
    }

    fn set_state(&mut self, cx: &mut Context<'_>, state: OcaMuteState) -> Result<(), OcaStatus> {
        PreampMute::set(self, cx, state == OcaMuteState::Muted)
    }
}

impl_object!(PreampMute, OcaMute, anyway_control_model::OCA_MUTE);

/// A preamp's low cut: the ready-made high-pass [`FilterClassical`]
/// (20 Hz to 500 Hz at 80 Hz, Butterworth, order 1 to 4 at 2) that sets
/// the hardware ([`PreampHook::set_low_cut`]). Switching it (the worker's
/// `Enabled`) is saved before the answer; its frequency and order are saved
/// lazily. Its passband and shape are fixed (`NotImplemented`).
pub struct PreampLowCut {
    inner: FilterClassical,
    channel: u16,
    hook: Box<dyn PreampHook>,
}

impl core::fmt::Debug for PreampLowCut {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreampLowCut")
            .field("channel", &self.channel)
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl PreampLowCut {
    /// The low cut of `channel`, off.
    pub fn new(channel: u16, hook: impl PreampHook) -> PreampLowCut {
        PreampLowCut {
            inner: FilterClassical::low_cut("Low cut", false),
            channel,
            hook: Box::new(hook),
        }
    }

    /// What it is set to.
    pub fn get(&self) -> LowCut {
        LowCut {
            enabled: self.inner.enabled(),
            hz: self.inner.frequency(),
            order: self.inner.order(),
        }
    }

    /// Mirrors what the host read from its store, at boot: sets nothing,
    /// saves nothing, raises `PropertyChanged` for what changes.
    pub fn mirror(&mut self, cx: &mut Context<'_>, low_cut: LowCut) -> Result<(), OcaStatus> {
        OcaWorker::set_enabled(&mut self.inner, cx, low_cut.enabled)?;
        OcaFilterClassical::set_frequency(&mut self.inner, cx, low_cut.hz)?;
        OcaFilterClassical::set_order(&mut self.inner, cx, low_cut.order)
    }

    /// Applies `next` to the hardware, then to the object (which raises
    /// what changed), then saves `item` before the answer or lazily.
    fn change(
        &mut self,
        cx: &mut Context<'_>,
        next: LowCut,
        item: PreampItem,
        lazy: bool,
    ) -> Result<(), OcaStatus> {
        let was = self.get();
        if next == was {
            return Ok(());
        }
        let ch = self.channel;
        self.hook.set_low_cut(ch, next)?;
        if lazy {
            self.hook.save_lazy(ch, item);
        } else if self.hook.save(ch, item).is_err() {
            let _ = self.hook.set_low_cut(ch, was);
            return Err(OcaStatus::DeviceError);
        }
        self.mirror(cx, next)
    }

    fn fits_frequency(&mut self, cx: &mut Context<'_>, hz: f32) -> Result<(), OcaStatus> {
        let (_, min, max) = OcaFilterClassical::get_frequency(&mut self.inner, cx)?;
        if !hz.is_finite() || hz < min || hz > max {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        Ok(())
    }

    fn fits_order(&mut self, cx: &mut Context<'_>, order: u16) -> Result<(), OcaStatus> {
        let (_, min, max) = OcaFilterClassical::get_order(&mut self.inner, cx)?;
        if !(min..=max).contains(&order) {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        Ok(())
    }
}

impl OcaRoot for PreampLowCut {}
impl OcaActuator for PreampLowCut {}

impl OcaWorker for PreampLowCut {
    fn get_enabled(&mut self, cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        OcaWorker::get_enabled(&mut self.inner, cx)
    }

    fn set_enabled(&mut self, cx: &mut Context<'_>, enabled: bool) -> Result<(), OcaStatus> {
        let next = LowCut {
            enabled,
            ..self.get()
        };
        self.change(cx, next, PreampItem::LowCut(enabled), false)
    }

    fn get_label(&mut self, cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        OcaWorker::get_label(&mut self.inner, cx)
    }

    fn set_label(&mut self, cx: &mut Context<'_>, label: String) -> Result<(), OcaStatus> {
        OcaWorker::set_label(&mut self.inner, cx, label)
    }

    fn get_owner(&mut self, cx: &mut Context<'_>) -> Result<u32, OcaStatus> {
        OcaWorker::get_owner(&mut self.inner, cx)
    }

    fn get_latency(&mut self, cx: &mut Context<'_>) -> Result<f32, OcaStatus> {
        OcaWorker::get_latency(&mut self.inner, cx)
    }

    fn set_latency(&mut self, cx: &mut Context<'_>, latency: f32) -> Result<(), OcaStatus> {
        OcaWorker::set_latency(&mut self.inner, cx, latency)
    }

    fn get_path(&mut self, cx: &mut Context<'_>) -> Result<(Vec<String>, Vec<u32>), OcaStatus> {
        OcaWorker::get_path(&mut self.inner, cx)
    }
}

impl OcaFilterClassical for PreampLowCut {
    fn get_frequency(&mut self, cx: &mut Context<'_>) -> Result<(f32, f32, f32), OcaStatus> {
        OcaFilterClassical::get_frequency(&mut self.inner, cx)
    }

    fn set_frequency(&mut self, cx: &mut Context<'_>, frequency: f32) -> Result<(), OcaStatus> {
        self.fits_frequency(cx, frequency)?;
        let next = LowCut {
            hz: frequency,
            ..self.get()
        };
        self.change(cx, next, PreampItem::LowCutFrequency(frequency), true)
    }

    fn get_passband(&mut self, cx: &mut Context<'_>) -> Result<OcaFilterPassband, OcaStatus> {
        OcaFilterClassical::get_passband(&mut self.inner, cx)
    }

    fn set_passband(
        &mut self,
        _cx: &mut Context<'_>,
        _passband: OcaFilterPassband,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn get_shape(&mut self, cx: &mut Context<'_>) -> Result<OcaClassicalFilterShape, OcaStatus> {
        OcaFilterClassical::get_shape(&mut self.inner, cx)
    }

    fn set_shape(
        &mut self,
        _cx: &mut Context<'_>,
        _shape: OcaClassicalFilterShape,
    ) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn get_order(&mut self, cx: &mut Context<'_>) -> Result<(u16, u16, u16), OcaStatus> {
        OcaFilterClassical::get_order(&mut self.inner, cx)
    }

    fn set_order(&mut self, cx: &mut Context<'_>, order: u16) -> Result<(), OcaStatus> {
        self.fits_order(cx, order)?;
        let next = LowCut {
            order,
            ..self.get()
        };
        self.change(cx, next, PreampItem::LowCutOrder(order), true)
    }

    fn get_parameter(&mut self, cx: &mut Context<'_>) -> Result<(f32, f32, f32), OcaStatus> {
        OcaFilterClassical::get_parameter(&mut self.inner, cx)
    }

    fn set_parameter(&mut self, _cx: &mut Context<'_>, _parameter: f32) -> Result<(), OcaStatus> {
        Err(OcaStatus::NotImplemented)
    }

    fn set_multiple(
        &mut self,
        cx: &mut Context<'_>,
        mask: OcaParameterMask,
        frequency: f32,
        _passband: OcaFilterPassband,
        _shape: OcaClassicalFilterShape,
        order: u16,
        _parameter: f32,
    ) -> Result<(), OcaStatus> {
        let bit = |n: u16| mask.0 & (1 << n) != 0;
        if bit(1) || bit(2) || bit(4) {
            return Err(OcaStatus::NotImplemented);
        }
        if bit(0) {
            self.fits_frequency(cx, frequency)?;
        }
        if bit(3) {
            self.fits_order(cx, order)?;
        }
        let mut next = self.get();
        if bit(0) {
            next.hz = frequency;
        }
        if bit(3) {
            next.order = order;
        }
        let was = self.get();
        if next == was {
            return Ok(());
        }
        let ch = self.channel;
        self.hook.set_low_cut(ch, next)?;
        if next.hz != was.hz {
            self.hook
                .save_lazy(ch, PreampItem::LowCutFrequency(next.hz));
        }
        if next.order != was.order {
            self.hook.save_lazy(ch, PreampItem::LowCutOrder(next.order));
        }
        self.mirror(cx, next)
    }
}

// By hand, not `impl_object!`: the low cut's on/off (the worker's
// SetEnabled) is an operator's, like its frequency.
impl crate::Object for PreampLowCut {
    fn class(&self) -> &'static anyway_control_model::ClassInfo {
        &anyway_control_model::OCA_FILTER_CLASSICAL
    }

    fn dispatch(
        &mut self,
        cx: &mut Context<'_>,
        method: anyway_control_model::MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus> {
        <Self as crate::ClassDispatch<dyn OcaFilterClassical>>::dispatch_class(
            self,
            cx,
            method,
            param_count,
            params,
            out,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }

    fn method_access(&self, method: anyway_control_model::MethodId) -> crate::Need {
        if method == anyway_control_model::oca_worker::SET_ENABLED {
            return crate::Need::Operate;
        }
        crate::method_access(self.class(), method)
    }
}

/// The objects of one preamp channel, as [`add_channel`] made them.
#[derive(Clone, Copy, Debug)]
pub struct PreampChannel {
    pub block: Handle<Block>,
    pub gain: Handle<PreampGain>,
    pub pad: Handle<PreampSwitch>,
    pub phantom: Handle<PreampSwitch>,
    pub low_cut: Handle<PreampLowCut>,
    pub meter: Handle<AudioLevelSensor>,
    pub mute: Handle<PreampMute>,
}

/// Adds preamp channel `channel` (from 1) to `parent`: a block of role
/// `Input <channel>` holding `Gain` (over `gain`, at its low end), `Pad`,
/// `Phantom` (both off), `Low cut` (off, [`PreampLowCut`]), `Meter` (-96 to
/// 0 dBFS) and `Mute` (not muted, [`PreampMute`]), each sharing a clone of
/// `hook`. The host then mirrors what its store holds into them.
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
            PreampSwitch::new(SwitchKind::Phantom, channel, hook.clone()),
        )?,
        low_cut: device.add(block, "Low cut", PreampLowCut::new(channel, hook.clone()))?,
        meter: device.add(block, "Meter", AudioLevelSensor::new("Meter", -96.0..=0.0))?,
        mute: device.add(block, "Mute", PreampMute::new(channel, false, hook))?,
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
