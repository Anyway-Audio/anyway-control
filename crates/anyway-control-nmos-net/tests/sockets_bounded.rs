// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Every WebSocket this repository opens says how much may wait to be
//! written. The library's default is no bound, and its answers to pings are
//! queued without the caller seeing them, so a peer that pings and never
//! reads would take all the memory there is.

use std::fs;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p
            .file_name()
            .and_then(|n| n.to_str())
            // A file of unit tests may open what it likes.
            .is_some_and(|n| n.ends_with(".rs") && !n.ends_with("tests.rs"))
        {
            out.push(p);
        }
    }
}

/// The file's code: no comment lines, and nothing from its unit tests on.
fn code(text: &str) -> String {
    text.split("#[cfg(test)]\nmod ")
        .next()
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_websocket_has_a_bound_on_what_waits_to_be_written() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for group in ["crates", "tools"] {
        for e in fs::read_dir(root.join(group)).unwrap() {
            let src = e.unwrap().path().join("src");
            if src.is_dir() {
                sources(&src, &mut files);
            }
        }
    }
    let mut makers = 0;
    for f in files {
        let code = code(&fs::read_to_string(&f).unwrap());
        // The ways tungstenite makes a WebSocket.
        let makes = [
            "WebSocketStream::from_raw_socket(",
            "WebSocketStream::from_partially_read(",
            "accept_async",
            "accept_hdr_async",
            "client_async",
            "connect_async",
            "WebSocketConfig::default()",
        ];
        if !makes.iter().any(|m| code.contains(m)) {
            continue;
        }
        makers += 1;
        assert!(
            code.contains("max_write_buffer_size(")
                || code.contains("Some(client_config())")
                || code.contains("Some(server_config())")
                // The server's own two, chosen before the handshake
                // (`ws::secure_config` is `server_config` with other sizes).
                // Both are looked into below.
                || (code.contains("server_config()") && code.contains("Some(config)")),
            "{} makes a WebSocket and sets no max_write_buffer_size",
            f.display()
        );
        // (`ws::client_config` and `server_config` are the AES70 sockets'
        // bounds, looked at in their own file.) None passed over with no configuration at all.
        let calls = code.replace(char::is_whitespace, "");
        for bare in ["Role::Server,None", "Role::Client,None", "accept_async("] {
            assert!(!calls.contains(bare), "{}: {bare}", f.display());
        }
    }
    assert!(makers >= 4, "{makers}: the search finds the known ones");

    // The bounds the files above name are the ones in ws.rs: each function
    // sets max_write_buffer_size, or is another one with other sizes.
    let ws = code(&fs::read_to_string(root.join("crates/anyway-control-net/src/ws.rs")).unwrap());
    for name in ["server_config", "secure_config", "client_config"] {
        let from = ws
            .find(&format!("fn {name}() -> WebSocketConfig"))
            .unwrap_or_else(|| panic!("ws.rs has no fn {name}"));
        let body = &ws[from..];
        let body = &body[..body.find("\n}").unwrap_or(body.len())];
        let bounded = match name {
            "server_config" => body.contains("max_write_buffer_size("),
            // The others are the server's with other sizes.
            _ => body.contains("server_config()") || body.contains("max_write_buffer_size("),
        };
        assert!(
            bounded,
            "ws::{name} does not bound what waits to be written"
        );
    }
}
