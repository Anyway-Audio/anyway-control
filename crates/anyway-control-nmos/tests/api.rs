// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The request handler: paths, methods, CORS, and the Connection API's
//! answers checked against the AMWA schemas.

mod support;

use std::net::IpAddr;

use anyway_control_nmos::api::{
    Api, Applied, Cors, Face, HttpResponse, NodeResources, Request, TransportFileAnswer,
};
use anyway_control_nmos::is04::Registration;
use anyway_control_nmos::is05::{
    Connection, Constraints, FecMode, NmosError, ReceiverAuto, ReceiverLeg, ReceiverStaged,
    SenderAuto, SenderStaged, TransportFile,
};
use anyway_control_nmos::{TaiTime, Uuid};
use serde_json::{json, Value};
use support::{engine, t, Validator, IS04, IS05};

const NOW: TaiTime = match TaiTime::new(1_800_000_000, 0) {
    Some(t) => t,
    None => panic!(),
};

fn later(at: TaiTime) -> TaiTime {
    at.checked_add(TaiTime::new(0, 1_000_000).unwrap()).unwrap()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// A face that resolves `auto`, reads a toy transport file (one
/// `c=IN IP4 <group>` line per path, an optional `a=source-filter` source
/// after it), and can be told to refuse.
#[derive(Default)]
struct TestFace {
    refuse: Option<NmosError>,
    refuse_activation: Option<NmosError>,
    activated: Vec<(Uuid, TaiTime)>,
    sdp_for: Option<Uuid>,
    files_read: usize,
}

impl Face for TestFace {
    fn check_receiver(&mut self, _: Uuid, staged: &ReceiverStaged) -> Result<(), NmosError> {
        // The face's own rule: no group in 224.0.0.0/24.
        for leg in &staged.transport_params {
            if let Some(Some(IpAddr::V4(g))) = leg.multicast_ip {
                if g.octets()[..3] == [224, 0, 0] {
                    return Err(NmosError::bad_request("224.0.0.0/24 is not allowed"));
                }
            }
        }
        self.refuse.clone().map_or(Ok(()), Err)
    }

    fn read_transport_file(
        &mut self,
        _: Uuid,
        file: &TransportFile,
    ) -> Result<Vec<ReceiverLeg>, NmosError> {
        self.files_read += 1;
        let data = file.data.as_deref().unwrap_or("");
        let mut legs: Vec<Value> = Vec::new();
        for line in data.lines() {
            if let Some(g) = line.strip_prefix("c=IN IP4 ") {
                legs.push(
                    json!({"multicast_ip": g.split('/').next().unwrap(), "destination_port": 5004}),
                );
            } else if let Some(src) = line.strip_prefix("a=source-filter: incl IN IP4 ") {
                let src = src.split(' ').nth(1).unwrap();
                legs.last_mut()
                    .ok_or_else(|| NmosError::bad_request("no c= line"))?["source_ip"] = json!(src);
            }
        }
        if legs.is_empty() {
            return Err(NmosError::bad_request(
                "the transport file has no media path",
            ));
        }
        serde_json::from_value(Value::Array(legs))
            .map_err(|e| NmosError::bad_request(e.to_string()))
    }

    fn activate_sender(
        &mut self,
        id: Uuid,
        params: &SenderStaged,
        at: TaiTime,
    ) -> Result<Applied<SenderStaged>, NmosError> {
        if let Some(e) = self.refuse_activation.clone() {
            return Err(e);
        }
        self.activated.push((id, at));
        let auto = SenderAuto {
            source_ip: ip("192.0.2.10"),
            destination_ip: ip("239.69.0.1"),
        };
        let legs = params
            .transport_params
            .iter()
            .map(|l| l.resolve(&auto).unwrap())
            .collect();
        // It takes effect a millisecond after it was due.
        Ok(Applied {
            params: SenderStaged {
                transport_params: legs,
                ..params.clone()
            },
            at: later(at),
        })
    }

    fn activate_receiver(
        &mut self,
        id: Uuid,
        params: &ReceiverStaged,
        at: TaiTime,
    ) -> Result<Applied<ReceiverStaged>, NmosError> {
        if let Some(e) = self.refuse_activation.clone() {
            return Err(e);
        }
        self.activated.push((id, at));
        let auto = ReceiverAuto {
            interface_ip: ip("192.0.2.10"),
            fec_mode: FecMode::OneD,
        };
        let legs = params
            .transport_params
            .iter()
            .map(|l| l.resolve(&auto).unwrap())
            .collect();
        // It takes effect a millisecond after it was due.
        Ok(Applied {
            params: ReceiverStaged {
                transport_params: legs,
                ..params.clone()
            },
            at: later(at),
        })
    }

    fn sender_transport_file(&self, id: Uuid) -> Option<TransportFileAnswer> {
        (self.sdp_for == Some(id)).then(|| TransportFileAnswer::Sdp(b"v=0\r\n".to_vec()))
    }
}

struct Fixture {
    api: Api,
    face: TestFace,
    sender: Uuid,
    receiver: Uuid,
    node: Uuid,
}

fn fixture(cors: Cors) -> Fixture {
    let e = engine();
    let sender = e.senders[0].core.id;
    // The second: not subscribed yet (the first is, in the engine).
    let receiver = e.receivers[1].core.id;
    let node = e.node.core.id;
    let res = NodeResources {
        node: e.node,
        devices: vec![e.device],
        sources: e.sources,
        flows: e.flows,
        senders: e.senders.clone(),
        receivers: e.receivers.clone(),
    };
    let mut api = Api::new(res, cors);
    for s in &e.senders {
        let staged: SenderStaged = serde_json::from_value(json!({
            "receiver_id": null, "master_enable": false,
            "transport_params": [{"source_ip": "auto", "destination_ip": "auto", "source_port": "auto", "destination_port": "auto", "rtp_enabled": true}]
        }))
        .unwrap();
        let c = Connection::new(
            staged.clone(),
            Constraints::rtp_sender(&[&[ip("192.0.2.10")]]),
        )
        .unwrap();
        api.add_sender(s.core.id, c, staged).unwrap();
    }
    for r in &e.receivers {
        let staged: ReceiverStaged = serde_json::from_value(json!({
            "sender_id": null, "master_enable": false,
            "transport_file": {"data": null, "type": null},
            "transport_params": [
                {"source_ip": null, "multicast_ip": null, "interface_ip": "auto", "destination_port": 5004, "rtp_enabled": true},
                {"source_ip": null, "multicast_ip": null, "interface_ip": "auto", "destination_port": 5004, "rtp_enabled": true}
            ]
        }))
        .unwrap();
        let c = Connection::new(
            staged.clone(),
            Constraints::rtp_receiver(&[&[ip("192.0.2.10")], &[ip("192.0.2.10")]]),
        )
        .unwrap();
        api.add_receiver(r.core.id, c, staged).unwrap();
    }
    Fixture {
        api,
        face: TestFace {
            sdp_for: Some(sender),
            ..TestFace::default()
        },
        sender,
        receiver,
        node,
    }
}

#[test]
fn only_a_unicast_sender_names_its_receiver_in_is04() {
    let given = "8d1d7b7c-0b3c-4d63-9f2c-6f9d5a0e1b11";
    let base = "/x-nmos/connection/v1.1/single/senders";
    for (to, on, named) in [
        ("239.69.1.1", true, false),
        ("192.0.2.50", true, true),
        ("192.0.2.50", false, false),
    ] {
        let mut f = fixture(Cors::default());
        let body = json!({"receiver_id": given, "master_enable": on,
            "activation": {"mode": "activate_immediate"},
            "transport_params": [{"destination_ip": to}]})
        .to_string();
        let path = format!("{base}/{}/staged", f.sender);
        let req = Request::new("PATCH", &path)
            .with_host("192.0.2.10")
            .with_json(body.as_bytes());
        let r = f.api.handle(&req, NOW, &mut f.face);
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let want = named.then(|| given.parse().unwrap());
        let is04 = |s: &anyway_control_nmos::is04::Sender| s.subscription.receiver_id;
        let served = f
            .api
            .resources()
            .senders
            .iter()
            .find(|s| s.core.id == f.sender);
        assert_eq!(is04(served.unwrap()), want, "{to} {on}: served");
        // What is registered again says the same, and /active what was given.
        for r in f.api.take_changed() {
            if let Registration::Sender(s) = r {
                assert_eq!(is04(&s), want, "{to} {on}: registered");
            }
        }
        let active = f.req("GET", &format!("{base}/{}/active", f.sender));
        let active: Value = serde_json::from_slice(&active.body).unwrap();
        assert_eq!(active["receiver_id"], given);
        // Set from elsewhere: the same rule.
        let params = f.api.sender_active(f.sender).unwrap().params.clone();
        f.api.set_sender_active(f.sender, params, NOW);
        let served = f
            .api
            .resources()
            .senders
            .iter()
            .find(|s| s.core.id == f.sender);
        assert_eq!(is04(served.unwrap()), want, "{to} {on}: from elsewhere");
    }
}

impl Fixture {
    fn req(&mut self, method: &str, path: &str) -> HttpResponse {
        self.api.handle(
            &Request::new(method, path).with_host("192.0.2.10"),
            NOW,
            &mut self.face,
        )
    }

    fn body(&mut self, method: &str, path: &str, body: Value) -> HttpResponse {
        let b = body.to_string();
        self.api.handle(
            &Request::new(method, path)
                .with_host("192.0.2.10")
                .with_json(b.as_bytes()),
            NOW,
            &mut self.face,
        )
    }
}

fn json_of(r: &HttpResponse) -> Value {
    assert_eq!(r.header("Content-Type"), Some("application/json"), "{r:?}");
    serde_json::from_slice(&r.body).unwrap()
}

fn error_checked(v: &mut Validator, r: &HttpResponse, status: u16) {
    assert_eq!(r.status, status, "{}", String::from_utf8_lossy(&r.body));
    let body = json_of(r);
    v.check("error.json", &body);
    assert_eq!(body["code"], json!(status));
}

#[test]
fn paths_answer_with_and_without_a_trailing_slash() {
    let mut f = fixture(Cors::default());
    for (path, want) in [
        ("/", json!(["x-nmos/"])),
        ("/x-nmos", json!(["connection/", "node/"])),
        ("/x-nmos/node", json!(["v1.3/"])),
        (
            "/x-nmos/node/v1.3",
            json!([
                "self/",
                "sources/",
                "flows/",
                "devices/",
                "senders/",
                "receivers/"
            ]),
        ),
        ("/x-nmos/connection", json!(["v1.1/", "v1.2/"])),
        ("/x-nmos/connection/v1.1", json!(["bulk/", "single/"])),
        (
            "/x-nmos/connection/v1.2/single",
            json!(["senders/", "receivers/"]),
        ),
        (
            "/x-nmos/connection/v1.2/bulk",
            json!(["senders/", "receivers/"]),
        ),
    ] {
        for p in [path.to_string(), format!("{}/", path.trim_end_matches('/'))] {
            let r = f.req("GET", &p);
            assert_eq!(r.status, 200, "{p}");
            assert_eq!(json_of(&r), want, "{p}");
        }
    }
    // The query string is ignored; HEAD has the GET body's length only.
    let r = f.req("GET", "/x-nmos/node/v1.3/self?foo=bar");
    assert_eq!(json_of(&r)["id"], json!(f.node));
    let get = f.req("GET", "/x-nmos/node/v1.3/self");
    let head = f.req("HEAD", "/x-nmos/node/v1.3/self");
    assert_eq!(
        (head.status, head.body.len(), head.send_body),
        (200, get.body.len(), false)
    );
    assert!(get.send_body);

    let mut v = Validator::new(IS04);
    for p in [
        "/x-nmos/node/v1.2/self",
        "/x-nmos/node/v1.3/nothing",
        "/x-nmos/node/v1.3//self",
        "/x-nmos/connection/v1.0/single",
        "/x-nmos/query/v1.3",
        "/other",
    ] {
        error_checked(&mut v, &f.req("GET", p), 404);
    }
}

#[test]
fn node_api_serves_each_resource_as_the_schemas_ask() {
    let mut f = fixture(Cors::default());
    let mut v = Validator::new(IS04);
    v.check(
        "nodeapi-base.json",
        &json_of(&f.req("GET", "/x-nmos/node/v1.3/")),
    );
    v.check(
        "node.json",
        &json_of(&f.req("GET", "/x-nmos/node/v1.3/self")),
    );
    for (plural, many, one) in [
        ("devices", "devices.json", "device.json"),
        ("sources", "sources.json", "source.json"),
        ("flows", "flows.json", "flow.json"),
        ("senders", "senders.json", "sender.json"),
        ("receivers", "receivers.json", "receiver.json"),
    ] {
        let all = json_of(&f.req("GET", &format!("/x-nmos/node/v1.3/{plural}/")));
        v.check(many, &all);
        let arr = all.as_array().unwrap();
        assert!(!arr.is_empty());
        for item in arr {
            let id = item["id"].as_str().unwrap();
            let r = f.req("GET", &format!("/x-nmos/node/v1.3/{plural}/{id}"));
            assert_eq!(json_of(&r), *item);
            v.check(one, item);
        }
        let unknown = Uuid::new_v4([7; 16]);
        error_checked(
            &mut v,
            &f.req("GET", &format!("/x-nmos/node/v1.3/{plural}/{unknown}")),
            404,
        );
        error_checked(
            &mut v,
            &f.req("GET", &format!("/x-nmos/node/v1.3/{plural}/not-a-uuid")),
            404,
        );
    }
}

#[test]
fn methods_a_path_does_not_have_answer_405_with_allow() {
    let mut f = fixture(Cors::default());
    let mut v = Validator::new(IS04);
    let r = f.req("POST", "/x-nmos/node/v1.3/self");
    error_checked(&mut v, &r, 405);
    assert_eq!(r.header("Allow"), Some("GET, HEAD, OPTIONS"));
    let r = f.req("get", "/x-nmos/node/v1.3/self");
    assert_eq!(r.status, 405);
    let s = f.sender;
    let r = f.req("GET", "/x-nmos/connection/v1.1/bulk/senders");
    error_checked(&mut v, &r, 405);
    assert_eq!(r.header("Allow"), Some("POST, OPTIONS"));
    let r = f.req(
        "PATCH",
        &format!("/x-nmos/connection/v1.1/single/senders/{s}/active"),
    );
    assert_eq!(r.status, 405);
    let r = f.req(
        "DELETE",
        &format!("/x-nmos/connection/v1.1/single/senders/{s}/staged"),
    );
    assert_eq!(r.header("Allow"), Some("GET, HEAD, PATCH, OPTIONS"));

    // The deprecated IS-04 /target: 501, as v1.3 allows.
    let rid = f.receiver;
    error_checked(
        &mut v,
        &f.req("PUT", &format!("/x-nmos/node/v1.3/receivers/{rid}/target")),
        501,
    );
    assert_eq!(
        f.req("GET", &format!("/x-nmos/node/v1.3/receivers/{rid}/target"))
            .status,
        405
    );
    assert_eq!(
        f.req(
            "OPTIONS",
            &format!("/x-nmos/node/v1.3/receivers/{rid}/target")
        )
        .status,
        200
    );
    let unknown = Uuid::new_v4([7; 16]);
    assert_eq!(
        f.req(
            "PUT",
            &format!("/x-nmos/node/v1.3/receivers/{unknown}/target")
        )
        .status,
        404
    );
}

#[test]
fn cors_only_for_listed_origins() {
    let page = "http://192.0.2.50:8080";
    let other = "http://198.51.100.7";
    let mut v = Validator::new(IS04);
    let mut f = fixture(Cors::Listed(vec![page.into()]));
    let r = f.api.handle(
        &Request::new("GET", "/x-nmos/node/v1.3/self").with_origin(page),
        NOW,
        &mut f.face,
    );
    assert_eq!(r.header("Access-Control-Allow-Origin"), Some(page));
    assert_eq!(r.header("Vary"), Some("Origin"));
    let r = f.api.handle(
        &Request::new("GET", "/x-nmos/node/v1.3/self").with_origin(other),
        NOW,
        &mut f.face,
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.header("Access-Control-Allow-Origin"), None);
    // Errors carry it too, for a listed origin.
    let r = f.api.handle(
        &Request::new("GET", "/nothing").with_origin(page),
        NOW,
        &mut f.face,
    );
    assert_eq!(
        (r.status, r.header("Access-Control-Allow-Origin")),
        (404, Some(page))
    );

    // Preflights.
    let s = f.sender;
    let staged = format!("/x-nmos/connection/v1.2/single/senders/{s}/staged");
    let mut pre = Request::new("OPTIONS", &staged).with_origin(page);
    pre.request_headers = Some("content-type");
    let r = f.api.handle(&pre, NOW, &mut f.face);
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("Access-Control-Allow-Methods"),
        Some("GET, HEAD, PATCH, OPTIONS")
    );
    // A fixed list: what the request asked for is not echoed.
    assert_eq!(
        r.header("Access-Control-Allow-Headers"),
        Some("Content-Type, Accept")
    );
    assert_eq!(r.header("Access-Control-Allow-Origin"), Some(page));
    let r = f.api.handle(
        &Request::new("OPTIONS", &staged).with_origin(other),
        NOW,
        &mut f.face,
    );
    error_checked(&mut v, &r, 403);
    assert_eq!(r.header("Access-Control-Allow-Origin"), None);
    let r = f.req("OPTIONS", &staged);
    assert_eq!(
        (r.status, r.header("Allow")),
        (200, Some("GET, HEAD, PATCH, OPTIONS"))
    );

    // The default lists none; Any is the opt-in.
    let mut f = fixture(Cors::default());
    let r = f.api.handle(
        &Request::new("GET", "/").with_origin(page),
        NOW,
        &mut f.face,
    );
    assert_eq!(r.header("Access-Control-Allow-Origin"), None);
    f.api.set_cors(Cors::Any);
    let r = f.api.handle(
        &Request::new("GET", "/").with_origin(page),
        NOW,
        &mut f.face,
    );
    assert_eq!(r.header("Access-Control-Allow-Origin"), Some("*"));
}

