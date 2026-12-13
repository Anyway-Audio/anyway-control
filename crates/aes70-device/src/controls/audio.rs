// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Gain, mute, polarity, delay, switch and level sensor.

use super::{fits, truncated, worker, Bounded, MAX_LEN};
use crate::base::set_property;
use crate::generated::{
    OcaActuator, OcaDelay, OcaGain, OcaLevelSensor, OcaMute, OcaPolarity, OcaRoot, OcaSensor,
    OcaSwitch,
};
use crate::{impl_object, impl_worker, Context, WorkerBase};
use aes70_model::{
    oca_delay, oca_gain, oca_level_sensor, oca_mute, oca_polarity, oca_switch, OcaDB, OcaMuteState,
    OcaPolarityState, OcaSensorReadingState, OcaStatus, OcaTimeInterval,
};
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::RangeInclusive;

/// A ready-made `OcaGain`: a gain in dB within a range. `GetGain` answers
/// (gain, min, max); `SetGain` takes a gain in the range (see the
/// [module docs](super) for the range rules).
#[derive(Debug)]
pub struct Gain {
    base: WorkerBase,
    gain: Bounded<OcaDB>,
}

impl Gain {
    /// A gain labelled `label`, limited to `range`, at `initial`; odd
    /// arguments follow the [module docs](super).
    pub fn new(label: impl Into<String>, range: RangeInclusive<OcaDB>, initial: OcaDB) -> Gain {
        Gain {
            base: worker(label),
            gain: Bounded::new(range, initial),
        }
    }

    /// The gain in dB.
    pub fn get(&self) -> OcaDB {
        self.gain.value
    }

    /// Sets the gain as `SetGain` does, raising `PropertyChanged` when it
    /// changes: `ParameterOutOfRange` outside the range, for NaN and for the
    /// infinities.
    pub fn set(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.gain.set(cx, gain, oca_gain::PROP_GAIN)
    }
}

impl OcaRoot for Gain {}
impl_worker!(Gain, base);
impl OcaActuator for Gain {}

impl OcaGain for Gain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok(self.gain.get())
    }

    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.set(cx, gain)
    }
}

impl_object!(Gain, OcaGain, aes70_model::OCA_GAIN);

/// A ready-made `OcaMute`: muted or not.
#[derive(Debug)]
pub struct Mute {
    base: WorkerBase,
    state: OcaMuteState,
}

impl Mute {
    /// A mute labelled `label`, muted when `muted`.
    pub fn new(label: impl Into<String>, muted: bool) -> Mute {
        Mute {
            base: worker(label),
            state: if muted {
                OcaMuteState::Muted
            } else {
                OcaMuteState::Unmuted
            },
        }
    }

    /// Whether it is muted.
    pub fn is_muted(&self) -> bool {
        self.state == OcaMuteState::Muted
    }

    /// Mutes or unmutes, raising `PropertyChanged` when that changes the state.
    pub fn set_muted(&mut self, cx: &mut Context<'_>, muted: bool) {
        let state = if muted {
            OcaMuteState::Muted
        } else {
            OcaMuteState::Unmuted
        };
        set_property(cx, &mut self.state, state, oca_mute::PROP_STATE);
    }
}

impl OcaRoot for Mute {}
impl_worker!(Mute, base);
impl OcaActuator for Mute {}

impl OcaMute for Mute {
    fn get_state(&mut self, _cx: &mut Context<'_>) -> Result<OcaMuteState, OcaStatus> {
        Ok(self.state)
    }

    fn set_state(&mut self, cx: &mut Context<'_>, state: OcaMuteState) -> Result<(), OcaStatus> {
        self.set_muted(cx, state == OcaMuteState::Muted);
        Ok(())
    }
}

impl_object!(Mute, OcaMute, aes70_model::OCA_MUTE);

/// A ready-made `OcaPolarity`: inverted or not.
#[derive(Debug)]
pub struct Polarity {
    base: WorkerBase,
    state: OcaPolarityState,
}

impl Polarity {
    /// A polarity labelled `label`, inverted when `inverted`.
    pub fn new(label: impl Into<String>, inverted: bool) -> Polarity {
        Polarity {
            base: worker(label),
            state: if inverted {
                OcaPolarityState::Inverted
            } else {
                OcaPolarityState::NonInverted
            },
        }
    }

