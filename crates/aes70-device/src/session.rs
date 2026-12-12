use aes70_ocp1::{encode_pdu, Framer, Pdu};
use alloc::vec::Vec;

/// One controller's connection: the bytes it sent that do not yet form a
/// whole PDU, and the bytes queued for it.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) framer: Framer,
    pub(crate) out: Vec<u8>,
}

/// Why a PDU was not queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueueError {
    /// It would take the queue past `Limits::max_queued_bytes`; the session
    /// is to be closed.
    Full,
    /// It does not encode.
    Encode,
}

impl Session {
    /// A session whose PDUs may be at most `max_pdu_len` bytes long.
    pub(crate) fn new(max_pdu_len: usize) -> Session {
        Session {
            framer: Framer::new(max_pdu_len),
            out: Vec::new(),
        }
    }

    /// How many more bytes may be queued under `max_queued_bytes`.
    pub(crate) fn room(&self, max_queued_bytes: usize) -> usize {
        max_queued_bytes.saturating_sub(self.out.len())
    }

    /// Queues `pdu` when it encodes and fits in [`Session::room`]; the one
    /// place responses and notifications are queued. On `Err` the queue is
    /// left as it was.
    pub(crate) fn queue(
        &mut self,
        pdu: &Pdu<'_>,
        max_queued_bytes: usize,
    ) -> Result<(), QueueError> {
        let start = self.out.len();
        let result = match encode_pdu(pdu, &mut self.out) {
            Err(_) => Err(QueueError::Encode),
            Ok(()) if self.out.len() > max_queued_bytes => Err(QueueError::Full),
            Ok(()) => return Ok(()),
        };
        self.out.truncate(start);
        result
    }
}
