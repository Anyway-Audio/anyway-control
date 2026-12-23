// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the registry says it holds against what it holds, by an allocator
//! that counts, with the JSON that grows most once it is read; and that no
//! request takes more than its bound while it is read. One test in this
//! file, since the count is of the whole program.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::is05::{parse_bulk, NmosError, ReceiverPatch, SenderPatch};
use anyway_control_nmos::is08::client::{self, Click, Step, Wanted};
use anyway_control_nmos::is08::{Action, ChannelMapping, Io, MapFace, Output};
use anyway_control_nmos::is09::Global;
use anyway_control_nmos::registry::{Config, Now, Registry, Request};
use anyway_control_nmos::TaiTime;
use serde_json::{json, Value};
use support::{engine, t};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// An allocation with what an allocator keeps beside it.
fn size(l: Layout) -> usize {
    l.size() + 16
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(size(l), SeqCst) + size(l);
        PEAK.fetch_max(live, SeqCst);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(size(l), SeqCst);
        System.dealloc(p, l);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// What `f` gives, the most held while it ran, and what is held after it,
/// both beyond what was held before.
fn measured<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    let r = f();
    let peak = PEAK.load(SeqCst) - before;
    (r, peak, LIVE.load(SeqCst).saturating_sub(before))
}

const MIB: usize = 1024 * 1024;
/// The most one body may take while it is read.
const BODY: usize = 256 * 1024 * size_of::<Value>();

/// So many of something, as a JSON value.
type Shape = fn(usize) -> String;

