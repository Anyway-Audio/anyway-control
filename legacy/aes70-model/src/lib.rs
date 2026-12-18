// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! DEPRECATED: renamed to [`anyway-control-model`](https://crates.io/crates/anyway-control-model).
//!
//! This crate is the last release of the old name. It holds no code of its own: it re-exports everything
//! from `anyway-control-model` 0.1.0-alpha.7, which it pins exactly, so the old and the new names are
//! the same types. Switch the dependency to `anyway-control-model` and the paths from
//! `aes70_model::` to `anyway_control_model::`; see
//! <https://github.com/Anyway-Audio/anyway-control#changes-since-010-alpha6>.

#![no_std]

pub use anyway_control_model::*;
