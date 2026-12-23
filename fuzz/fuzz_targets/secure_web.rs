// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The secure transport inside a WebSocket, in memory, from after the
//! upgrade: the client's WebSocket frames, as bytes, through the wait for
//! its first message and the TLS handshake. The first byte chooses how the
//! bytes are cut into writes; the second whether they are frames as they
//! stand, or what one binary message after another is made of, so that the
//! bytes reach TLS without the fuzzer having to find the framing. Nothing
//! panics, it ends in time, and nothing it makes up is ever a session.

#![no_main]

#[path = "key.rs"]
mod key;

use anyway_control_net::secure::{fuzz_ws, Book, Memory, Security};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static SECURITY: LazyLock<Security> = LazyLock::new(|| {
    let key = key::made_up();
    Security::new("fuzz", key, Vec::new(), Book::default(), Memory).expect("a store")
});

/// `bytes` as a client's masked binary messages of at most `cut`.
fn framed(bytes: &[u8], cut: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for part in bytes.chunks(cut) {
        out.push(0x82);
        match u8::try_from(part.len()) {
            Ok(n @ 0..=125) => out.push(0x80 | n),
            _ => {
                out.push(0x80 | 126);
                out.extend((part.len() as u16).to_be_bytes());
            }
        }
        // A mask of zeros changes nothing.
        out.extend([0; 4]);
        out.extend(part);
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let [cut, frames, bytes @ ..] = data else {
        return;
    };
    let cut = usize::from(*cut) + 1;
    let bytes = match frames % 4 {
        0 => bytes.to_vec(),
        // A TLS record's head before them, so that they are a whole one.
        1 if !bytes.is_empty() => {
            let n = (bytes.len() as u16).to_be_bytes();
            framed(&[&[0x16, 3, 1], &n[..], bytes].concat(), cut * 8)
        }
        _ => framed(bytes, cut * 8),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (mut peer, ours) = tokio::io::duplex(1 << 16);
        let client = async {
            for part in bytes.chunks(cut) {
                if peer.write_all(part).await.is_err() {
                    break;
                }
            }
            // It says nothing more, and does not close: the deadline ends it.
            let mut sink = Vec::new();
            let _ = peer.read_to_end(&mut sink).await;
            assert!(sink.len() <= 1 << 16, "{} bytes answered", sink.len());
        };
        let start = tokio::time::Instant::now();
        let server = async {
            assert!(
                !fuzz_ws(ours, &SECURITY).await,
                "a session of made-up bytes"
            );
            assert!(start.elapsed().as_secs() <= 6, "{:?}", start.elapsed());
        };
        tokio::join!(client, server);
    });
});
