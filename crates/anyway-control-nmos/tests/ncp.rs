// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-12 and the device model (feature `is12`), against AMWA's message
//! schemas and AMWA's own class and datatype descriptors.

mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyway_control_nmos::ncp::message::{MAX_COMMANDS, MAX_MESSAGE_BYTES};
use anyway_control_nmos::ncp::monitor::{Observation, Reading};
use anyway_control_nmos::ncp::*;
use anyway_control_nmos::Uuid;
use serde_json::{json, Value};
use support::Validator;

const IS12: &str = "is-12-v1.0.1";

fn id(n: u8) -> Uuid {
    Uuid::new_v4([n; 16])
}

fn there(n: u8, direction: Direction) -> Monitored {
    Monitored {
        id: id(n),
        direction,
        label: format!("Out {n}"),
    }
}

fn observation() -> Observation {
    Observation {
        active: true,
        activation: 1,
        taken: 0,
        alive: 0,
        link: Reading::Healthy,
        connection: Reading::Healthy,
        synchronization: Reading::NotUsed,
        source: Some("internal".into()),
        stream: Reading::Healthy,
        lost: vec![],
        late: vec![],
    }
}

/// Keeps labels in memory, or refuses each.
#[derive(Default)]
struct Labels {
    kept: Vec<(Vec<String>, Option<String>)>,
    broken: bool,
}

impl Host for Labels {
    fn keep_label(&mut self, path: &[String], label: Option<&str>) -> Result<(), String> {
        if self.broken {
            return Err("the disk is full".into());
        }
        self.kept.push((path.to_vec(), label.map(str::to_string)));
        Ok(())
    }
}

struct Bench {
    device: Device,
    session: SessionId,
    access: Access,
    labels: Labels,
    schemas: Validator,
}

impl Bench {
    fn new() -> Bench {
        let mut device = Device::new(
            Config {
                manufacturer: "Maker".into(),
                product: "Thing".into(),
                product_key: "thing".into(),
                revision: "1".into(),
                serial: "s".into(),
                website: None,
            },
            "Desk",
        );
        device.set_monitors(&[
            there(1, Direction::Receiver),
            there(2, Direction::Receiver),
            there(3, Direction::Sender),
        ]);
        let session = device.connect();
        Bench {
            device,
            session,
            access: Access::Administer,
            labels: Labels::default(),
            schemas: Validator::new(IS12),
        }
    }

    /// Sends a text; every text that comes back, each checked against its
    /// schema.
    fn text(&mut self, text: &str) -> Vec<Value> {
        self.device
            .receive(self.session, text, self.access, &mut self.labels);
        self.told()
    }

    fn told(&mut self) -> Vec<Value> {
        let session = self.session;
        let out: Vec<Value> = self
            .device
            .take_outgoing()
            .into_iter()
            .filter(|(s, _)| *s == session)
            .map(|(_, t)| serde_json::from_str(&t).unwrap())
            .collect();
        for v in &out {
            let schema = match v["messageType"].as_u64().unwrap() {
                1 => "command-response-message.json",
                2 => "notification-message.json",
                4 => "subscription-response-message.json",
                5 => "error-message.json",
                t => panic!("message type {t}"),
            };
            self.schemas.check(schema, v);
        }
        out
    }

    fn call(&mut self, oid: u32, level: u16, index: u16, arguments: Value) -> Value {
        let m = json!({"messageType": 0, "commands": [{
            "handle": 9, "oid": oid, "methodId": {"level": level, "index": index},
            "arguments": arguments,
        }]});
        self.schemas.check("command-message.json", &m);
        let out = self.text(&m.to_string());
        assert_eq!(out[0]["responses"][0]["handle"], 9);
        assert_eq!(out[0]["responses"].as_array().unwrap().len(), 1);
        let r = out[0]["responses"][0]["result"].clone();
        assert_eq!(r["status"] != 200, r.get("errorMessage").is_some(), "{r}");
        r
    }

    fn get(&mut self, oid: u32, level: u16, index: u16) -> Value {
        let r = self.call(oid, 1, 1, json!({"id": {"level": level, "index": index}}));
        assert_eq!(r["status"], 200, "{r}");
        r["value"].clone()
    }

    fn set(&mut self, oid: u32, level: u16, index: u16, value: Value) -> u64 {
        let id = json!({"level": level, "index": index});
        self.call(oid, 1, 2, json!({"id": id, "value": value}))["status"]
            .as_u64()
            .unwrap()
    }

