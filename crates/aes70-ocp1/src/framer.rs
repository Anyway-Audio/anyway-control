use crate::{DecodeError, MIN_PDU_LEN, SYNC};
use alloc::vec::Vec;

/// Default upper bound on a whole PDU, sync byte included.
pub const DEFAULT_MAX_PDU_LEN: usize = 1 << 20;

/// Bytes needed to read the sync byte, version and size field.
const HEADER_LEN: usize = 7;
const SIZE_AT: usize = 3;

/// Cuts a byte stream (TCP, WebSocket) into whole PDUs.
///
/// Memory use is bounded by the bytes pushed and by `max_pdu_len`; a declared size is
/// never used to reserve space. Consumed bytes are released as each PDU is returned.
#[derive(Debug)]
pub struct Framer {
    max_pdu_len: usize,
    buf: Vec<u8>,
    failed: Option<DecodeError>,
}

impl Framer {
    /// `max_pdu_len` is the largest whole PDU accepted, sync byte included.
    pub fn new(max_pdu_len: usize) -> Self {
        Framer {
            max_pdu_len,
            buf: Vec::new(),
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
                Err(e)
            }
            ok => ok,
        }
    }

    /// Bytes held that do not yet form a returned PDU.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    fn try_next(&mut self) -> Result<Option<Vec<u8>>, DecodeError> {
        match self.buf.first() {
            None => return Ok(None),
            Some(&b) if b != SYNC => return Err(DecodeError::BadSync(b)),
            Some(_) => {}
        }
        if self.buf.len() < HEADER_LEN {
            return Ok(None);
        }
        let size = u32::from_be_bytes([
            self.buf[SIZE_AT],
            self.buf[SIZE_AT + 1],
            self.buf[SIZE_AT + 2],
            self.buf[SIZE_AT + 3],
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
        if self.buf.len() < total {
            return Ok(None);
        }
        Ok(Some(self.buf.drain(..total).collect()))
    }
}
