//! The basic actuators and sensors: one setting or reading of a plain type.

use super::Bounded;
use crate::base::set_property;
use crate::generated::{
    OcaActuator, OcaBasicActuator, OcaBasicSensor, OcaBitstringActuator, OcaBitstringSensor,
    OcaBooleanActuator, OcaBooleanSensor, OcaFloat32Actuator, OcaFloat32Sensor, OcaFloat64Actuator,
    OcaFloat64Sensor, OcaInt16Actuator, OcaInt16Sensor, OcaInt32Actuator, OcaInt32Sensor,
    OcaInt64Actuator, OcaInt64Sensor, OcaInt8Actuator, OcaInt8Sensor, OcaRoot, OcaSensor,
    OcaStringActuator, OcaStringSensor, OcaUint16Actuator, OcaUint16Sensor, OcaUint32Actuator,
    OcaUint32Sensor, OcaUint64Actuator, OcaUint64Sensor, OcaUint8Actuator, OcaUint8Sensor,
};
use crate::{impl_object, impl_worker, Context, WorkerBase};
use aes70_model::{
    oca_bitstring_actuator, oca_bitstring_sensor, oca_boolean_actuator, oca_boolean_sensor,
    OcaBitstring, OcaSensorReadingState, OcaStatus,
};
use alloc::string::String;
use core::ops::RangeInclusive;

/// `OcaSensor` for a ready-made sensor: the reading state is always `Valid`.
macro_rules! valid_sensor {
    ($ty:ident) => {
        impl OcaSensor for $ty {
            fn get_reading_state(
                &mut self,
                _cx: &mut Context<'_>,
            ) -> Result<OcaSensorReadingState, OcaStatus> {
                Ok(OcaSensorReadingState::Valid)
            }
        }
    };
}

/// A numeric basic actuator: setting within a range.
macro_rules! numeric_actuator {
    ($ty:ident, $t:ty, $class_trait:ident, $info:ident, $module:ident) => {
        #[doc = concat!("A ready-made `", stringify!($class_trait), "`: a setting within a range.")]
        #[doc = "`GetSetting` answers (setting, min, max); `SetSetting` takes a setting in"]
        #[doc = "the range. See the [module docs](super) for the range rules."]
        #[derive(Debug)]
        pub struct $ty {
            base: WorkerBase,
            setting: Bounded<$t>,
        }

        impl $ty {
            /// An actuator labelled `label`, limited to `range`, at `initial`;
            /// odd arguments follow the [module docs](super).
            pub fn new(label: impl Into<String>, range: RangeInclusive<$t>, initial: $t) -> $ty {
                $ty {
                    base: WorkerBase::new(label),
                    setting: Bounded::new(range, initial),
                }
            }

            /// The setting.
            pub fn get(&self) -> $t {
                self.setting.value
            }

            /// Sets the setting as `SetSetting` does, raising `PropertyChanged`
            /// when it changes: `ParameterOutOfRange` outside the range (and, for a
            /// float kind, for NaN and the infinities).
            pub fn set(&mut self, cx: &mut Context<'_>, setting: $t) -> Result<(), OcaStatus> {
                self.setting
                    .set(cx, setting, aes70_model::$module::PROP_SETTING)
            }
        }

        impl OcaRoot for $ty {}
        impl_worker!($ty, base);
        impl OcaActuator for $ty {}
        impl OcaBasicActuator for $ty {}

        impl $class_trait for $ty {
            fn get_setting(&mut self, _cx: &mut Context<'_>) -> Result<($t, $t, $t), OcaStatus> {
                Ok(self.setting.get())
            }

            fn set_setting(&mut self, cx: &mut Context<'_>, setting: $t) -> Result<(), OcaStatus> {
                self.set(cx, setting)
            }
        }

        impl_object!($ty, $class_trait, aes70_model::$info);
    };
}

/// A numeric basic sensor: reading within a range.
macro_rules! numeric_sensor {
    ($ty:ident, $t:ty, $class_trait:ident, $info:ident, $module:ident) => {
        #[doc = concat!("A ready-made `", stringify!($class_trait), "`: a reading within a range,")]
        #[doc = "set by the device's own code. `GetReading` answers (reading, min, max); the"]
        #[doc = "reading state is always `Valid`. See the [module docs](super) for the range rules."]
        #[derive(Debug)]
        pub struct $ty {
            base: WorkerBase,
            reading: Bounded<$t>,
        }

        impl $ty {
            /// A sensor labelled `label`, limited to `range`, reading the low
            /// end of the range.
            pub fn new(label: impl Into<String>, range: RangeInclusive<$t>) -> $ty {
                $ty {
                    base: WorkerBase::new(label),
                    reading: Bounded::sensor(range),
                }
            }

            /// The reading.
            pub fn reading(&self) -> $t {
                self.reading.value
            }

            /// Sets the reading, clamped into the range (NaN is ignored),
            /// raising `PropertyChanged` when it changes.
            pub fn set_reading(&mut self, cx: &mut Context<'_>, reading: $t) {
                self.reading
                    .set_clamped(cx, reading, aes70_model::$module::PROP_READING);
            }
        }

        impl OcaRoot for $ty {}
        impl_worker!($ty, base);
        valid_sensor!($ty);
        impl OcaBasicSensor for $ty {}

        impl $class_trait for $ty {
            fn get_reading(&mut self, _cx: &mut Context<'_>) -> Result<($t, $t, $t), OcaStatus> {
                Ok(self.reading.get())
            }
        }

        impl_object!($ty, $class_trait, aes70_model::$info);
    };
}

