// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The controls and agents every Anyway device core has or may have: the
//! identify actuator, a classical filter (a preamp's low cut), a peak meter
//! whose notifications are rate-capped, the PTP time source, the media
//! clock and a device-wide counter set.

#![allow(deprecated)]

use super::{worker, Bounded};
use crate::base::{self, set_property};
use crate::generated::{
    OcaActuator, OcaAgent, OcaAudioLevelSensor, OcaCounterSetAgent, OcaFilterClassical,
    OcaIdentificationActuator, OcaLevelSensor, OcaMediaClock3, OcaNumericObserverList, OcaRoot,
    OcaSensor, OcaTimeSource, OcaWorker,
};
use crate::{impl_agent, impl_object, impl_worker, AgentBase, Context, WorkerBase};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use anyway_control_model::{
    oca_filter_classical, oca_identification_actuator, oca_level_sensor, oca_media_clock3,
    oca_numeric_observer_list, oca_sensor, oca_time_source, oca_worker, OcaClassicalFilterShape,
    OcaCounter, OcaCounterSet, OcaDB, OcaFilterPassband, OcaLevelMeterLaw, OcaMap,
    OcaMediaClockAvailability, OcaMediaClockRate, OcaObservationListEventData, OcaObserverState,
    OcaParameterMask, OcaProperty, OcaRelationalOperator, OcaSensorReadingState, OcaStatus,
    OcaTime, OcaTimeDeliveryMechanism, OcaTimeInterval, OcaTimeReferenceType,
    OcaTimeSourceAvailability, OcaTimeSourceSyncStatus,
};
use core::ops::RangeInclusive;
use core::sync::atomic::{AtomicBool, Ordering};

/// A ready-made `OcaIdentificationActuator`: `Active` true while the
/// device shows itself (its LED blinks the identify pattern). A controller
/// sets it; the device's own code reads [`IdentificationActuator::active`]
/// and may end it with [`IdentificationActuator::set_active`] (after a
/// time, say). `SetActive` is an actuator's own write: [`Need::Operate`](crate::Need).
#[derive(Debug)]
pub struct IdentificationActuator {
    base: WorkerBase,
    active: bool,
}

impl IdentificationActuator {
    /// An identify actuator labelled `label`, not active.
    pub fn new(label: impl Into<String>) -> IdentificationActuator {
        IdentificationActuator {
            base: worker(label),
            active: false,
        }
    }

    /// Whether the device is to show itself.
    pub fn active(&self) -> bool {
        self.active
    }

    /// Sets `Active`, raising `PropertyChanged` when it changes.
    pub fn set_active(&mut self, cx: &mut Context<'_>, active: bool) {
        set_property(
            cx,
            &mut self.active,
            active,
            oca_identification_actuator::PROP_ACTIVE,
        );
    }
}

impl OcaRoot for IdentificationActuator {}
impl_worker!(IdentificationActuator, base);
impl OcaActuator for IdentificationActuator {}

impl OcaIdentificationActuator for IdentificationActuator {
    fn get_active(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        Ok(self.active)
    }

    fn set_active(&mut self, cx: &mut Context<'_>, active: bool) -> Result<(), OcaStatus> {
        IdentificationActuator::set_active(self, cx, active);
        Ok(())
    }
}

impl_object!(
    IdentificationActuator,
    OcaIdentificationActuator,
    anyway_control_model::OCA_IDENTIFICATION_ACTUATOR
);

/// A ready-made `OcaFilterClassical`: frequency and order within ranges,
/// passband and shape, and a shape parameter (ripple, Q) within a range.
/// Each setter raises `PropertyChanged` on a change; a value outside its
/// range is `ParameterOutOfRange` (the range rules of the
/// [module docs](super)). `SetMultiple` sets the parameters its mask names
/// (bit 0 frequency, 1 passband, 2 shape, 3 order, 4 parameter: the order
/// of its inputs; Provisional), all or none: one out of range refuses the
/// whole call. A preamp's low cut is a high-pass filter whose `Enabled`
/// (the worker's) switches it.
#[derive(Debug)]
pub struct FilterClassical {
    base: WorkerBase,
    frequency: Bounded<f32>,
    passband: OcaFilterPassband,
    shape: OcaClassicalFilterShape,
    order: Bounded<u16>,
    parameter: Bounded<f32>,
}

