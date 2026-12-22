// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The web listener's reading of a request head (`anyway_control_net::web`:
//! the request line, Host and Origin rules, the WebSocket upgrade's
//! headers, the file routes), as it is run on every connection before
//! anything is served. The first byte chooses the listener's options. The
//! answer is always a status the listener knows, an upgrade only for a GET
//! of the WebSocket path (after any empty lines, which are passed over).
//! Also the origin list's own reader.

#![no_main]

use anyway_control_net::web::{fuzz_route, normalise_origin, OriginList, WebOptions};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&pick, head)) = data.split_first() else {
        return;
    };
    let mut options = WebOptions::device_core();
    if pick & 1 != 0 {
        options = options.allow_host("device.example");
    }
    if pick & 2 != 0 {
        options = options.allow_origin("https://page.example");
    }
    if pick & 4 != 0 {
        options = options.private();
    }
    let (status, upgrade) = fuzz_route(head, &options);
    assert!(
        matches!(
            status,
            101 | 200 | 204 | 304 | 400 | 403 | 404 | 405 | 406 | 408 | 426 | 431 | 500 | 503
        ),
        "status {status}"
    );
    assert_eq!(upgrade, status == 101);
    if upgrade {
        // Empty lines before the request line are passed over (RFC 9112
        // 2.2), as the WebSocket handshake that reads the same bytes
        // passes over them.
        let line = head.trim_ascii_start();
        assert!(line.starts_with(b"GET "), "an upgrade for {line:?}");
    }
    if let Ok(text) = core::str::from_utf8(head) {
        if let Some(origin) = normalise_origin(text) {
            // What it gives is its own normal form.
            assert_eq!(normalise_origin(&origin).as_deref(), Some(&*origin));
            let list = OriginList::with_limit(4);
            if list.insert(text).is_ok() {
                assert!(list.contains(&origin));
                assert!(list.len() == 1);
            }
        }
    }
});
