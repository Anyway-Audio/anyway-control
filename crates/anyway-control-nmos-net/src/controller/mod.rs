// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The controller's side over the network (feature `controller`): the
//! tasks that drive the state machines of
//! [`anyway_control_nmos::controller`], which have no I/O and no clock.
//!
//! - [`reader`]: reads registries and Nodes and keeps the one list of
//!   them current ([`Sources`](anyway_control_nmos::controller::sources::Sources)).
//! - [`taker`]: carries out a
//!   [`Take`](anyway_control_nmos::controller::take::Take) or an undo.
//! - [`order`]: the locks, and the order they are taken in.
//! - `browse` (feature `browse`): finds the registries and Nodes by
//!   multicast DNS.
//! - [`transport`]: what both ask of the network, as a trait. How requests
//!   are made, their bounds and TLS are its implementation's.

#[cfg(feature = "browse")]
pub mod browse;
#[cfg(feature = "client")]
pub mod client;
pub mod order;
pub mod reader;
pub mod taker;
pub mod transport;
#[cfg(feature = "browse")]
mod ways;