    fn all(&mut self) -> Vec<Value> {
        let r = self.call(1, 2, 1, json!({"recurse": true}));
        r["value"].as_array().unwrap().clone()
    }

    fn receiver(&mut self) -> u32 {
        self.oid_of(&format!("receiver-{}", id(1)))
    }

    fn sender(&mut self) -> u32 {
        self.oid_of(&format!("sender-{}", id(3)))
    }

    fn oid_of(&mut self, role: &str) -> u32 {
        let all = self.all();
        let m = all.iter().find(|m| m["role"] == role).unwrap();
        m["oid"].as_u64().unwrap() as u32
    }
}

fn files(dir: &str) -> Vec<Value> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas");
    ["ms-05-02-v1.0.0", "control-feature-sets-monitoring"]
        .iter()
        .flat_map(|set| fs::read_dir(root.join(set).join(dir)).unwrap())
        .map(|e| serde_json::from_slice(&fs::read(e.unwrap().path()).unwrap()).unwrap())
        .collect()
}

#[test]
fn the_descriptor_tables_list_every_file() {
    for (dir, table) in [
        ("classes", model_files::CLASSES),
        ("datatypes", model_files::DATATYPES),
    ] {
        let on_disk = files(dir);
        let compiled: Vec<Value> = table
            .iter()
            .map(|t| serde_json::from_str(t).unwrap())
            .collect();
        assert_eq!(on_disk.len(), compiled.len());
        assert!(on_disk.iter().all(|f| compiled.contains(f)), "{dir}");
    }
}

#[test]
fn the_class_manager_shows_amwas_descriptors() {
    let mut b = Bench::new();
    let shown = b.get(3, 3, 1);
    for f in files("classes") {
        assert!(shown.as_array().unwrap().contains(&f));
        let args = json!({"classId": f["classId"], "includeInherited": false});
        assert_eq!(b.call(3, 3, 1, args)["value"], f);
    }
    let shown = b.get(3, 3, 2);
    assert_eq!(
        shown.as_array().unwrap().len(),
        files("datatypes").len() + 10
    );
    for f in files("datatypes") {
        let args = json!({"name": f["name"], "includeInherited": false});
        assert_eq!(b.call(3, 3, 2, args)["value"], f);
    }
    // Every type a descriptor names is there.
    let names: BTreeSet<&str> = shown
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    let all: Vec<Value> = files("classes")
        .into_iter()
        .chain(files("datatypes"))
        .collect();
    fn types<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    let is_type = ["typeName", "parentType", "resultDatatype", "eventDatatype"]
                        .contains(&k.as_str());
                    match v.as_str() {
                        Some(t) if is_type => out.push(t),
                        _ => types(v, out),
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|v| types(v, out)),
            _ => {}
        }
    }
    let mut used = Vec::new();
    all.iter().for_each(|v| types(v, &mut used));
    assert!(used.len() > 100);
    for t in used {
        assert!(names.contains(t), "{t}");
    }
    // Inherited: the class's own first, then its parents'.
    let args = json!({"classId": [1, 2, 2, 1], "includeInherited": true});
    let v = b.call(3, 3, 1, args)["value"].clone();
    assert_eq!(v["properties"].as_array().unwrap().len(), 14 + 3 + 1 + 8);
    assert_eq!(v["methods"].as_array().unwrap().len(), 3 + 7);
    assert_eq!(v["events"].as_array().unwrap().len(), 1);
    let args = json!({"name": "NcMethodResultCounters", "includeInherited": true});
    let v = b.call(3, 3, 2, args)["value"].clone();
    assert_eq!(
        v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["value", "status"]
    );
    for args in [
        json!({"classId": [1, 9], "includeInherited": false}),
        json!({"classId": []}),
        json!({}),
    ] {
        assert_eq!(b.call(3, 3, 1, args)["status"], 417);
    }
}