impl FilterClassical {
    /// A filter labelled `label` of `passband` and `shape`, its frequency
    /// in `frequency` at `initial_hz`, its order in `order` at
    /// `initial_order`; the shape parameter fixed at 0.
    pub fn new(
        label: impl Into<String>,
        passband: OcaFilterPassband,
        shape: OcaClassicalFilterShape,
        frequency: RangeInclusive<f32>,
        initial_hz: f32,
        order: RangeInclusive<u16>,
        initial_order: u16,
    ) -> FilterClassical {
        FilterClassical {
            base: worker(label),
            frequency: Bounded::new(frequency, initial_hz),
            passband,
            shape,
            order: Bounded::new(order, initial_order),
            parameter: Bounded::new(0.0..=0.0, 0.0),
        }
    }

    /// A low cut: high-pass, Butterworth, 20 Hz to 500 Hz at 80 Hz, order
    /// 1 to 4 at 2, switched on or off by `enabled`.
    pub fn low_cut(label: impl Into<String>, enabled: bool) -> FilterClassical {
        let mut f = FilterClassical::new(
            label,
            OcaFilterPassband::HiPass,
            OcaClassicalFilterShape::Butterworth,
            20.0..=500.0,
            80.0,
            1..=4,
            2,
        );
        f.base.enabled = enabled;
        f
    }

    /// The frequency in hertz.
    pub fn frequency(&self) -> f32 {
        self.frequency.value
    }

    /// The order.
    pub fn order(&self) -> u16 {
        self.order.value
    }

    /// Whether it is switched on (the worker's `Enabled`).
    pub fn enabled(&self) -> bool {
        self.base.enabled
    }

    /// Sets the frequency as `SetFrequency` does.
    pub fn set_frequency(&mut self, cx: &mut Context<'_>, hz: f32) -> Result<(), OcaStatus> {
        self.frequency
            .set(cx, hz, oca_filter_classical::PROP_FREQUENCY)
    }
}

impl OcaRoot for FilterClassical {}
impl_worker!(FilterClassical, base);
impl OcaActuator for FilterClassical {}

impl OcaFilterClassical for FilterClassical {
    fn get_frequency(&mut self, _cx: &mut Context<'_>) -> Result<(f32, f32, f32), OcaStatus> {
        Ok(self.frequency.get())
    }

    fn set_frequency(&mut self, cx: &mut Context<'_>, frequency: f32) -> Result<(), OcaStatus> {
        FilterClassical::set_frequency(self, cx, frequency)
    }

    fn get_passband(&mut self, _cx: &mut Context<'_>) -> Result<OcaFilterPassband, OcaStatus> {
        Ok(self.passband)
    }

    fn set_passband(
        &mut self,
        cx: &mut Context<'_>,
        passband: OcaFilterPassband,
    ) -> Result<(), OcaStatus> {
        set_property(
            cx,
            &mut self.passband,
            passband,
            oca_filter_classical::PROP_PASSBAND,
        );
        Ok(())
    }

    fn get_shape(&mut self, _cx: &mut Context<'_>) -> Result<OcaClassicalFilterShape, OcaStatus> {
        Ok(self.shape)
    }

    fn set_shape(
        &mut self,
        cx: &mut Context<'_>,
        shape: OcaClassicalFilterShape,
    ) -> Result<(), OcaStatus> {
        set_property(cx, &mut self.shape, shape, oca_filter_classical::PROP_SHAPE);
        Ok(())
    }

    fn get_order(&mut self, _cx: &mut Context<'_>) -> Result<(u16, u16, u16), OcaStatus> {
        Ok(self.order.get())
    }

    fn set_order(&mut self, cx: &mut Context<'_>, order: u16) -> Result<(), OcaStatus> {
        self.order.set(cx, order, oca_filter_classical::PROP_ORDER)
    }

    fn get_parameter(&mut self, _cx: &mut Context<'_>) -> Result<(f32, f32, f32), OcaStatus> {
        Ok(self.parameter.get())
    }

