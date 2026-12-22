// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Who a device is, read from its device manager (object 1) without any
//! networking: the calls to send, and how their answers make an
//! [`Identity`]. The live mirror and the `anyway-control` tool both read it this way.

use crate::generated::calls::oca_device_manager as dm;
use crate::{Call, DeviceVersion, Error};
use alloc::string::String;
use anyway_control_model::object_numbers::DEVICE_MANAGER;
#[allow(deprecated)]
use anyway_control_model::{OcaManufacturer, OcaModelDescription, OcaProduct};

/// A device's identity; a field the device did not give is empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The device name (`GetDeviceName`, 3.4).
    pub name: String,
    pub model: String,
    pub manufacturer: String,
    /// `GetSerialNumber` (3.3).
    pub serial: String,
    pub version: String,
}

/// One read of the device manager that goes into an [`Identity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityRead {
    /// `GetProduct` (3.22): model and version.
    Product,
    /// `GetManufacturer` (3.21).
    Manufacturer,
    /// `GetSerialNumber` (3.3).
    Serial,
    /// `GetDeviceName` (3.4).
    Name,
    /// The deprecated `GetModelDescription` (3.6), read only when 3.22 or
    /// 3.21 is refused (see [`IdentityReader::needs_fallback`]).
    ModelDescription,
}

/// What an [`IdentityRead`] answered.
#[derive(Clone, Debug, PartialEq)]
#[allow(deprecated)]
#[non_exhaustive]
pub enum IdentityAnswer {
    Product(OcaProduct),
    Manufacturer(OcaManufacturer),
    /// The serial number or the device name.
    Text(String),
    ModelDescription(OcaModelDescription),
}

impl IdentityRead {
    /// The reads to send first, together.
    pub const FIRST: [IdentityRead; 4] = [
        IdentityRead::Product,
        IdentityRead::Manufacturer,
        IdentityRead::Serial,
        IdentityRead::Name,
    ];

    /// The call that makes this read of the device manager.
    #[allow(deprecated)]
    pub fn call(self) -> Call<IdentityAnswer> {
        let o = DEVICE_MANAGER;
        match self {
            IdentityRead::Product => dm::get_product(o).map(IdentityAnswer::Product),
            IdentityRead::Manufacturer => dm::get_manufacturer(o).map(IdentityAnswer::Manufacturer),
            IdentityRead::Serial => dm::get_serial_number(o).map(IdentityAnswer::Text),
            IdentityRead::Name => dm::get_device_name(o).map(IdentityAnswer::Text),
            IdentityRead::ModelDescription => {
                dm::get_model_description(o).map(IdentityAnswer::ModelDescription)
            }
        }
    }
}

/// The device refused the method (as a device without it does), rather
/// than not answering.
fn refused<T>(result: &Result<T, Error>) -> bool {
    matches!(result, Err(Error::Status(_) | Error::UnknownStatus(_)))
}

/// Builds an [`Identity`] from the answers to [`IdentityRead::FIRST`],
/// and to [`IdentityRead::ModelDescription`] when
/// [`IdentityReader::needs_fallback`] says so: model and version from
/// `GetProduct` (3.22), manufacturer from `GetManufacturer` (3.21), serial
/// and name from 3.3 and 3.4. When 3.22 or 3.21 is refused, as by devices
/// older than AES70-2024, the fields it would have given come from 3.6.
/// Errors leave fields empty.
#[derive(Clone, Debug, Default)]
pub struct IdentityReader {
    identity: Identity,
    /// Which of the first reads have been taken, by their index in
    /// `IdentityRead::FIRST`.
    taken: [bool; 4],
    no_product: bool,
    no_manufacturer: bool,
    fallback_taken: bool,
}

impl IdentityReader {
    /// Tells the reader what the device says its version is, before any
    /// read is taken: a device manager older than the class version that
    /// has `GetProduct` and `GetManufacturer`
    /// ([`DeviceVersion::has_product`]) is not asked for them, and
    /// `GetModelDescription` is wanted at once (see
    /// [`IdentityReader::wants`]). Any other version changes nothing.
    pub fn assume_version(&mut self, version: &DeviceVersion) {
        if version.has_product() == Some(false) {
            self.taken[0] = true;
            self.taken[1] = true;
            self.no_product = true;
            self.no_manufacturer = true;
        }
    }

    /// Whether `read` is still to be sent: one of
    /// [`IdentityRead::FIRST`] not yet taken, or the fallback when
    /// [`IdentityReader::needs_fallback`] says so.
    pub fn wants(&self, read: IdentityRead) -> bool {
        match IdentityRead::FIRST.iter().position(|&r| r == read) {
            Some(i) => !self.taken[i],
            None => self.needs_fallback(),
        }
    }

    /// Takes the result of `read`; a result that does not belong to `read`
    /// is ignored.
    #[allow(deprecated)]
    pub fn take(&mut self, read: IdentityRead, result: Result<IdentityAnswer, Error>) {
        if let Some(i) = IdentityRead::FIRST.iter().position(|&r| r == read) {
            self.taken[i] = true;
        }
        let id = &mut self.identity;
        match (read, result) {
            (IdentityRead::Product, Ok(IdentityAnswer::Product(p))) => {
                id.model = p.name;
                id.version = p.revision_level;
            }
            (IdentityRead::Manufacturer, Ok(IdentityAnswer::Manufacturer(m))) => {
                id.manufacturer = m.name;
            }
            (IdentityRead::Serial, Ok(IdentityAnswer::Text(s))) => id.serial = s,
            (IdentityRead::Name, Ok(IdentityAnswer::Text(s))) => id.name = s,
            (IdentityRead::ModelDescription, result) => {
                self.fallback_taken = true;
                if let Ok(IdentityAnswer::ModelDescription(d)) = result {
                    if self.no_product {
                        id.model = d.name;
                        id.version = d.version;
                    }
                    if self.no_manufacturer {
                        id.manufacturer = d.manufacturer;
                    }
                }
            }
            (IdentityRead::Product, r) => self.no_product = refused(&r),
            (IdentityRead::Manufacturer, r) => self.no_manufacturer = refused(&r),
            _ => {}
        }
    }

    /// True when `GetModelDescription` is to be read: 3.22 and 3.21 have
    /// been answered, one of them refused, and 3.6 not yet taken.
    pub fn needs_fallback(&self) -> bool {
        self.taken[0]
            && self.taken[1]
            && (self.no_product || self.no_manufacturer)
            && !self.fallback_taken
    }

    /// True when every read has been taken, the fallback included if it is
    /// needed.
    pub fn is_done(&self) -> bool {
        self.taken.iter().all(|&t| t) && !self.needs_fallback()
    }

    /// The identity as read so far.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }
}