/// A value against its datatype, as the class manager describes it.
fn fits(value: &Value, type_name: &Value, nullable: bool, sequence: bool, types: &[Value]) {
    if value.is_null() {
        assert!(nullable, "null for {type_name}");
        return;
    }
    if sequence {
        for v in value
            .as_array()
            .unwrap_or_else(|| panic!("{type_name}: {value}"))
        {
            fits(v, type_name, false, false, types);
        }
        return;
    }
    let Some(name) = type_name.as_str() else {
        return;
    };
    let t = types.iter().find(|t| t["name"] == name).unwrap();
    match t["type"].as_u64().unwrap() {
        0 => match name {
            "NcBoolean" => assert!(value.is_boolean(), "{name}: {value}"),
            "NcString" => assert!(value.is_string(), "{name}: {value}"),
            n if n.starts_with("NcUint") => assert!(value.is_u64(), "{name}: {value}"),
            _ => assert!(value.is_number(), "{name}: {value}"),
        },
        1 => fits(
            value,
            &t["parentType"],
            false,
            t["isSequence"].as_bool().unwrap(),
            types,
        ),
        2 => {
            let have: BTreeSet<&str> = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            let (mut at, mut want) = (t.clone(), BTreeSet::new());
            loop {
                for f in at["fields"].as_array().unwrap() {
                    let n = f["name"].as_str().unwrap().to_string();
                    fits(
                        &value[&n],
                        &f["typeName"],
                        f["isNullable"].as_bool().unwrap(),
                        f["isSequence"].as_bool().unwrap(),
                        types,
                    );
                    want.insert(n);
                }
                let Some(p) = at["parentType"].as_str().map(str::to_string) else {
                    break;
                };
                at = types
                    .iter()
                    .find(|t| t["name"] == p.as_str())
                    .unwrap()
                    .clone();
            }
            // A more particular struct may stand where its parent is named
            // (a touchpoint, a descriptor), so more fields are let through.
            assert!(
                want.iter().all(|w| have.contains(w.as_str())),
                "{name}: {value}"
            );
        }
        _ => assert!(
            t["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| &i["value"] == value),
            "{name}: {value}"
        ),
    }
}

#[test]
fn every_property_of_every_object_is_of_its_type() {
    let mut b = Bench::new();
    for n in [1, 2] {
        assert!(b
            .device
            .observe(Direction::Receiver, id(n), &observation(), Duration::ZERO));
    }
    let types = b.get(3, 3, 2).as_array().unwrap().clone();
    let mut oids: Vec<u32> = b
        .all()
        .iter()
        .map(|m| m["oid"].as_u64().unwrap() as u32)
        .collect();
    assert_eq!(oids.len(), 4 + 3);
    oids.push(1);
    let mut seen = 0;
    for oid in oids {
        let class = b.get(oid, 1, 1);
        let d =
            b.call(3, 3, 1, json!({"classId": class, "includeInherited": true}))["value"].clone();
        for p in d["properties"].as_array().unwrap() {
            let v = b.call(oid, 1, 1, json!({"id": p["id"]}));
            assert_eq!(v["status"], 200);
            let sequence = p["isSequence"].as_bool().unwrap();
            let nullable = p["isNullable"].as_bool().unwrap();
            fits(&v["value"], &p["typeName"], nullable, sequence, &types);
            seen += 1;
            let length = b.call(oid, 1, 7, json!({"id": p["id"]}));
            let first = b.call(oid, 1, 3, json!({"id": p["id"], "index": 0}));
            if sequence {
                let a = v["value"].as_array();
                assert_eq!(length["value"], json!(a.map(Vec::len)));
                match a.and_then(|a| a.first()) {
                    Some(x) => assert_eq!(&first["value"], x),
                    None => assert_eq!(first["status"], 414),
                }
                let past = json!({"id": p["id"], "index": 1_000_000});
                assert_eq!(b.call(oid, 1, 3, past)["status"], 414);
            } else {
                assert_eq!(
                    (&length["status"], &first["status"]),
                    (&json!(406), &json!(406))
                );
            }
            if p["isReadOnly"].as_bool().unwrap() {
                let args = json!({"id": p["id"], "value": v["value"], "index": 0});
                assert_eq!(b.call(oid, 1, 2, args.clone())["status"], 405);
                if sequence {
                    for method in [4, 5, 6] {
                        assert_eq!(b.call(oid, 1, method, args.clone())["status"], 405);
                    }
                }
            }
        }
    }
    assert!(seen > 90, "{seen}");
}

#[test]
fn blocks_are_searched_by_path_role_and_class() {
    let mut b = Bench::new();
    let root = b.get(1, 2, 2);
    let roles: Vec<&str> = root
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        ["DeviceManager", "ClassManager", "receivers", "senders"]
    );
    let mine = format!("receiver-{}", id(1));
    let find = |b: &mut Bench, oid, method, args| {
        let r = b.call(oid, 2, method, args);
        assert_eq!(r["status"], 200, "{r}");
        r["value"].as_array().unwrap().clone()
    };
    let r = find(&mut b, 1, 2, json!({"path": ["receivers", mine]}));
    assert_eq!((r.len(), &r[0]["role"]), (1, &json!(mine)));
    assert_eq!(r[0]["description"], "Status of Out 1");
    assert_eq!(
        find(&mut b, 1, 2, json!({"path": ["receivers", "none"]})).len(),
        0
    );
    assert_eq!(find(&mut b, 1, 2, json!({"path": ["root"]})).len(), 0);
    assert_eq!(find(&mut b, 4, 2, json!({"path": [mine]})).len(), 1);
    let role = |role: &str, case, whole, recurse| json!({"role": role, "caseSensitive": case, "matchWholeString": whole, "recurse": recurse});
    for (args, n) in [
        (role("MANAGER", false, false, true), 2),
        (role("MANAGER", true, false, true), 0),
        (role("receiver", true, false, false), 1),
        (role("receiver", true, false, true), 3),
        (role("receivers", true, true, true), 1),
        (role("receiver", true, true, true), 0),
    ] {
        assert_eq!(find(&mut b, 1, 3, args.clone()).len(), n, "{args}");
    }
    let class = |id: Value, derived, recurse| json!({"classId": id, "includeDerived": derived, "recurse": recurse});
    for (args, n) in [
        (class(json!([1, 2, 2]), true, true), 3),
        (class(json!([1, 2, 2]), true, false), 0),
        (class(json!([1, 2, 2]), false, true), 0),
        (class(json!([1, 2, 2, 1]), false, true), 2),
        (class(json!([1, 3, 1]), false, false), 1),
    ] {
        assert_eq!(find(&mut b, 1, 4, args.clone()).len(), n, "{args}");
    }
    for (method, args) in [
        (1, json!({})),
        (2, json!({"path": []})),
        (2, json!({"path": [1]})),
        (3, json!({"role": 1})),
        (4, json!({"classId": ["1"]})),
    ] {
        assert_eq!(b.call(1, 2, method, args)["status"], 417);
    }
}