#[test]
fn connection_api_reads_meet_the_schemas_at_both_versions() {
    let mut f = fixture(Cors::default());
    let (s, rid) = (f.sender, f.receiver);
    for set in IS05 {
        let ver = if set == IS05[0] { "v1.1" } else { "v1.2" };
        let mut v = Validator::new(set);
        let base = format!("/x-nmos/connection/{ver}/single");
        v.check(
            "connectionapi-base.json",
            &json_of(&f.req("GET", &format!("/x-nmos/connection/{ver}/"))),
        );
        v.check("connectionapi-single.json", &json_of(&f.req("GET", &base)));
        v.check(
            "connectionapi-bulk.json",
            &json_of(&f.req("GET", &format!("/x-nmos/connection/{ver}/bulk"))),
        );
        let senders = json_of(&f.req("GET", &format!("{base}/senders")));
        v.check("sender-receiver-base.json", &senders);
        v.check(
            "sender-receiver-base.json",
            &json_of(&f.req("GET", &format!("{base}/receivers/"))),
        );
        assert!(senders
            .as_array()
            .unwrap()
            .contains(&json!(format!("{s}/"))));
        v.check(
            "connectionapi-receiver.json",
            &json_of(&f.req("GET", &format!("{base}/receivers/{rid}"))),
        );
        let sb = json_of(&f.req("GET", &format!("{base}/senders/{s}/")));
        v.check("connectionapi-sender.json", &sb);
        assert_eq!(
            sb,
            json!([
                "constraints/",
                "staged/",
                "active/",
                "transportfile/",
                "transporttype/"
            ])
        );
        for (kind, id) in [("senders", s), ("receivers", rid)] {
            let one = &kind[..kind.len() - 1];
            v.check(
                "constraints-schema.json",
                &json_of(&f.req("GET", &format!("{base}/{kind}/{id}/constraints"))),
            );
            v.check(
                &format!("{one}-response-schema.json"),
                &json_of(&f.req("GET", &format!("{base}/{kind}/{id}/staged"))),
            );
            v.check(
                &format!("{one}-response-schema.json"),
                &json_of(&f.req("GET", &format!("{base}/{kind}/{id}/active"))),
            );
            let tt = json_of(&f.req("GET", &format!("{base}/{kind}/{id}/transporttype")));
            v.check("transporttype-response-schema.json", &tt);
            assert_eq!(tt, json!("urn:x-nmos:transport:rtp"));
        }
        // Receivers have no /transportfile.
        error_checked(
            &mut v,
            &f.req("GET", &format!("{base}/receivers/{rid}/transportfile")),
            404,
        );
        let unknown = Uuid::new_v4([7; 16]);
        error_checked(
            &mut v,
            &f.req("GET", &format!("{base}/senders/{unknown}/staged")),
            404,
        );
        // A receiver ID under /senders is not a Sender.
        error_checked(
            &mut v,
            &f.req("GET", &format!("{base}/senders/{rid}/staged")),
            404,
        );
    }
}

