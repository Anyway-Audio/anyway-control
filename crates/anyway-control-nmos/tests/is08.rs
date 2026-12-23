// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-08: the model's rules, the Channel Mapping API (every answer checked
//! against the AMWA schemas), and the client against that API as its
//! Device.

mod support;

use anyway_control_nmos::api::{Cors, HttpResponse, Request};
use anyway_control_nmos::is05::{Activation, NmosError};
use anyway_control_nmos::is08::client::*;
use anyway_control_nmos::is08::*;
use anyway_control_nmos::{TaiTime, Uuid};
use serde_json::{json, Value};
use support::{example, t, Validator, IS08};

const BASE: &str = "/x-nmos/channelmapping/v1.0";

fn id(n: u8) -> Uuid {
    Uuid::new_v4([n; 16])
}

fn input(channels: u32, reordering: bool, block_size: u32) -> Input {
    Input {
        name: "In".into(),
        description: "An input".into(),
        parent: Parent::None,
        channels: (1..=channels).map(|n| format!("Ch {n}")).collect(),
        caps: InputCaps {
            reordering,
            block_size,
        },
    }
}

fn output(channels: usize, routable: Option<Vec<Option<&str>>>) -> Output {
    Output {
        name: "Out".into(),
        description: "An output".into(),
        source_id: None,
        channels: (1..=channels).map(|n| format!("Ch {n}")).collect(),
        routable_inputs: routable.map(|l| l.into_iter().map(|i| i.map(String::from)).collect()),
        map: vec![None; channels],
    }
}

fn to(input: &str, channel: u32) -> Option<Route> {
    Some(Route::new(input, channel))
}