#[test]
fn commands_are_answered_with_the_status_the_specification_names() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    let get = |level: u16, index: u16| json!({"id": {"level": level, "index": index}});
    assert_eq!(b.call(99_999, 1, 1, get(1, 1))["status"], 404);
    assert_eq!(b.call(1, 1, 1, get(9, 9))["status"], 502);
    assert_eq!(b.call(1, 1, 1, get(3, 1))["status"], 502);
    assert_eq!(b.call(1, 1, 99, json!({}))["status"], 501);
    assert_eq!(b.call(2, 2, 1, json!({"recurse": true}))["status"], 501);
    assert_eq!(b.call(1, 1, 1, json!({}))["status"], 417);
    assert_eq!(b.call(receiver, 4, 1, json!({}))["value"], json!([]));
    assert_eq!(b.call(receiver, 4, 2, json!({}))["value"], json!([]));
    let sender = b.sender();
    assert_eq!(b.call(sender, 4, 1, json!({}))["value"], json!([]));
    assert_eq!(b.call(sender, 4, 3, json!({}))["status"], 501);
    // A command with a handle and no more is answered under it, and the
    // others beside it are done.
    let out = b.text(
        &json!({"messageType": 0, "commands": [
            {"handle": 1},
            {"handle": 2, "oid": 1, "methodId": {"level": 1, "index": 1}, "arguments": []},
            {"handle": 3, "oid": 1, "methodId": {"level": 1, "index": 1}, "arguments": get(1, 5)},
        ]})
        .to_string(),
    );
    let r = &out[0]["responses"];
    assert_eq!(
        (&r[0]["result"]["status"], &r[1]["result"]["status"]),
        (&json!(400), &json!(400))
    );
    assert_eq!(r[2]["result"]["value"], "root");
}