    fn set_parameter(&mut self, cx: &mut Context<'_>, parameter: f32) -> Result<(), OcaStatus> {
        self.parameter
            .set(cx, parameter, oca_filter_classical::PROP_PARAMETER)
    }

    fn set_multiple(
        &mut self,
        cx: &mut Context<'_>,
        mask: OcaParameterMask,
        frequency: f32,
        passband: OcaFilterPassband,
        shape: OcaClassicalFilterShape,
        order: u16,
        parameter: f32,
    ) -> Result<(), OcaStatus> {
        let bit = |n: u16| mask.0 & (1 << n) != 0;
        let fits = |b: &Bounded<f32>, v: f32| v.is_finite() && v >= b.min && v <= b.max;
        if (bit(0) && !fits(&self.frequency, frequency))
            || (bit(3) && !(self.order.min..=self.order.max).contains(&order))
            || (bit(4) && !fits(&self.parameter, parameter))
        {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        if bit(0) {
            self.frequency
                .set(cx, frequency, oca_filter_classical::PROP_FREQUENCY)?;
        }
        if bit(1) {
            OcaFilterClassical::set_passband(self, cx, passband)?;
        }
        if bit(2) {
            OcaFilterClassical::set_shape(self, cx, shape)?;
        }
        if bit(3) {
            self.order
                .set(cx, order, oca_filter_classical::PROP_ORDER)?;
        }
        if bit(4) {
            self.parameter
                .set(cx, parameter, oca_filter_classical::PROP_PARAMETER)?;
        }
        Ok(())
    }
}

impl_object!(
    FilterClassical,
    OcaFilterClassical,
    anyway_control_model::OCA_FILTER_CLASSICAL
);

/// The shortest time between two `PropertyChanged` of one meter, in ms:
/// at most 10 a second (Provisional).
pub const METER_MIN_INTERVAL_MS: u64 = 100;

/// A ready-made `OcaAudioLevelSensor`, a peak meter in dBFS whose
/// `PropertyChanged` is rate-capped: at most one per
/// [`METER_MIN_INTERVAL_MS`], carrying the peak held since the last one, so
/// a short peak between two is never lost. Like every notification it goes
/// to sessions subscribed to it only, and is not encoded when none is.
///
/// The device's code feeds it with [`AudioLevelSensor::set_reading`] at
/// whatever rate it measures, and calls [`AudioLevelSensor::tick`] now and
/// then so that a held peak is told once its interval has passed.
/// `GetReading` answers the latest reading; the law is `Peak` unless
/// [`AudioLevelSensor::with_law`] says another, and the reading state
/// `Valid` until [`AudioLevelSensor::set_measured`] says otherwise.
#[derive(Debug)]
pub struct AudioLevelSensor {
    base: WorkerBase,
    reading: Bounded<OcaDB>,
    law: OcaLevelMeterLaw,
    state: OcaSensorReadingState,
    told_state: OcaSensorReadingState,
    min_interval_ms: u64,
    read_only: bool,
    asked: Option<Arc<AtomicBool>>,
    /// The peak not yet told.
    held: Option<OcaDB>,
    /// When the last PropertyChanged was raised.
    told_at: Option<u64>,
}

impl AudioLevelSensor {
    /// A meter labelled `label` over `range` (dBFS), reading its low end.
    pub fn new(label: impl Into<String>, range: RangeInclusive<OcaDB>) -> AudioLevelSensor {
        AudioLevelSensor {
            base: worker(label),
            reading: Bounded::sensor(range),
            law: OcaLevelMeterLaw::Peak,
            state: OcaSensorReadingState::Valid,
            told_state: OcaSensorReadingState::Valid,
            min_interval_ms: METER_MIN_INTERVAL_MS,
            read_only: false,
            asked: None,
            held: None,
            told_at: None,
        }
    }

    /// The same meter with another law, as `GetLaw` then answers.
    #[must_use]
    pub fn with_law(mut self, law: OcaLevelMeterLaw) -> AudioLevelSensor {
        self.law = law;
        self
    }

    /// The same meter starting in reading state `state` (`Unknown` for one
    /// that has measured nothing yet).
    #[must_use]
    pub fn with_state(mut self, state: OcaSensorReadingState) -> AudioLevelSensor {
        self.state = state;
        self.told_state = state;
        self
    }

