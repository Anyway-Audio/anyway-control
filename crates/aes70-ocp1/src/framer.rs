// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{DecodeError, MIN_PDU_LEN, SYNC};
use alloc::vec::Vec;

/// Default upper bound on a whole PDU, sync byte included.
pub const DEFAULT_MAX_PDU_LEN: usize = 1 << 20;

impl Default for Framer {
    /// A framer limited to [`DEFAULT_MAX_PDU_LEN`].
    fn default() -> Self {
        Framer::new(DEFAULT_MAX_PDU_LEN)
    }
}

/// Bytes needed to read the sync byte, version and size field.
const HEADER_LEN: usize = 7;
const SIZE_AT: usize = 3;
/// Capacity kept when the buffer empties; anything larger is released.
const KEEP_CAPACITY: usize = 4096;

/// Cuts a byte stream (TCP, WebSocket) into whole PDUs.
///
/// Memory use is bounded by the bytes pushed and by `max_pdu_len`; a declared size is
/// never used to reserve space. Consumed bytes are released as each PDU is returned.
#[derive(Debug)]
pub struct Framer {
    max_pdu_len: usize,
    buf: Vec<u8>,
    /// Start of the unconsumed bytes in `buf`.
    start: usize,
    failed: Option<DecodeError>,
}

impl Framer {
    /// `max_pdu_len` is the largest whole PDU accepted, sync byte included.
    pub fn new(max_pdu_len: usize) -> Self {
        Framer {
            max_pdu_len,
            buf: Vec::new(),
            start: 0,
            failed: None,
        }
    }

    /// Adds received bytes. After an error the stream is dead and bytes are discarded.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.failed.is_none() {
            self.buf.extend_from_slice(bytes);
        }
    }

    /// The next whole PDU (sync byte included), or `Ok(None)` if more bytes are needed.
    /// After an error the stream cannot be trusted (OCP.1 over TCP cannot resynchronise):
    /// every later call returns the same error and the buffer is emptied.
    pub fn next_pdu(&mut self) -> Result<Option<Vec<u8>>, DecodeError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        match self.try_next() {
            Err(e) => {
                self.failed = Some(e);
                self.buf = Vec::new();
                self.start = 0;
                Err(e)
            }
            ok => ok,
        }
    }

    /// Bytes held that do not yet form a returned PDU.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.start
    }

    /// Drops consumed bytes: all at once when the buffer is empty, otherwise only when
    /// they are at least half of it, so the cost per byte stays constant on average.
    fn release(&mut self) {
        if self.start == self.buf.len() {
            self.buf.clear();
            self.buf.shrink_to(KEEP_CAPACITY);
            self.start = 0;
        } else if self.start >= self.buf.len() / 2 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
    }

    fn try_next(&mut self) -> Result<Option<Vec<u8>>, DecodeError> {
        let data = &self.buf[self.start..];
        match data.first() {
            None => return Ok(None),
            Some(&b) if b != SYNC => return Err(DecodeError::BadSync(b)),
            Some(_) => {}
        }
        if data.len() < HEADER_LEN {
            return Ok(None);
        }
        let size = u32::from_be_bytes([
            data[SIZE_AT],
            data[SIZE_AT + 1],
            data[SIZE_AT + 2],
            data[SIZE_AT + 3],
        ]);
        // The size counts everything after the sync byte.
        if (size as usize) < MIN_PDU_LEN - 1 {
            return Err(DecodeError::BadSize);
        }
        let total = size as u64 + 1;
        if total > self.max_pdu_len as u64 {
            return Err(DecodeError::PduTooLarge(size));
        }
        let total = total as usize;
        if data.len() < total {
            return Ok(None);
        }
        let pdu = data[..total].to_vec();
        self.start += total;
        self.release();
        Ok(Some(pdu))
    }
}