#[test]
fn a_message_that_cannot_be_read_is_an_error_and_does_nothing() {
    let mut b = Bench::new();
    let set = |handle: Value| {
        json!({"handle": handle, "oid": 1, "methodId": {"level": 1, "index": 2},
            "arguments": {"id": {"level": 1, "index": 6}, "value": "x"}})
    };
    let commands = |c: Vec<Value>| json!({"messageType": 0, "commands": c}).to_string();
    let deep = "[".repeat(5_000);
    for (text, status) in [
        ("".to_string(), 400),
        ("not JSON".into(), 400),
        ("[]".into(), 400),
        ("{}".into(), 400),
        (deep, 400),
        (json!({"messageType": 7}).to_string(), 400),
        (json!({"messageType": "0", "commands": []}).to_string(), 400),
        (json!({"messageType": 0}).to_string(), 400),
        (
            json!({"messageType": 3, "subscriptions": 1}).to_string(),
            400,
        ),
        (json!({"messageType": 1, "responses": []}).to_string(), 400),
        (commands(vec![set(json!(1)), set(json!(0))]), 400),
        (commands(vec![set(json!(1)), set(json!(65_536))]), 400),
        (commands(vec![set(json!(1)), set(json!("2"))]), 400),
        (commands(vec![set(json!(1)), set(json!(-1))]), 400),
        (commands(vec![set(json!(1)), json!(null)]), 400),
        (commands(vec![set(json!(1)); MAX_COMMANDS + 1]), 413),
        (" ".repeat(MAX_MESSAGE_BYTES + 1), 413),
        // Short, but 100 times as large once read.
        (commands(vec![json!({"": [{"": 0}]}); 6_000]), 413),
        (commands(vec![json!(0); 20_000]), 413),
    ] {
        let out = b.text(&text);
        let head: String = text.chars().take(80).collect();
        assert_eq!(out.len(), 1, "{head}");
        assert_eq!(out[0]["messageType"], 5, "{head}");
        assert_eq!(out[0]["status"], status, "{head}");
    }
    assert!(b.labels.kept.is_empty());
    assert_eq!(b.get(1, 1, 6), json!(null));
}

#[test]
fn a_small_message_does_not_get_an_endless_answer() {
    let mut b = Bench::new();
    let all: Vec<Value> = (1..=MAX_COMMANDS)
        .map(|h| {
            json!({"handle": h, "oid": 3, "methodId": {"level": 1, "index": 1},
                "arguments": {"id": {"level": 3, "index": 2}}})
        })
        .collect();
    b.device.receive(
        b.session,
        &json!({"messageType": 0, "commands": all}).to_string(),
        Access::Read,
        &mut NoLabels,
    );
    let out = b.device.take_outgoing();
    // The limit, the result that passes it, and 256 short refusals.
    assert!(out[0].1.len() < 330_000, "{}", out[0].1.len());
    let v: Value = serde_json::from_str(&out[0].1).unwrap();
    let r = v["responses"].as_array().unwrap();
    assert_eq!(r.len(), MAX_COMMANDS);
    assert_eq!(r[0]["result"]["status"], 200);
    let last = &r[MAX_COMMANDS - 1]["result"];
    assert_eq!(last["status"], 413);
    let how = last["errorMessage"].as_str().unwrap();
    assert!(how.contains("again in a message of its own"), "{how}");
}

/// One command is answered whole, whatever its size: the members of a very
/// large device, asked for at once and recursively.
#[test]
fn one_large_answer_is_given_whole() {
    let mut b = Bench::new();
    let all: Vec<Monitored> = (0..4_000u32)
        .map(|n| {
            let mut random = [0; 16];
            random[..4].copy_from_slice(&n.to_be_bytes());
            Monitored {
                id: Uuid::new_v4(random),
                direction: Direction::Receiver,
                label: format!("Out {n}"),
            }
        })
        .collect();
    b.device.set_monitors(&all);
    let r = b.call(1, 2, 1, json!({"recurse": true}));
    assert_eq!(r["value"].as_array().unwrap().len(), 4 + 4_000);
    assert!(r.to_string().len() > 2 * 256 * 1024);
}