    /// The same meter with nothing a controller can set: SetEnabled,
    /// SetLabel and SetLatency answer `NotImplemented`. Only a read-only
    /// object may say that it is not lockable (AES70-2-2024 B.3.1), as a
    /// device says of it with `Device::set_lockable`.
    #[must_use]
    pub fn read_only(mut self) -> AudioLevelSensor {
        self.read_only = true;
        self
    }

    /// The same meter setting `asked` whenever a controller reads its
    /// reading or its state, for a device that measures on request.
    #[must_use]
    pub fn with_asked(mut self, asked: Arc<AtomicBool>) -> AudioLevelSensor {
        self.asked = Some(asked);
        self
    }

    /// The reading state.
    pub fn state(&self) -> OcaSensorReadingState {
        self.state
    }

    /// The shortest time between two notifications of this meter, never
    /// below [`METER_MIN_INTERVAL_MS`]: a device with many meters raises it
    /// so that all of them together stay within a rate.
    pub fn set_min_interval(&mut self, ms: u64) {
        self.min_interval_ms = ms.max(METER_MIN_INTERVAL_MS);
    }

    /// A new reading at `now_ms` with its state: as
    /// [`AudioLevelSensor::set_reading`], and a change of state is told with
    /// it, under the same rate. With state `Unknown` there is no reading:
    /// `reading` is not looked at, `GetReading` answers NaN, and both are
    /// told at once, not after the interval.
    pub fn set_measured(
        &mut self,
        cx: &mut Context<'_>,
        now_ms: u64,
        state: OcaSensorReadingState,
        reading: OcaDB,
    ) {
        self.state = state;
        if state == OcaSensorReadingState::Unknown {
            self.reading.value = self.reading.min;
            self.held = None;
            // At once, whatever the interval: the reading told last does not
            // stand. (It cannot come often: the next reading waits for its.)
            if self.told_state != state {
                cx.property_changed(oca_sensor::PROP_READING_STATE, &state);
                cx.property_changed(oca_level_sensor::PROP_READING, &OcaDB::NAN);
                self.told_state = state;
                self.told_at = Some(now_ms);
            }
        } else if reading.is_finite() {
            self.set_reading(cx, now_ms, reading);
        } else {
            self.tick(cx, now_ms);
        }
    }

    fn note_asked(&self) {
        if let Some(asked) = &self.asked {
            asked.store(true, Ordering::Relaxed);
        }
    }

    /// The latest reading; NaN while the state is `Unknown`, as
    /// `GetReading` answers (the low end of the range is a reading, of
    /// silence).
    pub fn reading(&self) -> OcaDB {
        if self.state == OcaSensorReadingState::Unknown {
            OcaDB::NAN
        } else {
            self.reading.value
        }
    }

    /// A new reading at `now_ms` (clamped into the range; a non-finite one
    /// is ignored). The peak since the last notification is held, and told
    /// now when the interval since the last one has passed.
    pub fn set_reading(&mut self, cx: &mut Context<'_>, now_ms: u64, reading: OcaDB) {
        if !reading.is_finite() {
            return;
        }
        let r = reading.clamp(self.reading.min, self.reading.max);
        self.reading.value = r;
        self.held = Some(self.held.map_or(r, |h| h.max(r)));
        self.tick(cx, now_ms);
    }

    /// Tells the held peak if its interval has passed at `now_ms`.
    pub fn tick(&mut self, cx: &mut Context<'_>, now_ms: u64) {
        let due = self
            .told_at
            .is_none_or(|t| now_ms.saturating_sub(t) >= self.min_interval_ms);
        if !due {
            return;
        }
        if self.state != self.told_state {
            cx.property_changed(oca_sensor::PROP_READING_STATE, &self.state);
            self.told_state = self.state;
            self.told_at = Some(now_ms);
        }
        if let Some(peak) = self.held.take() {
            cx.property_changed(oca_level_sensor::PROP_READING, &peak);
            self.told_at = Some(now_ms);
        }
    }
}

impl OcaRoot for AudioLevelSensor {}

impl AudioLevelSensor {
    /// `Err` for a controller's set on a read-only meter.
    fn settable(&self) -> Result<(), OcaStatus> {
        if self.read_only {
            Err(OcaStatus::NotImplemented)
        } else {
            Ok(())
        }
    }
}

// As `impl_worker!` has it, but for the setters of a read-only meter.
impl OcaWorker for AudioLevelSensor {
    fn get_enabled(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        Ok(self.base.enabled)
    }

