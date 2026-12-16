// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! How the device server or the controller task tells a stream that its
//! session ended for malformed OCP.1 data, so that a WebSocket can close
//! with 1007 (AES70-3-2024 8.4.3.4.4). Only `ws::WsStream` reads it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The flag, shared between the stream and the code serving its session.
#[derive(Clone, Debug, Default)]
pub(crate) struct BadData(Arc<AtomicBool>);

impl BadData {
    /// The session ended for malformed data.
    pub(crate) fn raise(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether it has been raised.
    #[cfg(feature = "websocket")]
    pub(crate) fn raised(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
