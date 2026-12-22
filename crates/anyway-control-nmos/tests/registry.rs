// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The registry: the Registration API and the Query API through
//! `Registry::handle`, garbage collection, and subscriptions, with every
//! answer checked against the AMWA schemas.

mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyway_control_nmos::api::{Cors, HttpResponse, Request};
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{
    schema_files, view, ApiVersion, Config, ConnectionId, Now, Registry, ResourceType,
};
use anyway_control_nmos::TaiTime;
use serde_json::{json, Value};
use support::{engine, t, Validator, IS04};

const HOST: &str = "192.0.2.5:8010";

fn instance() -> Uuid {
    Uuid::new_v4([0x77; 16])
}

struct Bench {
    r: Registry,
    now: TaiTime,
    v: Validator,
}

fn bench() -> Bench {
    Bench {
        r: Registry::new(Config::new(instance())).unwrap(),
        now: t(1_800_000_000, 0),
        v: Validator::new(IS04),
    }
}

/// Where the benches start.
fn base() -> TaiTime {
    t(1_800_000_000, 0)
}

/// How far `tai` is from the benches' start: the monotonic clock of a
/// bench whose two clocks run together.
fn mono(tai: TaiTime) -> Duration {
    tai.checked_sub(base()).unwrap().as_duration()
}

/// A time by both clocks, running together.
fn n(tai: TaiTime) -> Now {
    Now::new(tai, mono(tai))
}

fn body(r: &HttpResponse) -> Value {
    serde_json::from_slice(&r.body).unwrap_or(Value::Null)
}

impl Bench {
    /// Each request a millisecond after the last.
    fn tick(&mut self) -> Now {
        self.now = self.now.checked_add(t(0, 1_000_000)).unwrap();
        n(self.now)
    }

    fn get(&mut self, path: &str) -> HttpResponse {
        let now = self.tick();
        let r = self
            .r
            .handle(&Request::new("GET", path).with_host(HOST), now);
        if r.status >= 400 {
            self.v.check("error.json", &body(&r));
        }
        r
    }

    fn send(&mut self, method: &str, path: &str, b: &Value) -> HttpResponse {
        let now = self.tick();
        let text = b.to_string();
        let r = self.r.handle(
            &Request::new(method, path)
                .with_host(HOST)
                .with_json(text.as_bytes()),
            now,
        );
        if r.status >= 400 {
            self.v.check("error.json", &body(&r));
        }
        r
    }

    fn delete(&mut self, path: &str) -> HttpResponse {
        let now = self.tick();
        self.r
            .handle(&Request::new("DELETE", path).with_host(HOST), now)
    }

    fn post(&mut self, api: &str, kind: &str, data: &Value) -> HttpResponse {
        self.send(
            "POST",
            &format!("/x-nmos/registration/{api}/resource"),
            &json!({"type": kind, "data": data}),
        )
    }

    fn ids(&mut self, path: &str) -> Vec<String> {
        let r = self.get(path);
        assert_eq!(
            r.status,
            200,
            "{path}: {}",
            String::from_utf8_lossy(&r.body)
        );
        body(&r)
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["id"].as_str().unwrap().to_string())
            .collect()
    }
}

/// The resources of the support engine, as JSON, in registration order.
fn resources() -> Vec<(&'static str, Value)> {
    let e = engine();
    let j = |v: &dyn erased::Json| v.json();
    let mut out = vec![("node", j(&e.node)), ("device", j(&e.device))];
    out.extend(e.sources.iter().map(|x| ("source", j(x))));
    out.extend(e.flows.iter().map(|x| ("flow", j(x))));
    out.extend(e.senders.iter().map(|x| ("sender", j(x))));
    out.extend(e.receivers.iter().map(|x| ("receiver", j(x))));
    out
}

mod erased {
    pub trait Json {
        fn json(&self) -> serde_json::Value;
    }
    impl<T: serde::Serialize> Json for T {
        fn json(&self) -> serde_json::Value {
            serde_json::to_value(self).unwrap()
        }
    }
}

