use aes70_ocp1::Framer;
use alloc::vec::Vec;

/// One controller's connection: the bytes it sent that do not yet form a
/// whole PDU, and the bytes queued for it.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) framer: Framer,
    pub(crate) out: Vec<u8>,
}

impl Session {
    /// A session whose PDUs may be at most `max_pdu_len` bytes long.
    pub(crate) fn new(max_pdu_len: usize) -> Session {
        Session {
            framer: Framer::new(max_pdu_len),
            out: Vec::new(),
        }
    }
}