/// Inputs: free (8), fixed (8, no reordering), blocks (8 in 4s), both (8 in
/// 4s, no reordering). Outputs: a and b (8, anything), picky (2, free only,
/// never nothing).
fn io() -> Io {
    Io {
        inputs: [
            ("free", input(8, true, 1)),
            ("fixed", input(8, false, 1)),
            ("blocks", input(8, true, 4)),
            ("both", input(8, false, 4)),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into(),
        outputs: [
            ("a", output(8, None)),
            ("b", output(8, None)),
            ("picky", output(2, Some(vec![Some("free")]))),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into(),
    }
}

/// An action on Output `a` from pairs of (output channel, input channel).
fn on_a(input: &str, pairs: &[(u32, u32)]) -> Action {
    pairs
        .iter()
        .fold(Action::new(), |a, (o, i)| a.with("a", *o, to(input, *i)))
}

fn refused(io: &Io, a: &Action, words: &str) {
    let e = io.check(a).expect_err(words);
    assert_eq!(e.code, 400);
    assert!(e.error.contains(words), "{:?} has no {words:?}", e.error);
}

#[test]
fn an_action_names_what_the_device_has() {
    let io = io();
    assert_eq!(io.check(&Action::new().with("a", 7, to("free", 7))), Ok(()));
    assert_eq!(io.check(&Action::new().with("a", 0, None)), Ok(()));
    refused(&io, &Action::new().with("z", 0, None), "no Output");
    refused(&io, &Action::new().with("a", 8, None), "no channel 8");
    refused(&io, &Action::new().with("a", 0, to("z", 0)), "no Input");
    refused(&io, &on_a("free", &[(0, 8)]), "no channel 8");
}

#[test]
fn routable_inputs_hold_for_inputs_and_for_nothing() {
    let io = io();
    assert_eq!(
        io.check(&Action::new().with("picky", 0, to("free", 3))),
        Ok(())
    );
    refused(
        &io,
        &Action::new().with("picky", 0, to("fixed", 0)),
        "routable_inputs",
    );
    refused(&io, &Action::new().with("picky", 0, None), "unrouted");
}

#[test]
fn an_input_that_cannot_reorder_keeps_one_offset_in_each_output() {
    let io = io();
    assert_eq!(io.check(&on_a("fixed", &[(0, 2), (1, 3), (5, 7)])), Ok(()));
    refused(&io, &on_a("fixed", &[(0, 0), (1, 2)]), "reorder");
    refused(&io, &on_a("fixed", &[(0, 1), (1, 0)]), "reorder");
    // Another Output may have another offset.
    let two = on_a("fixed", &[(0, 0), (1, 1)]).with("b", 0, to("fixed", 4));
    assert_eq!(io.check(&two), Ok(()));
    // What the Output carries already counts.
    let mut held = io.clone();
    held.outputs.get_mut("a").unwrap().map[0] = to("fixed", 0);
    refused(&held, &on_a("fixed", &[(1, 5)]), "reorder");
    assert_eq!(held.check(&on_a("fixed", &[(1, 1)])), Ok(()));
}

#[test]
fn blocks_are_routed_whole_and_in_order() {
    let io = io();
    let run = |out: u32, first: u32| (0..4).map(move |k| (out + k, first + k));
    let whole: Vec<_> = run(0, 4).chain(run(4, 0)).collect();
    assert_eq!(
        io.check(&on_a("blocks", &whole)),
        Ok(()),
        "blocks may cross"
    );
    refused(&io, &on_a("both", &whole), "reorder");
    let straight: Vec<_> = run(0, 0).chain(run(4, 4)).collect();
    assert_eq!(io.check(&on_a("both", &straight)), Ok(()));
    refused(&io, &on_a("blocks", &[(0, 0), (1, 1)]), "blocks of 4");
    let shifted: Vec<_> = run(0, 1).collect();
    refused(&io, &on_a("blocks", &shifted), "blocks of 4");
    refused(
        &io,
        &on_a("blocks", &[(0, 0), (1, 2), (2, 1), (3, 3)]),
        "blocks of 4",
    );
    // A block that would hang over the end.
    refused(&io, &on_a("blocks", &[(6, 0), (7, 1)]), "blocks of 4");
    // Taking one channel out of a block that is there breaks it.
    let mut held = io.clone();
    for (o, i) in run(0, 0) {
        held.outputs.get_mut("a").unwrap().map[o as usize] = to("blocks", i);
    }
    refused(&held, &Action::new().with("a", 2, None), "blocks of 4");
}

#[test]
fn a_map_that_breaks_a_constraint_already_can_be_cleared_a_channel_at_a_time() {
    let mut io = io();
    // Crossed, of an Input that cannot reorder; and half a block.
    let a = io.outputs.get_mut("a").unwrap();
    a.map[0] = to("fixed", 1);
    a.map[1] = to("fixed", 0);
    a.map[2] = to("fixed", 5);
    a.map[4] = to("blocks", 0);
    a.map[5] = to("blocks", 1);
    let made = |io: &mut Io, a: &Action| {
        io.check(a).unwrap();
        for (o, c, e) in a.entries() {
            io.outputs.get_mut(o).unwrap().map[c as usize] = e.cloned();
        }
    };
    // Nothing new is let in by it, nor a route of the Input moved.
    refused(&io, &on_a("fixed", &[(3, 3)]), "reorder");
    refused(&io, &on_a("fixed", &[(0, 0)]), "reorder");
    refused(&io, &on_a("blocks", &[(6, 2)]), "blocks of 4");
    // A whole block beside the half one is still only cleared whole.
    let mut two = io.clone();
    let b = two.outputs.get_mut("b").unwrap();
    for (at, channel) in [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)] {
        b.map[at] = to("blocks", channel);
    }
    let clear = |at: &[u32]| {
        at.iter()
            .fold(Action::new(), |a, at| a.with("b", *at, None))
    };
    refused(&two, &clear(&[0, 1]), "blocks of 4");
    refused(&two, &clear(&[1, 4]), "blocks of 4");
    assert_eq!(two.check(&clear(&[4])), Ok(()));
    assert_eq!(two.check(&clear(&[0, 1, 2, 3])), Ok(()));
    // Another Input goes beside it, and each channel is cleared by itself.
    made(&mut io, &on_a("free", &[(7, 0)]));
    for at in [4, 0, 5, 1, 2, 7] {
        made(&mut io, &Action::new().with("a", at, None));
    }
    assert!(io.outputs["a"].map.iter().all(Option::is_none));
}

#[test]
fn an_action_reads_as_the_schemas_mean_it() {
    let ok = |v: Value| Action::from_value(&v).unwrap();
    let a = ok(json!({"a": {"0": {"input": "x", "channel_index": 3},
                            "11": {"input": null, "channel_index": null}}}));
    assert_eq!(
        a.entries().collect::<Vec<_>>(),
        vec![("a", 0, Some(&Route::new("x", 3))), ("a", 11, None)]
    );
    assert_eq!(ok(a.json()), a);
    assert!(ok(json!({})).is_empty());
    assert!(ok(json!({"a": {}})).is_empty());
    assert_eq!(ok(json!({"a": {}})).outputs().count(), 0);
    assert_eq!(io().check(&ok(json!({"a": {}}))), Ok(()));
    refused(&io(), &ok(json!({"ghost": {}})), "no Output \"ghost\"");
    for bad in [
        json!([]),
        json!({"a b": {}}),
        json!({"": {}}),
        json!({"a": []}),
        json!({"a": {"01": {"input": null, "channel_index": null}}}),
        json!({"a": {"-1": {"input": null, "channel_index": null}}}),
        json!({"a": {"99999999999": {"input": null, "channel_index": null}}}),
        json!({"a": {"0": null}}),
        json!({"a": {"0": {"input": "x"}}}),
        json!({"a": {"0": {"input": "x", "channel_index": null}}}),
        json!({"a": {"0": {"input": null, "channel_index": 0}}}),
        json!({"a": {"0": {"input": "x", "channel_index": -1}}}),
        json!({"a": {"0": {"input": "x", "channel_index": 0.5}}}),
        json!({"a": {"0": {"input": "x", "channel_index": 4294967296u64}}}),
        json!({"a": {"0": {"input": 1, "channel_index": 0}}}),
    ] {
        assert_eq!(Action::from_value(&bad).unwrap_err().code, 400, "{bad}");
    }
}

/// A Device in memory: applies all or, when told to fail, nothing. Its Input
/// `free` went by `was-free` before.
struct Device {
    io: Io,
    applied: usize,
    fail: bool,
}

impl MapFace for Device {
    fn io(&mut self) -> Io {
        self.io.clone()
    }
    fn renamed(&mut self, action: Action) -> Action {
        action.with_inputs(|id| (id == "was-free").then(|| "free".into()))
    }
    fn apply(&mut self, action: &Action, due: TaiTime) -> Result<TaiTime, NmosError> {
        if self.fail {
            return Err(NmosError::internal("the card is gone"));
        }
        for (o, c, e) in action.entries() {
            self.io.outputs.get_mut(o).unwrap().map[c as usize] = e.cloned();
        }
        self.applied += 1;
        Ok(due)
    }
}

struct Bench {
    api: ChannelMapping,
    dev: Device,
    now: TaiTime,
    v: Validator,
}

fn bench() -> Bench {
    Bench {
        api: ChannelMapping::new(id(1), Cors::default()),
        dev: Device {
            io: io(),
            applied: 0,
            fail: false,
        },
        now: t(1_000, 0),
        v: Validator::new(IS08),
    }
}

impl Bench {
    fn send(&mut self, method: &str, path: &str, body: Option<&Value>) -> HttpResponse {
        let target = format!("{BASE}{path}");
        let bytes = body.map(|b| b.to_string()).unwrap_or_default();
        let mut req = Request::new(method, &target).with_host("192.0.2.5:3212");
        if body.is_some() {
            req = req.with_json(bytes.as_bytes());
        }
        let r = self.api.handle(&req, self.now, &mut self.dev);
        if r.status >= 400 {
            let e: Value = serde_json::from_slice(&r.body).unwrap();
            self.v.check("error.json", &e);
            assert_eq!(e["code"], r.status);
        }
        r
    }

    fn get(&mut self, path: &str, schema: &str) -> Value {
        let r = self.send("GET", path, None);
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.header("Content-Type"), Some("application/json"));
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        self.v.check(schema, &v);
        let slash = self.send("GET", &format!("{path}/"), None);
        assert_eq!(slash, r, "{path} with a trailing slash");
        v
    }

    fn post(&mut self, body: Value) -> (u16, Value) {
        let r = self.send("POST", "/map/activations", Some(&body));
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        if r.status < 300 {
            self.v
                .check("map-activations-post-response-schema.json", &v);
        }
        (r.status, v)
    }

    fn active(&mut self) -> Value {
        self.get("/map/active", "map-active-response-schema.json")
    }

    fn pending(&mut self) -> usize {
        let v = self.get(
            "/map/activations",
            "map-activations-get-response-schema.json",
        );
        v.as_object().unwrap().len()
    }
}