    fn set_enabled(&mut self, cx: &mut Context<'_>, enabled: bool) -> Result<(), OcaStatus> {
        self.settable()?;
        set_property(
            cx,
            &mut self.base.enabled,
            enabled,
            oca_worker::PROP_ENABLED,
        );
        Ok(())
    }

    fn get_label(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(self.base.label.clone())
    }

    fn set_label(&mut self, cx: &mut Context<'_>, label: String) -> Result<(), OcaStatus> {
        self.settable()?;
        base::set_label(cx, &mut self.base.label, label, oca_worker::PROP_LABEL)
    }

    fn get_owner(&mut self, cx: &mut Context<'_>) -> Result<u32, OcaStatus> {
        Ok(base::owner(cx))
    }

    fn get_latency(&mut self, _cx: &mut Context<'_>) -> Result<OcaTimeInterval, OcaStatus> {
        self.base.latency.ok_or(OcaStatus::NotImplemented)
    }

    fn set_latency(
        &mut self,
        cx: &mut Context<'_>,
        latency: OcaTimeInterval,
    ) -> Result<(), OcaStatus> {
        self.settable()?;
        base::set_latency(cx, &mut self.base.latency, latency)
    }

    fn get_path(&mut self, cx: &mut Context<'_>) -> Result<(Vec<String>, Vec<u32>), OcaStatus> {
        Ok(base::path(cx))
    }
}

impl OcaSensor for AudioLevelSensor {
    fn get_reading_state(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaSensorReadingState, OcaStatus> {
        self.note_asked();
        Ok(self.state)
    }
}

impl OcaLevelSensor for AudioLevelSensor {
    fn get_reading(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        self.note_asked();
        let (_, min, max) = self.reading.get();
        Ok((self.reading(), min, max))
    }
}

impl OcaAudioLevelSensor for AudioLevelSensor {
    fn get_law(&mut self, _cx: &mut Context<'_>) -> Result<OcaLevelMeterLaw, OcaStatus> {
        Ok(self.law)
    }
}

impl_object!(
    AudioLevelSensor,
    OcaAudioLevelSensor,
    anyway_control_model::OCA_AUDIO_LEVEL_SENSOR
);

/// A ready-made `OcaNumericObserverList` that tells the values of a fixed
/// kind of property of many objects in one `Observation` each period
/// (AES70-1-2024 8.6.4 and 9.5): the readings of a device's meters, so that
/// a controller gets the same number of notifications a second for two
/// channels as for sixty-four.
///
/// The device's code says what it observes and gives the values. It observes
/// by period alone, one of the ways the class allows (AES70-2-2024 Annex A,
/// OcaNumericObserverList, Observation and Period), so nothing triggers it:
/// `GetOperator` answers `None`, `GetState` `NotTriggered`, `GetTwoWay`
/// false, and `GetThreshold` and `GetHysteresis` 0. (That operator `None` is
/// the one for this is the enumeration's plain reading; Annex A does not
/// describe the item. Provisional.) Nothing of it is a controller's to set:
/// the setters answer `NotImplemented`. A value that is not known is NaN, as
/// every value is before the first Observation (Annex A,
/// GetLastObservation).
#[derive(Debug)]
pub struct NumericObserverList {
    base: AgentBase,
    observed: Vec<OcaProperty>,
    last: Vec<f64>,
    period_s: f32,
    asked: Option<Arc<AtomicBool>>,
}

impl NumericObserverList {
    /// An observer labelled `label` of nothing yet, telling every
    /// `period_s` seconds.
    pub fn new(label: impl Into<String>, period_s: f32) -> NumericObserverList {
        NumericObserverList {
            base: AgentBase::new(label),
            observed: Vec::new(),
            last: Vec::new(),
            period_s,
            asked: None,
        }
    }

