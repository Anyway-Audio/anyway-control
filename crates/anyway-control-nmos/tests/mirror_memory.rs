// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What a mirror costs in memory, measured with an allocator that
//! counts: the site it is made for, a month of crews changing over, and
//! the worst that a hostile registry can make it hold. Each is held
//! against [`Config::most_memory`], the sum of the mirror's bounds. One
//! test in this file: the count is of the whole process.

mod counting;
mod support;

use std::sync::atomic::Ordering;
use std::time::Duration;

use anyway_control_nmos::controller::mirror::{
    Api, Call, Closed, Config, HttpAnswer, Mirror, Outcome, SocketId, Source,
};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::Uuid;
use counting::{NOW, PEAK};
use serde_json::{json, Value};

const MIB: usize = 1 << 20;

fn now() -> usize {
    NOW.load(Ordering::Relaxed)
}

/// The resources of one device of ours, by kind, with IDs of its own.
struct Site {
    parts: Vec<(usize, String, String)>,
}

impl Site {
    fn new() -> Site {
        let e = support::engine();
        fn j<T: serde::Serialize>(v: &T) -> Value {
            serde_json::to_value(v).unwrap()
        }
        // Eight of each: 34 resources, as a device of ours has.
        let mut all = vec![(0, j(&e.node)), (1, j(&e.device))];
        for k in 0..8 {
            all.push((2, j(&e.sources[k % e.sources.len()])));
            all.push((3, j(&e.flows[k % e.flows.len()])));
            all.push((4, j(&e.senders[k % e.senders.len()])));
            all.push((5, j(&e.receivers[k % e.receivers.len()])));
        }
        for (k, (_, v)) in all.iter_mut().enumerate() {
            v["id"] = json!(format!("d0d0d0d0-{k:04x}-4000-8000-%N"));
        }
        let parts = all
            .iter()
            .map(|(kind, v)| (*kind, v["id"].as_str().unwrap().to_owned(), v.to_string()))
            .collect();
        Site { parts }
    }

