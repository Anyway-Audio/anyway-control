//! Ready-made controls: objects of the common classes that keep their own
//! state, answer their class's methods and raise `PropertyChanged` on every
//! change, whether a controller or the device's own code made it.
//!
//! Each control answers its class's methods and the worker methods of
//! [`impl_worker!`](crate::impl_worker) (label from the constructor,
//! enabled, no latency); every other method answers `NotImplemented`. Local
//! code changes a control through `Device::with` and the control's own
//! setter, which takes the `Context` so that the change is announced as a
//! controller's would be:
//!
//! ```
//! use aes70_device::controls::Gain;
//! use aes70_device::{Device, DeviceInfo, Limits};
//! use aes70_model::OcaStatus;
//!
//! let mut dev = Device::new(DeviceInfo::default(), Limits::default());
//! let gain = dev
//!     .add(dev.root(), "Gain", Gain::new("Main", -80.0..=12.0, 0.0))
//!     .unwrap();
//! assert_eq!(dev.with(gain, |g, cx| g.set(cx, -6.0)), Ok(()));
//! assert_eq!(dev.with(gain, |g, cx| g.set(cx, 20.0)), Err(OcaStatus::ParameterOutOfRange));
//! assert_eq!(dev.with(gain, |g, _| g.get()), -6.0);
//! ```
//!
//! # Ranges
//!
//! A control with a range refuses a value outside it, and NaN or an
//! infinity for a float kind, with `ParameterOutOfRange`: nothing changes and
//! nothing is raised. A set to the value the control already has answers
//! `OK` and raises nothing. Constructors never panic:
//!
//! - an initial value outside the range is clamped into it;
//! - an inverted range (start above end), or one with a NaN bound,
//!   collapses to the initial value;
//! - a NaN initial value counts as 0.
//!
//! A sensor's reading starts at the low end (start) of its range, so an
//! inverted range collapses to its start and a range with a NaN bound to 0.
//! Its `set_reading` clamps the reading into the range and ignores NaN; its
//! reading state is always `Valid`.

mod audio;
mod basic;

pub use audio::{Delay, Gain, LevelSensor, Mute, Polarity, Switch};
pub use basic::{
    BitstringActuator, BitstringSensor, BooleanActuator, BooleanSensor, Float32Actuator,
    Float32Sensor, Float64Actuator, Float64Sensor, Int16Actuator, Int16Sensor, Int32Actuator,
    Int32Sensor, Int64Actuator, Int64Sensor, Int8Actuator, Int8Sensor, StringActuator,
    StringSensor, Uint16Actuator, Uint16Sensor, Uint32Actuator, Uint32Sensor, Uint64Actuator,
    Uint64Sensor, Uint8Actuator, Uint8Sensor,
};

use crate::base::set_property;
use crate::Context;
use aes70_model::{OcaStatus, PropertyId};
use aes70_ocp1::Encode;
use core::cmp::Ordering;
use core::ops::RangeInclusive;

/// A number a ranged control can hold.
trait Scalar: Copy + PartialOrd + Default + Encode {
    /// NaN, for a float kind.
    fn is_nan(self) -> bool;
    /// Neither NaN nor an infinity.
    fn is_finite(self) -> bool;
}

macro_rules! int_scalar {
    ($($t:ty),*) => {$(
        impl Scalar for $t {
            fn is_nan(self) -> bool {
                false
            }
            fn is_finite(self) -> bool {
                true
            }
        }
    )*};
}
int_scalar!(i8, i16, i32, i64, u8, u16, u32, u64);

macro_rules! float_scalar {
    ($($t:ty),*) => {$(
        impl Scalar for $t {
            fn is_nan(self) -> bool {
                <$t>::is_nan(self)
            }
            fn is_finite(self) -> bool {
                <$t>::is_finite(self)
            }
        }
    )*};
}
float_scalar!(f32, f64);

/// A value and the inclusive range it stays in; `min <= value <= max`,
/// and none of them NaN.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounded<T> {
    value: T,
    min: T,
    max: T,
}

impl<T: Scalar> Bounded<T> {
    /// `initial` in `range`, by the rules in the module docs.
    fn new(range: RangeInclusive<T>, initial: T) -> Bounded<T> {
        let initial = if initial.is_nan() {
            T::default()
        } else {
            initial
        };
        let (min, max) = range.into_inner();
        // None for a NaN bound, Greater for an inverted range.
        if !matches!(
            min.partial_cmp(&max),
            Some(Ordering::Less | Ordering::Equal)
        ) {
            return Bounded {
                value: initial,
                min: initial,
                max: initial,
            };
        }
        Bounded {
            value: clamp(initial, min, max),
            min,
            max,
        }
    }

    /// A sensor's range: its reading starts at the low end.
    fn sensor(range: RangeInclusive<T>) -> Bounded<T> {
        let start = *range.start();
        Bounded::new(range, start)
    }

    /// (value, min, max), as the class getters answer.
    fn get(&self) -> (T, T, T) {
        (self.value, self.min, self.max)
    }

    /// Sets the value, raising `PropertyChanged` for property `id` when it
    /// changes; `ParameterOutOfRange` outside the range, for NaN and for the
    /// infinities.
    fn set(&mut self, cx: &mut Context<'_>, value: T, id: PropertyId) -> Result<(), OcaStatus> {
        if !value.is_finite() || value < self.min || value > self.max {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        set_property(cx, &mut self.value, value, id);
        Ok(())
    }

    /// Sets the value clamped into the range, as a sensor's reading; NaN is
    /// ignored.
    fn set_clamped(&mut self, cx: &mut Context<'_>, value: T, id: PropertyId) {
        if value.is_nan() {
            return;
        }
        set_property(cx, &mut self.value, clamp(value, self.min, self.max), id);
    }
}

/// `value` limited to `min..=max` (`min <= max`, `value` not NaN).
fn clamp<T: PartialOrd>(value: T, min: T, max: T) -> T {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}
