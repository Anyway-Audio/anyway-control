// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! How the device server or the controller task tells a stream that its
//! session ended for malformed OCP.1 data, so that a WebSocket can close
//! with 1007 (AES70-3-2024 8.4.3.4.4). Only `ws::WsStream` reads it.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// What the code serving a stream's session tells the stream. Beside the
/// malformed data, where the stream is under TLS and is reached no other way:
/// that it is a session now, or that there was none for it.
#[derive(Clone, Debug, Default)]
pub(crate) struct BadData(Arc<AtomicU8>);

const BAD: u8 = 1;
#[cfg(all(feature = "secure", feature = "web"))]
const NO_SEAT: u8 = 2;
#[cfg(all(feature = "secure", feature = "web"))]
const SESSION: u8 = 4;

impl BadData {
    #[cfg(feature = "websocket")]
    fn is(&self, what: u8) -> bool {
        self.0.load(Ordering::Acquire) & what != 0
    }

    /// The session ended for malformed data.
    pub(crate) fn raise(&self) {
        self.0.fetch_or(BAD, Ordering::Release);
    }

    /// Whether it has been raised.
    #[cfg(feature = "websocket")]
    pub(crate) fn raised(&self) -> bool {
        self.is(BAD)
    }
}

#[cfg(all(feature = "secure", feature = "web"))]
impl BadData {
    /// There is no session for it now.
    pub(crate) fn no_seat(&self) {
        self.0.fetch_or(NO_SEAT, Ordering::Release);
    }

    /// Whether [`BadData::no_seat`] was said.
    pub(crate) fn is_no_seat(&self) -> bool {
        self.is(NO_SEAT)
    }

    /// It is a session.
    pub(crate) fn session(&self) {
        self.0.fetch_or(SESSION, Ordering::Release);
    }

    /// Whether [`BadData::session`] was said.
    pub(crate) fn is_session(&self) -> bool {
        self.is(SESSION)
    }
}