fn register_all(b: &mut Bench) -> Vec<(&'static str, Value)> {
    let all = resources();
    for (kind, data) in &all {
        let r = b.post("v1.3", kind, data);
        assert_eq!(
            r.status,
            201,
            "{kind}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
    all
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

#[test]
fn schema_tables_list_every_file() {
    for (table, dir) in [
        (schema_files::V1_0, "is-04-v1.0.3"),
        (schema_files::V1_1, "is-04-v1.1.3"),
        (schema_files::V1_2, "is-04-v1.2.2"),
        (schema_files::V1_3, "is-04-v1.3.3"),
    ] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("schemas")
            .join(dir);
        let on_disk: BTreeSet<String> = fs::read_dir(&path)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_str().unwrap().to_string())
            .filter(|n| n.ends_with(".json"))
            .collect();
        let listed: BTreeSet<String> = table.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(on_disk, listed, "{dir}");
        for (name, text) in table {
            assert_eq!(
                &fs::read_to_string(path.join(name)).unwrap(),
                text,
                "{dir}/{name}"
            );
        }
        assert!(path.join("LICENSE").is_file() && path.join("NOTICE").is_file());
    }
}

#[test]
fn base_paths_list_what_is_served() {
    let mut b = bench();
    for (path, want) in [
        ("/", json!(["x-nmos/"])),
        ("/x-nmos", json!(["query/", "registration/"])),
        (
            "/x-nmos/registration/",
            json!(["v1.0/", "v1.1/", "v1.2/", "v1.3/"]),
        ),
        ("/x-nmos/query", json!(["v1.0/", "v1.1/", "v1.2/", "v1.3/"])),
    ] {
        let r = b.get(path);
        assert_eq!((r.status, body(&r)), (200, want), "{path}");
    }
    let r = b.get("/x-nmos/registration/v1.3/");
    b.v.check("registrationapi-base.json", &body(&r));
    let r = b.get("/x-nmos/query/v1.3");
    b.v.check("queryapi-base.json", &body(&r));
    for path in [
        "/x-nmos/query/v1.4/",
        "/x-nmos/query/v2.0/nodes",
        "/x-nmos/other",
        "/x-nmos/query/v1.3/nodes/x",
    ] {
        assert_eq!(b.get(path).status, 404, "{path}");
    }
    let r = b.send("POST", "/x-nmos/query/v1.3/nodes", &json!({}));
    assert_eq!(
        (r.status, r.header("Allow")),
        (405, Some("GET, HEAD, OPTIONS"))
    );
    let r = b.get("/x-nmos/registration/v1.3/resource");
    assert_eq!((r.status, r.header("Allow")), (405, Some("POST, OPTIONS")));
    // HEAD: the headers of the GET, no body sent.
    let r = b.r.handle(
        &Request::new("HEAD", "/x-nmos/query/v1.3/nodes").with_host(HOST),
        n(b.now),
    );
    assert_eq!((r.status, r.send_body), (200, false));
}

#[test]
fn registration_follows_the_behaviour_page() {
    let mut b = bench();
    let all = resources();
    let (node, device, source) = (&all[0].1, &all[1].1, &all[2].1);

    // Referential integrity: no child before its parent.
    assert_eq!(b.post("v1.3", "device", device).status, 400);
    let r = b.post("v1.3", "node", node);
    assert_eq!(r.status, 201);
    assert_eq!(
        r.header("Location").unwrap(),
        format!("/x-nmos/registration/v1.3/resource/nodes/{}", id(node))
    );
    assert_eq!(&body(&r), node);
    b.v.check("registrationapi-resource-response.json", &body(&r));
    assert_eq!(b.post("v1.3", "source", source).status, 400);
    assert_eq!(b.post("v1.3", "device", device).status, 201);
    assert_eq!(b.post("v1.3", "source", source).status, 201);

    // An update is 200; an earlier version is refused.
    let mut newer = node.clone();
    newer["version"] = json!("1800000001:0");
    newer["label"] = json!("renamed");
    assert_eq!(b.post("v1.3", "node", &newer).status, 200);
    assert_eq!(b.post("v1.3", "node", node).status, 400);
    // The same version again is an update.
    assert_eq!(b.post("v1.3", "node", &newer).status, 200);

    // Bodies that are refused.
    for (kind, data) in [
        ("node", json!({"id": id(node)})),
        ("device", node.clone()),
        ("mixer", node.clone()),
        // The device's id, used by a node.
        ("node", {
            let mut n = node.clone();
            n["id"] = device["id"].clone();
            n
        }),
        // A parent that is not a node.
        ("device", {
            let mut d = device.clone();
            d["id"] = json!("3b8be755-08ff-452b-b217-c9151eb21193");
            d["node_id"] = device["id"].clone();
            d
        }),
        // A changed parent.
        ("source", {
            let mut s = source.clone();
            s["device_id"] = json!("3b8be755-08ff-452b-b217-c9151eb21193");
            s
        }),
    ] {
        let r = b.post("v1.3", kind, &data);
        assert_eq!(r.status, 400, "{kind} {data}");
    }
    let r = b.send("POST", "/x-nmos/registration/v1.3/resource", &json!([1]));
    assert_eq!(r.status, 400);
    let now = b.tick();
    let r = b.r.handle(
        &Request::new("POST", "/x-nmos/registration/v1.3/resource")
            .with_host(HOST)
            .with_json(b"{not json"),
        now,
    );
    assert_eq!(r.status, 400);

    // Held at v1.3: another version answers 409 and says where.
    let at = format!("/x-nmos/registration/v1.3/resource/nodes/{}", id(node));
    let v12 = view(
        ResourceType::Node,
        &newer,
        ApiVersion::V1_3,
        ApiVersion::V1_2,
        None,
    )
    .unwrap();
    let r = b.post("v1.2", "node", &v12);
    assert_eq!((r.status, r.header("Location")), (409, Some(at.as_str())));
    let r = b.delete(&format!(
        "/x-nmos/registration/v1.2/resource/nodes/{}",
        id(node)
    ));
    assert_eq!((r.status, r.header("Location")), (409, Some(at.as_str())));
    let r = b.get(&format!(
        "/x-nmos/registration/v1.2/resource/nodes/{}",
        id(node)
    ));
    assert_eq!(r.status, 409);
    let r = b.get(&at);
    assert_eq!((r.status, body(&r)), (200, newer.clone()));

    // Health.
    let health = format!("/x-nmos/registration/v1.3/health/nodes/{}", id(node));
    let now = b.tick();
    let r =
        b.r.handle(&Request::new("POST", &health).with_host(HOST), now);
    assert_eq!(r.status, 200);
    b.v.check("registrationapi-health-response.json", &body(&r));
    assert_eq!(body(&r)["health"], json!(now.tai.secs().to_string()));
    assert_eq!(body(&b.get(&health)), body(&r));
    let r = b.r.handle(
        &Request::new("POST", &health.replace("v1.3", "v1.1")).with_host(HOST),
        now,
    );
    assert_eq!(
        (r.status, r.header("Location")),
        (409, Some(health.as_str()))
    );
    let r = b.r.handle(
        &Request::new(
            "POST",
            "/x-nmos/registration/v1.3/health/nodes/3b8be755-08ff-452b-b217-c9151eb21193",
        )
        .with_host(HOST),
        now,
    );
    assert_eq!(r.status, 404);
    // A device is not a node.
    let r = b.r.handle(
        &Request::new(
            "POST",
            &format!("/x-nmos/registration/v1.3/health/nodes/{}", id(device)),
        )
        .with_host(HOST),
        now,
    );
    assert_eq!(r.status, 404);

    // Deleting a parent removes its children at once.
    let r = b.delete(&format!(
        "/x-nmos/registration/v1.3/resource/devices/{}",
        id(node)
    ));
    assert_eq!(r.status, 404);
    let r = b.delete(&format!(
        "/x-nmos/registration/v1.3/resource/devices/{}",
        id(device)
    ));
    assert_eq!((r.status, r.body.len()), (204, 0));
    assert_eq!(b.r.len(), 1);
    assert_eq!(b.delete(&at).status, 204);
    assert_eq!(b.delete(&at).status, 404);
    assert!(b.r.is_empty());
}

#[test]
fn a_node_without_heartbeats_is_collected_with_its_resources() {
    let mut b = bench();
    let all = register_all(&mut b);
    let node: Uuid = id(&all[0].1).parse().unwrap();
    let start = b.now;
    let at = |secs: u64| start.checked_add(t(secs, 0)).unwrap();
    assert_eq!(
        b.r.next_deadline(),
        Some(mono(
            at(12)
                .checked_add(t(0, 1))
                .unwrap()
                .checked_sub(t(0, (all.len() as u32 - 1) * 1_000_000))
                .unwrap()
        ))
    );
    assert!(b.r.collect(n(at(11))).is_empty());
    assert_eq!(
        b.r.heartbeat(ApiVersion::V1_3, node, n(at(11))),
        Ok(at(11).secs())
    );
    // 12 s after the heartbeat it is still held; just after, gone.
    assert!(b.r.collect(n(at(23))).is_empty());
    assert_eq!(b.r.len(), all.len());
    b.r.poll(n(at(23).checked_add(t(0, 1)).unwrap()));
    assert!(b.r.is_empty());
    assert_eq!(b.r.next_deadline(), None);
    assert_eq!(
        b.r.heartbeat(ApiVersion::V1_3, node, n(at(24)))
            .unwrap_err()
            .code,
        404
    );
}

#[test]
fn queries_filter_translate_and_page() {
    let mut b = bench();
    let all = register_all(&mut b);
    let count = |kind: &str| all.iter().filter(|(k, _)| *k == kind).count();

    for (kind, schema) in [
        ("nodes", "nodes.json"),
        ("devices", "devices.json"),
        ("sources", "sources.json"),
        ("flows", "flows.json"),
        ("senders", "senders.json"),
        ("receivers", "receivers.json"),
    ] {
        let r = b.get(&format!("/x-nmos/query/v1.3/{kind}"));
        assert_eq!(r.status, 200);
        b.v.check(schema, &body(&r));
        assert_eq!(
            body(&r).as_array().unwrap().len(),
            count(&kind[..kind.len() - 1])
        );
        assert_eq!(r.header("X-Paging-Limit"), Some("10"));
        let one = id(&body(&r)[0]);
        let r = b.get(&format!("/x-nmos/query/v1.3/{kind}/{one}/"));
        assert_eq!(r.status, 200);
        b.v.check(&schema.replace("s.json", ".json"), &body(&r));
    }

    // Basic queries; an unknown attribute gives an empty list.
    let senders = b.ids("/x-nmos/query/v1.3/senders");
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/senders?transport=urn:x-nmos:transport:rtp.mcast"),
        senders
    );
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/senders?transport=urn%3Ax-nmos%3Atransport%3Artp"),
        Vec::<String>::new()
    );
    assert_eq!(
        b.ids(&format!("/x-nmos/query/v1.3/senders?id={}", senders[1])),
        vec![senders[1].clone()]
    );
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/senders?no_such=1"),
        Vec::<String>::new()
    );
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/receivers?subscription.active=false")
            .len(),
        1
    );
    // RQL.
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/senders?query.rql=eq(transport,urn%3Ax-nmos%3Atransport%3Artp.mcast)"),
        senders
    );
    assert_eq!(
        b.get("/x-nmos/query/v1.3/senders?query.rql=sort(id)")
            .status,
        501
    );
    assert_eq!(
        b.get("/x-nmos/query/v1.3/senders?query.rql=eq(").status,
        400
    );
    assert_eq!(
        b.get("/x-nmos/query/v1.3/senders?query.ancestry_id=x")
            .status,
        400
    );
    assert_eq!(
        b.get("/x-nmos/query/v1.3/senders?paging.limit=none").status,
        400
    );

    // Paging: newest first, with the cursors of "Pagination".
    let r = b.get("/x-nmos/query/v1.3/senders?paging.limit=1");
    let first = body(&r);
    assert_eq!(first.as_array().unwrap().len(), 1);
    assert_eq!(id(&first[0]), *senders.first().unwrap());
    let (since, until) = (
        r.header("X-Paging-Since").unwrap().to_string(),
        r.header("X-Paging-Until").unwrap().to_string(),
    );
    assert_eq!(r.header("X-Paging-Limit"), Some("1"));
    let link = r.header("Link").unwrap().to_string();
    let base = format!("http://{HOST}/x-nmos/query/v1.3/senders");
    assert!(
        link.contains(&format!(
            "<{base}?paging.since={until}&paging.limit=1>; rel=\"next\""
        )),
        "{link}"
    );
    assert!(
        link.contains(&format!(
            "<{base}?paging.until={since}&paging.limit=1>; rel=\"prev\""
        )),
        "{link}"
    );
    assert!(
        link.contains(&format!(
            "<{base}?paging.since=0:0&paging.limit=1>; rel=\"first\""
        )),
        "{link}"
    );
    assert!(
        link.contains(&format!("<{base}?paging.limit=1>; rel=\"last\"")),
        "{link}"
    );
    let prev = b.ids(&format!(
        "/x-nmos/query/v1.3/senders?paging.until={since}&paging.limit=1"
    ));
    assert_eq!(prev, vec![senders[1].clone()]);
    assert_eq!(
        b.ids(&format!("/x-nmos/query/v1.3/senders?paging.since={until}")),
        Vec::<String>::new()
    );
    // By creation, the same order here; the filter is kept in the links.
    let r = b.get("/x-nmos/query/v1.3/senders?paging.order=create&label=x&paging.limit=1000");
    assert_eq!(r.header("X-Paging-Limit"), Some("100"));
    assert!(r
        .header("Link")
        .unwrap()
        .contains("?paging.order=create&label=x&paging.since="));
    // An update moves a resource to the front of the update order only.
    let mut again = all
        .iter()
        .find(|(k, v)| *k == "sender" && id(v) == senders[1])
        .unwrap()
        .1
        .clone();
    again["version"] = json!("1900000000:0");
    assert_eq!(b.post("v1.3", "sender", &again).status, 200);
    assert_eq!(b.ids("/x-nmos/query/v1.3/senders")[0], senders[1]);
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/senders?paging.order=create")[0],
        senders[0]
    );

    // Versions: a v1.3 resource is seen at v1.2 without the newer keys.
    let node = &all[0].1;
    let r = b.get(&format!("/x-nmos/query/v1.2/nodes/{}", id(node)));
    assert_eq!(r.status, 200);
    assert_eq!(
        body(&r),
        view(
            ResourceType::Node,
            node,
            ApiVersion::V1_3,
            ApiVersion::V1_2,
            None
        )
        .unwrap()
    );
    assert_eq!(b.ids("/x-nmos/query/v1.0/nodes").len(), 1);
}

