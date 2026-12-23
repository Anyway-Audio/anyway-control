// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AMWA schemas and examples of tests/fixtures/amwa, and a validator
//! over them (boon, draft-04, every `$ref` between files resolved from the
//! fixtures, format assertions on).

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::is04::*;
use anyway_control_nmos::{bcp002, IdScheme, TaiTime};
use serde::Serialize;
use serde_json::{Map, Value};

pub const IS04: &str = "is-04-v1.3.3";
pub const IS05_V1_1: &str = "is-05-v1.1.2";
pub const IS05_V1_2: &str = "is-05-v1.2.0";
pub const IS05: [&str; 2] = [IS05_V1_1, IS05_V1_2];
pub const IS08: &str = "is-08-v1.0.1";
pub const IS09: &str = "is-09-v1.0.0";
pub const BCP004: &str = "bcp-004-01-v1.0.0";

pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/amwa")
}

fn url(set: &str, file: &str) -> String {
    format!("http://amwa.fixtures.invalid/{set}/schemas/{file}")
}

/// BCP-004-01's `constraint_set.json` keys its constraints with the pattern
/// `^urn:x-nmos:cap:(?!meta:)`. The validator's regular expressions have no
/// look-ahead, so the pattern is given here in a form that matches the same
/// strings without one (the file itself is as AMWA published it).
pub const NOT_META: &str = "^urn:x-nmos:cap:(?!meta:)";
pub const NOT_META_PLAIN: &str =
    "^urn:x-nmos:cap:([^m]|m[^e]|me[^t]|met[^a]|meta[^:]|m$|me$|met$|meta$|$)";

fn without_look_ahead(schema: &mut Value) {
    let Some(patterns) = schema
        .get_mut("patternProperties")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if let Some(v) = patterns.remove(NOT_META) {
        patterns.insert(NOT_META_PLAIN.into(), v);
    }
}

/// The schemas of one specification folder, compiled on first use.
pub struct Validator {
    set: String,
    compiler: boon::Compiler,
    schemas: boon::Schemas,
    compiled: HashMap<String, boon::SchemaIndex>,
}

impl Validator {
    pub fn new(set: &str) -> Validator {
        let mut compiler = boon::Compiler::new();
        compiler.set_default_draft(boon::Draft::V4);
        compiler.enable_format_assertions();
        // The IS-04 schemas are part of the crate (schemas/, which the
        // registry compiles in); the others are test fixtures.
        let packaged = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("schemas")
            .join(set);
        let dir = if packaged.is_dir() {
            packaged
        } else {
            fixtures().join(set).join("schemas")
        };
        let mut n = 0;
        for e in fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            let mut v: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
            without_look_ahead(&mut v);
            compiler.add_resource(&url(set, &name), v).unwrap();
            n += 1;
        }
        assert!(n > 0, "no schemas in {}", dir.display());
        Validator {
            set: set.into(),
            compiler,
            schemas: boon::Schemas::new(),
            compiled: HashMap::new(),
        }
    }

    fn index(&mut self, schema: &str) -> boon::SchemaIndex {
        if let Some(i) = self.compiled.get(schema) {
            return *i;
        }
        let i = self
            .compiler
            .compile(&url(&self.set, schema), &mut self.schemas)
            .unwrap_or_else(|e| panic!("{} {schema}: {e:#}", self.set));
        self.compiled.insert(schema.into(), i);
        i
    }

    /// Whether `v` is valid against `schema`, with the reason if not.
    pub fn validate(&mut self, schema: &str, v: &Value) -> Result<(), String> {
        let i = self.index(schema);
        self.schemas.validate(v, i).map_err(|e| format!("{e:#}"))
    }

    /// Panics unless `v` is valid against `schema`.
    pub fn check<T: Serialize>(&mut self, schema: &str, v: &T) {
        let v = serde_json::to_value(v).unwrap();
        if let Err(e) = self.validate(schema, &v) {
            panic!(
                "{} {schema}: {e}\n{}",
                self.set,
                serde_json::to_string_pretty(&v).unwrap()
            );
        }
    }
}