fn immediate(a: &Action) -> Value {
    a.request(Activation::IMMEDIATE)
}

fn at(mode: &str, time: &str, a: &Action) -> Value {
    json!({"activation": {"mode": mode, "requested_time": time}, "action": a.json()})
}

#[test]
fn every_resource_meets_its_schema() {
    let mut b = bench();
    b.dev.io.outputs.get_mut("a").unwrap().source_id = Some(id(9));
    b.dev.io.inputs.get_mut("free").unwrap().parent = Parent::Receiver(id(8));
    assert_eq!(
        b.get("", "base-schema.json"),
        json!(["inputs/", "outputs/", "map/", "io/"])
    );
    let io = b.get("/io", "io-response-schema.json");
    b.get("/map", "map-base-schema.json");
    b.active();
    b.get(
        "/map/activations",
        "map-activations-get-response-schema.json",
    );
    for (kind, parts) in [
        ("inputs", ["properties", "parent", "channels", "caps"]),
        ("outputs", ["properties", "sourceid", "channels", "caps"]),
    ] {
        let ids = b.get(&format!("/{kind}"), "inputs-outputs-base-schema.json");
        for id in ids.as_array().unwrap() {
            let id = id.as_str().unwrap().trim_end_matches('/');
            let one = &kind[..kind.len() - 1];
            b.get(&format!("/{kind}/{id}"), &format!("{one}-base-schema.json"));
            for part in parts {
                let schema = match part {
                    "properties" => format!("{one}-properties-schema.json"),
                    p => format!("{one}-{p}-response-schema.json"),
                };
                let v = b.get(&format!("/{kind}/{id}/{part}"), &schema);
                let key = if part == "sourceid" {
                    "source_id"
                } else {
                    part
                };
                assert_eq!(v, io[kind][id][key], "/io and /{kind}/{id}/{part}");
            }
        }
    }
    let one = b.get("/map/active/a", "map-active-output-response-schema.json");
    assert_eq!(one["map"].as_object().unwrap().len(), 1);
    for gone in [
        "/inputs/z",
        "/outputs/z/caps",
        "/inputs/free/sourceid",
        "/map/active/z",
        "/x",
        "/map/x",
        "/map/activations/z",
    ] {
        assert_eq!(b.send("GET", gone, None).status, 404, "{gone}");
    }
}