    /// The same observer setting `asked` whenever a controller reads its
    /// last observation.
    #[must_use]
    pub fn with_asked(mut self, asked: Arc<AtomicBool>) -> NumericObserverList {
        self.asked = Some(asked);
        self
    }

    /// What it observes.
    pub fn observed(&self) -> &[OcaProperty] {
        &self.observed
    }

    /// Sets what it observes, raising `PropertyChanged` when that differs;
    /// every value is then not known until the next
    /// [`NumericObserverList::observe`].
    pub fn set_observed(&mut self, cx: &mut Context<'_>, observed: Vec<OcaProperty>) {
        if self.observed == observed {
            return;
        }
        self.last.clear();
        self.last.resize(observed.len(), f64::NAN);
        set_property(
            cx,
            &mut self.observed,
            observed,
            oca_numeric_observer_list::PROP_OBSERVED_PROPERTIES,
        );
    }

    /// The values now, one for each property observed, in that order:
    /// kept for `GetLastObservation`, and told to whoever is subscribed.
    /// Values missing count as not known, and values beyond the properties
    /// are left out. The caller keeps the period.
    pub fn observe(&mut self, cx: &mut Context<'_>, values: impl IntoIterator<Item = f64>) {
        let n = self.observed.len();
        self.last.clear();
        self.last.extend(values.into_iter().take(n));
        self.last.resize(n, f64::NAN);
        if cx.subscribed(oca_numeric_observer_list::EVENT_OBSERVATION) {
            let data = OcaObservationListEventData {
                reading: core::mem::take(&mut self.last),
            };
            cx.event(oca_numeric_observer_list::EVENT_OBSERVATION, &data);
            self.last = data.reading;
        }
    }
}

impl OcaRoot for NumericObserverList {}

// As `impl_agent!` has it, but for SetLabel: it is read-only.
impl OcaAgent for NumericObserverList {
    fn get_label(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(self.base.label.clone())
    }

    fn get_owner(&mut self, cx: &mut Context<'_>) -> Result<u32, OcaStatus> {
        Ok(base::owner(cx))
    }

    fn get_path(&mut self, cx: &mut Context<'_>) -> Result<(Vec<String>, Vec<u32>), OcaStatus> {
        Ok(base::path(cx))
    }
}

impl OcaNumericObserverList for NumericObserverList {
    fn get_last_observation(&mut self, _cx: &mut Context<'_>) -> Result<Vec<f64>, OcaStatus> {
        if let Some(asked) = &self.asked {
            asked.store(true, Ordering::Relaxed);
        }
        Ok(self.last.clone())
    }

    fn get_state(&mut self, _cx: &mut Context<'_>) -> Result<OcaObserverState, OcaStatus> {
        Ok(OcaObserverState::NotTriggered)
    }

    fn get_observed_properties(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<Vec<OcaProperty>, OcaStatus> {
        Ok(self.observed.clone())
    }

    fn get_threshold(&mut self, _cx: &mut Context<'_>) -> Result<f64, OcaStatus> {
        Ok(0.0)
    }

    fn get_operator(&mut self, _cx: &mut Context<'_>) -> Result<OcaRelationalOperator, OcaStatus> {
        Ok(OcaRelationalOperator::None)
    }

    fn get_two_way(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        Ok(false)
    }

    fn get_hysteresis(&mut self, _cx: &mut Context<'_>) -> Result<f64, OcaStatus> {
        Ok(0.0)
    }

    fn get_period(&mut self, _cx: &mut Context<'_>) -> Result<f32, OcaStatus> {
        Ok(self.period_s)
    }
}

impl_object!(
    NumericObserverList,
    OcaNumericObserverList,
    anyway_control_model::OCA_NUMERIC_OBSERVER_LIST
);

/// A ready-made `OcaTimeSource` for PTP: delivery mechanism IEEE 1588-2019,
/// reference type TAI, availability and sync status set by the device's
/// own code (as its clock locks and unlocks), each raising
/// `PropertyChanged`. Its settable items are the device's, not a
/// controller's: their setters answer `NotImplemented`.
#[derive(Debug)]
pub struct TimeSource {
    base: AgentBase,
    availability: OcaTimeSourceAvailability,
    reference_id: String,
    sync: OcaTimeSourceSyncStatus,
}

impl TimeSource {
    /// A PTP time source labelled `label`: available, unsynchronized, with
    /// `reference_id` (the PTP domain, say `"domain 0"`).
    pub fn ptp(label: impl Into<String>, reference_id: impl Into<String>) -> TimeSource {
        TimeSource {
            base: AgentBase::new(label),
            availability: OcaTimeSourceAvailability::Available,
            reference_id: reference_id.into(),
            sync: OcaTimeSourceSyncStatus::Unsynchronized,
        }
    }

