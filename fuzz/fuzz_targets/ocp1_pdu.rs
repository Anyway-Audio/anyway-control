// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway_control_ocp1::decode_pdu` and `Framer`: one PDU decoded and,
//! when it decodes, written again and read back equal; then the same bytes
//! as a stream cut into chunks, whose framer never holds more than it was
//! given nor returns a PDU past its limit.

#![no_main]

use anyway_control_ocp1::{decode_pdu, encode_pdu, Framer};
use libfuzzer_sys::fuzz_target;

const MAX_PDU: usize = 4096;

fuzz_target!(|data: &[u8]| {
    if let Ok(decoded) = decode_pdu(data) {
        let mut out = Vec::new();
        if encode_pdu(&decoded.pdu, &mut out).is_ok() {
            let again = decode_pdu(&out).expect("a written PDU decodes");
            assert_eq!(again.pdu, decoded.pdu);
        }
    }
    // The first byte is the chunk size.
    let Some((&n, stream)) = data.split_first() else {
        return;
    };
    let mut framer = Framer::new(MAX_PDU);
    let mut pushed = 0usize;
    let mut returned = 0usize;
    for chunk in stream.chunks(usize::from(n) + 1) {
        framer.push(chunk);
        pushed += chunk.len();
        loop {
            match framer.next_pdu() {
                Ok(Some(pdu)) => {
                    assert!(pdu.len() <= MAX_PDU, "a PDU of {} bytes", pdu.len());
                    returned += pdu.len();
                    let _ = decode_pdu(&pdu);
                }
                Ok(None) => break,
                Err(e) => {
                    // Dead for good, and holding nothing.
                    assert_eq!(framer.next_pdu(), Err(e));
                    assert_eq!(framer.buffered(), 0);
                    return;
                }
            }
        }
        assert_eq!(framer.buffered(), pushed - returned);
        assert!(
            framer.buffered() <= MAX_PDU,
            "{} bytes held",
            framer.buffered()
        );
    }
});
