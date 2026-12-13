// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

/// Connecting a controller, and running the live mirror, over TCP and any
/// byte stream (feature `controller`).
#[cfg(feature = "controller")]
pub mod controller;

/// Serving a device over TCP and any byte stream (feature `device`).
#[cfg(feature = "device")]
pub mod device;

/// Rules of the network adapters that neither the standard nor the
/// wire-format notes settle, one entry per rule; do not present them as
/// settled. None yet: the adapters only carry bytes, and every rule lives
/// in the cores (`aes70_device::PROVISIONAL`,
/// `aes70_controller::PROVISIONAL`). The list is here so that the first
/// rule added cannot be forgotten in the README.
pub const PROVISIONAL: &[&str] = &[];