    /// The sync status.
    pub fn sync_status(&self) -> OcaTimeSourceSyncStatus {
        self.sync
    }

    /// Sets the sync status (Unsynchronized, Synchronizing, Synchronized).
    pub fn set_sync_status(&mut self, cx: &mut Context<'_>, status: OcaTimeSourceSyncStatus) {
        set_property(
            cx,
            &mut self.sync,
            status,
            oca_time_source::PROP_SYNC_STATUS,
        );
    }

    /// Sets the availability.
    pub fn set_availability(&mut self, cx: &mut Context<'_>, a: OcaTimeSourceAvailability) {
        set_property(
            cx,
            &mut self.availability,
            a,
            oca_time_source::PROP_AVAILABILITY,
        );
    }

    /// Sets the reference ID (the domain, after a change of it).
    pub fn set_reference_id(&mut self, cx: &mut Context<'_>, id: impl Into<String>) {
        set_property(
            cx,
            &mut self.reference_id,
            id.into(),
            oca_time_source::PROP_REFERENCE_ID,
        );
    }
}

impl OcaRoot for TimeSource {}
impl_agent!(TimeSource, base);

impl OcaTimeSource for TimeSource {
    fn get_availability(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaTimeSourceAvailability, OcaStatus> {
        Ok(self.availability)
    }

    fn get_time_delivery_mechanism(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaTimeDeliveryMechanism, OcaStatus> {
        Ok(OcaTimeDeliveryMechanism::IEEE1588_2019)
    }

    fn get_reference_type(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaTimeReferenceType, OcaStatus> {
        Ok(OcaTimeReferenceType::TAI)
    }

    fn get_reference_id(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(self.reference_id.clone())
    }

    fn get_sync_status(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaTimeSourceSyncStatus, OcaStatus> {
        Ok(self.sync)
    }
}

impl_object!(
    TimeSource,
    OcaTimeSource,
    anyway_control_model::OCA_TIME_SOURCE
);

/// The 48 kHz rate of an AES67 media clock: nominal 48000 Hz, no pull
/// range, accuracy and jitter not stated (0).
pub fn rate_48k() -> OcaMediaClockRate {
    OcaMediaClockRate {
        nominal_rate: 48_000.0,
        pull_range: 0.0,
        accuracy: 0.0,
        jitter_max: 0.0,
    }
}

/// A ready-made `OcaMediaClock3`: available, at one rate, following one
/// time source, offset zero. The rate and source are the device's: the
/// setters answer `NotImplemented`. The device's code changes the
/// availability with [`MediaClock3::set_availability`].
#[derive(Debug)]
pub struct MediaClock3 {
    base: AgentBase,
    availability: OcaMediaClockAvailability,
    rate: OcaMediaClockRate,
    time_source: u32,
}

impl MediaClock3 {
    /// A media clock labelled `label` at `rate`, following the time source
    /// at object `time_source`.
    pub fn new(label: impl Into<String>, rate: OcaMediaClockRate, time_source: u32) -> MediaClock3 {
        MediaClock3 {
            base: AgentBase::new(label),
            availability: OcaMediaClockAvailability::Available,
            rate,
            time_source,
        }
    }

    /// Sets the availability.
    pub fn set_availability(&mut self, cx: &mut Context<'_>, a: OcaMediaClockAvailability) {
        set_property(
            cx,
            &mut self.availability,
            a,
            oca_media_clock3::PROP_AVAILABILITY,
        );
    }
}

impl OcaRoot for MediaClock3 {}
impl_agent!(MediaClock3, base);

impl OcaMediaClock3 for MediaClock3 {
    fn get_availability(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaMediaClockAvailability, OcaStatus> {
        Ok(self.availability)
    }

    fn get_current_rate(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<(OcaMediaClockRate, u32), OcaStatus> {
        Ok((self.rate.clone(), self.time_source))
    }

    fn get_offset(&mut self, _cx: &mut Context<'_>) -> Result<OcaTime, OcaStatus> {
        Ok(OcaTime {
            negative: false,
            seconds: 0,
            nanoseconds: 0,
        })
    }

    fn get_supported_rates(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaMap<u32, Vec<OcaMediaClockRate>>, OcaStatus> {
        Ok(OcaMap(alloc::vec![(
            self.time_source,
            alloc::vec![self.rate.clone()]
        )]))
    }
}

impl_object!(
    MediaClock3,
    OcaMediaClock3,
    anyway_control_model::OCA_MEDIA_CLOCK3
);

/// The most counters one [`CounterSetAgent`] holds.
pub const MAX_COUNTERS: usize = 32;

/// A ready-made `OcaCounterSetAgent`: device-wide counters with roles,
/// counted by the device's own code ([`CounterSetAgent::add`]). Counters
/// change too often to announce: the `CounterSet` property raises nothing.
/// `ResetCounterSet` and `ResetCounter` (writes of an agent:
/// [`Need::Administer`](crate::Need)) set counters back to zero;
/// notifiers are not offered (`AttachCounterNotifier` answers
/// `NotImplemented`).
#[derive(Debug)]
pub struct CounterSetAgent {
    base: AgentBase,
    id: Vec<u8>,
    /// ID (1 up), role, value.
    counters: Vec<(u16, String, u64)>,
}

impl CounterSetAgent {
    /// A counter set labelled `label`, its set ID `id`, one counter per
    /// role (IDs from 1, in order; at most [`MAX_COUNTERS`]).
    pub fn new(label: impl Into<String>, id: Vec<u8>, roles: &[&str]) -> CounterSetAgent {
        CounterSetAgent {
            base: AgentBase::new(label),
            id,
            counters: (1..)
                .zip(roles.iter().take(MAX_COUNTERS))
                .map(|(i, r)| (i, String::from(*r), 0))
                .collect(),
        }
    }

    /// Adds `n` to counter `id` (saturating); an unknown ID does nothing.
    pub fn add(&mut self, id: u16, n: u64) {
        if let Some(c) = self.counters.iter_mut().find(|c| c.0 == id) {
            c.2 = c.2.saturating_add(n);
        }
    }

    /// Counter `id`'s value.
    pub fn value(&self, id: u16) -> Option<u64> {
        self.counters.iter().find(|c| c.0 == id).map(|c| c.2)
    }

    fn counter(c: &(u16, String, u64)) -> OcaCounter {
        OcaCounter {
            id: c.0,
            value: c.2,
            initial_value: 0,
            role: c.1.clone(),
            notifiers: Vec::new(),
        }
    }
}

impl OcaRoot for CounterSetAgent {}
impl_agent!(CounterSetAgent, base);

impl OcaCounterSetAgent for CounterSetAgent {
    fn get_counter_set(&mut self, _cx: &mut Context<'_>) -> Result<OcaCounterSet, OcaStatus> {
        Ok(OcaCounterSet {
            id: self.id.clone(),
            counters: self.counters.iter().map(Self::counter).collect(),
        })
    }

    fn get_counter(&mut self, _cx: &mut Context<'_>, id: u16) -> Result<OcaCounter, OcaStatus> {
        self.counters
            .iter()
            .find(|c| c.0 == id)
            .map(Self::counter)
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    fn reset_counter_set(&mut self, _cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        for c in &mut self.counters {
            c.2 = 0;
        }
        Ok(())
    }

    fn reset_counter(&mut self, _cx: &mut Context<'_>, id: u16) -> Result<(), OcaStatus> {
        let c = self
            .counters
            .iter_mut()
            .find(|c| c.0 == id)
            .ok_or(OcaStatus::ParameterOutOfRange)?;
        c.2 = 0;
        Ok(())
    }
}

impl_object!(
    CounterSetAgent,
    OcaCounterSetAgent,
    anyway_control_model::OCA_COUNTER_SET_AGENT
);