#[test]
fn an_immediate_activation_is_one_change_and_is_never_listed() {
    let mut b = bench();
    let a = on_a("free", &[(0, 5), (1, 5)]);
    let (status, v) = b.post(immediate(&a));
    assert_eq!((status, b.dev.applied), (200, 1));
    let done = v.as_object().unwrap().values().next().unwrap();
    assert_eq!(
        done["activation"],
        json!({"mode": "activate_immediate", "requested_time": null, "activation_time": "1000:0"})
    );
    assert_eq!(done["action"], a.json());
    let active = b.active();
    assert_eq!(active["activation"], done["activation"]);
    assert_eq!(
        active["map"]["a"]["1"],
        json!({"input": "free", "channel_index": 5})
    );
    assert_eq!(
        active["map"]["a"]["2"],
        json!({"input": null, "channel_index": null})
    );
    assert_eq!(b.pending(), 0);
    // Changed elsewhere: the map follows, the last activation stays.
    b.dev.io.outputs.get_mut("a").unwrap().map[1] = None;
    let after = b.active();
    assert_eq!(after["map"]["a"]["1"]["input"], Value::Null);
    assert_eq!(after["activation"], active["activation"]);
}

#[test]
fn an_input_that_got_another_identifier_is_known_by_the_old_one() {
    let mut b = bench();
    let old = on_a("was-free", &[(0, 1)]).with("b", 0, None);
    let (status, answer) = b.post(immediate(&old));
    assert_eq!(status, 200);
    assert_eq!(b.dev.io.outputs["a"].map[0], to("free", 1));
    let made = answer.as_object().unwrap().values().next().unwrap();
    assert_eq!(made["action"]["a"]["0"]["input"], "free", "as it was made");
    // Scheduled under the new name, due under the old: asked again then.
    let later = on_a("was-free", &[(0, 6)]);
    assert_eq!(
        b.post(at("activate_scheduled_relative", "1:0", &later)).0,
        202
    );
    assert_eq!(b.api.poll(t(1001, 0), &mut b.dev).len(), 1);
    assert_eq!(b.dev.io.outputs["a"].map[0], to("free", 6));
    // Any other is refused as before, and so is an Output that is not there.
    assert_eq!(b.post(immediate(&on_a("was-fixed", &[(0, 1)]))).0, 400);
    let ghost = json!({"activation": {"mode": "activate_immediate"}, "action": {"ghost": {}}});
    assert_eq!(b.post(ghost).0, 400);
}

#[test]
fn a_refused_request_changes_nothing() {
    let mut b = bench();
    let half = on_a("free", &[(0, 1)]).with("picky", 0, None);
    assert_eq!(b.post(immediate(&half)).0, 400);
    for bad in [
        json!(null),
        json!([]),
        json!({"action": {}}),
        json!({"activation": {"mode": "activate_immediate"}}),
        json!({"activation": {"mode": null}, "action": {}}),
        json!({"activation": {"mode": "soon"}, "action": {}}),
        json!({"activation": {"mode": "activate_scheduled_absolute"}, "action": {}}),
        json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "x"}, "action": {}}),
        json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "18446744073709551615:0"}, "action": {}}),
    ] {
        assert_eq!(b.post(bad.clone()).0, 400, "{bad}");
    }
    b.dev.fail = true;
    assert_eq!(b.post(immediate(&on_a("free", &[(0, 1)]))).0, 500);
    assert_eq!((b.dev.applied, b.pending()), (0, 0));
    assert_eq!(b.dev.io, io());
    assert_eq!(b.active()["activation"]["mode"], Value::Null);
}

#[test]
fn a_scheduled_activation_waits_locks_its_outputs_and_fires_once() {
    let mut b = bench();
    let a = on_a("free", &[(0, 1)]);
    let (status, v) = b.post(at("activate_scheduled_relative", "5:7", &a));
    assert_eq!(status, 202);
    let (name, p) = v.as_object().unwrap().iter().next().unwrap();
    assert_eq!(p["activation"]["activation_time"], "1005:7");
    assert_eq!(p["activation"]["requested_time"], "5:7");
    let one = b.get(
        &format!("/map/activations/{name}"),
        "map-activations-activation-get-response-schema.json",
    );
    assert_eq!(&one, p);
    // Its Output is locked, for every kind of activation; others are not.
    assert_eq!(b.post(immediate(&on_a("free", &[(3, 1)]))).0, 423);
    assert_eq!(
        b.post(at("activate_scheduled_absolute", "2000:0", &a)).0,
        423
    );
    assert_eq!(
        b.post(immediate(&Action::new().with("b", 0, to("free", 0))))
            .0,
        200
    );
    assert_eq!(b.dev.applied, 1);
    // Not before its time.
    assert_eq!(b.api.next_deadline(), Some(t(1005, 7)));
    assert!(b.api.poll(t(1005, 6), &mut b.dev).is_empty());
    let done = b.api.poll(t(1006, 0), &mut b.dev);
    assert_eq!(done.len(), 1);
    assert_eq!(&done[0].id, name.as_str());
    assert_eq!(done[0].result, Ok(t(1005, 7)));
    assert!(b.api.poll(t(1007, 0), &mut b.dev).is_empty());
    let active = b.active();
    assert_eq!(active["map"]["a"]["0"]["input"], "free");
    assert_eq!(active["activation"]["mode"], "activate_scheduled_relative");
    assert_eq!(b.pending(), 0);
    assert_eq!(
        b.send("DELETE", &format!("/map/activations/{name}"), None)
            .status,
        404
    );
}