#[test]
fn transport_files_are_served_or_redirected() {
    let mut f = fixture(Cors::default());
    let s = f.sender;
    let r = f.req(
        "GET",
        &format!("/x-nmos/connection/v1.2/single/senders/{s}/transportfile"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.header("Content-Type"), Some("application/sdp"));
    assert_eq!(r.header("Cache-Control"), Some("no-cache"));
    assert_eq!(r.body, b"v=0\r\n");
    f.face.sdp_for = None;
    assert_eq!(
        f.req(
            "GET",
            &format!("/x-nmos/connection/v1.2/single/senders/{s}/transportfile")
        )
        .status,
        404
    );

    struct Redirecting;
    impl Face for Redirecting {
        fn read_transport_file(
            &mut self,
            _: Uuid,
            _: &TransportFile,
        ) -> Result<Vec<ReceiverLeg>, NmosError> {
            unreachable!()
        }
        fn activate_sender(
            &mut self,
            _: Uuid,
            p: &SenderStaged,
            at: TaiTime,
        ) -> Result<Applied<SenderStaged>, NmosError> {
            Ok(Applied {
                params: p.clone(),
                at,
            })
        }
        fn activate_receiver(
            &mut self,
            _: Uuid,
            p: &ReceiverStaged,
            at: TaiTime,
        ) -> Result<Applied<ReceiverStaged>, NmosError> {
            Ok(Applied {
                params: p.clone(),
                at,
            })
        }
        fn sender_transport_file(&self, _: Uuid) -> Option<TransportFileAnswer> {
            Some(TransportFileAnswer::Redirect(
                "http://192.0.2.10:3213/sdp/a.sdp".into(),
            ))
        }
    }
    let r = f.api.handle(
        &Request::new(
            "GET",
            &format!("/x-nmos/connection/v1.1/single/senders/{s}/transportfile"),
        ),
        NOW,
        &mut Redirecting,
    );
    assert_eq!(
        (r.status, r.header("Location")),
        (307, Some("http://192.0.2.10:3213/sdp/a.sdp"))
    );
}

#[test]
fn an_immediate_activation_updates_active_and_the_is04_subscription() {
    let mut f = fixture(Cors::default());
    let (s, rid) = (f.sender, f.receiver);
    let mut v = Validator::new(IS05[1]);
    let before = f.api.resources().receivers[1].core.version;
    let r = f.body(
        "PATCH",
        &format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged"),
        json!({"sender_id": s, "master_enable": true, "activation": {"mode": "activate_immediate"},
               "transport_params": [{"multicast_ip": "239.69.0.1"}, {"rtp_enabled": false}]}),
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json_of(&r);
    v.check("receiver-response-schema.json", &body);
    assert_eq!(body["activation"]["mode"], json!("activate_immediate"));
    // The time it took effect, as the face read it, not the request's.
    assert_eq!(
        body["activation"]["activation_time"],
        json!("1800000000:1000000")
    );
    assert_eq!(body["activation"]["requested_time"], Value::Null);
    assert_eq!(f.face.activated, vec![(rid, NOW)]);

    let active = json_of(&f.req(
        "GET",
        &format!("/x-nmos/connection/v1.2/single/receivers/{rid}/active"),
    ));
    v.check("receiver-response-schema.json", &active);
    assert_eq!(
        active["transport_params"][0]["interface_ip"],
        json!("192.0.2.10")
    );
    assert_eq!(active["master_enable"], json!(true));
    assert_eq!(active["activation"]["mode"], json!("activate_immediate"));

    let r04 = &f.api.resources().receivers[1];
    assert_eq!(r04.core.id, rid);
    assert_eq!(r04.subscription.sender_id, Some(s));
    assert!(r04.subscription.active);
    assert!(r04.core.version > before);
    let changed = f.api.take_changed();
    assert_eq!(changed.len(), 1);
    assert!(matches!(&changed[0], Registration::Receiver(r) if r.core.id == rid));
    assert!(f.api.take_changed().is_empty());
    // And the Node API shows it.
    let node_view = json_of(&f.req("GET", &format!("/x-nmos/node/v1.3/receivers/{rid}")));
    assert_eq!(
        node_view["subscription"],
        json!({"sender_id": s, "active": true})
    );

    // A re-activation of the same parameters still bumps the version and
    // is registered again (IS-05 "Interoperability - IS-04", "Version
    // Increments").
    let v1 = f.api.resources().receivers[1].core.version;
    f.body(
        "PATCH",
        &format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged"),
        json!({"activation": {"mode": "activate_immediate"}}),
    );
    assert!(f.api.resources().receivers[1].core.version > v1);
    let changed = f.api.take_changed();
    assert_eq!(changed.len(), 1);
    assert!(
        matches!(&changed[0], Registration::Receiver(r) if r.core.id == rid && r.core.version > v1)
    );
    // So does a new group with the same sender_id and master_enable.
    let v2 = f.api.resources().receivers[1].core.version;
    f.body(
        "PATCH",
        &format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged"),
        json!({"transport_params": [{"multicast_ip": "239.69.0.2"}, {}], "activation": {"mode": "activate_immediate"}}),
    );
    assert!(f.api.resources().receivers[1].core.version > v2);
    assert_eq!(f.api.take_changed().len(), 1);
}

#[test]
fn a_scheduled_activation_runs_from_poll() {
    let mut f = fixture(Cors::default());
    let s = f.sender;
    let r = f.body(
        "PATCH",
        &format!("/x-nmos/connection/v1.1/single/senders/{s}/staged"),
        json!({"master_enable": true, "activation": {"mode": "activate_scheduled_relative", "requested_time": "2:0"}}),
    );
    assert_eq!(r.status, 202);
    Validator::new(IS05[0]).check("sender-response-schema.json", &json_of(&r));
    let due = t(1_800_000_002, 0);
    assert_eq!(f.api.next_deadline(), Some(due));
    // Locked meanwhile.
    let r = f.body(
        "PATCH",
        &format!("/x-nmos/connection/v1.1/single/senders/{s}/staged"),
        json!({}),
    );
    assert_eq!(r.status, 423);
    assert!(f
        .api
        .poll(t(1_800_000_001, 999_999_999), &mut f.face)
        .is_empty());
    let done = f.api.poll(due, &mut f.face);
    assert_eq!(done.len(), 1);
    assert_eq!((done[0].id, done[0].result.clone()), (s, Ok(later(due))));
    assert_eq!(f.face.activated, vec![(s, due)]);
    assert_eq!(f.api.next_deadline(), None);
    let active = f.api.sender_active(s).unwrap();
    assert!(active.params.master_enable);
    assert_eq!(
        active.params.transport_params[0]
            .destination_port
            .map(|p| serde_json::to_value(p).unwrap()),
        Some(json!(5004))
    );
    assert_eq!(active.activation.activation_time, Some(later(due)));
    assert_eq!(active.activation.requested_time, Some(t(2, 0)));
    // The IS-04 subscription was already active (the engine's first
    // send), but an activation always bumps the version.
    let changed = f.api.take_changed();
    assert_eq!(changed.len(), 1);
    assert!(
        matches!(&changed[0], Registration::Sender(x) if x.core.id == s && x.core.version == later(due))
    );
}

#[test]
fn a_receiver_transport_file_is_read_by_the_face() {
    let mut f = fixture(Cors::default());
    let rid = f.receiver;
    let path = format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged");
    let ssm = "v=0\nc=IN IP4 232.1.2.3/32\na=source-filter: incl IN IP4 232.1.2.3 192.0.2.30\n";
    let r = f.body(
        "PATCH",
        &path,
        json!({"transport_file": {"data": ssm, "type": "application/sdp"}}),
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let body = json_of(&r);
    Validator::new(IS05[1]).check("receiver-response-schema.json", &body);
    assert_eq!(
        body["transport_params"][0]["source_ip"],
        json!("192.0.2.30")
    );
    assert_eq!(
        body["transport_params"][0]["multicast_ip"],
        json!("232.1.2.3")
    );
    // One path on a two-leg Receiver: leg 2 off.
    assert_eq!(body["transport_params"][1]["rtp_enabled"], json!(false));
    assert_eq!(body["transport_file"]["data"], json!(ssm));

    let asm = "v=0\nc=IN IP4 239.69.1.2/32\nc=IN IP4 239.69.1.3/32\n";
    let body = json_of(&f.body(
        "PATCH",
        &path,
        json!({"transport_file": {"data": asm, "type": "application/sdp"}}),
    ));
    assert_eq!(body["transport_params"][0]["source_ip"], Value::Null);
    assert_eq!(
        body["transport_params"][1]["multicast_ip"],
        json!("239.69.1.3")
    );
    assert_eq!(body["transport_params"][1]["rtp_enabled"], json!(true));

    // A file the face cannot read is a 400, and nothing changes.
    let mut v = Validator::new(IS05[1]);
    let r = f.body(
        "PATCH",
        &path,
        json!({"transport_file": {"data": "v=0\n", "type": "application/sdp"}}),
    );
    error_checked(&mut v, &r, 400);
    // A file with no type is refused before the face reads it.
    let read = f.face.files_read;
    let r = f.body(
        "PATCH",
        &path,
        json!({"transport_file": {"data": asm, "type": null}}),
    );
    error_checked(&mut v, &r, 400);
    assert_eq!(f.face.files_read, read);
    let staged = json_of(&f.req("GET", &path));
    assert_eq!(
        staged["transport_params"][1]["multicast_ip"],
        json!("239.69.1.3")
    );
}

#[test]
fn the_faces_refusal_leaves_staged_unchanged() {
    let mut f = fixture(Cors::default());
    let rid = f.receiver;
    let path = format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged");
    let before = json_of(&f.req("GET", &path));
    let mut v = Validator::new(IS05[1]);
    let r = f.body(
        "PATCH",
        &path,
        json!({"transport_params": [{"multicast_ip": "224.0.0.251"}, {}]}),
    );
    error_checked(&mut v, &r, 400);
    assert_eq!(json_of(&r)["error"], json!("224.0.0.0/24 is not allowed"));
    f.face.refuse = Some(NmosError::new(500, "the device is gone"));
    error_checked(
        &mut v,
        &f.body("PATCH", &path, json!({"master_enable": true})),
        500,
    );
    assert_eq!(json_of(&f.req("GET", &path)), before);
    assert!(f.face.activated.is_empty());
}

#[test]
fn a_locked_receiver_is_423_before_its_file_is_read() {
    let mut f = fixture(Cors::default());
    let rid = f.receiver;
    let path = format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged");
    let r = f.body(
        "PATCH",
        &path,
        json!({"activation": {"mode": "activate_scheduled_absolute", "requested_time": "1900000000:0"}}),
    );
    assert_eq!(r.status, 202);
    let asm = "c=IN IP4 239.69.1.2/32\n";
    let r = f.body(
        "PATCH",
        &path,
        json!({"transport_file": {"data": asm, "type": "application/sdp"}}),
    );
    error_checked(&mut Validator::new(IS05[1]), &r, 423);
    assert_eq!(f.face.files_read, 0);
    // A cancel with a file: read, staged, unlocked.
    let r = f.body(
        "PATCH",
        &path,
        json!({"activation": {"mode": null}, "transport_file": {"data": asm, "type": "application/sdp"}}),
    );
    assert_eq!(r.status, 200);
    assert_eq!(f.face.files_read, 1);
    assert_eq!(f.api.next_deadline(), None);
}

#[test]
fn bodies_that_are_not_json_objects_are_400() {
    let mut f = fixture(Cors::default());
    let s = f.sender;
    let path = format!("/x-nmos/connection/v1.2/single/senders/{s}/staged");
    let mut v = Validator::new(IS05[1]);
    for body in [
        &b""[..],
        b"[]",
        b"{",
        b"\"x\"",
        b"{\"master_enable\": 1}",
        b"{\"extra\": true}",
    ] {
        let r = f.api.handle(
            &Request::new("PATCH", &path)
                .with_host("192.0.2.10")
                .with_json(body),
            NOW,
            &mut f.face,
        );
        error_checked(&mut v, &r, 400);
    }
}

#[test]
fn bulk_answers_each_element() {
    let mut f = fixture(Cors::default());
    let s = f.sender;
    let unknown = Uuid::new_v4([7; 16]);
    let mut v = Validator::new(IS05[1]);
    let r = f.body(
        "POST",
        "/x-nmos/connection/v1.2/bulk/senders",
        json!([
            {"id": s, "params": {"master_enable": true}},
            {"id": unknown, "params": {}},
            {"id": s, "params": []},
            {"id": s, "params": {"activation": {"mode": "activate_scheduled_relative", "requested_time": "1:0"}}}
        ]),
    );
    assert_eq!(r.status, 200);
    let body = json_of(&r);
    v.check("bulk-response-schema.json", &body);
    let codes: Vec<u64> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_u64().unwrap())
        .collect();
    assert_eq!(codes, [200, 404, 400, 202]);
    assert!(f.api.sender(s).unwrap().staged().master_enable);
    // The receivers' bulk endpoint reads receiver parameters.
    let rid = f.receiver;
    let body = json_of(&f.body(
        "POST",
        "/x-nmos/connection/v1.1/bulk/receivers",
        json!([{"id": rid, "params": {"transport_file": {"data": "c=IN IP4 239.69.1.2/32\n", "type": "application/sdp"}}},
               {"id": s, "params": {}}]),
    ));
    let codes: Vec<u64> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_u64().unwrap())
        .collect();
    assert_eq!(codes, [200, 404]);
    // A body that is not a bulk array is refused whole.
    error_checked(
        &mut v,
        &f.body(
            "POST",
            "/x-nmos/connection/v1.2/bulk/senders",
            json!({"id": s}),
        ),
        400,
    );
}

#[test]
fn add_refuses_resources_the_node_does_not_have() {
    let mut f = fixture(Cors::default());
    let unknown = Uuid::new_v4([7; 16]);
    let c = f.api.sender(f.sender).unwrap().clone();
    let staged = c.staged().clone();
    assert_eq!(f.api.add_sender(unknown, c, staged).unwrap_err().code, 500);
    // An outside change shows on /active and in IS-04.
    let s = f.sender;
    let mut p = f.api.sender_active(s).unwrap().params.clone();
    p.master_enable = false;
    f.api.set_sender_active(s, p.clone(), NOW);
    assert!(!f.api.resources().senders[0].subscription.active);
    assert_eq!(f.api.take_changed().len(), 1);
    // The same parameters again from that face: nothing changed.
    let v = f.api.resources().senders[0].core.version;
    f.api.set_sender_active(s, p, NOW);
    assert_eq!(f.api.resources().senders[0].core.version, v);
    assert!(f.api.take_changed().is_empty());
}

// A page of another site, open in the browser of someone on the audio
// network, sends a POST with a text/plain body: no preflight is made for it
// (it is a "simple" request), so the handler itself must refuse it. Before
// this check the bulk POST below activated the Sender.
#[test]
#[allow(clippy::type_complexity)]
fn a_web_page_cannot_change_anything_without_being_let() {
    let evil = "http://evil.example";
    let host = "192.0.2.10";
    for cors in [
        Cors::default(),
        Cors::Listed(vec!["http://desk.example".into()]),
        Cors::AnyRead(vec!["http://desk.example".into()]),
    ] {
        let mut f = fixture(cors.clone());
        let s = f.sender;
        let rid = f.receiver;
        let before = f.api.sender(s).unwrap().staged().clone();
        let bulk = format!(
            r#"[{{"id":"{s}","params":{{"master_enable":false,"activation":{{"mode":"activate_immediate"}}}}}}]"#
        );
        let single = r#"{"master_enable":false,"activation":{"mode":"activate_immediate"}}"#;
        let staged = format!("/x-nmos/connection/v1.1/single/senders/{s}/staged");
        let rstaged = format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged");
        let target = format!("/x-nmos/node/v1.3/receivers/{rid}/target");
        let cases: Vec<(&str, &str, &str, Option<&str>, Option<&str>, u16)> = vec![
            // The no-preflight request of the finding.
            (
                "POST",
                "/x-nmos/connection/v1.1/bulk/senders",
                &bulk,
                Some(evil),
                Some("text/plain"),
                403,
            ),
            (
                "POST",
                "/x-nmos/connection/v1.2/bulk/receivers",
                "[]",
                Some(evil),
                Some("text/plain"),
                403,
            ),
            // With the JSON type too (a preflight would have been refused).
            (
                "POST",
                "/x-nmos/connection/v1.1/bulk/senders",
                &bulk,
                Some(evil),
                Some("application/json"),
                403,
            ),
            (
                "PATCH",
                &staged,
                single,
                Some(evil),
                Some("application/json"),
                403,
            ),
            (
                "PATCH",
                &rstaged,
                single,
                Some("null"),
                Some("application/json"),
                403,
            ),
            (
                "PUT",
                &target,
                "{}",
                Some(evil),
                Some("application/json"),
                403,
            ),
            // No Origin, but not JSON: a form or a script that is not a controller.
            (
                "POST",
                "/x-nmos/connection/v1.1/bulk/senders",
                &bulk,
                None,
                None,
                415,
            ),
            (
                "POST",
                "/x-nmos/connection/v1.1/bulk/senders",
                &bulk,
                None,
                Some("text/plain"),
                415,
            ),
            (
                "PATCH",
                &staged,
                single,
                None,
                Some("application/x-www-form-urlencoded"),
                415,
            ),
        ];
        for (method, path, body, origin, ct, want) in cases {
            let mut req = Request::new(method, path)
                .with_host(host)
                .with_body(body.as_bytes());
            req.origin = origin;
            req.content_type = ct;
            let r = f.api.handle(&req, NOW, &mut f.face);
            assert_eq!(r.status, want, "{cors:?} {method} {path} {origin:?} {ct:?}");
            assert_eq!(r.header("Access-Control-Allow-Origin"), None);
        }
        // A name that is not ours (DNS rebinding), and no Host at all.
        let r = f.api.handle(
            &Request::new("PATCH", &staged)
                .with_host("evil.example")
                .with_json(single.as_bytes()),
            NOW,
            &mut f.face,
        );
        assert_eq!(r.status, 403);
        let r = f.api.handle(
            &Request::new("GET", "/x-nmos/node/v1.3/self").with_host("evil.example:3212"),
            NOW,
            &mut f.face,
        );
        assert_eq!(r.status, 403);
        let r = f.api.handle(
            &Request::new("PATCH", &staged).with_json(single.as_bytes()),
            NOW,
            &mut f.face,
        );
        assert_eq!(r.status, 400);
        // Nothing was staged and nothing reached the face.
        assert!(f.face.activated.is_empty(), "{cors:?}");
        assert_eq!(f.api.sender(s).unwrap().staged(), &before, "{cors:?}");
        // The page's preflight for the PATCH is refused, or offers reads only.
        let r = f.api.handle(
            &Request::new("OPTIONS", &staged)
                .with_host(host)
                .with_origin(evil),
            NOW,
            &mut f.face,
        );
        match cors {
            Cors::AnyRead(_) => assert_eq!(
                (r.status, r.header("Access-Control-Allow-Methods")),
                (200, Some("GET, HEAD, OPTIONS"))
            ),
            _ => assert_eq!(r.status, 403),
        }
        // A controller (no Origin, JSON) still works, by address or by a listed name.
        f.api.set_host_names(vec!["engine.example".into()]);
        let r = f.api.handle(
            &Request::new("PATCH", &staged)
                .with_host("engine.example:3212")
                .with_json(single.as_bytes()),
            NOW,
            &mut f.face,
        );
        assert_eq!(r.status, 200, "{cors:?}");
        assert_eq!(f.face.activated.len(), 1);
    }
    // A listed page may write; under AnyRead another page reads with `*`.
    let mut f = fixture(Cors::AnyRead(vec!["http://desk.example".into()]));
    let staged = format!("/x-nmos/connection/v1.1/single/senders/{}/staged", f.sender);
    let r = f.api.handle(
        &Request::new("PATCH", &staged)
            .with_host(host)
            .with_origin("http://desk.example")
            .with_json(br#"{"master_enable":false}"#),
        NOW,
        &mut f.face,
    );
    assert_eq!(
        (r.status, r.header("Access-Control-Allow-Origin")),
        (200, Some("http://desk.example"))
    );
    let r = f.api.handle(
        &Request::new("GET", &staged)
            .with_host(host)
            .with_origin(evil),
        NOW,
        &mut f.face,
    );
    assert_eq!(
        (r.status, r.header("Access-Control-Allow-Origin")),
        (200, Some("*"))
    );
}

#[test]
fn one_that_is_removed_takes_nothing_from_the_others() {
    let mut f = fixture(Cors::default());
    let (s, rid) = (f.sender, f.receiver);
    let staged = format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged");
    let body = json!({"master_enable": true, "activation": {"mode": "activate_immediate"},
        "transport_params": [{"multicast_ip": "239.69.0.1"}, {"rtp_enabled": false}]});
    assert_eq!(f.body("PATCH", &staged, body).status, 200);
    let before = f.api.receiver_active(rid).cloned().unwrap();
    assert!(before.activation.activation_time.is_some());
    assert!(f.api.remove_sender(s));
    assert!(!f.api.remove_sender(s));
    let gone = format!("/x-nmos/connection/v1.2/single/senders/{s}/active");
    assert_eq!(f.req("GET", &gone).status, 404);
    assert_eq!(f.api.receiver_active(rid), Some(&before));
    assert!(f.api.remove_receiver(rid));
    assert!(f.api.receiver_active(rid).is_none());
}

/// A refused immediate activation puts /staged back to what it was before
/// that request (not to /active): earlier staging survives, and a later
/// request for another resource does not find the refused change.
#[test]
fn a_refused_immediate_activation_puts_staged_back() {
    for (code, bulk) in [(400u16, false), (500, false), (500, true)] {
        for sender in [true, false] {
            let mut f = fixture(Cors::default());
            let (kind, id) = if sender {
                ("senders", f.sender)
            } else {
                ("receivers", f.receiver)
            };
            let path = format!("/x-nmos/connection/v1.2/single/{kind}/{id}/staged");
            let active = format!("/x-nmos/connection/v1.2/single/{kind}/{id}/active");
            // Earlier staging, not activated: stays.
            let earlier = if sender {
                json!({"transport_params": [{"destination_port": 6000}]})
            } else {
                json!({"transport_params": [{"destination_port": 6000}, {}]})
            };
            assert_eq!(f.body("PATCH", &path, earlier).status, 200);
            let before = json_of(&f.req("GET", &path));
            let active_before = json_of(&f.req("GET", &active));
            // This request stages a change and activates at once; refused.
            f.face.refuse_activation = Some(NmosError::new(code, "the device refused"));
            let now_and_more = if sender {
                json!({"master_enable": true, "transport_params": [{"destination_port": 7000}],
                       "activation": {"mode": "activate_immediate"}})
            } else {
                json!({"master_enable": true, "transport_params": [{"destination_port": 7000}, {}],
                       "activation": {"mode": "activate_immediate"}})
            };
            if bulk {
                let r = f.body(
                    "POST",
                    &format!("/x-nmos/connection/v1.2/bulk/{kind}"),
                    json!([{"id": id, "params": now_and_more}]),
                );
                assert_eq!(json_of(&r)[0]["code"], json!(code));
            } else {
                assert_eq!(f.body("PATCH", &path, now_and_more).status, code);
            }
            assert_eq!(
                json_of(&f.req("GET", &path)),
                before,
                "{kind} {code} bulk={bulk}"
            );
            assert_eq!(json_of(&f.req("GET", &active)), active_before);
            // The device recovers; a plain activation of what is staged
            // carries only the earlier staging.
            f.face.refuse_activation = None;
            let r = f.body(
                "PATCH",
                &path,
                json!({"activation": {"mode": "activate_immediate"}}),
            );
            assert_eq!(r.status, 200);
            let got = json_of(&r);
            assert_eq!(got["transport_params"][0]["destination_port"], json!(6000));
            assert_eq!(got["master_enable"], json!(false));
        }
    }
}

/// In a bulk request each entry stands for itself: the refused one goes
/// back, the one before it stays staged and active.
#[test]
fn in_bulk_a_refused_entry_goes_back_alone() {
    let mut f = fixture(Cors::default());
    let (s, rid) = (f.sender, f.receiver);
    let sp = format!("/x-nmos/connection/v1.2/single/senders/{s}/staged");
    let body = json!([
        {"id": s, "params": {"master_enable": true, "activation": {"mode": "activate_immediate"}}},
        {"id": s, "params": {"master_enable": false, "transport_params": [{"destination_port": 7000}],
                             "activation": {"mode": "activate_immediate"}}}
    ]);
    // The first is applied; the face refuses from then on.
    struct Once<'a>(&'a mut TestFace, usize);
    impl Face for Once<'_> {
        fn read_transport_file(
            &mut self,
            i: Uuid,
            f: &TransportFile,
        ) -> Result<Vec<ReceiverLeg>, NmosError> {
            self.0.read_transport_file(i, f)
        }
        fn activate_sender(
            &mut self,
            i: Uuid,
            p: &SenderStaged,
            at: TaiTime,
        ) -> Result<Applied<SenderStaged>, NmosError> {
            self.1 += 1;
            if self.1 > 1 {
                return Err(NmosError::new(500, "refused"));
            }
            self.0.activate_sender(i, p, at)
        }
        fn activate_receiver(
            &mut self,
            i: Uuid,
            p: &ReceiverStaged,
            at: TaiTime,
        ) -> Result<Applied<ReceiverStaged>, NmosError> {
            self.0.activate_receiver(i, p, at)
        }
        fn sender_transport_file(&self, i: Uuid) -> Option<TransportFileAnswer> {
            self.0.sender_transport_file(i)
        }
    }
    let r = f.api.handle(
        &Request::new("POST", "/x-nmos/connection/v1.2/bulk/senders")
            .with_host("192.0.2.10")
            .with_json(body.to_string().as_bytes()),
        NOW,
        &mut Once(&mut f.face, 0),
    );
    let codes: Vec<u64> = json_of(&r)
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_u64().unwrap())
        .collect();
    assert_eq!(codes, [200, 500]);
    let staged = json_of(&f.req("GET", &sp));
    assert_eq!(staged["master_enable"], json!(true));
    assert_ne!(
        staged["transport_params"][0]["destination_port"],
        json!(7000)
    );
    let _ = rid;
}