numeric_actuator!(
    Int8Actuator,
    i8,
    OcaInt8Actuator,
    OCA_INT8_ACTUATOR,
    oca_int8_actuator
);
numeric_actuator!(
    Int16Actuator,
    i16,
    OcaInt16Actuator,
    OCA_INT16_ACTUATOR,
    oca_int16_actuator
);
numeric_actuator!(
    Int32Actuator,
    i32,
    OcaInt32Actuator,
    OCA_INT32_ACTUATOR,
    oca_int32_actuator
);
numeric_actuator!(
    Int64Actuator,
    i64,
    OcaInt64Actuator,
    OCA_INT64_ACTUATOR,
    oca_int64_actuator
);
numeric_actuator!(
    Uint8Actuator,
    u8,
    OcaUint8Actuator,
    OCA_UINT8_ACTUATOR,
    oca_uint8_actuator
);
numeric_actuator!(
    Uint16Actuator,
    u16,
    OcaUint16Actuator,
    OCA_UINT16_ACTUATOR,
    oca_uint16_actuator
);
numeric_actuator!(
    Uint32Actuator,
    u32,
    OcaUint32Actuator,
    OCA_UINT32_ACTUATOR,
    oca_uint32_actuator
);
numeric_actuator!(
    Uint64Actuator,
    u64,
    OcaUint64Actuator,
    OCA_UINT64_ACTUATOR,
    oca_uint64_actuator
);
numeric_actuator!(
    Float32Actuator,
    f32,
    OcaFloat32Actuator,
    OCA_FLOAT32_ACTUATOR,
    oca_float32_actuator
);
numeric_actuator!(
    Float64Actuator,
    f64,
    OcaFloat64Actuator,
    OCA_FLOAT64_ACTUATOR,
    oca_float64_actuator
);

numeric_sensor!(
    Int8Sensor,
    i8,
    OcaInt8Sensor,
    OCA_INT8_SENSOR,
    oca_int8_sensor
);
numeric_sensor!(
    Int16Sensor,
    i16,
    OcaInt16Sensor,
    OCA_INT16_SENSOR,
    oca_int16_sensor
);
numeric_sensor!(
    Int32Sensor,
    i32,
    OcaInt32Sensor,
    OCA_INT32_SENSOR,
    oca_int32_sensor
);
numeric_sensor!(
    Int64Sensor,
    i64,
    OcaInt64Sensor,
    OCA_INT64_SENSOR,
    oca_int64_sensor
);
numeric_sensor!(
    Uint8Sensor,
    u8,
    OcaUint8Sensor,
    OCA_UINT8_SENSOR,
    oca_uint8_sensor
);
numeric_sensor!(
    Uint16Sensor,
    u16,
    OcaUint16Sensor,
    OCA_UINT16_SENSOR,
    oca_uint16_sensor
);
numeric_sensor!(
    Uint32Sensor,
    u32,
    OcaUint32Sensor,
    OCA_UINT32_SENSOR,
    oca_uint32_sensor
);
numeric_sensor!(
    Uint64Sensor,
    u64,
    OcaUint64Sensor,
    OCA_UINT64_SENSOR,
    oca_uint64_sensor
);
numeric_sensor!(
    Float32Sensor,
    f32,
    OcaFloat32Sensor,
    OCA_FLOAT32_SENSOR,
    oca_float32_sensor
);
numeric_sensor!(
    Float64Sensor,
    f64,
    OcaFloat64Sensor,
    OCA_FLOAT64_SENSOR,
    oca_float64_sensor
);

/// A ready-made `OcaBooleanActuator`: an on/off setting.
#[derive(Debug)]
pub struct BooleanActuator {
    base: WorkerBase,
    setting: bool,
}

impl BooleanActuator {
    /// An actuator labelled `label`, at `initial`.
    pub fn new(label: impl Into<String>, initial: bool) -> BooleanActuator {
        BooleanActuator {
            base: WorkerBase::new(label),
            setting: initial,
        }
    }

    /// The setting.
    pub fn get(&self) -> bool {
        self.setting
    }

    /// Sets the setting, raising `PropertyChanged` when it changes.
    pub fn set(&mut self, cx: &mut Context<'_>, setting: bool) {
        set_property(
            cx,
            &mut self.setting,
            setting,
            oca_boolean_actuator::PROP_SETTING,
        );
    }
}

impl OcaRoot for BooleanActuator {}
impl_worker!(BooleanActuator, base);
impl OcaActuator for BooleanActuator {}
impl OcaBasicActuator for BooleanActuator {}

impl OcaBooleanActuator for BooleanActuator {
    fn get_setting(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        Ok(self.setting)
    }