#[test]
fn a_cancelled_activation_never_happens() {
    let mut b = bench();
    let (_, v) = b.post(at(
        "activate_scheduled_absolute",
        "2000:0",
        &on_a("free", &[(0, 1)]),
    ));
    let name = v.as_object().unwrap().keys().next().unwrap().clone();
    let path = format!("/map/activations/{name}");
    let r = b.send("DELETE", &path, None);
    assert_eq!((r.status, r.body.len()), (204, 0));
    assert_eq!(b.send("GET", &path, None).status, 404);
    assert!(b.api.poll(t(3000, 0), &mut b.dev).is_empty());
    assert_eq!(
        b.post(immediate(&on_a("free", &[(0, 1)]))).0,
        200,
        "unlocked"
    );
}

#[test]
fn a_time_already_past_is_due_at_once_and_identifiers_do_not_repeat() {
    let mut b = bench();
    let (s, v) = b.post(at(
        "activate_scheduled_absolute",
        "5:0",
        &on_a("free", &[(0, 1)]),
    ));
    let first = v.as_object().unwrap().keys().next().unwrap().clone();
    assert_eq!(
        (s, &v[&first]["activation"]["activation_time"]),
        (202, &json!("1000:0"))
    );
    assert_eq!(b.api.poll(b.now, &mut b.dev).len(), 1);
    let (_, v) = b.post(immediate(&on_a("free", &[(0, 1)])));
    assert_ne!(v.as_object().unwrap().keys().next().unwrap(), &first);
}

#[test]
fn an_activation_that_no_longer_fits_is_dropped_whole_and_said() {
    let mut b = bench();
    let both = on_a("free", &[(0, 1)]).with("b", 0, to("fixed", 0));
    assert_eq!(
        b.post(at("activate_scheduled_relative", "1:0", &both)).0,
        202
    );
    b.dev.io.inputs.remove("fixed");
    let before = b.dev.io.clone();
    let done = b.api.poll(t(1001, 0), &mut b.dev);
    assert_eq!(done[0].result.as_ref().unwrap_err().code, 400);
    assert_eq!((&b.dev.io, b.api.pending()), (&before, 0));
}

#[test]
fn what_is_due_is_made_before_a_request_that_comes_first() {
    let mut b = bench();
    let a = on_a("free", &[(0, 1)]);
    assert_eq!(
        b.post(at("activate_scheduled_absolute", "1001:0", &a)).0,
        202
    );
    // The timer is late: a request at 1002 s comes before `poll`.
    b.now = t(1002, 0);
    let over = on_a("free", &[(0, 5)]);
    assert_eq!(b.post(immediate(&over)).0, 200, "not locked any more");
    assert_eq!(b.dev.io.outputs["a"].map[0], to("free", 5), "the later one");
    assert_eq!((b.dev.applied, b.api.pending()), (2, 0));
    // And the caller is told of it, soon and once.
    assert!(b.api.next_deadline().unwrap() < b.now);
    let done = b.api.poll(b.now, &mut b.dev);
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].result, Ok(t(1001, 0)));
    assert_eq!((b.dev.applied, b.api.next_deadline()), (2, None));
    assert!(b.api.poll(b.now, &mut b.dev).is_empty());
    // A program that does not poll is told of the last ones only.
    for n in 0..MAX_PENDING as u32 + 9 {
        let a = on_a("free", &[(0, n % 8)]);
        assert_eq!(b.post(at("activate_scheduled_absolute", "1:0", &a)).0, 202);
    }
    b.active();
    let told = b.api.poll(b.now, &mut b.dev);
    assert_eq!(
        (told.len(), b.dev.applied),
        (MAX_PENDING, 2 + MAX_PENDING + 9)
    );
}

#[test]
fn pending_activations_are_bounded() {
    let mut b = bench();
    // One that names no channel would take a place and lock nothing.
    for empty in [json!({}), json!({"a": {}})] {
        let body = json!({"action": empty, "activation":
            {"mode": "activate_scheduled_absolute", "requested_time": "2000:0"}});
        assert_eq!(b.post(body).0, 400);
    }
    assert_eq!(b.pending(), 0);
    b.dev.io.outputs = (0..=MAX_PENDING)
        .map(|n| (format!("o{n}"), output(1, None)))
        .collect();
    let one = |n: usize| {
        at(
            "activate_scheduled_absolute",
            "2000:0",
            &Action::new().with(format!("o{n}"), 0, None),
        )
    };
    for n in 0..MAX_PENDING {
        assert_eq!(b.post(one(n)).0, 202);
    }
    assert_eq!(b.post(one(MAX_PENDING)).0, 503);
}