/// An example file of a folder, parsed.
pub fn example(set: &str, file: &str) -> Value {
    let p = fixtures().join(set).join("examples").join(file);
    serde_json::from_slice(&fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
        .unwrap()
}

/// The example files of a folder.
pub fn examples(set: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(fixtures().join(set).join("examples"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

/// Reads `v` as `T` and writes it back: it must come back unchanged.
pub fn round_trip<T: Serialize + serde::de::DeserializeOwned>(what: &str, v: &Value) -> T {
    let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{what}: {e}\n{v:#}"));
    let back = serde_json::to_value(&t).unwrap();
    assert_eq!(&back, v, "{what} did not round-trip");
    t
}

pub fn t(secs: u64, nanos: u32) -> TaiTime {
    TaiTime::new(secs, nanos).unwrap()
}

/// A node as Anyway Route would describe one engine: one interface, PTP
/// and internal clocks, two sends, two stereo receivers ("Out 1-2" and
/// "Out 3-4"), with the BCP-002 tags. Documentation addresses only.
pub struct Engine {
    pub node: Node,
    pub device: Device,
    pub sources: Vec<Source>,
    pub flows: Vec<Flow>,
    pub senders: Vec<Sender>,
    pub receivers: Vec<Receiver>,
}

pub fn engine() -> Engine {
    let node_id = Uuid::new_v4([0x5a; 16]);
    let ids = IdScheme::new(node_id);
    let v = t(1_800_000_000, 123);
    let asset = bcp002::Asset {
        manufacturer: "Anyway Audio".into(),
        product: "Anyway Route".into(),
        instance_id: node_id.to_string(),
        functions: vec!["Audio endpoint".into()],
    };
    let mut node_core = ResourceCore::new(node_id, v, "Studio A engine");
    asset.set_node_tags(&mut node_core.tags);
    let node = Node {
        core: node_core,
        href: "http://192.0.2.10:3212/".into(),
        hostname: Some("studio-a".into()),
        caps: Map::new(),
        api: NodeApi {
            versions: vec![API_VERSION.into()],
            endpoints: vec![Endpoint {
                host: "192.0.2.10".into(),
                port: 3212,
                protocol: Protocol::Http,
                authorization: None,
            }],
        },
        services: vec![Endpointed::new(
            "urn:x-anyway:service:aes70",
            "ws://192.0.2.10:8080/aes70",
        )],
        clocks: vec![
            Clock::Ptp {
                name: "clk0".into(),
                traceable: false,
                version: PTP_VERSION.into(),
                gmid: "02-00-00-ff-fe-00-00-01".parse().unwrap(),
                locked: true,
            },
            Clock::Internal {
                name: "clk1".into(),
            },
        ],
        interfaces: vec![Interface {
            chassis_id: None,
            port_id: "02-00-00-00-00-01".parse().unwrap(),
            name: "en0".into(),
            attached_network_device: None,
        }],
    };
    let device_id = ids.device();
    let sends = [
        "00112233445566778899aabbccddeeff",
        "ffeeddccbbaa99887766554433221100",
    ];
    let mut sources = vec![];
    let mut flows = vec![];
    let mut senders = vec![];
    for (i, send) in sends.iter().enumerate() {
        let name = format!("Send {}", i + 1);
        // Group hints are immutable: from the send's stable uid, not its
        // name, which can be renamed.
        let hint = bcp002::GroupHint::new(
            format!("Send {}", &send[..8]),
            "Audio",
            bcp002::Scope::Device,
        )
        .unwrap();
        let mut core = ResourceCore::new(ids.source(send), v, name.clone());
        hint.set_in(&mut core.tags);
        sources.push(Source {
            core,
            grain_rate: None,
            caps: Map::new(),
            device_id,
            parents: vec![],
            clock_name: Some("clk0".into()),
            format: Format::Audio,
            channels: vec![
                Channel {
                    label: "In 1".into(),
                    symbol: None,
                },
                Channel {
                    label: "In 2".into(),
                    symbol: Some("U02".into()),
                },
            ],
        });
        let mut core = ResourceCore::new(ids.flow(send), v, name.clone());
        hint.set_in(&mut core.tags);
        flows.push(Flow {
            core,
            grain_rate: None,
            source_id: ids.source(send),
            device_id,
            parents: vec![],
            format: Format::Audio,
            sample_rate: Rational::new(48_000, 1),
            media_type: MEDIA_TYPE_L24.into(),
            bit_depth: 24,
        });
        let mut core = ResourceCore::new(ids.sender(send), v, name);
        hint.set_in(&mut core.tags);
        senders.push(Sender {
            core,
            caps: None,
            flow_id: Some(ids.flow(send)),
            transport: TRANSPORT_RTP_MCAST.into(),
            device_id,
            manifest_href: if i == 0 {
                Some(format!("http://192.0.2.10:3213/sdp/{send}.sdp"))
            } else {
                None
            },
            interface_bindings: vec!["en0".into()],
            subscription: SenderSubscription {
                receiver_id: None,
                active: i == 0,
            },
        });
    }
    let mut receivers = vec![];
    for first in [1u32, 3] {
        let role = format!("Out {}-{}", first, first + 1);
        let mut core = ResourceCore::new(ids.receiver(first), v, role.clone());
        bcp002::GroupHint::new("Outputs", role, bcp002::Scope::Device)
            .unwrap()
            .set_in(&mut core.tags);
        receivers.push(Receiver {
            core,
            device_id,
            transport: TRANSPORT_RTP.into(),
            interface_bindings: vec!["en0".into(), "en0".into()],
            subscription: ReceiverSubscription {
                sender_id: if first == 1 {
                    Some(senders[0].core.id)
                } else {
                    None
                },
                active: first == 1,
            },
            format: Format::Audio,
            caps: ReceiverCaps {
                media_types: Some(vec![MEDIA_TYPE_L24.into(), MEDIA_TYPE_L16.into()]),
                other: Map::new(),
            },
        });
    }
    let mut dev_core = ResourceCore::new(device_id, v, "Studio A engine");
    asset.set_device_tags(&mut dev_core.tags).unwrap();
    let device = Device {
        core: dev_core,
        kind: DEVICE_GENERIC.into(),
        node_id,
        senders: senders.iter().map(|s| s.core.id).collect(),
        receivers: receivers.iter().map(|r| r.core.id).collect(),
        controls: vec![
            Endpointed::new(
                CONTROL_SR_CTRL_V1_1,
                "http://192.0.2.10:3212/x-nmos/connection/v1.1/",
            ),
            Endpointed::new(
                CONTROL_SR_CTRL_V1_2,
                "http://192.0.2.10:3212/x-nmos/connection/v1.2/",
            ),
            Endpointed::new(
                "urn:x-anyway:control:aes70-ws",
                "ws://192.0.2.10:8080/aes70",
            ),
        ],
    };
    Engine {
        node,
        device,
        sources,
        flows,
        senders,
        receivers,
    }
}