/// JSON that grows, by name.
fn shapes() -> Vec<(&'static str, Shape)> {
    fn list(unit: &str, n: usize) -> String {
        format!("[{}]", vec![unit; n].join(","))
    }
    fn map(n: usize, value: &str, up: bool) -> String {
        let key = |i: usize| format!("\"{:05}\":{value}", if up { i } else { 99_999 - i });
        format!("{{{}}}", (0..n).map(key).collect::<Vec<_>>().join(","))
    }
    vec![
        ("maps of one entry", |n| list(r#"{"":0}"#, n)),
        ("maps in maps", |n| list(r#"{"":{"":{"":{"":0}}}}"#, n)),
        ("maps of 12, two nodes and a root", |n| {
            list(&map(12, "0", true), n)
        }),
        ("one map, keys rising", |n| map(n, "0", true)),
        ("one map, keys falling", |n| map(n, "0", false)),
        ("numbers", |n| list("0", n)),
        ("empty arrays", |n| list("[]", n)),
        ("arrays of one", |n| list("[0]", n)),
        ("arrays of five", |n| list("[0,0,0,0,0]", n)),
        ("short strings", |n| list(r#""a""#, n)),
        ("escapes", |n| list(r#""\n\"\\é""#, n)),
        ("one long string", |n| format!("\"{}\"", "x".repeat(n))),
    ]
}

/// The largest of a shape that a body of 256 KiB has room for.
fn largest(shape: Shape) -> String {
    const ROOM: usize = 250 * 1024;
    let per = (shape(200).len() - shape(100).len()).div_ceil(100);
    shape(ROOM / per)
}

/// A Device of one Output, `a`.
struct One;
impl MapFace for One {
    fn io(&mut self) -> Io {
        let a = Output {
            name: String::new(),
            description: String::new(),
            source_id: None,
            channels: vec![String::new()],
            routable_inputs: None,
            map: vec![None],
        };
        Io {
            inputs: [].into(),
            outputs: [("a".to_string(), a)].into(),
        }
    }
    fn apply(&mut self, _: &Action, due: TaiTime) -> Result<TaiTime, NmosError> {
        Ok(due)
    }
}

/// IS-08's request bodies, and what a Device answers a controller.
fn channel_maps(what: &str, shape: Shape) {
    let whole = largest(shape);
    let mut api = ChannelMapping::new(Uuid::new_v4([1; 16]), Default::default());
    for body in [
        whole.clone(),
        format!("{{\"activation\":{whole},\"action\":{{}}}}"),
        format!("{{\"activation\":{{\"mode\":\"activate_immediate\"}},\"action\":{whole}}}"),
    ] {
        let request = Request::new("POST", "/x-nmos/channelmapping/v1.0/map/activations")
            .with_host("192.0.2.5:3212")
            .with_json(body.as_bytes());
        let now = t(1_800_000_000, 0);
        let (r, peak, _) = measured(|| api.handle(&request, now, &mut One).status);
        println!(
            "{what}, a channel map of {}: {r}, {peak} at most",
            body.len()
        );
        assert!(matches!(r, 400 | 413), "{what}, a channel map: {r}");
        // The body, and the entries read from it.
        assert!(peak <= 3 * BODY / 2, "{what}, a channel map: {peak}");
    }
    let global = &whole.as_bytes()[..whole.len().min(64 * 1024)];
    let (_, peak, _) = measured(|| Global::from_json(global).is_ok());
    assert!(peak <= BODY, "{what}, a system: {peak}");

    // An answer of 1 MiB, bare and where a list of Inputs is read.
    let per = (shape(200).len() - shape(100).len()).div_ceil(100);
    let whole = shape((1000 * 1024 / per).min(99_999));
    let mut io = One.io();
    for body in [
        whole.clone(),
        format!("{{\"inputs\":{whole},\"outputs\":{{}}}}"),
    ] {
        let (_, peak, _) = measured(|| client::read_io(body.as_bytes()).is_ok());
        assert!(peak <= 4 * BODY + 2 * MIB, "{what}, /io: {peak}");
        let (_, peak, _) = measured(|| client::read_active(body.as_bytes(), &mut io).is_ok());
        assert!(peak <= 4 * BODY + 2 * MIB, "{what}, /map/active: {peak}");
    }
    // The text of an error, of any length.
    let wanted = Wanted {
        output: "a".into(),
        at: 0,
        from: None,
    };
    let mut click = Click::new(wanted, &One.io(), &[]);
    assert!(matches!(click.step(), Step::Map(_)));
    let long = whole.repeat(4);
    let (_, peak, _) = measured(|| click.mapped(Some((500, long.as_bytes()))));
    assert!(peak <= 4096, "{what}, an error: {peak}");
}

fn registry() -> Registry {
    Registry::new(Config::new(Uuid::new_v4([0x77; 16]))).unwrap()
}

fn post(r: &mut Registry, text: &str) -> u16 {
    let request = Request::new("POST", "/x-nmos/registration/v1.3/resource")
        .with_host("192.0.2.5:8010")
        .with_json(text.as_bytes());
    let now = Now::new(t(1_800_000_000, 0), Duration::ZERO);
    r.handle(&request, now).status
}

/// A registration of the engine's Node as number `n`, with `extra` as an
/// attribute IS-04 does not know.
fn node(n: usize, extra: &str) -> String {
    let mut node = serde_json::to_value(engine().node).unwrap();
    node["id"] = json!(format!("6b6b6b6b-0000-4000-8000-{n:012x}"));
    node["x-extra"] = json!("@");
    let text = json!({"type": "node", "data": node}).to_string();
    text.replacen("\"@\"", extra, 1)
}

/// That what was added to the registry, `live` bytes, is no more than it
/// says beyond the `before` it said then.
fn truthful(what: &str, r: &Registry, before: usize, live: usize) {
    let said = r.held_bytes() - before;
    println!("{what}: {} held, {live} measured, {said} counted", r.len());
    assert!(live <= said, "{what}: {live} held, {said} counted");
}

#[test]
fn what_is_held_is_what_is_counted() {
    // Whatever is made once is made before anything is measured.
    let mut warm = registry();
    assert_eq!(post(&mut warm, &node(0, "0")), 201);
    drop(warm);

    for (what, shape) in shapes() {
        // As large as a body may be: refused or not, reading it is bounded.
        let whole = largest(shape);
        let text = node(1, &whole);
        let mut r = registry();
        let (status, peak, _) = measured(|| post(&mut r, &text));
        println!("{what}, {} bytes: {status}, {peak} at most", text.len());
        assert!(matches!(status, 201 | 413), "{what}: {status}");
        // The body, and a copy of the resource with what checking it takes.
        assert!(peak <= 2 * BODY, "{what}: {peak}");
        assert!(r.held_bytes() <= r.config().max_resource_held_bytes);
        assert!(status == 201 || r.held_bytes() == 0, "{what}: kept");

        // The same in IS-05: a patch, and an element of a bulk request.
        let patch = format!("{{\"x\":{whole}}}");
        let (ok, peak, _) = measured(|| SenderPatch::from_json(patch.as_bytes()).is_ok());
        assert!(!ok && peak <= BODY, "{what}, a Sender's patch: {peak}");
        let (ok, peak, _) = measured(|| ReceiverPatch::from_json(patch.as_bytes()).is_ok());
        assert!(!ok && peak <= BODY, "{what}, a Receiver's patch: {peak}");
        let bulk = format!(
            "[{{\"id\":\"{}\",\"params\":{whole}}}]",
            Uuid::new_v4([1; 16])
        );
        let (_, peak, _) = measured(|| parse_bulk(bulk.as_bytes()).is_ok());
        assert!(peak <= BODY, "{what}, in bulk: {peak}");

        channel_maps(what, shape);

        // The most of it that one resource may have, again and again until
        // the registry is full.
        let mut config = Config::new(Uuid::new_v4([0x77; 16]));
        config.max_held_bytes = 9 * BODY / 4;
        let mut r = Registry::new(config).unwrap();
        // The tables' first places, and what the first check makes for good.
        assert_eq!(post(&mut r, &node(999, "0")), 201);
        let first = r.held_bytes();
        let fits = (0..)
            .map(|i| largest(shape).len() >> i)
            .map(|len| shape(len / (shape(200).len() - shape(100).len()).div_ceil(100)))
            .find(|s| post(&mut registry(), &node(1, s)) == 201)
            .unwrap();
        let (n, _, live) = measured(|| {
            let mut n = 0;
            while post(&mut r, &node(n, &fits)) == 201 {
                n += 1;
                // The other limits come first for text that does not grow.
                if n == 200 {
                    break;
                }
            }
            n
        });
        truthful(what, &r, first, live);
        assert!(n >= 3, "{what}: {n}");
        assert!(r.held_bytes() <= 9 * BODY / 4, "{what}: {}", r.held_bytes());
        // An update is counted by its difference, a removal gives it back.
        assert_eq!(post(&mut r, &node(0, "0")), 200);
        let less = r.held_bytes();
        assert_eq!(post(&mut r, &node(0, &fits)), 200);
        assert!(r.held_bytes() > less, "{what}");
        for i in 0..n {
            let id = format!("6b6b6b6b-0000-4000-8000-{i:012x}");
            let path = format!("/x-nmos/registration/v1.3/resource/nodes/{id}");
            let request = Request::new("DELETE", &path).with_host("192.0.2.5:8010");
            let now = Now::new(t(1_800_000_000, 0), Duration::ZERO);
            assert_eq!(r.handle(&request, now).status, 204);
        }
        assert_eq!(r.held_bytes(), first);
    }

    // A fault at each of very many values: the report on them is bounded.
    let mut worst = 0;
    for n in [5_000, 30_000, 60_000] {
        let tags = format!("{{\"a\":[{}]}}", vec!["0"; n].join(","));
        let text = node(1, "0").replacen("\"tags\":{", &format!("\"tags\":{tags},\"x\":{{"), 1);
        let mut r = registry();
        let (status, peak, _) = measured(|| post(&mut r, &text));
        println!("{n} faults: {status}, {peak} at most");
        assert!(matches!(status, 400 | 413), "{n} faults: {status}");
        worst = worst.max(peak);
    }
    assert!(worst <= 2 * BODY + 8 * MIB, "{worst}");

    ordinary();
}

/// Ordinary resources, as many as make a large installation: all taken,
/// and not counted much above what they hold.
fn ordinary() {
    let e = engine();
    let sender = serde_json::to_value(&e.senders[0]).unwrap();
    let mut r = registry();
    let now = Now::new(t(1_800_000_000, 0), Duration::ZERO);
    let add = |r: &mut Registry, kind: &str, data: &Value| {
        let text = json!({"type": kind, "data": data}).to_string();
        assert_eq!(post(r, &text), 201, "{kind}");
    };
    add(&mut r, "node", &serde_json::to_value(&e.node).unwrap());
    add(&mut r, "device", &serde_json::to_value(&e.device).unwrap());
    let first = r.held_bytes();
    let before = LIVE.load(SeqCst);
    for n in 0..2_000 {
        let mut s = sender.clone();
        s["id"] = json!(format!("5c5c5c5c-0000-4000-8000-{n:012x}"));
        add(&mut r, "sender", &s);
    }
    let live = LIVE.load(SeqCst) - before;
    truthful("ordinary Senders", &r, first, live);
    let (text, held) = (r.bytes(), r.held_bytes());
    println!(
        "{text} bytes of text: {:.1} times",
        held as f64 / text as f64
    );
    assert!(held < 2 * live, "{held} counted for {live}");

    // A Receiver with as many Constraint Sets (BCP-004-01) as 250 kB hold.
    let mut receiver = serde_json::to_value(&e.receivers[0]).unwrap();
    let set = json!({
        "urn:x-nmos:cap:meta:label": "48 kHz, 24 bit",
        "urn:x-nmos:cap:meta:preference": 0,
        "urn:x-nmos:cap:meta:enabled": true,
        "urn:x-nmos:cap:format:media_type": {"enum": ["audio/L24"]},
        "urn:x-nmos:cap:format:channel_count": {"minimum": 1, "maximum": 8},
        "urn:x-nmos:cap:format:sample_rate": {"enum": [{"numerator": 48000}]},
        "urn:x-nmos:cap:format:sample_depth": {"enum": [24]},
        "urn:x-nmos:cap:transport:packet_time": {"enum": [0.125, 1]},
        "urn:x-nmos:cap:transport:max_packet_time": {"maximum": 1},
    });
    let sets = 250_000 / (set.to_string().len() + 1);
    receiver["caps"]["constraint_sets"] = Value::Array(vec![set; sets]);
    let (text, held) = (r.bytes(), r.held_bytes());
    add(&mut r, "receiver", &receiver);
    let (text, held) = (r.bytes() - text, r.held_bytes() - held);
    println!("a Receiver of {text} bytes, {sets} sets: {held} counted");
    assert!(text > 245_000, "{text}");

    // A connection's first Grain takes its text and the resources' own.
    let ask = json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/senders", "params": {}});
    let ask = ask.to_string();
    let request = Request::new("POST", "/x-nmos/query/v1.3/subscriptions")
        .with_host("192.0.2.5:8010")
        .with_json(ask.as_bytes());
    let made: Value = serde_json::from_slice(&r.handle(&request, now).body).unwrap();
    let id = made["id"].as_str().unwrap().parse().unwrap();
    let (grain, peak, _) = measured(|| r.connect(id, now).unwrap().1.pop().unwrap().text);
    println!("a first Grain of {} bytes: {peak} at most", grain.len());
    assert!(peak < 4 * grain.len(), "{peak} for {}", grain.len());
}