#[test]
fn the_guard_and_the_methods() {
    let mut b = bench();
    let body = immediate(&on_a("free", &[(0, 1)])).to_string();
    let target = format!("{BASE}/map/activations");
    let req = Request::new("POST", &target)
        .with_json(body.as_bytes())
        .with_host("192.0.2.5");
    let page = req.with_origin("http://page.example");
    assert_eq!(b.api.handle(&page, b.now, &mut b.dev).status, 403);
    let text = req.with_content_type("text/plain");
    assert_eq!(b.api.handle(&text, b.now, &mut b.dev).status, 415);
    let named = req.with_host("rebound.example");
    assert_eq!(b.api.handle(&named, b.now, &mut b.dev).status, 403);
    assert_eq!(b.dev.applied, 0);
    let wrong = b.send("PUT", "/map/activations", Some(&json!({})));
    assert_eq!(
        (wrong.status, wrong.header("Allow")),
        (405, Some("GET, HEAD, POST, OPTIONS"))
    );
    assert_eq!(b.send("POST", "/map/active", Some(&json!({}))).status, 405);
    assert_eq!(b.send("OPTIONS", "/map/activations/x", None).status, 200);
    let head = b.send("HEAD", "/io", None);
    assert!(!head.send_body && !head.body.is_empty());
    for (yes, target) in [
        (true, "/x-nmos/channelmapping"),
        (true, "/x-nmos/channelmapping/v1.0/io?x"),
        (false, "/x-nmos/channelmappings/"),
        (false, "/x-nmos/node/v1.3/self"),
    ] {
        assert_eq!(is_channel_mapping(target), yes, "{target}");
    }
}

#[test]
fn the_amwa_examples_read() {
    let mut io = read_io(example(IS08, "io-get-200.json").to_string().as_bytes()).unwrap();
    assert_eq!(
        io.inputs["input1"].caps,
        InputCaps {
            reordering: false,
            block_size: 2
        }
    );
    assert!(matches!(io.inputs["input2"].parent, Parent::Receiver(_)));
    assert_eq!(io.json(), example(IS08, "io-get-200.json"));
    read_active(
        example(IS08, "map-active-get-200.json")
            .to_string()
            .as_bytes(),
        &mut io,
    )
    .unwrap();
    let post = example(IS08, "map-activations-post.json");
    let a = Action::from_value(&post["action"]).unwrap();
    assert_eq!(a.json(), post["action"]);
}

// ---- The client. ----

/// A monitor amplifier: two Receivers (`rx1`, `rx2`, 8 channels each),
/// one Output of 4 speakers, and one that feeds its own Sender.
fn amp() -> Io {
    let rx = |n: u8| Input {
        parent: Parent::Receiver(id(n)),
        ..input(8, true, 1)
    };
    let mut own = output(2, None);
    own.source_id = Some(id(50));
    Io {
        inputs: [("rx1", rx(1)), ("rx2", rx(2)), ("mic", input(1, true, 1))]
            .map(|(k, v)| (k.to_string(), v))
            .into(),
        outputs: [("speakers", output(4, None)), ("sent", own)]
            .map(|(k, v)| (k.to_string(), v))
            .into(),
    }
}

fn receiver(n: u8, stream: Option<&str>) -> ReceiverState {
    ReceiverState {
        id: id(n),
        active: stream.is_some(),
        stream: stream.map(String::from),
        source: None,
    }
}

fn want(at: u32, from: Option<(&str, u32)>) -> Wanted {
    Wanted {
        output: "speakers".into(),
        at,
        from: from.map(|(s, c)| (s.to_string(), c)),
    }
}

#[test]
fn a_device_gives_a_column_for_each_channel_it_can_route_alone() {
    let rx = [receiver(1, None), receiver(2, None)];
    let c = columns(&amp(), &rx, &[id(50)]);
    assert_eq!(
        c.channels.len(),
        4,
        "the Output that feeds a Sender gives none"
    );
    assert_eq!(
        (c.channels[3].output.as_str(), c.channels[3].channel),
        ("speakers", 3)
    );
    assert!(c.whole.is_empty());
    // One that moves blocks, or cannot reorder: whole streams.
    for caps in [
        InputCaps {
            reordering: false,
            block_size: 1,
        },
        InputCaps {
            reordering: true,
            block_size: 2,
        },
    ] {
        let mut io = amp();
        io.inputs.get_mut("rx2").unwrap().caps = caps;
        let c = columns(&io, &rx, &[id(50)]);
        assert_eq!((c.channels.len(), c.whole), (0, vec![id(1), id(2)]));
    }
    // An Input may name the Source it receives in place of its Receiver.
    let mut io = amp();
    io.inputs.get_mut("rx1").unwrap().parent = Parent::Source(id(70));
    let mut on = receiver(1, Some("PGM"));
    on.source = Some(id(70));
    assert!(columns(&io, &[on, receiver(2, None)], &[]).whole.is_empty());
    // Outputs in the order a person counts.
    let mut io = amp();
    io.outputs = ["out-11", "out-3", "out-1"]
        .map(|k| (k.to_string(), output(1, None)))
        .into();
    let order: Vec<_> = columns(&io, &rx, &[])
        .channels
        .into_iter()
        .map(|c| c.output)
        .collect();
    assert_eq!(order, ["out-1", "out-3", "out-11"]);
}

/// The client against this crate's own API as the Device.
struct Amp {
    b: Bench,
    receivers: Vec<ReceiverState>,
}

impl Amp {
    fn new(receivers: Vec<ReceiverState>) -> Amp {
        let mut b = bench();
        b.dev.io = amp();
        Amp { b, receivers }
    }

    fn read(&mut self) -> Io {
        let mut io = read_io(&self.b.send("GET", "/io", None).body).unwrap();
        read_active(&self.b.send("GET", "/map/active", None).body, &mut io).unwrap();
        io
    }

