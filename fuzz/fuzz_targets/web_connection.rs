// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! One whole connection to the web listener, in memory: the head, the
//! answer or the WebSocket upgrade, then WebSocket frames read through
//! `WsStream` (the byte stream the device's session reads), until the
//! peer's bytes end. The first byte chooses how the bytes are cut into
//! writes. Nothing panics, the listener never reads without bound, and the
//! whole exchange ends.

#![no_main]

use anyway_control_net::web::{fuzz_serve, WebOptions};
use libfuzzer_sys::fuzz_target;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fuzz_target!(|data: &[u8]| {
    let Some((&cut, bytes)) = data.split_first() else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let (mut peer, ours) = tokio::io::duplex(1 << 16);
        let options = WebOptions::device_core();
        let client = async {
            for chunk in bytes.chunks(usize::from(cut) + 1) {
                if peer.write_all(chunk).await.is_err() {
                    break;
                }
            }
            let _ = peer.shutdown().await;
            // Read what the listener answers, to its end.
            let mut sink = Vec::new();
            let _ = peer.read_to_end(&mut sink).await;
            assert!(sink.len() <= 16 << 20, "{} bytes answered", sink.len());
        };
        let server = async {
            let Some(mut ws) = fuzz_serve(ours, &options).await else {
                return;
            };
            let mut buf = [0u8; 4096];
            let mut read = 0usize;
            while let Ok(n) = ws.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                read += n;
                assert!(read <= bytes.len(), "more read than was sent");
            }
        };
        tokio::join!(client, server);
    });
});
