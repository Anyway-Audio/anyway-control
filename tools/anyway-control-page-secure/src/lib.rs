// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The WebAssembly module of a control page's secure connection: only
//! [`SecureLink`], so that a page that nobody asks to control anything with
//! never fetches it. `scripts/web-secure-size.sh` builds it and holds it to
//! its size.

#![forbid(unsafe_code)]

pub use anyway_control_web::secure_bindings::SecureLink;