#[test]
fn an_older_registration_needs_a_downgrade() {
    let mut b = bench();
    let all = resources();
    let node12 = view(
        ResourceType::Node,
        &all[0].1,
        ApiVersion::V1_3,
        ApiVersion::V1_2,
        None,
    )
    .unwrap();
    let r = b.post("v1.2", "node", &node12);
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    // A v1.3 node, with attributes v1.2 does not have, is refused at v1.2.
    let n = id(&node12);
    assert_eq!(b.ids("/x-nmos/query/v1.2/nodes"), vec![n.clone()]);
    assert_eq!(b.ids("/x-nmos/query/v1.3/nodes"), Vec::<String>::new());
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/nodes?query.downgrade=v1.2"),
        vec![n.clone()]
    );
    assert_eq!(
        b.ids("/x-nmos/query/v1.3/nodes?query.downgrade=v1.0"),
        vec![n.clone()]
    );
    let r = b.get(&format!("/x-nmos/query/v1.3/nodes/{n}"));
    assert_eq!(
        (r.status, r.header("Location").map(str::to_string)),
        (409, Some(format!("/x-nmos/query/v1.2/nodes/{n}")))
    );
    let r = b.get(&format!(
        "/x-nmos/query/v1.3/nodes/{n}?query.downgrade=v1.2"
    ));
    assert_eq!((r.status, body(&r)), (200, node12));
    assert_eq!(
        b.get("/x-nmos/query/v1.3/nodes?query.downgrade=v2.0")
            .status,
        400
    );
}

#[test]
fn ancestry_walks_parents_and_children() {
    let mut b = bench();
    let all = register_all(&mut b);
    let source = all.iter().find(|(k, _)| *k == "source").unwrap().1.clone();
    // A chain: the engine's source, then c1 (its child), then c2.
    let mut prev = id(&source);
    let mut chain = vec![prev.clone()];
    for n in 1..=2u8 {
        let mut s = source.clone();
        let new = Uuid::new_v4([n; 16]).to_string();
        s["id"] = json!(new);
        s["parents"] = json!([prev]);
        assert_eq!(b.post("v1.3", "source", &s).status, 201);
        chain.push(new.clone());
        prev = new;
    }
    let q = |id: &str, kind: &str, more: &str| {
        format!(
            "/x-nmos/query/v1.3/sources?query.ancestry_id={id}&query.ancestry_type={kind}{more}"
        )
    };
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    assert_eq!(
        sorted(b.ids(&q(&chain[0], "children", ""))),
        sorted(chain[1..].to_vec())
    );
    assert_eq!(
        b.ids(&q(&chain[0], "children", "&query.ancestry_generations=1")),
        vec![chain[1].clone()]
    );
    assert_eq!(
        sorted(b.ids(&q(&chain[2], "parents", ""))),
        sorted(chain[..2].to_vec())
    );
    assert_eq!(b.ids(&q(&chain[0], "parents", "")), Vec::<String>::new());
    let r = b.get(&q(&chain[2], "parents", "&query.ancestry_generations=1"));
    assert_eq!(r.header("X-Ancestry-Generations"), Some("1"));
    assert_eq!(
        b.get(&q(&chain[2], "parents", "&query.ancestry_generations=1000"))
            .status,
        400
    );
    assert_eq!(
        b.get(&format!(
            "/x-nmos/query/v1.3/nodes?query.ancestry_id={}&query.ancestry_type=parents",
            chain[0]
        ))
        .status,
        501
    );
}