#[test]
fn a_session_changes_only_what_its_access_lets_it() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    let reset = |b: &mut Bench| {
        b.call(receiver, 4, 3, json!({}))["status"]
            .as_u64()
            .unwrap()
    };
    for (access, settings, label) in [
        (Access::default(), 401, 401),
        (Access::Operate, 200, 401),
        (Access::Administer, 200, 200),
    ] {
        b.access = access;
        assert_eq!(b.set(receiver, 3, 3, json!(5)), settings);
        assert_eq!(b.set(receiver, 4, 14, json!(false)), settings);
        assert_eq!(reset(&mut b), settings);
        assert_eq!(b.set(receiver, 1, 6, json!("Main")), label);
        assert_eq!(b.get(receiver, 1, 6) == "Main", label == 200);
    }
    // What is not a setting of a monitor is nobody's to change here.
    for (oid, level, index, value) in [
        (receiver, 2, 1, json!(false)),
        (2, 3, 5, json!("tag")),
        (2, 3, 6, json!("name")),
        (2, 3, 7, json!("role")),
    ] {
        assert_eq!(b.set(oid, level, index, value), 406);
    }
}

#[test]
fn settings_are_held_to_their_type_and_bounds() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    let limits = b.get(receiver, 1, 8)[0].clone();
    assert_eq!(limits["propertyId"], json!({"level": 3, "index": 3}));
    let max = limits["maximum"].as_u64().unwrap();
    for (value, status) in [
        (json!(0), 200),
        (json!(max), 200),
        (json!(3), 200),
        (json!(max + 1), 417),
        (json!(-1), 417),
        (json!(1.5), 417),
        (json!("3"), 417),
        (json!(null), 417),
    ] {
        assert_eq!(b.set(receiver, 3, 3, value.clone()), status, "{value}");
    }
    assert_eq!(b.get(receiver, 3, 3), 3);
    assert_eq!(b.set(receiver, 4, 14, json!(1)), 417);
    for (value, status) in [
        (json!("ok"), 200),
        (json!(null), 200),
        (json!(1), 417),
        (json!("a\nb"), 417),
        (json!("x".repeat(256)), 417),
    ] {
        assert_eq!(b.set(receiver, 1, 6, value.clone()), status, "{value}");
    }
    let r = b.call(receiver, 1, 2, json!({"id": {"level": 3, "index": 3}}));
    assert_eq!(r["status"], 417, "no value");
}

#[test]
fn a_label_is_kept_before_it_is_shown() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    b.labels.broken = true;
    assert_eq!(b.set(receiver, 1, 6, json!("Main")), 500);
    assert_eq!(b.get(receiver, 1, 6), json!(null));
    b.labels.broken = false;
    assert_eq!(b.set(receiver, 1, 6, json!("Main")), 200);
    let path = vec![
        "root".to_string(),
        "receivers".into(),
        format!("receiver-{}", id(1)),
    ];
    assert_eq!(b.labels.kept, [(path.clone(), Some("Main".to_string()))]);
    // Set to what it is: nothing to keep.
    assert_eq!(b.set(receiver, 1, 6, json!("Main")), 200);
    assert_eq!(b.labels.kept.len(), 1);
    // Given back at the next start, by the same path.
    let mut b = Bench::new();
    b.device.restore_label(&path, "Main");
    let receiver = b.receiver();
    assert_eq!(b.get(receiver, 1, 6), "Main");
}

#[test]
fn a_session_is_told_of_what_it_subscribed_to_and_nothing_else() {
    let mut b = Bench::new();
    let (receiver, sender) = (b.receiver(), b.sender());
    let subscribe = |oids: Value| json!({"messageType": 3, "subscriptions": oids}).to_string();
    let out = b.text(&subscribe(json!([receiver, 77_777, 1, "x", -4, receiver])));
    assert_eq!(
        out[0],
        json!({"messageType": 4, "subscriptions": [1, receiver]})
    );
    // The answer first, then the notification.
    let out = b.text(
        &json!({"messageType": 0, "commands": [
            {"handle": 1, "oid": receiver, "methodId": {"level": 1, "index": 2},
             "arguments": {"id": {"level": 3, "index": 3}, "value": 7}},
            {"handle": 2, "oid": sender, "methodId": {"level": 1, "index": 2},
             "arguments": {"id": {"level": 3, "index": 3}, "value": 7}},
        ]})
        .to_string(),
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["messageType"], 1);
    assert_eq!(
        out[1]["notifications"],
        json!([{
            "oid": receiver,
            "eventId": {"level": 1, "index": 1},
            "eventData": {
                "propertyId": {"level": 3, "index": 3},
                "changeType": 0, "value": 7, "sequenceItemIndex": null,
            },
        }])
    );
    // A status that moves, and one that does not.
    let see = |b: &mut Bench, o: &Observation, at: u64| {
        b.device
            .observe(Direction::Receiver, id(1), o, Duration::from_secs(at));
        b.told()
    };
    let out = see(&mut b, &observation(), 1);
    let moved: BTreeSet<u64> = out[0]["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            let p = &n["eventData"]["propertyId"];
            p["level"].as_u64().unwrap() * 100 + p["index"].as_u64().unwrap()
        })
        .collect();
    // overall, link and its message, connection, synchronisation and its
    // message, the source, the stream.
    assert_eq!(
        moved,
        BTreeSet::from([301, 401, 402, 404, 407, 408, 410, 411])
    );
    assert!(see(&mut b, &observation(), 2).is_empty());
    // Another session hears nothing of it.
    let other = b.device.connect();
    let bad = Observation {
        connection: Reading::Unhealthy("none".into()),
        ..observation()
    };
    b.device
        .observe(Direction::Receiver, id(1), &bad, Duration::from_secs(30));
    assert!(b.device.take_outgoing().iter().all(|(s, _)| *s != other));
    // The whole list each time: none ends it.
    b.text(&subscribe(json!([])));
    assert!(see(&mut b, &observation(), 90).is_empty());
}