    /// Whether it is inverted.
    pub fn is_inverted(&self) -> bool {
        self.state == OcaPolarityState::Inverted
    }

    /// Inverts or not, raising `PropertyChanged` when that changes the state.
    pub fn set_inverted(&mut self, cx: &mut Context<'_>, inverted: bool) {
        let state = if inverted {
            OcaPolarityState::Inverted
        } else {
            OcaPolarityState::NonInverted
        };
        set_property(cx, &mut self.state, state, oca_polarity::PROP_STATE);
    }
}

impl OcaRoot for Polarity {}
impl_worker!(Polarity, base);
impl OcaActuator for Polarity {}

impl OcaPolarity for Polarity {
    fn get_state(&mut self, _cx: &mut Context<'_>) -> Result<OcaPolarityState, OcaStatus> {
        Ok(self.state)
    }

    fn set_state(
        &mut self,
        cx: &mut Context<'_>,
        state: OcaPolarityState,
    ) -> Result<(), OcaStatus> {
        self.set_inverted(cx, state == OcaPolarityState::Inverted);
        Ok(())
    }
}

impl_object!(Polarity, OcaPolarity, aes70_model::OCA_POLARITY);

/// A ready-made `OcaDelay`: a delay in seconds within a range.
/// `GetDelayTime` answers (delay, min, max); `SetDelayTime` takes a delay in
/// the range (see the [module docs](super) for the range rules).
#[derive(Debug)]
pub struct Delay {
    base: WorkerBase,
    delay: Bounded<OcaTimeInterval>,
}

impl Delay {
    /// A delay labelled `label`, limited to `range_seconds`, at `initial`
    /// seconds; odd arguments follow the [module docs](super).
    pub fn new(
        label: impl Into<String>,
        range_seconds: RangeInclusive<OcaTimeInterval>,
        initial: OcaTimeInterval,
    ) -> Delay {
        Delay {
            base: worker(label),
            delay: Bounded::new(range_seconds, initial),
        }
    }

    /// The delay in seconds.
    pub fn get(&self) -> OcaTimeInterval {
        self.delay.value
    }

    /// Sets the delay as `SetDelayTime` does, raising `PropertyChanged` when
    /// it changes: `ParameterOutOfRange` outside the range, for NaN and for the
    /// infinities.
    pub fn set(&mut self, cx: &mut Context<'_>, seconds: OcaTimeInterval) -> Result<(), OcaStatus> {
        self.delay.set(cx, seconds, oca_delay::PROP_DELAY_TIME)
    }
}

impl OcaRoot for Delay {}
impl_worker!(Delay, base);
impl OcaActuator for Delay {}

impl OcaDelay for Delay {
    fn get_delay_time(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<(OcaTimeInterval, OcaTimeInterval, OcaTimeInterval), OcaStatus> {
        Ok(self.delay.get())
    }

    fn set_delay_time(
        &mut self,
        cx: &mut Context<'_>,
        delay_time: OcaTimeInterval,
    ) -> Result<(), OcaStatus> {
        self.set(cx, delay_time)
    }
}

impl_object!(Delay, OcaDelay, aes70_model::OCA_DELAY);

/// A ready-made `OcaSwitch`: one position per name. It answers 4.1 to 4.6
/// (position and names); the enable flags (4.7 to 4.10) answer
/// `NotImplemented`.
///
/// `GetPosition` answers (position, 0, number of names − 1), with max 0 when
/// there are no names. A position, or a name index, at or beyond the number
/// of names is `ParameterOutOfRange`, so a switch with no names takes no
/// position. `SetPositionNames` must give as many names as the switch has;
/// another number is `ParameterOutOfRange`. A name past 65535 characters is
/// `ParameterOutOfRange` too.
#[derive(Debug)]
pub struct Switch {
    base: WorkerBase,
    position: u16,
    names: Vec<String>,
}

impl Switch {
    /// A switch labelled `label` with one position per name in
    /// `position_names`, at `initial`; an initial position beyond the names is
    /// position 0. The label and each name are truncated to 65535
    /// characters, and the names to the first 65535.
    pub fn new(label: impl Into<String>, mut position_names: Vec<String>, initial: u16) -> Switch {
        position_names.truncate(MAX_LEN);
        let position_names: Vec<String> = position_names.into_iter().map(truncated).collect();
        let position = if usize::from(initial) < position_names.len() {
            initial
        } else {
            0
        };
        Switch {
            base: worker(label),
            position,
            names: position_names,
        }
    }