fn subscribe(b: &mut Bench, api: &str, request: &Value) -> HttpResponse {
    b.send(
        "POST",
        &format!("/x-nmos/query/{api}/subscriptions"),
        request,
    )
}

fn grain(b: &mut Bench, text: &str) -> Value {
    let g: Value = serde_json::from_str(text).unwrap();
    b.v.check("queryapi-subscriptions-websocket.json", &g);
    g
}

#[test]
fn subscriptions_are_made_listed_and_deleted() {
    let mut b = bench();
    let ask = json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {}});
    let r = subscribe(&mut b, "v1.3", &ask);
    assert_eq!(r.status, 201);
    let s = body(&r);
    b.v.check("queryapi-subscription-response.json", &s);
    let sid = id(&s);
    assert_eq!(
        s,
        json!({
            "id": sid, "max_update_rate_ms": 100, "persist": false, "secure": false,
            "resource_path": "/nodes", "params": {}, "authorization": false,
            "ws_href": format!("ws://{HOST}/x-nmos/query/v1.3/subscriptions/{sid}/ws"),
        })
    );
    assert_eq!(
        r.header("Location").unwrap(),
        format!("/x-nmos/query/v1.3/subscriptions/{sid}")
    );
    // The same request again: the same subscription, 200.
    let r = subscribe(&mut b, "v1.3", &ask);
    assert_eq!((r.status, id(&body(&r))), (200, sid.clone()));
    // Another version, another subscription, without the newer keys.
    let r = subscribe(&mut b, "v1.0", &ask);
    assert_eq!(r.status, 201);
    let old = body(&r);
    assert!(old.get("secure").is_none() && old.get("authorization").is_none());
    assert_ne!(id(&old), sid);

    let r = b.get("/x-nmos/query/v1.3/subscriptions");
    b.v.check("queryapi-subscriptions-response.json", &body(&r));
    assert_eq!(body(&r), json!([s]));
    assert_eq!(
        body(&b.get(&format!("/x-nmos/query/v1.3/subscriptions/{sid}"))),
        s
    );
    let r = b.get(&format!("/x-nmos/query/v1.2/subscriptions/{sid}"));
    assert_eq!(
        (r.status, r.header("Location").map(str::to_string)),
        (409, Some(format!("/x-nmos/query/v1.3/subscriptions/{sid}")))
    );

    // Refused requests.
    for bad in [
        json!({"persist": false, "resource_path": "/nodes", "params": {}}),
        json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/mixers", "params": {}}),
        json!({"max_update_rate_ms": -1, "persist": false, "resource_path": "/nodes", "params": {}}),
        json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {}, "secure": true}),
        json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {}, "authorization": true}),
        json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {"query.downgrade": "v2.0"}}),
        json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {"label": {"a": 1}}}),
    ] {
        assert_eq!(subscribe(&mut b, "v1.3", &bad).status, 400, "{bad}");
    }
    let unsupported = json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {"query.rql": "sort(id)"}});
    assert_eq!(subscribe(&mut b, "v1.3", &unsupported).status, 501);

    // A non-persistent subscription cannot be deleted; a persistent one can.
    assert_eq!(
        b.delete(&format!("/x-nmos/query/v1.3/subscriptions/{sid}"))
            .status,
        403
    );
    let mut keep = ask.clone();
    keep["persist"] = json!(true);
    let kid = id(&body(&subscribe(&mut b, "v1.3", &keep)));
    let (c, _) = b.r.connect(kid.parse().unwrap(), n(b.now)).unwrap();
    assert_eq!(
        b.delete(&format!("/x-nmos/query/v1.3/subscriptions/{kid}"))
            .status,
        204
    );
    assert_eq!(b.r.take_closed(), vec![c]);
    assert_eq!(b.r.take_closed(), vec![]);
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/subscriptions/{kid}"))
            .status,
        404
    );
    assert_eq!(
        b.delete(&format!("/x-nmos/query/v1.3/subscriptions/{kid}"))
            .status,
        404
    );
}

#[test]
fn a_connection_gets_the_state_then_the_changes() {
    let mut b = bench();
    let all = register_all(&mut b);
    let ask = json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/senders", "params": {}});
    let s = body(&subscribe(&mut b, "v1.3", &ask));
    let sid: Uuid = id(&s).parse().unwrap();
    let path = s["ws_href"]
        .as_str()
        .unwrap()
        .strip_prefix(&format!("ws://{HOST}"))
        .unwrap()
        .to_string();
    assert_eq!(b.r.websocket_target(&path), Some(sid));
    assert_eq!(b.r.websocket_target(&path.replace("v1.3", "v1.2")), None);
    assert_eq!(
        b.r.websocket_target("/x-nmos/query/v1.3/subscriptions"),
        None
    );

    // The first Grain: every sender, pre equal to post.
    let now = b.tick();
    let (c1, out) = b.r.connect(sid, now).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].connection, c1);
    let g = grain(&mut b, &out[0].text);
    assert_eq!(g["source_id"], json!(instance()));
    assert_eq!(g["flow_id"], json!(sid));
    assert_eq!(g["origin_timestamp"], json!(now.tai));
    assert_eq!(g["grain"]["topic"], json!("/senders/"));
    let data = g["grain"]["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    for d in data {
        assert_eq!(d["pre"], d["post"]);
        assert_eq!(d["path"], d["post"]["id"]);
    }
    assert!(b.r.poll(n(b.now)).is_empty());

    // A change to a sender; two more within the rate are merged.
    let sender = all.iter().find(|(k, _)| *k == "sender").unwrap().1.clone();
    let mut v2 = sender.clone();
    v2["version"] = json!("1900000000:0");
    v2["label"] = json!("two");
    assert_eq!(b.post("v1.3", "sender", &v2).status, 200);
    // A flow changing is not this subscription's business.
    let flow = all.iter().find(|(k, _)| *k == "flow").unwrap().1.clone();
    assert_eq!(b.post("v1.3", "flow", &flow).status, 200);
    let out = b.r.poll(n(b.now));
    assert_eq!(out.len(), 1);
    let g = grain(&mut b, &out[0].text);
    assert_eq!(
        g["grain"]["data"],
        json!([{"path": sender["id"], "pre": sender, "post": v2}])
    );
    let sent = b.now;

    let mut v3 = v2.clone();
    v3["label"] = json!("three");
    assert_eq!(b.post("v1.3", "sender", &v3).status, 200);
    let mut v4 = v3.clone();
    v4["label"] = json!("four");
    assert_eq!(b.post("v1.3", "sender", &v4).status, 200);
    let due = sent.checked_add(t(0, 100_000_000)).unwrap();
    assert_eq!(b.r.next_deadline(), Some(mono(due)));
    assert!(b.r.poll(n(due.checked_sub(t(0, 1)).unwrap())).is_empty());
    // A second connection: the first is brought up to date before the
    // second gets the state.
    let (c2, out) =
        b.r.connect(sid, n(due.checked_sub(t(0, 1)).unwrap()))
            .unwrap();
    assert_eq!(
        out.iter().map(|o| o.connection).collect::<Vec<_>>(),
        vec![c1, c2]
    );
    let g = grain(&mut b, &out[0].text);
    assert_eq!(
        g["grain"]["data"],
        json!([{"path": sender["id"], "pre": v2, "post": v4}])
    );
    let g = grain(&mut b, &out[1].text);
    assert_eq!(g["grain"]["data"].as_array().unwrap().len(), 2);

    // Removal (of the device: its senders go with it), to both connections.
    b.now = due.checked_add(t(1, 0)).unwrap();
    let device = id(&all[1].1);
    assert_eq!(
        b.delete(&format!(
            "/x-nmos/registration/v1.3/resource/devices/{device}"
        ))
        .status,
        204
    );
    let out = b.r.poll(n(b.now));
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].text, out[1].text);
    let g = grain(&mut b, &out[0].text);
    let data = g["grain"]["data"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert!(data
        .iter()
        .all(|d| d.get("post").is_none() && d["pre"]["id"] == d["path"]));

    // The subscription goes with its last connection.
    b.r.disconnect(c1);
    assert!(b.r.websocket_target(&path).is_some());
    b.r.disconnect(c2);
    assert_eq!(b.r.websocket_target(&path), None);
    assert!(b.r.connect(sid, n(b.now)).is_none());
}