/// A program that takes the messages late: a change is told by what was
/// subscribed to when it was made known, whatever is subscribed to since.
/// MS-05-02 "PropertyChanged event". So Anyway Base's registry has no row
/// for it: a change here needs one.
#[test]
fn each_change_of_a_message_is_told_in_its_order() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    let subscribe = json!({"messageType": 3, "subscriptions": [2, receiver]});
    b.text(&subscribe.to_string());
    let set = |level, index, value: Value| {
        json!({"handle": 1, "oid": receiver, "methodId": {"level": 1, "index": 2},
            "arguments": {"id": {"level": level, "index": index}, "value": value}})
    };
    let commands = json!({"messageType": 0, "commands": [
        set(3, 3, json!(4)), set(4, 14, json!(false)), set(3, 3, json!(5)),
        set(3, 3, json!(5)), set(3, 3, json!(4)), set(1, 6, json!("a")), set(1, 6, json!("b")),
    ]});
    let out = b.text(&commands.to_string());
    let told: Vec<(String, Value)> = out[1..]
        .iter()
        .flat_map(|m| m["notifications"].as_array().unwrap())
        .map(|n| {
            let d = &n["eventData"];
            let p = &d["propertyId"];
            (format!("{} {}", p["level"], p["index"]), d["value"].clone())
        })
        .collect();
    let want = [
        ("3 3", json!(4)),
        ("4 14", json!(false)),
        // Set to what it was: no change.
        ("3 3", json!(5)),
        ("3 3", json!(4)),
        ("1 6", json!("a")),
        ("1 6", json!("b")),
    ];
    assert_eq!(told, want.map(|(p, v)| (p.to_string(), v)));
}