    fn set_setting(&mut self, cx: &mut Context<'_>, setting: bool) -> Result<(), OcaStatus> {
        self.set(cx, setting);
        Ok(())
    }
}

impl_object!(
    BooleanActuator,
    OcaBooleanActuator,
    aes70_model::OCA_BOOLEAN_ACTUATOR
);

/// A ready-made `OcaBooleanSensor`: an on/off reading set by the device's own
/// code, starting false; the reading state is always `Valid`.
#[derive(Debug)]
pub struct BooleanSensor {
    base: WorkerBase,
    reading: bool,
}

impl BooleanSensor {
    /// A sensor labelled `label`, reading false.
    pub fn new(label: impl Into<String>) -> BooleanSensor {
        BooleanSensor {
            base: WorkerBase::new(label),
            reading: false,
        }
    }

    /// The reading.
    pub fn reading(&self) -> bool {
        self.reading
    }

    /// Sets the reading, raising `PropertyChanged` when it changes.
    pub fn set_reading(&mut self, cx: &mut Context<'_>, reading: bool) {
        set_property(
            cx,
            &mut self.reading,
            reading,
            oca_boolean_sensor::PROP_READING,
        );
    }
}

impl OcaRoot for BooleanSensor {}
impl_worker!(BooleanSensor, base);
valid_sensor!(BooleanSensor);
impl OcaBasicSensor for BooleanSensor {}

impl OcaBooleanSensor for BooleanSensor {
    fn get_reading(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        Ok(self.reading)
    }
}

impl_object!(
    BooleanSensor,
    OcaBooleanSensor,
    aes70_model::OCA_BOOLEAN_SENSOR
);

/// A ready-made `OcaStringActuator`: a text setting. `GetMaxLen` answers
/// `NotImplemented`.
#[derive(Debug)]
pub struct StringActuator {
    base: WorkerBase,
    setting: String,
}

impl StringActuator {
    /// An actuator labelled `label`, at `initial`.
    pub fn new(label: impl Into<String>, initial: impl Into<String>) -> StringActuator {
        StringActuator {
            base: WorkerBase::new(label),
            setting: initial.into(),
        }
    }

    /// The setting.
    pub fn get(&self) -> &str {
        &self.setting
    }

    /// Sets the setting, raising `PropertyChanged` when it changes.
    pub fn set(&mut self, cx: &mut Context<'_>, setting: impl Into<String>) {
        set_property(
            cx,
            &mut self.setting,
            setting.into(),
            aes70_model::oca_string_actuator::PROP_SETTING,
        );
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
        self.set(cx, setting);
        Ok(())
    }
}

impl_object!(
    StringActuator,
    OcaStringActuator,
    aes70_model::OCA_STRING_ACTUATOR
);

/// A ready-made `OcaStringSensor`: a text reading set by the device's own
/// code, starting empty; the reading state is always `Valid`. `GetMaxLen` and
/// `SetMaxLen` answer `NotImplemented`.
#[derive(Debug)]
pub struct StringSensor {
    base: WorkerBase,
    reading: String,
}

impl StringSensor {
    /// A sensor labelled `label`, reading the empty string.
    pub fn new(label: impl Into<String>) -> StringSensor {
        StringSensor {
            base: WorkerBase::new(label),
            reading: String::new(),
        }
    }

    /// The reading.
    pub fn reading(&self) -> &str {
        &self.reading
    }

    /// Sets the reading, raising `PropertyChanged` when it changes.
    pub fn set_reading(&mut self, cx: &mut Context<'_>, reading: impl Into<String>) {
        set_property(
            cx,
            &mut self.reading,
            reading.into(),
            aes70_model::oca_string_sensor::PROP_READING,
        );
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

/// The number of bits in `bits`, saturating at `u16::MAX`.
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
    /// An actuator labelled `label`, at `initial`, which also fixes its number
    /// of bits.
    pub fn new(label: impl Into<String>, initial: OcaBitstring) -> BitstringActuator {
        BitstringActuator {
            base: WorkerBase::new(label),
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

/// A ready-made `OcaBitstringSensor`: a reading of bits set by the device's
/// own code, starting empty, of any number of bits; the reading state is
/// always `Valid`. `GetBit` answers 1 or 0 (the model's output is an
/// `OcaUint8`); a bit number at or beyond the number of bits is
/// `ParameterOutOfRange`.
#[derive(Debug)]
pub struct BitstringSensor {
    base: WorkerBase,
    reading: OcaBitstring,
}

impl BitstringSensor {
    /// A sensor labelled `label`, reading no bits.
    pub fn new(label: impl Into<String>) -> BitstringSensor {
        BitstringSensor {
            base: WorkerBase::new(label),
            reading: OcaBitstring::default(),
        }
    }

    /// The reading.
    pub fn reading(&self) -> &OcaBitstring {
        &self.reading
    }

    /// Sets the reading, raising `PropertyChanged` when it changes.
    pub fn set_reading(&mut self, cx: &mut Context<'_>, reading: OcaBitstring) {
        set_property(
            cx,
            &mut self.reading,
            reading,
            oca_bitstring_sensor::PROP_READING,
        );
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
