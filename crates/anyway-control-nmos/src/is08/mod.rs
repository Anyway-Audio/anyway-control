// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-08 v1.0, Audio Channel Mapping, with no I/O: which channel of which
//! Input each channel of each Output of a Device carries.
//!
//! - [`Io`]: a Device's Inputs and Outputs with their constraints, and its
//!   active map; [`Action`]: the entries an activation changes; and
//!   [`Io::check`], whether one fits the other ("Behaviour: Inputs and
//!   Outputs").
//! - [`ChannelMapping`]: the Channel Mapping API as a request handler, with
//!   immediate and scheduled activations. It keeps no map: it asks its
//!   platform for the Device as it is, and hands it each change whole
//!   ([`MapFace`]).
//! - [`client`]: the other side, for a controller: another maker's Device
//!   read under bounds, its per-channel columns, and what one click takes.

pub mod client;
mod model;
mod server;

pub use model::{is_identifier, Action, Input, InputCaps, Io, Output, Parent, Route};
pub use server::{is_channel_mapping, ChannelMapping, MapActivated, MapFace, MAX_PENDING};

/// The Channel Mapping API version served and read.
pub const API_VERSION: &str = "v1.0";

/// The Device `controls` type of the Channel Mapping API ("Interoperability:
/// NMOS IS-04", "Discovery").
pub const CONTROL_CM_CTRL_V1_0: &str = "urn:x-nmos:control:cm-ctrl/v1.0";