    /// The position.
    pub fn position(&self) -> u16 {
        self.position
    }

    /// The names of the positions, in order.
    pub fn position_names(&self) -> &[String] {
        &self.names
    }

    /// Sets the position as `SetPosition` does, raising `PropertyChanged` when
    /// it changes: `ParameterOutOfRange` at or beyond the number of names.
    pub fn set_position(&mut self, cx: &mut Context<'_>, position: u16) -> Result<(), OcaStatus> {
        if usize::from(position) >= self.names.len() {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(cx, &mut self.position, position, oca_switch::PROP_POSITION);
        Ok(())
    }
}

impl OcaRoot for Switch {}
impl_worker!(Switch, base);
impl OcaActuator for Switch {}

impl OcaSwitch for Switch {
    fn get_position(&mut self, _cx: &mut Context<'_>) -> Result<(u16, u16, u16), OcaStatus> {
        let max = u16::try_from(self.names.len().saturating_sub(1)).unwrap_or(u16::MAX);
        Ok((self.position, 0, max))
    }

    fn set_position(&mut self, cx: &mut Context<'_>, position: u16) -> Result<(), OcaStatus> {
        Switch::set_position(self, cx, position)
    }

    fn get_position_name(
        &mut self,
        _cx: &mut Context<'_>,
        index: u16,
    ) -> Result<String, OcaStatus> {
        self.names
            .get(usize::from(index))
            .cloned()
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    fn set_position_name(
        &mut self,
        cx: &mut Context<'_>,
        index: u16,
        name: String,
    ) -> Result<(), OcaStatus> {
        if !fits(&name) {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        let slot = self
            .names
            .get_mut(usize::from(index))
            .ok_or(OcaStatus::ParameterOutOfRange)?;
        if *slot != name {
            *slot = name;
            cx.property_changed(oca_switch::PROP_POSITION_NAMES, &self.names);
        }
        Ok(())
    }

    fn get_position_names(&mut self, _cx: &mut Context<'_>) -> Result<Vec<String>, OcaStatus> {
        Ok(self.names.clone())
    }

    fn set_position_names(
        &mut self,
        cx: &mut Context<'_>,
        names: Vec<String>,
    ) -> Result<(), OcaStatus> {
        if names.len() != self.names.len() || !names.iter().all(|n| fits(n)) {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(cx, &mut self.names, names, oca_switch::PROP_POSITION_NAMES);
        Ok(())
    }
}

impl_object!(Switch, OcaSwitch, aes70_model::OCA_SWITCH);

/// A ready-made `OcaLevelSensor`: a reading in dB within a range, set by the
/// device's own code. `GetReading` answers (reading, min, max); the reading
/// state is always `Valid`. See the [module docs](super) for the range rules.
#[derive(Debug)]
pub struct LevelSensor {
    base: WorkerBase,
    reading: Bounded<OcaDB>,
}

impl LevelSensor {
    /// A level sensor labelled `label`, limited to `range`, reading the low
    /// end of the range.
    pub fn new(label: impl Into<String>, range: RangeInclusive<OcaDB>) -> LevelSensor {
        LevelSensor {
            base: worker(label),
            reading: Bounded::sensor(range),
        }
    }

    /// The reading in dB.
    pub fn reading(&self) -> OcaDB {
        self.reading.value
    }

    /// Sets the reading, clamped into the range (NaN is ignored), raising
    /// `PropertyChanged` when it changes.
    pub fn set_reading(&mut self, cx: &mut Context<'_>, reading: OcaDB) {
        self.reading
            .set_clamped(cx, reading, oca_level_sensor::PROP_READING);
    }
}

impl OcaRoot for LevelSensor {}
impl_worker!(LevelSensor, base);

impl OcaSensor for LevelSensor {
    fn get_reading_state(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaSensorReadingState, OcaStatus> {
        Ok(OcaSensorReadingState::Valid)
    }
}

impl OcaLevelSensor for LevelSensor {
    fn get_reading(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok(self.reading.get())
    }
}

impl_object!(LevelSensor, OcaLevelSensor, aes70_model::OCA_LEVEL_SENSOR);