#[test]
fn a_subscription_sees_changes_through_its_filter_and_version() {
    let mut b = bench();
    let all = register_all(&mut b);
    let receiver = all
        .iter()
        .find(|(k, v)| *k == "receiver" && v["subscription"]["active"] == json!(false))
        .unwrap()
        .1
        .clone();
    let ask = json!({"max_update_rate_ms": 0, "persist": true, "resource_path": "/receivers",
        "params": {"subscription.active": true}});
    let sid: Uuid = id(&body(&subscribe(&mut b, "v1.2", &ask))).parse().unwrap();
    let (_, out) = b.r.connect(sid, n(b.now)).unwrap();
    let g: Value = serde_json::from_str(&out[0].text).unwrap();
    assert_eq!(g["grain"]["data"].as_array().unwrap().len(), 1);

    let seen = |v: &Value| {
        view(
            ResourceType::Receiver,
            v,
            ApiVersion::V1_3,
            ApiVersion::V1_2,
            None,
        )
        .unwrap()
    };
    let events = |b: &mut Bench| -> Value {
        let out = b.r.poll(n(b.now));
        assert_eq!(out.len(), 1);
        serde_json::from_str::<Value>(&out[0].text).unwrap()["grain"]["data"].clone()
    };
    // It starts to match: an addition.
    let mut on = receiver.clone();
    on["subscription"]["active"] = json!(true);
    on["version"] = json!("1900000000:0");
    assert_eq!(b.post("v1.3", "receiver", &on).status, 200);
    assert_eq!(
        events(&mut b),
        json!([{"path": on["id"], "post": seen(&on)}])
    );
    // It still matches: a modification.
    let mut renamed = on.clone();
    renamed["label"] = json!("renamed");
    assert_eq!(b.post("v1.3", "receiver", &renamed).status, 200);
    assert_eq!(
        events(&mut b),
        json!([{"path": on["id"], "pre": seen(&on), "post": seen(&renamed)}])
    );
    // It stops matching: a removal.
    let mut off = renamed.clone();
    off["subscription"]["active"] = json!(false);
    assert_eq!(b.post("v1.3", "receiver", &off).status, 200);
    assert_eq!(
        events(&mut b),
        json!([{"path": on["id"], "pre": seen(&renamed)}])
    );
    // What it does not see makes no Grain.
    assert_eq!(b.post("v1.3", "receiver", &off).status, 200);
    assert!(b.r.poll(n(b.now)).is_empty());
}

#[test]
fn a_subscription_never_connected_is_dropped_after_a_while() {
    let mut b = bench();
    let ask = json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {}});
    let sid = id(&body(&subscribe(&mut b, "v1.3", &ask)));
    let made = b.now;
    let mut keep = ask.clone();
    keep["persist"] = json!(true);
    let kid = id(&body(&subscribe(&mut b, "v1.3", &keep)));
    b.r.poll(n(made.checked_add(t(60, 0)).unwrap()));
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/subscriptions/{sid}"))
            .status,
        200
    );
    b.now = made.checked_add(t(61, 0)).unwrap();
    b.r.poll(n(b.now));
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/subscriptions/{sid}"))
            .status,
        404
    );
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/subscriptions/{kid}"))
            .status,
        200
    );
}

#[test]
fn bounds_hold() {
    let mut config = Config::new(instance());
    config.max_resources = 2;
    config.max_subscriptions = 1;
    let mut b = bench();
    b.r = Registry::new(config).unwrap();
    let all = resources();
    assert_eq!(b.post("v1.3", "node", &all[0].1).status, 201);
    assert_eq!(b.post("v1.3", "device", &all[1].1).status, 201);
    assert_eq!(b.post("v1.3", "source", &all[2].1).status, 503);
    // An update of what is held still works.
    assert_eq!(b.post("v1.3", "device", &all[1].1).status, 200);
    let ask = |path: &str| json!({"max_update_rate_ms": 100, "persist": true, "resource_path": path, "params": {}});
    assert_eq!(subscribe(&mut b, "v1.3", &ask("/nodes")).status, 201);
    assert_eq!(subscribe(&mut b, "v1.3", &ask("/flows")).status, 503);
    let _ = ConnectionId(0);
}

