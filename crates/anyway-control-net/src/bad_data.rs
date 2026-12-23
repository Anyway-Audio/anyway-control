// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! How the device server or the controller task tells a stream that its
//! session ended for malformed OCP.1 data, so that a WebSocket can close
//! with 1007 (AES70-3-2024 8.4.3.4.4). Only `ws::WsStream` reads it.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// The flag, shared between the stream and the code serving its session:
/// also that there was no session for it, where the stream is under TLS and
/// cannot be told any other way.
#[derive(Clone, Debug, Default)]
pub(crate) struct BadData(Arc<AtomicU8>);

const BAD: u8 = 1;
#[cfg(all(feature = "secure", feature = "web"))]
const NO_SEAT: u8 = 2;

impl BadData {
    /// The session ended for malformed data.
    pub(crate) fn raise(&self) {
        self.0.store(BAD, Ordering::Release);
    }

    /// Whether it has been raised.
    #[cfg(feature = "websocket")]
    pub(crate) fn raised(&self) -> bool {
        self.0.load(Ordering::Acquire) == BAD
    }

    /// There is no session for it now.
    #[cfg(all(feature = "secure", feature = "web"))]
    pub(crate) fn no_seat(&self) {
        self.0.store(NO_SEAT, Ordering::Release);
    }

    /// Whether [`BadData::no_seat`] was said.
    #[cfg(all(feature = "secure", feature = "web"))]
    pub(crate) fn is_no_seat(&self) -> bool {
        self.0.load(Ordering::Acquire) == NO_SEAT
    }
}
