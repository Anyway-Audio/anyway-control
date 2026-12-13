// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The string and bitstring basic actuators and sensors: values with a
//! 16-bit wire length (see the [module docs](super) for the length rules).

use super::{fits, truncated, worker, MAX_LEN};
use crate::base::set_property;
use crate::generated::{
    OcaActuator, OcaBasicActuator, OcaBasicSensor, OcaBitstringActuator, OcaBitstringSensor,
    OcaRoot, OcaStringActuator, OcaStringSensor,
};
use crate::{impl_object, impl_worker, Context, WorkerBase};
use aes70_model::{
    oca_bitstring_actuator, oca_bitstring_sensor, oca_string_actuator, oca_string_sensor,
    OcaBitstring, OcaStatus,
};
use alloc::string::String;

/// A ready-made `OcaStringActuator`: a text setting of at most 65535
/// characters. `GetMaxLen` answers `NotImplemented`.
#[derive(Debug)]
pub struct StringActuator {
    base: WorkerBase,
    setting: String,
}

impl StringActuator {
    /// An actuator labelled `label`, at `initial`; either is truncated to
    /// 65535 characters.
    pub fn new(label: impl Into<String>, initial: impl Into<String>) -> StringActuator {
        StringActuator {
            base: worker(label),
            setting: truncated(initial.into()),
        }
    }

    /// The setting.
    pub fn get(&self) -> &str {
        &self.setting
    }

    /// Sets the setting as `SetSetting` does, raising `PropertyChanged` when
    /// it changes: `ParameterOutOfRange` past 65535 characters.
    pub fn set(
        &mut self,
        cx: &mut Context<'_>,
        setting: impl Into<String>,
    ) -> Result<(), OcaStatus> {
        let setting = setting.into();
        if !fits(&setting) {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(
            cx,
            &mut self.setting,
            setting,
            oca_string_actuator::PROP_SETTING,
        );
        Ok(())
    }
}

impl OcaRoot for StringActuator {}
impl_worker!(StringActuator, base);
impl OcaActuator for StringActuator {}
impl OcaBasicActuator for StringActuator {}

impl OcaStringActuator for StringActuator {
    fn get_setting(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(self.setting.clone())
    }

    fn set_setting(&mut self, cx: &mut Context<'_>, setting: String) -> Result<(), OcaStatus> {
        self.set(cx, setting)
    }
}

impl_object!(
    StringActuator,
    OcaStringActuator,
    aes70_model::OCA_STRING_ACTUATOR
);

/// A ready-made `OcaStringSensor`: a text reading of at most 65535
/// characters set by the device's own code, starting empty; the reading
/// state is always `Valid`. `GetMaxLen` and `SetMaxLen` answer
/// `NotImplemented`.
#[derive(Debug)]
pub struct StringSensor {
    base: WorkerBase,
    reading: String,
}

impl StringSensor {
    /// A sensor labelled `label` (truncated to 65535 characters), reading
    /// the empty string.
    pub fn new(label: impl Into<String>) -> StringSensor {
        StringSensor {
            base: worker(label),
            reading: String::new(),
        }
    }

    /// The reading.
    pub fn reading(&self) -> &str {
        &self.reading
    }

    /// Sets the reading, raising `PropertyChanged` when it changes:
    /// `ParameterOutOfRange` past 65535 characters.
    pub fn set_reading(
        &mut self,
        cx: &mut Context<'_>,
        reading: impl Into<String>,
    ) -> Result<(), OcaStatus> {
        let reading = reading.into();
        if !fits(&reading) {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(
            cx,
            &mut self.reading,
            reading,
            oca_string_sensor::PROP_READING,
        );
        Ok(())
    }
}

impl OcaRoot for StringSensor {}
impl_worker!(StringSensor, base);
valid_sensor!(StringSensor);
impl OcaBasicSensor for StringSensor {}

impl OcaStringSensor for StringSensor {
    fn get_reading(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(self.reading.clone())
    }
}

impl_object!(
    StringSensor,
    OcaStringSensor,
    aes70_model::OCA_STRING_SENSOR
);

/// The number of bits in `bits`; every stored bitstring fits a `u16`.
fn nr_bits(bits: &OcaBitstring) -> u16 {
    u16::try_from(bits.0.len()).unwrap_or(u16::MAX)
}

/// A ready-made `OcaBitstringActuator`: a setting of bits whose number is
/// fixed by the initial setting. A setting of another number of bits, or a
/// bit number at or beyond it, is `ParameterOutOfRange`.
#[derive(Debug)]
pub struct BitstringActuator {
    base: WorkerBase,
    setting: OcaBitstring,
}

impl BitstringActuator {
    /// An actuator labelled `label` (truncated to 65535 characters), at
    /// `initial` (truncated to 65535 bits), which also fixes its number of
    /// bits.
    pub fn new(label: impl Into<String>, mut initial: OcaBitstring) -> BitstringActuator {
        initial.0.truncate(MAX_LEN);
        BitstringActuator {
            base: worker(label),
            setting: initial,
        }
    }

