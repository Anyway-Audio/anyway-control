// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod api;
pub mod bcp002;
pub mod bcp004;
#[cfg(feature = "controller")]
pub mod controller;
pub mod guard;
pub mod id;
pub mod is04;
pub mod is05;
pub mod is08;
pub mod is09;
mod json_memory;
#[cfg(feature = "is12")]
pub mod ncp;
pub mod registration;
#[cfg(feature = "registry")]
pub mod registry;
mod serde_util;
pub mod tai;

pub use id::{IdScheme, Uuid, UuidError, DEVICE_ID_NAMESPACE, EUI48_NAMESPACE};
pub use tai::{TaiTime, TaiTimeError, Version};