    /// Does every step; returns the names of those taken and the result.
    fn run(&mut self, w: Wanted) -> (Vec<&'static str>, Result<(), Failed>) {
        let io = self.read();
        let stream = w.from.as_ref().map(|f| f.0.clone());
        let mut c = Click::new(w, &io, &self.receivers);
        let mut did = Vec::new();
        for _ in 0..10 {
            match c.step() {
                Step::Connect(r) => {
                    did.push("connect");
                    let r = self.receivers.iter_mut().find(|x| x.id == r).unwrap();
                    (r.active, r.stream) = (true, stream.clone());
                    c.connected(Ok(()));
                }
                Step::Read => {
                    did.push("read");
                    let io = self.read();
                    c.device(Ok((&io, &self.receivers)));
                }
                Step::Map(body) => {
                    did.push("map");
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    let r = self.b.send("POST", "/map/activations", Some(&v));
                    c.mapped(Some((r.status, &r.body)));
                }
                Step::Disconnect(r) => {
                    did.push("disconnect");
                    let r = self.receivers.iter_mut().find(|x| x.id == r).unwrap();
                    (r.active, r.stream) = (false, None);
                    c.disconnected(true);
                }
                Step::Done(r) => return (did, r),
                other => panic!("{other:?}"),
            }
        }
        panic!("the click does not end: {did:?}");
    }
}

fn why(r: Result<(), Failed>) -> String {
    r.unwrap_err().why.to_string()
}

#[test]
fn a_click_connects_a_free_receiver_maps_and_looks() {
    let mut a = Amp::new(vec![receiver(1, None), receiver(2, None)]);
    let (did, r) = a.run(want(2, Some(("PGM", 5))));
    assert_eq!((did, r), (vec!["connect", "read", "map", "read"], Ok(())));
    assert_eq!(a.b.dev.io.outputs["speakers"].map[2], to("rx1", 5));
    // The stream is there already: only the map.
    let (did, r) = a.run(want(3, Some(("PGM", 6))));
    assert_eq!((did, r), (vec!["map", "read"], Ok(())));
    // Another stream takes the other Receiver; a third finds none.
    assert_eq!(a.run(want(0, Some(("IFB", 0)))).1, Ok(()));
    assert_eq!(a.b.dev.io.outputs["speakers"].map[0], to("rx2", 0));
    let (did, r) = a.run(want(1, Some(("Third", 0))));
    assert!(did.is_empty());
    assert_eq!(why(r), "no free receiver: 2 of 2 in use");
    // Off again.
    let (did, r) = a.run(want(0, None));
    assert_eq!((did, r), (vec!["map", "read"], Ok(())));
    assert_eq!(a.b.dev.io.outputs["speakers"].map[0], None);
}

#[test]
fn a_refused_map_turns_the_receiver_off_again() {
    let mut a = Amp::new(vec![receiver(1, None)]);
    a.b.dev.fail = true;
    let (did, r) = a.run(want(0, Some(("PGM", 0))));
    assert_eq!(did, vec!["connect", "read", "map", "disconnect"]);
    assert_eq!(r.as_ref().unwrap_err().left_on, None);
    assert_eq!(why(r), "the device failed: the card is gone");
    assert!(!a.receivers[0].active);
    // A Receiver that was on before stays on.
    let mut a = Amp::new(vec![receiver(1, Some("PGM"))]);
    a.b.dev.fail = true;
    let (did, r) = a.run(want(0, Some(("PGM", 0))));
    assert_eq!(
        (did, r.is_err(), a.receivers[0].active),
        (vec!["map"], true, true)
    );
    // Locked by another controller's schedule.
    let mut a = Amp::new(vec![receiver(1, Some("PGM"))]);
    let held = Action::new().with("speakers", 0, None);
    assert_eq!(
        a.b.post(at("activate_scheduled_relative", "9:0", &held)).0,
        202
    );
    let (_, r) = a.run(want(1, Some(("PGM", 0))));
    assert_eq!(
        why(r),
        "locked: a change is scheduled by another controller"
    );
}

#[test]
fn what_the_device_cannot_do_is_said_before_it_is_asked() {
    let mut a = Amp::new(vec![receiver(1, Some("PGM"))]);
    let (did, r) = a.run(want(0, Some(("PGM", 8))));
    assert!(did.is_empty());
    assert_eq!(
        why(r),
        "the device takes 8 of the stream's channels, not channel 9"
    );
    a.b.dev
        .io
        .outputs
        .get_mut("speakers")
        .unwrap()
        .routable_inputs = Some(vec![Some("rx1".into())]);
    let (did, r) = a.run(want(0, None));
    assert!(did.is_empty());
    assert!(why(r).contains("unrouted"));
    assert_eq!(why(a.run(want(9, None)).1), "the device no longer has it");
}

