// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A controller fed a hostile device: `Connection::receive` with a live
//! `Mirror` on it, watching everything. The input is a script of chunks,
//! each a length byte and that many bytes, given as the device's bytes
//! after the controller's own are taken; time moves on between them.
//! Whatever comes, the mirror holds no more objects than its limit and the
//! connection's events are bounded.

#![no_main]

use anyway_control_client::mirror::{Mirror, MirrorLimits};
use anyway_control_client::{Connection, Limits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut limits = MirrorLimits::default();
    limits.max_objects = 64;
    limits.max_total_bytes = 1 << 20;
    let mut conn = Connection::new(Limits::default(), 0);
    let mut mirror = Mirror::new(limits);
    let mut now = 0u64;
    mirror.start(&mut conn, now);
    mirror.watch_all(&mut conn, now);
    let mut rest = data;
    while let Some((&n, tail)) = rest.split_first() {
        let n = usize::from(n).min(tail.len());
        let (chunk, tail) = tail.split_at(n);
        rest = tail;
        let sent = conn.transmit();
        assert!(sent.len() <= 8 << 20, "{} bytes to send", sent.len());
        conn.receive(chunk, now);
        let mut events = 0usize;
        while let Some(e) = conn.poll_event() {
            events += 1;
            mirror.handle(&mut conn, &e, now);
        }
        assert!(events <= 1 << 16, "{events} events from one chunk");
        while mirror.poll_change().is_some() {}
        assert!(
            mirror.objects().count() <= 64,
            "the mirror outgrew max_objects, which counts the managers too"
        );
        now += n as u64 * 3;
        conn.handle_timeout(now);
        while let Some(e) = conn.poll_event() {
            mirror.handle(&mut conn, &e, now);
        }
    }
});