// A page of another site cannot register, delete or subscribe: the request
// is refused before anything is done (see the guard module).
#[test]
#[allow(clippy::type_complexity)]
fn a_web_page_cannot_change_the_registry_without_being_let() {
    let evil = "http://evil.example";
    for cors in [
        Cors::default(),
        Cors::AnyRead(vec!["http://desk.example".into()]),
    ] {
        let mut config = Config::new(instance());
        config.cors = cors.clone();
        config.host_names = vec!["registry.example".into()];
        let mut b = bench();
        b.r = Registry::new(config).unwrap();
        let all = register_all(&mut b);
        let held = b.r.len();
        let node = id(&all[0].1);
        let registration = json!({"type": "node", "data": all[0].1}).to_string();
        let ask = json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/nodes", "params": {}}).to_string();
        let resource = "/x-nmos/registration/v1.3/resource";
        let one = format!("{resource}/nodes/{node}");
        let health = format!("/x-nmos/registration/v1.3/health/nodes/{node}");
        let subs = "/x-nmos/query/v1.3/subscriptions";
        let cases: Vec<(
            &str,
            &str,
            &str,
            Option<&str>,
            Option<&str>,
            Option<&str>,
            u16,
        )> = vec![
            (
                "POST",
                resource,
                &registration,
                Some(HOST),
                Some(evil),
                Some("text/plain"),
                403,
            ),
            (
                "POST",
                resource,
                &registration,
                Some(HOST),
                Some(evil),
                Some("application/json"),
                403,
            ),
            (
                "POST",
                subs,
                &ask,
                Some(HOST),
                Some(evil),
                Some("text/plain"),
                403,
            ),
            ("DELETE", &one, "", Some(HOST), Some(evil), None, 403),
            ("POST", &health, "", Some(HOST), Some("null"), None, 403),
            (
                "POST",
                resource,
                &registration,
                Some(HOST),
                None,
                Some("text/plain"),
                415,
            ),
            ("POST", resource, &registration, Some(HOST), None, None, 415),
            (
                "POST",
                subs,
                &ask,
                Some(HOST),
                None,
                Some("application/x-www-form-urlencoded"),
                415,
            ),
            // DNS rebinding: a name that is not ours; and no Host.
            ("DELETE", &one, "", Some("evil.example"), None, None, 403),
            (
                "GET",
                "/x-nmos/query/v1.3/nodes",
                "",
                Some("evil.example:80"),
                None,
                None,
                403,
            ),
            ("DELETE", &one, "", None, None, None, 400),
        ];
        for (method, path, text, host, origin, ct, want) in cases {
            let mut req = Request::new(method, path).with_body(text.as_bytes());
            req.host = host;
            req.origin = origin;
            req.content_type = ct;
            let now = b.tick();
            let r = b.r.handle(&req, now);
            assert_eq!(
                r.status, want,
                "{cors:?} {method} {path} {host:?} {origin:?} {ct:?}"
            );
            assert_eq!(r.header("Access-Control-Allow-Origin"), None);
        }
        assert_eq!(b.r.len(), held);
        assert_eq!(body(&b.get(subs)), json!([]));
        // Reads are answered; the page may read them only under AnyRead.
        let now = b.tick();
        let r = b.r.handle(
            &Request::new("GET", "/x-nmos/query/v1.3/nodes")
                .with_host("registry.example:8010")
                .with_origin(evil),
            now,
        );
        let want = matches!(cors, Cors::AnyRead(_)).then_some("*");
        assert_eq!(
            (r.status, r.header("Access-Control-Allow-Origin")),
            (200, want)
        );
        // Its preflight for a write is refused, or offers reads only.
        let r = b.r.handle(
            &Request::new("OPTIONS", resource)
                .with_host(HOST)
                .with_origin(evil),
            now,
        );
        match cors {
            Cors::AnyRead(_) => assert_eq!(
                (r.status, r.header("Access-Control-Allow-Methods")),
                (200, Some("OPTIONS"))
            ),
            _ => assert_eq!(r.status, 403),
        }
    }
    // A listed page may.
    let mut config = Config::new(instance());
    config.cors = Cors::Listed(vec!["http://desk.example".into()]);
    let mut b = bench();
    b.r = Registry::new(config).unwrap();
    let all = resources();
    let text = json!({"type": "node", "data": all[0].1}).to_string();
    let r = b.r.handle(
        &Request::new("POST", "/x-nmos/registration/v1.3/resource")
            .with_host(HOST)
            .with_origin("http://desk.example")
            .with_json(text.as_bytes()),
        n(b.now),
    );
    assert_eq!(
        (r.status, r.header("Access-Control-Allow-Origin")),
        (201, Some("http://desk.example"))
    );
    assert!(r
        .header("Access-Control-Expose-Headers")
        .unwrap()
        .contains("X-Paging-Since"));
}

/// A Source of the Device `device`, numbered.
fn numbered_source(template: &Value, n: u32) -> Value {
    let mut s = template.clone();
    s["id"] = json!(format!("5a5a5a5a-0000-4000-8000-{n:012x}"));
    s["label"] = json!(format!("source {n}"));
    s
}

#[test]
fn a_large_node_expires_in_time_for_the_others_to_be_heard() {
    // Removing a Node must not cost a pass over the store for each of its
    // resources: with 10,000 Sources that was seconds, during which the
    // heartbeats of live Nodes went unread.
    let mut b = bench();
    let all = resources();
    assert_eq!(b.post("v1.3", "node", &all[0].1).status, 201);
    assert_eq!(b.post("v1.3", "device", &all[1].1).status, 201);
    let template = &all[2].1;
    for n in 0..10_000 {
        let r = b.post("v1.3", "source", &numbered_source(template, n));
        assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    }
    assert_eq!(b.r.len(), 10_002);
    b.now = b.now.checked_add(t(13, 0)).unwrap();
    let started = std::time::Instant::now();
    let mut passes = 0;
    while !b.r.is_empty() {
        b.r.poll(n(b.now));
        passes += 1;
        assert!(passes < 100);
    }
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");
}

#[test]
fn a_step_of_the_wall_clock_removes_no_node_and_holds_no_grain() {
    let mut b = bench();
    let all = register_all(&mut b);
    let started = mono(b.now);
    // The wall clock is set an hour on; a second passes.
    let stepped = |ms: u64| {
        Now::new(
            b.now.checked_add(t(3600, 0)).unwrap(),
            started + Duration::from_millis(ms),
        )
    };
    assert!(b.r.collect(stepped(1000)).is_empty());
    assert_eq!(b.r.len(), all.len());
    // And set a day back: still nothing, and the Node still expires 12 s
    // of real time after its heartbeat.
    let back = |ms: u64| Now::new(t(1_799_913_600, 0), started + Duration::from_millis(ms));
    assert!(b.r.collect(back(11_000)).is_empty());
    let node: Uuid = id(&all[0].1).parse().unwrap();
    assert_eq!(
        b.r.heartbeat(ApiVersion::V1_3, node, back(11_000)),
        Ok(1_799_913_600)
    );
    assert!(b.r.collect(back(23_000)).is_empty());
    assert_eq!(b.r.collect(back(23_001)), vec![node]);
    assert!(b.r.is_empty());

    // A subscription's update rate is real time too.
    let mut b = bench();
    let all = register_all(&mut b);
    let ask = json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/nodes", "params": {}});
    let r = b.send("POST", "/x-nmos/query/v1.3/subscriptions", &ask);
    let sid: Uuid = body(&r)["id"].as_str().unwrap().parse().unwrap();
    let at = |tai: TaiTime, ms: u64| Now::new(tai, Duration::from_millis(ms));
    b.r.connect(sid, at(b.now, 0)).unwrap();
    let mut node = all[0].1.clone();
    let mut change = |b: &mut Bench, label: &str| {
        node["label"] = json!(label);
        let text = json!({"type": "node", "data": node}).to_string();
        let now = at(b.now, 10);
        let r = b.r.handle(
            &Request::new("POST", "/x-nmos/registration/v1.3/resource")
                .with_host(HOST)
                .with_json(text.as_bytes()),
            now,
        );
        assert_eq!(r.status, 200);
    };
    change(&mut b, "one");
    assert_eq!(b.r.poll(at(b.now, 20)).len(), 1);
    change(&mut b, "two");
    // The wall clock jumps an hour: the Grain still waits its 100 ms.
    let later = b.now.checked_add(t(3600, 0)).unwrap();
    assert!(b.r.poll(at(later, 119)).is_empty());
    assert_eq!(b.r.next_deadline(), Some(Duration::from_millis(120)));
    // And set back a day, it is still sent when the 100 ms have passed.
    assert_eq!(b.r.poll(at(t(1_799_913_600, 0), 120)).len(), 1);
}

