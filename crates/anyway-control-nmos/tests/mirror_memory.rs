// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the mirror's store costs in memory, measured: the bound on what
//! is held counts bytes of resource text, and this is the test that a
//! byte of text does not cost many bytes of memory. (The review of
//! 2026-12-22 measured about 9 to 1 for a store that kept each resource
//! as a tree of values.) One test in this file: the count is of the
//! whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyway_control_nmos::controller::mirror::{
    Api, Call, Config, Freshness, HttpAnswer, Mirror, Outcome, Source,
};
use anyway_control_nmos::controller::Kind;
use serde_json::{json, Value};

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is passed to the system allocator unchanged; this
// only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = NOW.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(now, Ordering::Relaxed);
        // SAFETY: the caller's contract is the system allocator's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` came from `alloc` above with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size >= layout.size() {
            let grown = new_size - layout.size();
            let now = NOW.fetch_add(grown, Ordering::Relaxed) + grown;
            PEAK.fetch_max(now, Ordering::Relaxed);
        } else {
            NOW.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        // SAFETY: as for `alloc` and `dealloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A Receiver as a device of ours registers it, about 1 kB.
fn receiver(n: u32) -> Value {
    json!({
        "id": format!("6b6b6b6b-0000-4000-8000-{n:012x}"),
        "version": "1800000000:0",
        "label": format!("Stage box {n} input pair"),
        "description": "An AES67 receiver, two channels, on the stage box in the hall",
        "tags": {"urn:x-nmos:tag:grouphint/v1.0": [format!("box {n}:audio")]},
        "device_id": "92c22639-f2e1-5bfd-95db-af2e94de1555",
        "transport": "urn:x-nmos:transport:rtp.mcast",
        "interface_bindings": ["eth0", "eth1"],
        "subscription": {"sender_id": null, "active": false},
        "format": "urn:x-nmos:format:audio",
        "caps": {
            "media_types": ["audio/L24", "audio/L16"],
            "version": "1800000000:0",
            "constraint_sets": [{
                "urn:x-nmos:cap:meta:label": "Stereo, 1 ms",
                "urn:x-nmos:cap:format:media_type": {"enum": ["audio/L24", "audio/L16"]},
                "urn:x-nmos:cap:format:channel_count": {"minimum": 1, "maximum": 8},
                "urn:x-nmos:cap:format:sample_rate": {"enum": [{"numerator": 48000}, {"numerator": 96000}]},
                "urn:x-nmos:cap:format:sample_depth": {"enum": [16, 24]},
                "urn:x-nmos:cap:transport:packet_time": {"enum": [0.125, 0.25, 1]}
            }]
        }
    })
}

/// Drives the six subscriptions, one at a time as the mirror asks, and
/// gives each its first Grain: `last` for the Receivers (the sixth),
/// nothing for the others. Sets the peak count to the count just before
/// the Receivers' Grain.
fn sync(m: &mut Mirror, last: &str) {
    let now = Duration::ZERO;
    let mut opened = 0;
    while let Some(call) = m.poll(now) {
        match call {
            Call::Http { id, .. } => {
                let body = br#"{"ws_href":"ws://192.0.2.5:8010/ws"}"#.to_vec();
                let answer = HttpAnswer {
                    status: 201,
                    paging_until: None,
                    body,
                };
                m.answer(now, id, Outcome::Answer(answer));
            }
            Call::Open { socket, .. } => {
                m.opened(now, socket);
                opened += 1;
                if opened == 6 {
                    PEAK.store(NOW.load(Ordering::Relaxed), Ordering::Relaxed);
                    m.grain(now, socket, last);
                } else {
                    m.grain(now, socket, r#"{"grain":{"data":[]}}"#);
                }
            }
            Call::Close { .. } => {}
        }
    }
}

#[test]
fn what_is_held_costs_little_more_than_its_text() {
    const RECEIVERS: u32 = 2_400;
    let items: Vec<Value> = (0..RECEIVERS)
        .map(|n| {
            let r = receiver(n);
            json!({"path": r["id"], "post": r})
        })
        .collect();
    let first_grain = json!({"grain": {"data": items}}).to_string();
    drop(items);
    let source = Source {
        api: Api::Query,
        addr: "192.0.2.5:8010".parse().unwrap(),
    };

    let before = NOW.load(Ordering::Relaxed);
    let mut m = Mirror::new(source, Config::default(), 1);
    sync(&mut m, &first_grain);
    let peak = PEAK.load(Ordering::Relaxed) - before;
    let _ = m.take_events();
    let held = NOW.load(Ordering::Relaxed) - before;

    assert_eq!(m.freshness(), Freshness::Live);
    assert_eq!(m.iter(Kind::Receiver).count(), RECEIVERS as usize);
    let text = m.bytes();
    println!(
        "{RECEIVERS} receivers: first Grain {} bytes, text held {text}, memory held {held} ({:.2} to 1), peak while reading {peak} ({:.2} to 1)",
        first_grain.len(),
        held as f64 / text as f64,
        peak as f64 / text as f64,
    );
    assert!(text > 2_000_000, "{text}");
    // At most 2 to 1 held (it is about 1.1), and no more while the Grain
    // is read: no tree of the Grain is ever built.
    assert!(held <= 2 * text, "held {held} for {text} of text");
    assert!(peak <= 2 * text, "peak {peak} for {text} of text");
}
