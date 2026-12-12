//! A scripted controller for tests. It reaches the device through bytes
//! only, as a network peer would, using `aes70-ocp1` to encode and decode.

use crate::{Device, SessionId};
use aes70_model::{MethodId, OcaStatus};
use aes70_ocp1::{decode_pdu, encode_pdu, Command, Framer, KeepAlive, Params, Pdu};
use alloc::vec::Vec;

/// One controller session on a [`Device`]. Its helpers panic when the
/// device misbehaves (no answer, bytes that do not decode), which fails the
/// test.
#[derive(Debug)]
pub struct Peer {
    session: SessionId,
    next_handle: u32,
    framer: Framer,
    notifications: Vec<Vec<u8>>,
    /// The time given to the device with every call, in milliseconds.
    pub now: u64,
}

impl Peer {
    /// Opens a session on `dev`.
    ///
    /// # Panics
    ///
    /// When the device refuses the session.
    pub fn connect(dev: &mut Device) -> Peer {
        let session = dev.connect(0).expect("the device refused the session");
        Peer {
            session,
            next_handle: 1,
            framer: Framer::default(),
            notifications: Vec::new(),
            now: 0,
        }
    }

    /// The session's id on the device.
    pub fn session(&self) -> SessionId {
        self.session
    }

    /// Calls `method` on object `ono` with `params`, response required:
    /// the outputs when the status is `OK`, else the status.
    ///
    /// # Panics
    ///
    /// When no response with the command's handle comes back, or its status
    /// or outputs do not decode as `R`.
    pub fn call<P: Params, R: Params>(
        &mut self,
        dev: &mut Device,
        ono: u32,
        method: MethodId,
        params: &P,
    ) -> Result<R, OcaStatus> {
        let handle = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        let mut buf = Vec::new();
        let command =
            Command::with_params(handle, ono, method, params, &mut buf).expect("params encode");
        let mut pdu = Vec::new();
        encode_pdu(
            &Pdu::Commands {
                response_required: true,
                messages: alloc::vec![command],
            },
            &mut pdu,
        )
        .expect("command encodes");
        for back in self.send_raw(dev, &pdu) {
            let decoded = decode_pdu(&back).expect("the device sent a PDU that does not decode");
            let Pdu::Responses(responses) = decoded.pdu else {
                continue;
            };
            if let Some(r) = responses.iter().find(|r| r.handle == handle) {
                let status = r.oca_status().expect("a known status");
                if status != OcaStatus::OK {
                    return Err(status);
                }
                return Ok(r.params::<R>().expect("outputs decode"));
            }
        }
        panic!("no response to handle {handle}");
    }

    /// Sends a keep-alive PDU of interval `k` (which must not be zero; see
    /// [`Peer::send_raw`] for that), then returns what [`Peer::send_raw`]
    /// does.
    ///
    /// # Panics
    ///
    /// When `k` is zero, or the device's output does not frame.
    pub fn keep_alive(&mut self, dev: &mut Device, k: KeepAlive) -> Vec<Vec<u8>> {
        let mut pdu = Vec::new();
        encode_pdu(&Pdu::KeepAlive(k), &mut pdu).expect("a keep-alive of zero does not encode");
        self.send_raw(dev, &pdu)
    }

    /// Sends `bytes` as received on this session, then returns every whole
    /// PDU the device queued in reply except notifications, which are kept
    /// for [`Peer::take_notifications`].
    ///
    /// # Panics
    ///
    /// When the device's output does not frame.
    pub fn send_raw(&mut self, dev: &mut Device, bytes: &[u8]) -> Vec<Vec<u8>> {
        dev.receive(self.session, bytes, self.now);
        self.poll(dev)
    }

    /// Takes what the device queued for this session without sending
    /// anything: every whole PDU except notifications, which are kept for
    /// [`Peer::take_notifications`].
    ///
    /// # Panics
    ///
    /// When the device's output does not frame.
    pub fn poll(&mut self, dev: &mut Device) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        dev.transmit(self.session, &mut out);
        self.framer.push(&out);
        let mut pdus = Vec::new();
        while let Some(pdu) = self.framer.next_pdu().expect("the device's output frames") {
            match pdu.get(7) {
                Some(2 | 5) => self.notifications.push(pdu),
                _ => pdus.push(pdu),
            }
        }
        pdus
    }

    /// The notification PDUs received so far, whole, oldest first; they are
    /// forgotten here.
    pub fn take_notifications(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.notifications)
    }
}