#[test]
fn changes_are_told_by_the_subscriptions_of_their_time() {
    let mut b = Bench::new();
    let say = |b: &mut Bench, text: &str| {
        b.device
            .receive(b.session, text, Access::Read, &mut NoLabels);
    };
    say(&mut b, r#"{"messageType":3,"subscriptions":[2]}"#);
    b.device.set_name("One");
    say(&mut b, r#"{"messageType":3,"subscriptions":[]}"#);
    b.device.set_name("Two");
    say(&mut b, r#"{"messageType":3,"subscriptions":[2]}"#);
    b.device.set_name("Three");
    let kinds: Vec<(Value, bool)> = b
        .device
        .take_outgoing()
        .iter()
        .map(|(_, t)| {
            let v: Value = serde_json::from_str(t).unwrap();
            (v["messageType"].clone(), t.contains("Two"))
        })
        .collect();
    let told = |n: i32| (json!(n), false);
    assert_eq!(kinds, [told(4), told(2), told(4), told(4), told(2)]);
}

#[test]
fn receivers_and_senders_come_and_go() {
    let mut b = Bench::new();
    let (receiver, sender) = (b.receiver(), b.sender());
    let block = b.oid_of("senders");
    b.text(&json!({"messageType": 3, "subscriptions": [block, sender]}).to_string());
    // The Sender goes, another comes; the Receivers stay.
    b.device.set_monitors(&[
        there(1, Direction::Receiver),
        there(2, Direction::Receiver),
        there(4, Direction::Sender),
    ]);
    let out = b.told();
    let n = &out[0]["notifications"];
    assert_eq!(n.as_array().unwrap().len(), 1);
    assert_eq!(n[0]["oid"], block);
    let members = n[0]["eventData"]["value"].as_array().unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0]["role"], format!("sender-{}", id(4)));
    let new = members[0]["oid"].as_u64().unwrap();
    assert!(new > u64::from(sender), "an object ID is not used again");
    assert_eq!(b.call(sender, 1, 1, json!({}))["status"], 404);
    assert_eq!(b.receiver(), receiver);
    assert!(!b
        .device
        .observe(Direction::Sender, id(3), &observation(), Duration::ZERO));
    // Told the same again: nothing moved.
    b.device.set_monitors(&[
        there(1, Direction::Receiver),
        there(2, Direction::Receiver),
        there(4, Direction::Sender),
    ]);
    assert!(b.told().is_empty());
}

#[test]
fn the_device_says_what_it_is_and_how_it_is() {
    let mut b = Bench::new();
    assert_eq!(b.get(2, 3, 8)["generic"], 0, "unknown until it is told");
    b.text(&json!({"messageType": 3, "subscriptions": [2]}).to_string());
    b.device.set_state(Some(true), None, Duration::ZERO);
    b.device.set_name("Studio");
    let out = b.told();
    assert_eq!(out[0]["notifications"].as_array().unwrap().len(), 2);
    assert_eq!(b.get(2, 3, 6), "Studio");
    assert_eq!(b.get(2, 3, 8)["generic"], 1);
    b.device
        .set_state(Some(false), Some("clock".into()), Duration::ZERO);
    assert_eq!(b.told().len(), 1);
    assert_eq!(
        b.get(2, 3, 8),
        json!({"generic": 5, "deviceSpecificDetails": "clock"})
    );
}

#[test]
fn an_ended_session_is_forgotten() {
    let mut b = Bench::new();
    b.text(&json!({"messageType": 3, "subscriptions": [2]}).to_string());
    b.device.set_name("Studio");
    b.device.disconnect(b.session);
    assert!(b.device.take_outgoing().is_empty());
    b.device
        .receive(b.session, "{}", Access::Administer, &mut b.labels);
    assert!(b.device.take_outgoing().is_empty());
}

#[test]
fn what_the_program_stops_telling_is_not_known_any_more() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    let good = observation();
    let s = Duration::from_secs;
    b.device.set_state(Some(true), None, s(0));
    b.device.observe(Direction::Receiver, id(1), &good, s(0));
    b.device.observe(Direction::Receiver, id(1), &good, s(9));
    b.device.set_state(Some(true), None, s(9));
    b.device.expire(s(11));
    assert_eq!(b.get(receiver, 3, 1), 1);
    b.text(&json!({"messageType": 3, "subscriptions": [receiver, 2]}).to_string());
    b.device.expire(s(12));
    assert!(!b.told().is_empty(), "its subscribers are told");
    assert_eq!(b.get(receiver, 3, 1), 2);
    assert_eq!(b.get(2, 3, 8)["generic"], 0);
}

#[test]
fn what_a_controller_takes_away_is_noted() {
    let mut b = Bench::new();
    let receiver = b.receiver();
    let reset = |b: &mut Bench| b.call(receiver, 4, 3, json!({}));
    let bad = Observation {
        connection: Reading::Unhealthy("no packets".into()),
        ..observation()
    };
    for at in [0, 9] {
        b.device
            .observe(Direction::Receiver, id(1), &bad, Duration::from_secs(at));
    }
    reset(&mut b);
    b.set(receiver, 3, 3, json!(3));
    b.set(receiver, 3, 3, json!(4));
    b.set(receiver, 4, 14, json!(false));
    let notes = b.device.take_notes();
    let resets: Vec<bool> = notes.iter().map(|n| n.reset).collect();
    assert_eq!(resets, [true, false, false]);
    let notes: Vec<&str> = notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(
        notes,
        [
            "the status monitor of Out 1: counters and messages reset (it said: Connection: no packets)",
            "the status monitor of Out 1: reporting delay set to 4 s",
            "the status monitor of Out 1: automatic reset set to false",
        ]
    );
    // Nothing left to take: nothing to note. What was refused is not.
    reset(&mut b);
    b.access = Access::Read;
    b.set(receiver, 3, 3, json!(5));
    assert!(b.device.take_notes().is_empty());
}