#[test]
fn each_client_is_given_a_ws_href_at_the_address_it_used() {
    let mut b = bench();
    let ask = json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/nodes", "params": {}});
    let text = ask.to_string();
    let post = |b: &mut Bench, host: &str| {
        let now = b.tick();
        let r = b.r.handle(
            &Request::new("POST", "/x-nmos/query/v1.3/subscriptions")
                .with_host(host)
                .with_json(text.as_bytes()),
            now,
        );
        body(&r)
    };
    // The first asker names the registry by an address of its own choice
    // (any IP address passes the Host rule).
    let first = post(&mut b, "203.0.113.66:9");
    let sid = first["id"].as_str().unwrap().to_string();
    assert_eq!(
        first["ws_href"],
        json!(format!(
            "ws://203.0.113.66:9/x-nmos/query/v1.3/subscriptions/{sid}/ws"
        ))
    );
    // The same subscription, asked for by another client: its own address.
    let second = post(&mut b, HOST);
    assert_eq!(second["id"], first["id"]);
    let mine = json!(format!(
        "ws://{HOST}/x-nmos/query/v1.3/subscriptions/{sid}/ws"
    ));
    assert_eq!(second["ws_href"], mine);
    assert_eq!(
        body(&b.get("/x-nmos/query/v1.3/subscriptions"))[0]["ws_href"],
        mine
    );
    assert_eq!(
        body(&b.get(&format!("/x-nmos/query/v1.3/subscriptions/{sid}")))["ws_href"],
        mine
    );
}

#[test]
fn bytes_are_bounded() {
    let mut config = Config::new(instance());
    config.max_resource_bytes = 4096;
    config.max_bytes = 6000;
    config.max_pending_bytes = 3000;
    let mut b = bench();
    b.r = Registry::new(config).unwrap();
    let all = resources();
    let (node, device, source) = (&all[0].1, &all[1].1, &all[2].1);
    assert_eq!(b.post("v1.3", "node", node).status, 201);
    assert_eq!(b.post("v1.3", "device", device).status, 201);
    let held = b.r.bytes();
    assert_eq!(held, node.to_string().len() + device.to_string().len());

    // One resource too large: 413, and nothing kept.
    let mut big = source.clone();
    big["description"] = json!("x".repeat(4096));
    let r = b.post("v1.3", "source", &big);
    assert_eq!(r.status, 413);
    assert_eq!(b.r.bytes(), held);

    // A body the schema refuses is told so in a few lines, not megabytes.
    let mut bad = source.clone();
    bad["tags"] = json!({"x": (0..300).collect::<Vec<u32>>()});
    let r = b.post("v1.3", "source", &bad);
    assert_eq!(r.status, 400);
    assert!(r.body.len() < 4096, "{}", r.body.len());

    // The store as a whole: full is 503; an update is counted by its
    // difference; a removal gives the bytes back.
    let mut n = 0;
    loop {
        let r = b.post("v1.3", "source", &numbered_source(source, n));
        if r.status != 201 {
            assert_eq!(r.status, 503);
            break;
        }
        n += 1;
        assert!(n < 100);
    }
    assert!(n >= 1 && b.r.bytes() <= 6000);
    let before = b.r.bytes();
    let mut longer = node.clone();
    longer["description"] = json!("a longer description");
    longer["version"] = json!("1900000000:0");
    assert_eq!(b.post("v1.3", "node", &longer).status, 200);
    assert_eq!(
        b.r.bytes(),
        before - node.to_string().len() + longer.to_string().len()
    );
    let path = format!("/x-nmos/registration/v1.3/resource/nodes/{}", id(node));
    assert_eq!(b.delete(&path).status, 204);
    assert_eq!((b.r.bytes(), b.r.len()), (0, 0));

    // A subscription with too many parameters is refused.
    let params: serde_json::Map<String, Value> = (0..17)
        .map(|i| (format!("tags.k{i}"), json!("v")))
        .collect();
    let ask = json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/nodes", "params": params});
    assert_eq!(
        b.send("POST", "/x-nmos/query/v1.3/subscriptions", &ask)
            .status,
        400
    );
}

#[test]
fn a_subscription_that_cannot_keep_up_is_closed_not_fed_for_ever() {
    let mut config = Config::new(instance());
    config.max_pending_bytes = 3000;
    let mut b = bench();
    b.r = Registry::new(config).unwrap();
    let all = resources();
    assert_eq!(b.post("v1.3", "node", &all[0].1).status, 201);
    assert_eq!(b.post("v1.3", "device", &all[1].1).status, 201);
    // A slow subscription: one Grain a minute.
    let ask = json!({"max_update_rate_ms": 60000, "persist": false, "resource_path": "/sources", "params": {}});
    let r = b.send("POST", "/x-nmos/query/v1.3/subscriptions", &ask);
    let sid: Uuid = body(&r)["id"].as_str().unwrap().parse().unwrap();
    let (c, _) = b.r.connect(sid, n(b.now)).unwrap();
    // The first change goes at once; the rest wait, and pile up.
    assert_eq!(
        b.post("v1.3", "source", &numbered_source(&all[2].1, 0))
            .status,
        201
    );
    assert_eq!(b.r.poll(n(b.now)).len(), 1);
    assert!(b.r.take_closed().is_empty());
    for i in 1..40 {
        assert_eq!(
            b.post("v1.3", "source", &numbered_source(&all[2].1, i))
                .status,
            201
        );
    }
    // Past the bound the connection is closed and, not being persistent,
    // the subscription goes with it.
    assert_eq!(b.r.take_closed(), vec![c]);
    assert!(b.r.poll(n(b.now)).is_empty());
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/subscriptions/{sid}"))
            .status,
        404
    );
}

#[test]
fn one_poll_removes_only_so_much() {
    let mut config = Config::new(instance());
    config.max_removed_per_poll = 10;
    let mut b = bench();
    b.r = Registry::new(config).unwrap();
    // Three Nodes of 9 resources each.
    let all = resources();
    for k in 0..3u32 {
        let mut node = all[0].1.clone();
        node["id"] = json!(format!("6b6b6b6b-0000-4000-8000-00000000000{k}"));
        assert_eq!(b.post("v1.3", "node", &node).status, 201);
        let mut device = all[1].1.clone();
        device["id"] = json!(format!("6b6b6b6b-0000-4000-8000-00000000001{k}"));
        device["node_id"] = node["id"].clone();
        device["senders"] = json!([]);
        device["receivers"] = json!([]);
        assert_eq!(b.post("v1.3", "device", &device).status, 201);
        for i in 0..7 {
            let mut s = numbered_source(&all[2].1, k * 100 + i);
            s["device_id"] = device["id"].clone();
            assert_eq!(b.post("v1.3", "source", &s).status, 201);
        }
    }
    assert_eq!(b.r.len(), 27);
    let late = n(b.now.checked_add(t(13, 0)).unwrap());
    // Two whole Nodes (the second passes the bound and is finished), and
    // the third is due at once.
    assert_eq!(b.r.collect(late).len(), 2);
    assert_eq!(b.r.len(), 9);
    assert!(b.r.next_deadline().unwrap() <= late.mono);
    assert_eq!(b.r.collect(late).len(), 1);
    assert!(b.r.is_empty());
}

