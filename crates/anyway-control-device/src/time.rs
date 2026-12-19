// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The device time manager (object 10) and the media clock manager
//! (object 7), as a device core has them: each lists its agents (the time
//! sources, the media clocks), and the device time is read from the
//! device's own clock.

#![allow(deprecated)]

use crate::generated::{OcaDeviceTimeManager, OcaManager, OcaMediaClockManager, OcaRoot};
use crate::{impl_object, Context};
use alloc::boxed::Box;
use alloc::vec::Vec;
use anyway_control_model::{oca_device_time_manager, OcaStatus, OcaTime};

/// The device's clock, as the device time manager reads it: TAI from PTP
/// while locked (AES70-1-2024 17.1's PTP form), the system clock otherwise.
pub type DeviceClock = Box<dyn Fn() -> OcaTime + Send>;

/// The ready-made `OcaDeviceTimeManager`, added at
/// `object_numbers::DEVICE_TIME_MANAGER` with
/// [`Device::add_at`](crate::Device::add_at). It lists the time sources it
/// was given, answers `GetDeviceTime` from the device's clock, and lets a
/// controller choose the current source among them
/// (`SetCurrentDeviceTimeSource`, a manager's write:
/// [`Need::Administer`](crate::Need)); another number is
/// `ParameterOutOfRange`. The device time follows its source: `SetDeviceTime`
/// answers `NotImplemented`.
pub struct DeviceTimeManager {
    sources: Vec<u32>,
    current: u32,
    clock: DeviceClock,
}

impl core::fmt::Debug for DeviceTimeManager {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeviceTimeManager")
            .field("sources", &self.sources)
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

impl DeviceTimeManager {
    /// A device time manager listing `sources` (object numbers), the first
    /// the current one (0 with none), reading time from `clock`.
    pub fn new(
        sources: Vec<u32>,
        clock: impl Fn() -> OcaTime + Send + 'static,
    ) -> DeviceTimeManager {
        DeviceTimeManager {
            current: sources.first().copied().unwrap_or(0),
            sources,
            clock: Box::new(clock),
        }
    }

    /// The current time source's object number.
    pub fn current(&self) -> u32 {
        self.current
    }
}

impl OcaRoot for DeviceTimeManager {}
impl OcaManager for DeviceTimeManager {}

impl OcaDeviceTimeManager for DeviceTimeManager {
    fn get_time_sources(&mut self, _cx: &mut Context<'_>) -> Result<Vec<u32>, OcaStatus> {
        Ok(self.sources.clone())
    }

    fn get_current_device_time_source(&mut self, _cx: &mut Context<'_>) -> Result<u32, OcaStatus> {
        Ok(self.current)
    }

    fn set_current_device_time_source(
        &mut self,
        cx: &mut Context<'_>,
        ono: u32,
    ) -> Result<(), OcaStatus> {
        if !self.sources.contains(&ono) {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        if self.current != ono {
            self.current = ono;
            cx.property_changed(
                oca_device_time_manager::PROP_CURRENT_DEVICE_TIME_SOURCE,
                &ono,
            );
        }
        Ok(())
    }

    fn get_device_time(&mut self, _cx: &mut Context<'_>) -> Result<OcaTime, OcaStatus> {
        Ok((self.clock)())
    }
}

impl_object!(
    DeviceTimeManager,
    OcaDeviceTimeManager,
    anyway_control_model::OCA_DEVICE_TIME_MANAGER
);

/// The ready-made `OcaMediaClockManager`, added at
/// `object_numbers::MEDIA_CLOCK_MANAGER`: it lists the device's
/// `OcaMediaClock3` objects (`GetClock3s`); the 2018 methods answer
/// `NotImplemented`.
#[derive(Debug)]
pub struct MediaClockManager {
    clocks: Vec<u32>,
}

impl MediaClockManager {
    /// A media clock manager listing `clocks` (object numbers).
    pub fn new(clocks: Vec<u32>) -> MediaClockManager {
        MediaClockManager { clocks }
    }
}

impl OcaRoot for MediaClockManager {}
impl OcaManager for MediaClockManager {}

impl OcaMediaClockManager for MediaClockManager {
    fn get_clock3s(&mut self, _cx: &mut Context<'_>) -> Result<Vec<u32>, OcaStatus> {
        Ok(self.clocks.clone())
    }
}

impl_object!(
    MediaClockManager,
    OcaMediaClockManager,
    anyway_control_model::OCA_MEDIA_CLOCK_MANAGER
);