    /// The Grain of `kind` that brings `come` and takes `gone`.
    fn grain(&self, kind: usize, come: std::ops::Range<u32>, gone: std::ops::Range<u32>) -> String {
        let mut out = String::from(r#"{"source_id":"a","grain":{"data":["#);
        let mut first = true;
        let mut push = |s: String| {
            if !std::mem::take(&mut first) {
                out.push(',');
            }
            out.push_str(&s);
        };
        for (k, id, text) in &self.parts {
            if *k != kind {
                continue;
            }
            for n in gone.clone() {
                push(format!(r#"{{"path":"{id}"}}"#).replace("%N", &format!("{n:012x}")));
            }
            for n in come.clone() {
                push(
                    format!(r#"{{"path":"{id}","post":{text}}}"#)
                        .replace("%N", &format!("{n:012x}")),
                );
            }
        }
        out.push_str("]}}");
        out
    }
}

fn mirror(config: Config) -> Mirror {
    let source = Source {
        api: Api::Query,
        addr: "192.0.2.5:8010".parse().unwrap(),
    };
    Mirror::new(source, config, 1)
}

/// Drives a mirror at `at` until it asks nothing more: each socket gets
/// the first Grain that `first` makes for its kind (a socket closes on
/// one over its limit, as a client does), each page what `page` makes.
/// Gives the sockets, by kind.
fn drive(
    m: &mut Mirror,
    at: Duration,
    first: &dyn Fn(usize) -> String,
    page: &dyn Fn(&str, usize) -> Outcome,
) -> Vec<SocketId> {
    let mut sockets = Vec::new();
    let mut calls = 0;
    while let Some(call) = m.poll(at) {
        calls += 1;
        if calls > 400 {
            break;
        }
        match call {
            Call::Http {
                id, method: "POST", ..
            } => {
                let body = br#"{"ws_href":"ws://192.0.2.5:8010/ws"}"#.to_vec();
                m.answer(
                    at,
                    id,
                    Outcome::Answer(HttpAnswer {
                        status: 201,
                        paging_until: None,
                        body,
                    }),
                );
            }
            Call::Http {
                id, target, limit, ..
            } => {
                let outcome = page(&target, limit);
                m.answer(at, id, outcome);
            }
            Call::Open {
                socket,
                first_message_limit,
                ..
            } => {
                m.opened(at, socket);
                let text = first(sockets.len() % 6);
                sockets.push(socket);
                if text.len() > first_message_limit {
                    m.closed(at, socket, Closed::TooLarge);
                } else {
                    m.grain(at, socket, &text);
                }
            }
            Call::Close { .. } => {}
        }
    }
    sockets
}

fn none(_: &str, _: usize) -> Outcome {
    panic!("this mirror subscribes")
}

struct Cost {
    text: usize,
    held: usize,
    peak: usize,
}

fn site(config: Config, devices: u32) -> (Cost, usize) {
    let site = Site::new();
    let before = now();
    PEAK.store(before, Ordering::Relaxed);
    let mut m = mirror(config);
    drive(
        &mut m,
        Duration::ZERO,
        &|k| site.grain(k, 0..devices, 0..0),
        &none,
    );
    let peak = PEAK.load(Ordering::Relaxed) - before;
    let _ = m.take_events();
    let cost = Cost {
        text: m.bytes(),
        held: now() - before,
        peak,
    };
    println!(
        "{devices} devices, {} of {} resources, {:?}, left out {}: text {:.2} MiB, held {:.2} MiB, peak with the Grain {:.2} MiB",
        m.len(), devices as usize * site.parts.len(), m.freshness(), m.left_out(),
        cost.text as f64 / MIB as f64, cost.held as f64 / MIB as f64, cost.peak as f64 / MIB as f64,
    );
    (cost, m.len())
}

/// Everything a hostile registry can put in a text of `bytes`: as many
/// of `item` (with `#` a number of its own, from `from` on) as fit.
fn full(bytes: usize, item: &str, from: u64) -> String {
    let mut out = String::with_capacity(bytes);
    out.push_str(r#"{"grain":{"data":["#);
    let mut n = from;
    loop {
        let one = item.replace('#', &format!("{n:012x}"));
        if out.len() + one.len() + 4 > bytes {
            break;
        }
        if n > from {
            out.push(',');
        }
        out.push_str(&one);
        n += 1;
    }
    out.push_str("]}}");
    out
}

/// The items of a Grain as a page of resources.
fn as_page(grain: &str) -> String {
    let inner = &grain[r#"{"grain":{"data":"#.len()..grain.len() - 2];
    inner.to_owned()
}

fn hostile(name: &str, config: &Config, first: &str, page: &str, later: &[String], fills: bool) {
    let page_answer = |target: &str, limit: usize| {
        if !target.contains("paging.") {
            // A pin, read by ID.
            return Outcome::Answer(HttpAnswer {
                status: 404,
                paging_until: None,
                body: Vec::new(),
            });
        }
        // It pages for ever, each page moving on and full of others.
        let since = target
            .rsplit("paging.since=")
            .next()
            .and_then(|s| s.split(':').next())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let paging_until = Some(format!("{}:0", since + 1));
        if page.len() > limit {
            return Outcome::TooLarge { paging_until };
        }
        Outcome::Answer(HttpAnswer {
            status: 200,
            paging_until,
            body: page
                .replace("-8000-", &format!("-{:04x}-", 0x8000 + since % 4096))
                .into(),
        })
    };
    let before = now();
    PEAK.store(before, Ordering::Relaxed);
    let mut m = mirror(config.clone());
    // The most it may pin, all of them there to be had.
    let pins: Vec<(Kind, Uuid)> = (0..256)
        .map(|n| {
            let id = format!("5a5a5a5a-0000-4000-8000-{n:012x}");
            (Kind::Node, id.parse().unwrap())
        })
        .collect();
    m.set_pinned(&pins);
    drop(pins);
    let mut at = Duration::ZERO;
    let rounds = if cfg!(debug_assertions) { 1 } else { 3 };
    for _ in 0..rounds {
        let sockets = drive(&mut m, at, &|_| first.to_owned(), &page_answer);
        for text in later {
            // (To the Nodes' socket: they are what is pinned.)
            if let Some(socket) = sockets.first() {
                m.grain(at, *socket, text);
            }
        }
        at += Duration::from_secs(400);
    }
    let held = now() - before;
    let peak = PEAK.load(Ordering::Relaxed) - before;
    // What the wire holds of a text is the caller's, once: here, the
    // texts these closures hand over.
    let most = config.most_memory();
    println!(
        "{name}: {} resources, text {:.2} MiB, counted {:.2}, held {:.2}, peak {:.2} of {:.2} MiB, {:?}",
        m.len(),
        mib(m.bytes()),
        mib(m.memory()),
        mib(held),
        mib(peak),
        mib(most),
        m.mode(),
    );
    assert!(
        held <= m.memory() + (config.max_events * 160) + (64 << 10),
        "{name}"
    );
    assert!(peak <= most, "{name}: {peak} of {most}");
    if fills {
        // Or this proves nothing: full, by size or by number.
        assert!(
            m.memory() > config.max_bytes * 9 / 10 || m.len() >= config.max_resources,
            "{name}"
        );
    }
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / MIB as f64
}

/// Four weeks at a site of 300 devices, all of them changed each week:
/// what is held at the end of each week, and the most at any time.
fn month(config: &Config) {
    const DEVICES: u32 = 300;
    let site = Site::new();
    let before = now();
    PEAK.store(before, Ordering::Relaxed);
    let mut m = mirror(config.clone());
    let sockets = drive(
        &mut m,
        Duration::ZERO,
        &|k| site.grain(k, 0..DEVICES, 0..0),
        &none,
    );
    let _ = m.take_events();
    let mut weeks = vec![now() - before];
    for week in 0..4 {
        for n in 0..DEVICES {
            let gone = week * DEVICES + n;
            let at = Duration::from_secs(u64::from(gone) * 60 + 60);
            for (kind, socket) in sockets.iter().enumerate() {
                let come = gone + DEVICES;
                let text = site.grain(kind, come..come + 1, gone..gone + 1);
                m.grain(at, *socket, &text);
            }
            while m.poll(at).is_some() {}
            // The owner looks once an hour.
            if n % 60 == 0 {
                let _ = m.take_events();
            }
        }
        let _ = m.take_events();
        weeks.push(now() - before);
    }
    let peak = PEAK.load(Ordering::Relaxed) - before;
    assert_eq!(m.len(), DEVICES as usize * site.parts.len());
    println!(
        "a month, 300 devices, {} adds and removes: held by week {:?} MiB, peak {:.2} MiB",
        4 * 2 * DEVICES as usize * site.parts.len(),
        weeks
            .iter()
            .map(|w| (mib(*w) * 100.0).round() / 100.0)
            .collect::<Vec<_>>(),
        mib(peak),
    );
    // It does not grow: a tenth, for a tree that is less full.
    let (first, last) = (weeks[0], weeks[4]);
    assert!(last <= first + first / 10, "{first} grew to {last}");
}

#[test]
fn what_a_mirror_costs_in_memory() {
    let (default, small) = (Config::default(), Config::small());
    // The site it is made for: held whole, in a small part of the 256
    // MiB an engine has.
    let (cost, held) = site(default.clone(), 1_024);
    assert_eq!(held, 1_024 * 34);
    assert!(cost.held <= 2 * cost.text);
    assert!(cost.peak <= 48 * MIB, "{}", cost.peak);
    let (cost, _) = site(small.clone(), 20);
    assert!(cost.peak <= 4 * MIB, "{}", cost.peak);
    month(&default);

    // And whatever a registry sends, the sum of the bounds holds.
    assert!(
        default.most_memory() <= 72 * MIB,
        "{}",
        default.most_memory()
    );
    assert!(small.most_memory() <= 4 * MIB, "{}", small.most_memory());
    let id = "5a5a5a5a-0000-4000-8000-#";
    let long = "y".repeat(60_000);
    let post = |post: String| format!(r#"{{"path":"{id}","post":{post}}}"#);
    let tiny = format!(r#"{{"id":"{id}"}}"#);
    let label = format!(r#"{{"id":"{id}","label":"{}"}}"#, "\u{1F3A4}".repeat(64));
    let large = format!(r#"{{"id":"{id}","x":"{long}"}}"#);
    let maps = format!(r#"{{"id":"{id}","x":[{}0]}}"#, r#"{"":0},"#.repeat(500));
    let key = format!(r#"{{"id":"{id}","\n{long}":0}}"#);
    for (which, config) in [("default", &default), ("small", &small)] {
        // The large profile takes minutes without optimisation, and its
        // code and its sum are the small one's: by `cargo test --release`.
        if cfg!(debug_assertions) && which == "default" {
            continue;
        }
        for (name, resource) in [
            ("tiny", &tiny),
            ("labels", &label),
            ("large", &large),
            ("maps", &maps),
            ("escaped keys", &key),
        ] {
            let first = full(config.sync_grain_bytes, &post(resource.clone()), 1_000_000);
            // Then what is pinned, when the store is full.
            let later: Vec<String> = (0..256)
                .step_by(8)
                .map(|n| full(config.grain_bytes, &post(resource.clone()), n))
                .collect();
            let page = as_page(&full(config.page_bytes, resource, 1_000_000));
            let name = format!("{which}, {name}");
            hostile(&name, config, &first, &page, &later, true);
            // And by pages alone.
            let over = " ".repeat(config.sync_grain_bytes + 1);
            hostile(&format!("{name}, polled"), config, &over, &page, &[], true);
        }
        // The pinned, named over and over: their sum is not made anew
        // each time (3.2 s for 16 MiB, before).
        let mut n = 0u64;
        let mut items = Vec::new();
        let mut len = 0;
        while len < config.sync_grain_bytes - 200 {
            let id = format!("5a5a5a5a-0000-4000-8000-{:012x}", n % 256);
            let one = format!(r#"{{"path":"{id}","post":{{"id":"{id}","n":{n}}}}}"#);
            len += one.len() + 1;
            items.push(one);
            n += 1;
        }
        let text = format!(r#"{{"grain":{{"data":[{}]}}}}"#, items.join(","));
        let from = std::time::Instant::now();
        hostile(&format!("{which}, pinned"), config, &text, "[]", &[], false);
        println!(
            "{which}: {n} times a pinned one, read in {:?}",
            from.elapsed()
        );
        // Texts that cost the reader, not the store.
        let bytes = config.sync_grain_bytes;
        for (name, text) in [
            ("brackets", "[".repeat(bytes)),
            ("nested", format!(r#"{{"x":{}"#, "[".repeat(bytes - 5))),
            ("one key", format!(r#"{{"\n{}":0}}"#, "y".repeat(bytes - 7))),
            ("no end", format!(r#"{{"\n{}"#, "y".repeat(bytes - 4))),
            (
                "source",
                format!(r#"{{"source_id":"\n{}"}}"#, "y".repeat(bytes - 18)),
            ),
        ] {
            let page = &text[..config.page_bytes];
            hostile(&format!("{which}, {name}"), config, &text, page, &[], false);
        }
    }
}