#[test]
fn links_and_pages_cannot_be_bent_by_the_query() {
    let mut b = bench();
    register_all(&mut b);
    // A key and a value with characters that would end the URL or the
    // header are written back encoded.
    let r = b.get("/x-nmos/query/v1.3/nodes?la%3Ebel%22=a%3E%2C%20%3Cb&paging.limit=1");
    assert_eq!(r.status, 200);
    let link = r.header("Link").unwrap();
    assert!(link.contains("la%3Ebel%22=a%3E%2C%20%3Cb"), "{link}");
    for part in link.split(", ") {
        let (url, rel) = part.split_once(">; rel=").unwrap();
        assert!(
            url.starts_with('<') && !url[1..].contains(['<', '>', '"', ' ']),
            "{part}"
        );
        assert!(["\"next\"", "\"prev\"", "\"first\"", "\"last\""].contains(&rel));
    }

    // An `until` that is yet to come is answered as the end of what is
    // held, so that the next page starts there and skips nothing.
    let newest = body(&b.get("/x-nmos/query/v1.3/senders?paging.limit=1"));
    let r = b.get("/x-nmos/query/v1.3/senders?paging.until=9999999999:0");
    let until: TaiTime = r.header("X-Paging-Until").unwrap().parse().unwrap();
    assert!(until < t(9_999_999_999, 0));
    assert_eq!(body(&r)[0], newest[0]);
}

#[test]
fn an_unused_subscription_has_a_deadline() {
    let mut b = bench();
    let ask = json!({"max_update_rate_ms": 100, "persist": false, "resource_path": "/nodes", "params": {}});
    assert_eq!(
        b.send("POST", "/x-nmos/query/v1.3/subscriptions", &ask)
            .status,
        201
    );
    let made = mono(b.now);
    assert_eq!(
        b.r.next_deadline(),
        Some(made + Duration::from_secs(60) + Duration::from_nanos(1))
    );
}

#[test]
fn a_query_path_is_bounded_and_costs_its_depth_not_its_text() {
    let mut b = bench();
    register_all(&mut b);
    let sub = |key: String, value: String| {
        json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/sources",
            "params": {key: value}})
    };
    // 240 KB of dots in one key: read again for every resource it was
    // 38.6 s at 20,000 Sources. Refused when it is read.
    for key in ["a.".repeat(120_000), "a".repeat(257), "a.".repeat(16) + "a"] {
        let r = b.send(
            "POST",
            "/x-nmos/query/v1.3/subscriptions",
            &sub(key, "x".into()),
        );
        assert_eq!(r.status, 400, "{}", String::from_utf8_lossy(&r.body));
        assert!(r.body.len() < 1024);
    }
    let r = b.send(
        "POST",
        "/x-nmos/query/v1.3/subscriptions",
        &sub("label".into(), "x".repeat(2049)),
    );
    assert_eq!(r.status, 400);
    // The longest that may be asked is taken.
    let deepest = "a.".repeat(15) + "a";
    let r = b.send(
        "POST",
        "/x-nmos/query/v1.3/subscriptions",
        &sub(deepest.clone(), "x".into()),
    );
    assert_eq!(r.status, 201);
    // The same bounds on a query, and on the paths inside RQL.
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/sources?{deepest}=x"))
            .status,
        200
    );
    assert_eq!(
        b.get(&format!("/x-nmos/query/v1.3/sources?{deepest}.a=x"))
            .status,
        400
    );
    assert_eq!(
        b.get(&format!(
            "/x-nmos/query/v1.3/sources?query.rql=eq({deepest}.a,x)"
        ))
        .status,
        400
    );
    assert_eq!(
        b.get(&format!(
            "/x-nmos/query/v1.3/sources?query.rql=in({},(x))",
            "a".repeat(257)
        ))
        .status,
        400
    );
}

#[test]
fn a_large_store_with_every_subscription_stays_quick() {
    // The cost of a change must not grow with the store times the
    // subscriptions' text, nor a removal with the square of what waits.
    // 5,000 Sources, and 60 subscriptions with the longest filters there
    // may be, each with a connection. The times are generous (a debug
    // build on a busy machine); before the fixes they were tens of
    // seconds.
    let mut b = bench();
    let all = resources();
    assert_eq!(b.post("v1.3", "node", &all[0].1).status, 201);
    assert_eq!(b.post("v1.3", "device", &all[1].1).status, 201);
    for i in 0..60 {
        let mut params = serde_json::Map::new();
        for k in 0..15 {
            params.insert(
                format!("{}{i}x{k}", "t.".repeat(15)),
                json!("v".repeat(100)),
            );
        }
        params.insert("format".into(), json!("urn:x-nmos:format:audio"));
        let ask = json!({"max_update_rate_ms": 60000, "persist": true,
            "resource_path": "/sources", "params": params});
        let r = b.send("POST", "/x-nmos/query/v1.3/subscriptions", &ask);
        assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
        // A second kind of subscriber: every Source, by nothing.
        let ask = json!({"max_update_rate_ms": 60000 + i, "persist": true,
            "resource_path": "/sources", "params": {}});
        let r = b.send("POST", "/x-nmos/query/v1.3/subscriptions", &ask);
        let sid: Uuid = body(&r)["id"].as_str().unwrap().parse().unwrap();
        b.r.connect(sid, n(b.now)).unwrap();
    }
    let started = std::time::Instant::now();
    for i in 0..5_000 {
        assert_eq!(
            b.post("v1.3", "source", &numbered_source(&all[2].1, i))
                .status,
            201
        );
    }
    let registered = started.elapsed();
    assert!(
        registered < Duration::from_secs(60),
        "registering took {registered:?}"
    );
    // The Node goes, and all 5,000 with it, each a change for every
    // subscriber that is connected.
    let started = std::time::Instant::now();
    let gone = b.delete(&format!(
        "/x-nmos/registration/v1.3/resource/nodes/{}",
        id(&all[0].1)
    ));
    assert_eq!(gone.status, 204);
    let removed = started.elapsed();
    assert!(
        removed < Duration::from_secs(20),
        "removing took {removed:?}"
    );
    assert_eq!(b.ids("/x-nmos/query/v1.3/sources").len(), 0);
}

#[test]
fn a_system_api_is_served_beside_the_registry_only_when_given() {
    use anyway_control_nmos::is09::{Global, GLOBAL_PATH};
    let mut b = bench();
    let get = |b: &mut Bench, path: &str| {
        let at = n(b.now);
        b.r.handle(&Request::new("GET", path).with_host(HOST), at)
    };
    assert_eq!(get(&mut b, GLOBAL_PATH).status, 404);
    let example = support::example(support::IS09, "global-get-200.json");
    let mut config = Config::new(instance());
    config.system = Some(Global::from_json(example.to_string().as_bytes()).unwrap());
    b.r = Registry::new(config).unwrap();
    assert_eq!(body(&get(&mut b, GLOBAL_PATH)), example);
    assert_eq!(
        body(&get(&mut b, "/x-nmos/")),
        json!(["query/", "registration/", "system/"])
    );
    assert_eq!(
        body(&get(&mut b, "/x-nmos/system/v1.0/")),
        json!(["global/"])
    );
}