/// A scheduled activation was accepted with 202: it stays staged.
#[test]
fn a_scheduled_activation_stays_staged() {
    let mut f = fixture(Cors::default());
    let rid = f.receiver;
    let path = format!("/x-nmos/connection/v1.2/single/receivers/{rid}/staged");
    f.face.refuse_activation = Some(NmosError::new(500, "refused"));
    let r = f.body(
        "PATCH",
        &path,
        json!({"master_enable": true, "activation": {"mode": "activate_scheduled_absolute", "requested_time": "1900000000:0"}}),
    );
    assert_eq!(r.status, 202);
    assert_eq!(json_of(&f.req("GET", &path))["master_enable"], json!(true));
}

/// If anything staged more after the refused request staged its change,
/// that newer staging is kept: nothing is put back over it.
#[test]
fn staged_back_keeps_newer_staging() {
    let f = fixture(Cors::default());
    let mut c = f.api.sender(f.sender).unwrap().clone();
    let before = c.staged().clone();
    let patch = serde_json::from_value(json!({"master_enable": true})).unwrap();
    c.patch_with(&patch, NOW, |_| Ok(())).unwrap();
    let ours = c.staged().clone();
    let patch =
        serde_json::from_value(json!({"transport_params": [{"destination_port": 8000}]})).unwrap();
    c.patch_with(&patch, NOW, |_| Ok(())).unwrap();
    let newer = c.staged().clone();
    assert!(!c.staged_back(before.clone(), &ours));
    assert_eq!(c.staged(), &newer);
    assert!(c.staged_back(before.clone(), &newer));
    assert_eq!(c.staged(), &before);
}