    /// The setting.
    pub fn get(&self) -> &OcaBitstring {
        &self.setting
    }

    /// Sets the setting as `SetSetting` does, raising `PropertyChanged` when
    /// it changes: `ParameterOutOfRange` for another number of bits.
    pub fn set(&mut self, cx: &mut Context<'_>, setting: OcaBitstring) -> Result<(), OcaStatus> {
        if setting.0.len() != self.setting.0.len() {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(
            cx,
            &mut self.setting,
            setting,
            oca_bitstring_actuator::PROP_SETTING,
        );
        Ok(())
    }
}

impl OcaRoot for BitstringActuator {}
impl_worker!(BitstringActuator, base);
impl OcaActuator for BitstringActuator {}
impl OcaBasicActuator for BitstringActuator {}

impl OcaBitstringActuator for BitstringActuator {
    fn get_nr_bits(&mut self, _cx: &mut Context<'_>) -> Result<u16, OcaStatus> {
        Ok(nr_bits(&self.setting))
    }

    fn get_bit(&mut self, _cx: &mut Context<'_>, bit_nr: u16) -> Result<bool, OcaStatus> {
        self.setting
            .0
            .get(usize::from(bit_nr))
            .copied()
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    fn set_bit(&mut self, cx: &mut Context<'_>, bit_nr: u16, value: bool) -> Result<(), OcaStatus> {
        let mut setting = self.setting.clone();
        let bit = setting
            .0
            .get_mut(usize::from(bit_nr))
            .ok_or(OcaStatus::ParameterOutOfRange)?;
        *bit = value;
        self.set(cx, setting)
    }

    fn get_setting(&mut self, _cx: &mut Context<'_>) -> Result<OcaBitstring, OcaStatus> {
        Ok(self.setting.clone())
    }

    fn set_setting(
        &mut self,
        cx: &mut Context<'_>,
        setting: OcaBitstring,
    ) -> Result<(), OcaStatus> {
        self.set(cx, setting)
    }
}

impl_object!(
    BitstringActuator,
    OcaBitstringActuator,
    aes70_model::OCA_BITSTRING_ACTUATOR
);

/// A ready-made `OcaBitstringSensor`: a reading of up to 65535 bits set by
/// the device's own code, starting empty; the reading state is always
/// `Valid`. `GetBit` answers 1 or 0 (the model's output is an `OcaUint8`);
/// a bit number at or beyond the number of bits is `ParameterOutOfRange`.
#[derive(Debug)]
pub struct BitstringSensor {
    base: WorkerBase,
    reading: OcaBitstring,
}

impl BitstringSensor {
    /// A sensor labelled `label` (truncated to 65535 characters), reading no
    /// bits.
    pub fn new(label: impl Into<String>) -> BitstringSensor {
        BitstringSensor {
            base: worker(label),
            reading: OcaBitstring::default(),
        }
    }

    /// The reading.
    pub fn reading(&self) -> &OcaBitstring {
        &self.reading
    }

    /// Sets the reading, raising `PropertyChanged` when it changes:
    /// `ParameterOutOfRange` past 65535 bits.
    pub fn set_reading(
        &mut self,
        cx: &mut Context<'_>,
        reading: OcaBitstring,
    ) -> Result<(), OcaStatus> {
        if reading.0.len() > MAX_LEN {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(
            cx,
            &mut self.reading,
            reading,
            oca_bitstring_sensor::PROP_READING,
        );
        Ok(())
    }
}

impl OcaRoot for BitstringSensor {}
impl_worker!(BitstringSensor, base);
valid_sensor!(BitstringSensor);
impl OcaBasicSensor for BitstringSensor {}

impl OcaBitstringSensor for BitstringSensor {
    fn get_nr_bits(&mut self, _cx: &mut Context<'_>) -> Result<u16, OcaStatus> {
        Ok(nr_bits(&self.reading))
    }

    fn get_bit(&mut self, _cx: &mut Context<'_>, bit_nr: u16) -> Result<u8, OcaStatus> {
        self.reading
            .0
            .get(usize::from(bit_nr))
            .map(|&bit| u8::from(bit))
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    fn get_reading(&mut self, _cx: &mut Context<'_>) -> Result<OcaBitstring, OcaStatus> {
        Ok(self.reading.clone())
    }
}

impl_object!(
    BitstringSensor,
    OcaBitstringSensor,
    aes70_model::OCA_BITSTRING_SENSOR
);