#[test]
fn accepted_but_not_done_is_not_done() {
    let io = amp();
    let rx = [receiver(1, None)];
    let mut c = Click::new(want(0, Some(("PGM", 0))), &io, &rx);
    assert_eq!(c.step(), Step::Connect(id(1)));
    c.connected(Ok(()));
    let on = [receiver(1, Some("PGM"))];
    c.device(Ok((&io, &on)));
    c.mapped(Some((200, b"{}")));
    c.device(Ok((&io, &on)));
    assert_eq!(c.step(), Step::Disconnect(id(1)));
    c.disconnected(false);
    let Step::Done(Err(f)) = c.step() else {
        panic!()
    };
    assert_eq!(
        (f.why.to_string().as_str(), f.left_on),
        ("accepted, not done", Some(id(1)))
    );
    // A Receiver that did not answer may be on: it is turned off.
    let mut c = Click::new(want(0, Some(("PGM", 0))), &io, &rx);
    c.connected(Err("the device did not answer".into()));
    assert_eq!(c.step(), Step::Disconnect(id(1)));
    // An answer nobody asked for changes nothing.
    c.mapped(Some((200, b"{}")));
    c.device(Ok((&io, &on)));
    assert_eq!(c.step(), Step::Disconnect(id(1)));
}

#[test]
fn a_hostile_device_is_bounded_and_its_text_cleaned() {
    assert!(read_io(b"{").is_err());
    assert!(read_io(b"{}").is_err());
    assert!(read_io(&vec![b' '; MAX_ANSWER_BYTES + 1]).is_err());
    let many: serde_json::Map<String, Value> = (0..=MAX_ENDS)
        .map(|n| (format!("i{n}"), json!({"channels": []})))
        .collect();
    assert!(read_io(
        json!({"inputs": many, "outputs": {}})
            .to_string()
            .as_bytes()
    )
    .is_err());
    let wide = vec![json!({"label": "x"}); MAX_CHANNELS + 1];
    assert!(read_io(
        json!({"inputs": {"i": {"channels": wide}}, "outputs": {}})
            .to_string()
            .as_bytes()
    )
    .is_err());
    assert!(read_io(
        json!({"inputs": {"a/b": {"channels": []}}, "outputs": {}})
            .to_string()
            .as_bytes()
    )
    .is_err());
    let label = format!("a\r\nb\u{202e}\u{7}{}", "x".repeat(500));
    let io = read_io(
        json!({"inputs": {"i": {"channels": [{"label": label}]}}, "outputs": {}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let l = &io.inputs["i"].channels[0];
    assert!(
        l.starts_with("a  bxx") && l.chars().count() <= MAX_TEXT,
        "{l}"
    );
    assert!(
        !io.inputs["i"].caps.is_free(),
        "constraints not said are the strictest"
    );
    // An active map that names what is not there, and absurd channels.
    let mut io = amp();
    let map = json!({"map": {"ghost": {"0": {"input": "x", "channel_index": 0}},
        "speakers": {"0": {"input": "rx1", "channel_index": u32::MAX}, "77": {"input": "rx1", "channel_index": 0}, "x": 3}}});
    read_active(map.to_string().as_bytes(), &mut io).unwrap();
    io.inputs.get_mut("rx1").unwrap().caps.block_size = u32::MAX;
    let one = Action::new().with("speakers", 1, Some(Route::new("rx1", 1)));
    assert!(io.check(&one).is_err());
}

/// As many Inputs and Outputs as are read, each Output listing `listed` of
/// the Inputs, each Input from the last Receiver.
fn largest(listed: usize, channels: usize) -> String {
    let parent = json!({"id": id(9), "type": "receiver"});
    let label = json!({"label": ""});
    let inputs: serde_json::Map<String, Value> = (0..MAX_ENDS)
        .map(|n| {
            let caps = json!({"reordering": true, "block_size": 1});
            (
                format!("{n}"),
                json!({"parent": parent, "channels": [label], "caps": caps}),
            )
        })
        .collect();
    let ids: Vec<String> = (0..listed).map(|n| n.to_string()).collect();
    let outputs: serde_json::Map<String, Value> = (0..MAX_ENDS)
        .map(|n| {
            let caps =
                json!({"routable_inputs": if listed == 0 { Value::Null } else { json!(ids) }});
            (
                format!("{n}"),
                json!({"channels": vec![&label; channels], "caps": caps}),
            )
        })
        .collect();
    json!({"inputs": inputs, "outputs": outputs}).to_string()
}

#[test]
fn a_device_at_the_bounds_is_read_and_drawn() {
    let receivers: Vec<ReceiverState> = (1..=9).map(|n| receiver(n, None)).collect();
    for (listed, channels) in [(0, 4), (64, 2)] {
        let body = largest(listed, channels);
        let io = read_io(body.as_bytes()).unwrap();
        let began = std::time::Instant::now();
        let all = columns(&io, &receivers, &[]);
        println!(
            "{listed} listed, {} bytes: {:?}",
            body.len(),
            began.elapsed()
        );
        assert_eq!(all.channels.len(), MAX_ENDS * channels);
        assert_eq!(all.channels[channels].output, "1", "counted: 0, 1, 2");
        assert_eq!(all.whole.len(), 8);
    }
    // Small text that takes a hundred times as much once read.
    let hostile = format!("[{}]", vec![r#"{"":0}"#; 140_000].join(","));
    assert!(hostile.len() < MAX_ANSWER_BYTES);
    let e = read_io(hostile.as_bytes()).unwrap_err().to_string();
    assert!(e.contains("too many values"), "{e}");
}
