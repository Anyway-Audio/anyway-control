// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AES70 version a device says it has, read without any networking:
//! the calls to send, how their answers make a [`DeviceVersion`], and what
//! that version says about the methods the device has. A controller acts
//! at the version of the device it meets (AES70-1-2024, the compatibility
//! rules of its introduction); the live mirror reads the version before
//! anything else and gives it to the connection and to the identity read.

use crate::generated::calls::{oca_device_manager as dm, oca_root};
use crate::{Call, Error, Style};
use anyway_control_model::object_numbers::{DEVICE_MANAGER, SUBSCRIPTION_MANAGER};
use anyway_control_model::{OCA_DEVICE_MANAGER, OCA_SUBSCRIPTION_MANAGER, OCA_VERSION};

/// The subscription manager's class version that added `AddSubscription2`
/// (3.8) and deprecated `AddSubscription` (3.1): the marks of AES70-2-2024
/// Annex A.
const EV2_SINCE: u16 = 3;

/// The device manager's class version that added `GetManufacturer` (3.21)
/// and `GetProduct` (3.22) and deprecated `GetModelDescription` (3.6): the
/// marks of AES70-2-2024 Annex A.
const PRODUCT_SINCE: u16 = 3;

/// What a device says its version is; a part it did not give is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceVersion {
    /// `GetOcaVersion` (3.1) of the device manager.
    pub oca_version: Option<u16>,
    /// The class version of the device manager (object 1).
    pub device_manager: Option<u16>,
    /// The class version of the subscription manager (object 4).
    pub subscription_manager: Option<u16>,
}

impl DeviceVersion {
    /// The subscription style to try first: the old one for a subscription
    /// manager older than class version 3, which has no `AddSubscription2`;
    /// the new one from version 3 on; `None` when the device did not say.
    pub fn subscription_style(&self) -> Option<Style> {
        self.subscription_manager.map(|v| {
            if v < EV2_SINCE {
                Style::Old
            } else {
                Style::New
            }
        })
    }

    /// Whether the device manager has `GetProduct` and `GetManufacturer`
    /// (class version 3 on); `None` when the device did not say.
    pub fn has_product(&self) -> Option<bool> {
        self.device_manager.map(|v| v >= PRODUCT_SINCE)
    }

    /// True when the device says it is newer than this client's model in
    /// any part: it has everything the model knows, and what it has beyond
    /// that the client neither reads nor writes.
    pub fn is_newer(&self) -> bool {
        self.oca_version.is_some_and(|v| v > OCA_VERSION)
            || self
                .device_manager
                .is_some_and(|v| v > OCA_DEVICE_MANAGER.version)
            || self
                .subscription_manager
                .is_some_and(|v| v > OCA_SUBSCRIPTION_MANAGER.version)
    }
}

/// One read that goes into a [`DeviceVersion`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VersionRead {
    /// `GetOcaVersion` (3.1) of the device manager.
    OcaVersion,
    /// `GetClassIdentification` (1.1) of the device manager.
    DeviceManager,
    /// `GetClassIdentification` (1.1) of the subscription manager.
    SubscriptionManager,
}

impl VersionRead {
    /// Every read, to send together.
    pub const ALL: [VersionRead; 3] = [
        VersionRead::OcaVersion,
        VersionRead::DeviceManager,
        VersionRead::SubscriptionManager,
    ];

    /// The call that makes this read; its answer is the version number.
    pub fn call(self) -> Call<u16> {
        match self {
            VersionRead::OcaVersion => dm::get_oca_version(DEVICE_MANAGER),
            VersionRead::DeviceManager => {
                oca_root::get_class_identification(DEVICE_MANAGER).map(|c| c.class_version)
            }
            VersionRead::SubscriptionManager => {
                oca_root::get_class_identification(SUBSCRIPTION_MANAGER).map(|c| c.class_version)
            }
        }
    }
}

/// Builds a [`DeviceVersion`] from the answers to [`VersionRead::ALL`]. A
/// read that fails, for any reason, leaves its part `None`.
#[derive(Clone, Debug, Default)]
pub struct VersionReader {
    version: DeviceVersion,
    /// Which reads have been taken, by their index in `VersionRead::ALL`.
    taken: [bool; 3],
}

impl VersionReader {
    /// Takes the result of `read`.
    pub fn take(&mut self, read: VersionRead, result: Result<u16, Error>) {
        let value = result.ok();
        let i = match read {
            VersionRead::OcaVersion => {
                self.version.oca_version = value;
                0
            }
            VersionRead::DeviceManager => {
                self.version.device_manager = value;
                1
            }
            VersionRead::SubscriptionManager => {
                self.version.subscription_manager = value;
                2
            }
        };
        self.taken[i] = true;
    }

    /// True when every read has been taken.
    pub fn is_done(&self) -> bool {
        self.taken.iter().all(|&t| t)
    }

    /// The version as read so far.
    pub fn version(&self) -> DeviceVersion {
        self.version
    }
}
