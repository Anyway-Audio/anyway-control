// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The built `anyway-control` binary against a two-channel amplifier served in this
//! test process on 127.0.0.1.

#[path = "support/anyway_control.rs"]
mod run;
mod support;

#[allow(deprecated)]
use anyway_control_client::model::OcaModelDescription;
use anyway_control_client::model::{OcaClassID, OcaClassIdentification, OcaStatus};
use anyway_control_device::controls::{Gain, LevelSensor, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Limits};
use anyway_control_net::device::Server;
use anyway_control_net::web::WebOptions;
use std::net::{SocketAddr, TcpListener};
use std::process::Output;
use std::sync::mpsc;
use std::thread;
use support::*;

/// A device built as the `virtual-amp` example builds it, served on an
/// ephemeral port of 127.0.0.1 by a thread of its own for the rest of the
/// test process.
fn amp() -> SocketAddr {
    amp_both().0
}

/// The same amplifier, with a web listener too: its TCP and its
/// WebSocket addresses.
fn amp_both() -> (SocketAddr, SocketAddr) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let mut info = DeviceInfo::default();
            info.model = "Virtual Amp".into();
            info.manufacturer = "Anyway Audio".into();
            info.serial = "0001".into();
            info.name = "Virtual Amp".into();
            info.version = "1.2.3".into();
            let mut device = Device::new(info, Limits::default());
            let root = device.root();
            for role in ["Ch 1", "Ch 2"] {
                let block = device.add(root, role, Block::new()).unwrap();
                device
                    .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
                    .unwrap();
                device.add(block, "Mute", Mute::new("Mute", false)).unwrap();
                device
                    .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
                    .unwrap();
            }
            let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
            let (server, _handle) = Server::open_to_everyone(device)
                .tcp(loopback)
                .web(loopback, WebOptions::new(&[]))
                .start()
                .await
                .unwrap();
            let bound = server.bound();
            tx.send((bound[0].addr, bound[1].addr)).unwrap();
            server.run().await.unwrap();
        });
    });
    rx.recv().unwrap()
}

fn anyway_control(args: &[&str]) -> Output {
    run::anyway_control_command().args(args).output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn tree_of_two_channel_amp() {
    let addr = amp().to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "(no role)  OcaBlock  #100\n\
         \x20 Ch 1  OcaBlock  #4096\n\
         \x20   Gain  OcaGain  #4097\n\
         \x20   Mute  OcaMute  #4098\n\
         \x20   Level  OcaLevelSensor  #4099\n\
         \x20 Ch 2  OcaBlock  #4100\n\
         \x20   Gain  OcaGain  #4101\n\
         \x20   Mute  OcaMute  #4102\n\
         \x20   Level  OcaLevelSensor  #4103\n"
    );
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn info_prints_identity() {
    let addr = amp().to_string();
    let out = anyway_control(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "model: Virtual Amp\n\
         manufacturer: Anyway Audio\n\
         serial: 0001\n\
         device name: Virtual Amp\n\
         version: 1.2.3\n\
         objects: 9\n"
    );
    let out = anyway_control(&["info", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let info: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        info,
        serde_json::json!({
            "model": "Virtual Amp",
            "manufacturer": "Anyway Audio",
            "serial": "0001",
            "device_name": "Virtual Amp",
            "version": "1.2.3",
            "objects": 9,
        })
    );
}

#[test]
fn unreachable_host_exits_2() {
    // A port nothing listens on: bound, then let go.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr = format!("127.0.0.1:{port}");
    for command in ["info", "tree"] {
        let out = anyway_control(&[command, "--timeout", "2", &addr]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(&addr), "{stderr}");
    }
}

#[test]
fn bad_usage_exits_64() {
    for args in [
        &[][..],
        &["frobnicate", "127.0.0.1:1"][..],
        &["tree"][..],
        &["tree", "--timeout", "soon", "127.0.0.1:1"][..],
        &["tree", "--timeout", "0", "127.0.0.1:1"][..],
    ] {
        let out = anyway_control(args);
        assert_eq!(out.status.code(), Some(64), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    }
}

#[test]
fn json_tree_parses() {
    let addr = amp().to_string();
    let out = anyway_control(&["tree", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let tree: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    // The amp labels each control as its role, and its blocks not at all.
    let leaf = |ono: u32, role: &str, class: &str, class_id: &[u16]| {
        serde_json::json!({
            "ono": ono, "role": role, "label": role, "class": class, "class_id": class_id,
            "exact": true, "members": [],
        })
    };
    let channel = |ono: u32, role: &str| {
        serde_json::json!({
            "ono": ono, "role": role, "label": "", "class": "OcaBlock", "class_id": [1, 1, 3],
            "exact": true,
            "members": [
                leaf(ono + 1, "Gain", "OcaGain", &[1, 1, 1, 5]),
                leaf(ono + 2, "Mute", "OcaMute", &[1, 1, 1, 2]),
                leaf(ono + 3, "Level", "OcaLevelSensor", &[1, 1, 2, 2]),
            ],
        })
    };
    assert_eq!(
        tree,
        serde_json::json!({
            "ono": 100, "role": "", "label": "", "class": "OcaBlock", "class_id": [1, 1, 3],
            "exact": true,
            "members": [channel(4096, "Ch 1"), channel(4100, "Ch 2")],
        })
    );
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_str(&stdout(out)).unwrap()
}

#[test]
fn failing_role_prints_question_mark() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN), (4097, GAIN)])
        .role(4096, "A")
        .refuse(4097, GET_ROLE, OcaStatus::DeviceError)
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  A  OcaGain  #4096\n  ?  OcaGain  #4097\n"
    );
    assert_eq!(stderr(&out), "");
    let out = anyway_control(&["tree", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let tree = json(&out);
    assert_eq!(tree["members"][0]["role"], "A");
    assert_eq!(tree["members"][1]["role"], serde_json::Value::Null);
}

/// A label prints after the role, quoted and escaped, when it is not
/// empty and not the role itself; JSON always carries it, null when the
/// device did not give it. Role paths stay made of roles.
#[test]
fn labels_print_after_roles() {
    let addr = Script::new()
        .role(100, "Root")
        .members(
            100,
            &[(4096, GAIN), (4097, GAIN), (4098, GAIN), (4099, GAIN)],
        )
        .role(4096, "Gain")
        .answer(4096, GET_LABEL, &("Lead\nvocal".to_string(),))
        .role(4097, "B")
        .answer(4097, GET_LABEL, &("B".to_string(),))
        .role(4098, "C")
        .answer(4098, GET_LABEL, &(String::new(),))
        .role(4099, "D")
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Gain  \"Lead\\nvocal\"  OcaGain  #4096\n  B  OcaGain  #4097\n  C  OcaGain  #4098\n  D  OcaGain  #4099\n"
    );
    assert_eq!(stderr(&out), "");
    let out = anyway_control(&["tree", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let tree = json(&out);
    assert_eq!(tree["label"], serde_json::Value::Null);
    assert_eq!(tree["members"][0]["label"], "Lead\nvocal");
    assert_eq!(tree["members"][0]["role"], "Gain");
    assert_eq!(tree["members"][1]["label"], "B");
    assert_eq!(tree["members"][2]["label"], "");
    assert_eq!(tree["members"][3]["label"], serde_json::Value::Null);
}

/// A device that never answers GetLabel: the tree is printed within
/// `--timeout`, without those labels, exit 0, a note on stderr.
#[test]
fn unanswered_labels_do_not_fail_the_tree() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN), (4097, GAIN)])
        .role(4096, "A")
        .role(4097, "B")
        .answer(4097, GET_LABEL, &("Bee".to_string(),))
        .silent(100, GET_LABEL)
        .silent(4096, GET_LABEL)
        .serve()
        .to_string();
    let started = std::time::Instant::now();
    let out = anyway_control(&["tree", "--timeout", "1", &addr]);
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  A  OcaGain  #4096\n  B  \"Bee\"  OcaGain  #4097\n"
    );
    assert_eq!(
        stderr(&out),
        "anyway-control: 2 of 3 labels not read within the time\n"
    );
    let out = anyway_control(&["tree", "--json", "--timeout", "1", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(json(&out)["members"][0]["label"], serde_json::Value::Null);
    assert_eq!(json(&out)["members"][1]["label"], "Bee");
}

/// A large tree whose labels do not fit the time: the tree is whole, the
/// labels read in time are shown, the rest left out, exit 0.
#[test]
fn labels_past_the_time_are_left_out() {
    let n = 60;
    let members: Vec<(u32, &[u16])> = (0..n).map(|i| (4096 + i, GAIN)).collect();
    let mut script = Script::new().role(100, "Root").members(100, &members);
    for i in 0..n {
        script = script.role(4096 + i, &format!("G{i}")).slow(
            4096 + i,
            GET_LABEL,
            std::time::Duration::from_millis(50),
            &(format!("L{i}"),),
        );
    }
    let addr = script.serve().to_string();
    let started = std::time::Instant::now();
    let out = anyway_control(&["tree", "--json", "--timeout", "1", &addr]);
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let tree = json(&out);
    let members = tree["members"].as_array().unwrap();
    assert_eq!(members.len(), n as usize);
    assert!(members.iter().all(|m| m["role"].is_string()));
    let labelled = members.iter().filter(|m| m["label"].is_string()).count();
    assert!(labelled > 0 && labelled < n as usize, "{labelled} labelled");
    assert!(
        stderr(&out).contains("labels not read within the time"),
        "{out:?}"
    );
}

/// `--no-labels` asks for none.
#[test]
fn no_labels_reads_none() {
    let script = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN)])
        .role(4096, "Gain")
        .answer(4096, GET_LABEL, &("Lead".to_string(),));
    let log = script.log();
    let addr = script.serve().to_string();
    let out = anyway_control(&["tree", "--no-labels", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Gain  OcaGain  #4096\n"
    );
    assert!(!log.lock().unwrap().iter().any(|&(_, m)| m == GET_LABEL));
    let out = anyway_control(&["tree", "--json", "--no-labels", &addr]);
    assert_eq!(json(&out)["members"][0]["label"], serde_json::Value::Null);
}

/// A `"` or `\\` in a label is escaped, so it cannot fake a class or
/// number on its line.
#[test]
fn quotes_in_labels_are_escaped() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4097, GAIN)])
        .role(4097, "Gain")
        .answer(4097, GET_LABEL, &("x\"  OcaMute  #4098\\".to_string(),))
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Gain  \"x\\\"  OcaMute  #4098\\\\\"  OcaGain  #4097\n"
    );
}

/// `info` needs only the count: it reads no labels (a label read here
/// would end the connection).
#[test]
fn info_reads_no_labels() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN)])
        .role(4096, "Gain")
        .hang_up(100, GET_LABEL)
        .hang_up(4096, GET_LABEL)
        .serve()
        .to_string();
    let out = anyway_control(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(stdout(&out).ends_with("objects: 2\n"), "{out:?}");
}

#[test]
fn control_characters_are_escaped() {
    let evil = "Evil\n  Fake  OcaGain  #1\x1b[31m\t\r\\\u{202e}\u{9b}";
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN)])
        .role(4096, evil)
        .answer(1, GET_DEVICE_NAME, &("Amp\x1b]0;x\x07".to_string(),))
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Evil\\n  Fake  OcaGain  #1\\u{1b}[31m\\t\\r\\\\\\u{202e}\\u{9b}  OcaGain  #4096\n"
    );
    // JSON carries the string as it came, escaped.
    let out = anyway_control(&["tree", "--json", &addr]);
    assert_eq!(json(&out)["members"][0]["role"], evil);
    assert!(!stdout(&out).contains(['\u{9b}', '\u{202e}']), "{out:?}");
    let out = anyway_control(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        stdout(&out).contains("\ndevice name: Amp\\u{1b}]0;x\\u{7}\n"),
        "{out:?}"
    );
    let out = anyway_control(&["info", "--json", &addr]);
    assert_eq!(json(&out)["device_name"], "Amp\x1b]0;x\x07");
}

#[test]
fn empty_role_prints_no_role() {
    let addr = Script::new()
        .role(100, "")
        .members(100, &[(4096, GAIN)])
        .role(4096, "Gain")
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "(no role)  OcaBlock  #100\n  Gain  OcaGain  #4096\n"
    );
    let out = anyway_control(&["tree", "--json", &addr]);
    assert_eq!(json(&out)["role"], "");
}

#[test]
fn identity_errors_print_empty_values() {
    // Every identity getter, 3.6 included, is NotImplemented.
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[])
        .refuse(1, GET_SERIAL_NUMBER, OcaStatus::DeviceError)
        .serve()
        .to_string();
    let out = anyway_control(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "model: \nmanufacturer: \nserial: \ndevice name: \nversion: \nobjects: 1\n"
    );
    assert_eq!(stderr(&out), "");
}

#[test]
#[allow(deprecated)] // OcaModelDescription, what such a device answers
fn identity_falls_back_to_model_description() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[])
        .refuse(1, GET_PRODUCT, OcaStatus::NotImplemented)
        .refuse(1, GET_MANUFACTURER, OcaStatus::BadMethod)
        .answer(
            1,
            GET_MODEL_DESCRIPTION,
            &(OcaModelDescription {
                manufacturer: "Maker".into(),
                name: "Model X".into(),
                version: "2.0".into(),
            },),
        )
        .answer(1, GET_SERIAL_NUMBER, &("S1".to_string(),))
        .answer(1, GET_DEVICE_NAME, &("Dev".to_string(),))
        .serve()
        .to_string();
    let out = anyway_control(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "model: Model X\nmanufacturer: Maker\nserial: S1\ndevice name: Dev\nversion: 2.0\nobjects: 1\n"
    );
}

#[test]
fn failing_root_members_exit_1() {
    let addr = Script::new()
        .role(100, "Root")
        .refuse(100, GET_MEMBERS, OcaStatus::DeviceError)
        .serve()
        .to_string();
    for command in ["tree", "info"] {
        let out = anyway_control(&[command, &addr]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert_eq!(
            stderr(&out),
            format!(
                "anyway-control: {addr}: cannot read the members of the root block: the device answered DeviceError\n"
            )
        );
    }
}

#[test]
fn failing_deeper_members_is_a_note() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, BLOCK), (4097, GAIN)])
        .role(4096, "Ch")
        .refuse(4096, GET_MEMBERS, OcaStatus::DeviceError)
        .role(4097, "G")
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Ch  OcaBlock  #4096\n  G  OcaGain  #4097\n"
    );
    assert_eq!(
        stderr(&out),
        "anyway-control: cannot read the members of #4096: the device answered DeviceError\n"
    );
}

#[test]
fn block_listing_itself_ends_there() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, BLOCK)])
        .role(4096, "Loop")
        .members(4096, &[(4096, BLOCK), (100, BLOCK), (4097, GAIN)])
        .role(4097, "G")
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Loop  OcaBlock  #4096\n    G  OcaGain  #4097\n"
    );
    assert_eq!(
        stderr(&out),
        "anyway-control: skipped 2 repeated listings of objects already in the tree\n"
    );
    let out = anyway_control(&["info", &addr]);
    assert!(stdout(&out).ends_with("objects: 3\n"), "{out:?}");
}

#[test]
fn object_under_two_blocks_prints_once() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, BLOCK), (4097, BLOCK)])
        .role(4096, "A")
        .role(4097, "B")
        .members(4096, &[(4098, GAIN)])
        .members(4097, &[(4098, GAIN), (4099, GAIN)])
        .role(4098, "Shared")
        .role(4099, "Own")
        .serve()
        .to_string();
    let out = anyway_control(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  A  OcaBlock  #4096\n    Shared  OcaGain  #4098\n  B  OcaBlock  #4097\n    Own  OcaGain  #4099\n"
    );
    assert_eq!(
        stderr(&out),
        "anyway-control: skipped 1 repeated listing of objects already in the tree\n"
    );
}

/// The amplifier's channel 1 gain.
const GAIN_1: &str = "#4097";

#[test]
fn get_one_property() {
    let addr = amp().to_string();
    let out = anyway_control(&["get", &addr, "Ch 1/Gain", "Gain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "0\n");
    assert_eq!(stderr(&out), "");
    // Segments and names match in any case; an object number needs no walk.
    for target in ["ch 1/GAIN", GAIN_1, "4097"] {
        let out = anyway_control(&["get", &addr, target, "gain"]);
        assert_eq!(stdout(&out), "0\n", "{target}: {out:?}");
    }
    let out = anyway_control(&["get", &addr, "/", "Role"]);
    assert_eq!(stdout(&out), "\"\"\n", "{out:?}");
    let out = anyway_control(&["get", "--json", &addr, "Ch 1/Gain", "Gain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        json(&out),
        serde_json::json!({"name": "Gain", "value": 0, "min": -80, "max": 12})
    );
}

#[test]
fn get_all_properties_shows_limits() {
    let addr = amp().to_string();
    let out = anyway_control(&["get", &addr, "Ch 1/Gain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = stdout(&out);
    assert!(text.contains("\nGain: 0  (min -80, max 12)\n"), "{text}");
    assert!(text.contains("\nRole: \"Gain\"\n"), "{text}");
    assert!(text.contains("\nOwner: 4096\n"), "{text}");
    let out = anyway_control(&["get", "--json", &addr, "Ch 1/Gain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let all = json(&out);
    assert_eq!(all["ono"], 4097);
    assert_eq!(all["class"], "OcaGain");
    let props = all["properties"].as_array().unwrap();
    assert!(
        props.contains(&serde_json::json!({"name": "Gain", "value": 0, "min": -80, "max": 12})),
        "{all}"
    );
    assert!(
        props.contains(&serde_json::json!({"name": "Role", "value": "Gain"})),
        "{all}"
    );
}

#[test]
fn get_all_marks_refused_properties() {
    let addr = Script::new()
        .answer(
            4096,
            CLASS_IDENTIFICATION,
            &(OcaClassIdentification {
                class_id: OcaClassID(GAIN.to_vec()),
                class_version: 2,
            },),
        )
        .role(4096, "Evil\n\u{202e}")
        .answer(4096, GET_GAIN, &(-3.0f32, -10.0f32, 10.0f32))
        .refuse(4096, GET_LABEL, OcaStatus::DeviceError)
        .serve()
        .to_string();
    let out = anyway_control(&["get", &addr, "4096"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = stdout(&out);
    assert!(text.contains("\nGain: -3  (min -10, max 10)\n"), "{text}");
    assert!(text.contains("\nLabel: ! DeviceError\n"), "{text}");
    assert!(text.contains("\nEnabled: ! NotImplemented\n"), "{text}");
    assert!(text.contains("\nRole: \"Evil\\n\\u202e\"\n"), "{text}");
    let out = anyway_control(&["get", "--json", &addr, "4096"]);
    let props = json(&out)["properties"].clone();
    assert!(
        props
            .as_array()
            .unwrap()
            .contains(&serde_json::json!({"name": "Label", "error": "DeviceError"})),
        "{props}"
    );
    // One property the device refuses is exit 1.
    let out = anyway_control(&["get", &addr, "4096", "Label"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stderr(&out).contains("DeviceError"), "{out:?}");
}

#[test]
fn set_then_reads_back() {
    let addr = amp().to_string();
    let out = anyway_control(&["set", &addr, "Ch 1/Gain", "Gain", "-6"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "-6\n");
    assert_eq!(stderr(&out), "");
    let out = anyway_control(&["get", &addr, "Ch 1/Gain", "Gain"]);
    assert_eq!(stdout(&out), "-6\n");
    // Channel 2 is untouched.
    let out = anyway_control(&["get", &addr, "Ch 2/Gain", "Gain"]);
    assert_eq!(stdout(&out), "0\n");
    let out = anyway_control(&["set", "--json", &addr, "Ch 1/Mute", "State", "Muted"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        json(&out),
        // An enum by its number in JSON (the one value form,
        // anyway_control_client::json::value); by name in text.
        serde_json::json!({"name": "State", "value": 1})
    );
    let out = anyway_control(&["get", &addr, "Ch 1/Mute", "State"]);
    assert_eq!(stdout(&out), "Muted\n");
}

#[test]
fn set_out_of_range_exits_1() {
    let addr = amp().to_string();
    let out = anyway_control(&["set", &addr, "Ch 1/Gain", "Gain", "20"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).contains("ParameterOutOfRange"), "{out:?}");
    let out = anyway_control(&["get", &addr, "Ch 1/Gain", "Gain"]);
    assert_eq!(stdout(&out), "0\n");
}

#[test]
fn set_read_only_property_is_usage_error() {
    let addr = amp().to_string();
    let out = anyway_control(&["set", &addr, "Ch 1/Gain", "Role", "x"]);
    assert_eq!(out.status.code(), Some(64), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).contains("Role cannot be set"), "{out:?}");
}

#[test]
fn bad_value_or_name_is_usage_error() {
    let addr = amp().to_string();
    for (args, expected) in [
        (&["set", &addr, "Ch 1/Gain", "Gain", "loud"][..], "a number"),
        (
            &["set", &addr, "Ch 1/Mute", "State", "Maybe"][..],
            "Muted, Unmuted or a number",
        ),
        (
            &["get", &addr, "Ch 1/Gain", "Volume"][..],
            "OcaGain has no property Volume",
        ),
        (
            &["call", &addr, GAIN_1, "Explode"][..],
            "OcaGain has no method Explode",
        ),
        (
            &["call", &addr, GAIN_1, "SetGain"][..],
            "SetGain takes 1 input, not 0",
        ),
        (&["call", &addr, GAIN_1, "SetGain", "x"][..], "a number"),
    ] {
        let out = anyway_control(args);
        assert_eq!(out.status.code(), Some(64), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert!(stderr(&out).contains(expected), "{args:?}: {out:?}");
    }
    let out = anyway_control(&["get", &addr, "Ch 1/Gain", "Gain"]);
    assert_eq!(stdout(&out), "0\n");
}

#[test]
fn call_method_with_argument() {
    let addr = amp().to_string();
    let out = anyway_control(&["call", &addr, GAIN_1, "SetGain", "3"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "");
    let out = anyway_control(&["call", &addr, GAIN_1, "GetGain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "3\n-80\n12\n");
    let out = anyway_control(&["call", "--json", &addr, GAIN_1, "GetGain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(json(&out), serde_json::json!([3, -80, 12]));
    let out = anyway_control(&["call", &addr, GAIN_1, "SetGain", "-100"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stderr(&out).contains("ParameterOutOfRange"), "{out:?}");
}

#[test]
fn unknown_path_exits_1() {
    let addr = amp().to_string();
    for path in ["Ch 3/Gain", "Ch 1/Gain/More", "Gain"] {
        let out = anyway_control(&["get", &addr, path, "Gain"]);
        assert_eq!(out.status.code(), Some(1), "{path}: {out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert!(
            stderr(&out).contains(&format!("no object at \"{path}\"")),
            "{out:?}"
        );
    }
}

#[test]
fn ambiguous_path_names_both_objects() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN), (4097, GAIN), (4098, BLOCK)])
        .role(4096, "G")
        .role(4097, "G")
        .role(4098, "")
        .members(4098, &[(4099, GAIN)])
        .role(4099, "Inner")
        .answer(4099, GET_GAIN, &(1.5f32, -10.0f32, 10.0f32))
        .serve()
        .to_string();
    let out = anyway_control(&["get", &addr, "G", "Gain"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = stderr(&out);
    assert!(err.contains("#4096") && err.contains("#4097"), "{err}");
    // An empty role is an empty segment.
    let out = anyway_control(&["get", &addr, "/Inner", "Gain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "1.5\n");
}

/// A scripted device whose object 4096 is of class `class_id`.
fn object_of(class_id: &[u16]) -> Script {
    Script::new().answer(
        4096,
        CLASS_IDENTIFICATION,
        &(OcaClassIdentification {
            class_id: OcaClassID(class_id.to_vec()),
            class_version: 2,
        },),
    )
}

#[test]
fn value_that_cannot_be_sent_is_usage_error() {
    // OcaTimeSource's TimeDeliveryMechanism is a 1-byte enum open from 128;
    // the device hangs up if the setter reaches it.
    let addr = object_of(&[1, 2, 16])
        .hang_up(4096, SET_TIME_DELIVERY)
        .serve()
        .to_string();
    let out = anyway_control(&["set", &addr, "4096", "TimeDeliveryMechanism", "300"]);
    assert_eq!(out.status.code(), Some(64), "{out:?}");
    assert!(stderr(&out).contains("from 128 to 255"), "{out:?}");
    // An over-long label, on the amplifier.
    let addr = amp().to_string();
    let long = "x".repeat(65_536);
    let out = anyway_control(&["set", &addr, "Ch 1/Gain", "Label", &long]);
    assert_eq!(out.status.code(), Some(64), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).contains("at most 65535 characters"), "{out:?}");
    let out = anyway_control(&["get", &addr, "Ch 1/Gain", "Label"]);
    assert_eq!(stdout(&out), "\"Gain\"\n");
}

#[test]
fn float_out_of_range_is_usage_error() {
    let addr = amp().to_string();
    for value in ["1e39", "infinity"] {
        let out = anyway_control(&["set", &addr, "Ch 1/Gain", "Gain", value]);
        assert_eq!(out.status.code(), Some(64), "{value}: {out:?}");
        assert!(stderr(&out).contains("or inf, -inf or nan"), "{out:?}");
    }
    // The words are taken, in any case, and sent: this device refuses them.
    let out = anyway_control(&["set", &addr, "Ch 1/Gain", "Gain", "-INF"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stderr(&out).contains("ParameterOutOfRange"), "{out:?}");
}

#[test]
fn set_read_back_refused_prints_what_was_sent() {
    let addr = object_of(GAIN)
        .answer(4096, SET_GAIN, &())
        .refuse(4096, GET_GAIN, OcaStatus::DeviceError)
        .serve()
        .to_string();
    let out = anyway_control(&["set", &addr, "4096", "Gain", "1.5"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "1.5\n");
    let err = stderr(&out);
    assert!(
        err.contains("could not be read back") && err.contains("DeviceError"),
        "{err}"
    );
    assert!(err.contains("printing the value sent"), "{err}");
    let out = anyway_control(&["set", "--json", &addr, "4096", "Gain", "1.5"]);
    assert_eq!(
        json(&out),
        serde_json::json!({"name": "Gain", "value": 1.5, "read_back": false})
    );
}

#[test]
fn set_read_back_lost_exits_2() {
    let addr = object_of(GAIN)
        .answer(4096, SET_GAIN, &())
        .hang_up(4096, GET_GAIN)
        .serve()
        .to_string();
    let out = anyway_control(&["set", &addr, "4096", "Gain", "1.5"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(stderr(&out).contains("accepted the write"), "{out:?}");
}

#[test]
fn set_json_has_limits() {
    let addr = amp().to_string();
    let out = anyway_control(&["set", "--json", &addr, "Ch 1/Gain", "Gain", "-3"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        json(&out),
        serde_json::json!({"name": "Gain", "value": -3, "min": -80, "max": 12})
    );
}

#[test]
fn call_with_opaque_input_is_refused() {
    // OcaBlockFactory's DefineProtoControlObject ends in an input of no
    // fixed layout; the device hangs up if the call reaches it.
    let addr = object_of(&[1, 1, 4])
        .hang_up(4096, DEFINE_PROTO_CONTROL_OBJECT)
        .serve()
        .to_string();
    for args in [
        &["4096", "DefineProtoControlObject"][..],
        &["4096", "DefineProtoControlObject", "1", "2"][..],
    ] {
        let out = anyway_control(&[&["call", &addr][..], args].concat());
        assert_eq!(out.status.code(), Some(64), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert!(
            stderr(&out).contains("DefineProtoControlObject takes an input of no fixed layout; it cannot be called from the command line"),
            "{out:?}"
        );
    }
}

#[test]
fn tree_over_tcp_scheme_equals_tree_without() {
    let addr = amp().to_string();
    let plain = anyway_control(&["tree", &addr]);
    let scheme = anyway_control(&["tree", &format!("tcp://{addr}")]);
    assert_eq!(plain.status.code(), Some(0), "{plain:?}");
    assert_eq!(scheme.status.code(), plain.status.code(), "{scheme:?}");
    assert_eq!(stdout(&scheme), stdout(&plain));
    assert_eq!(stderr(&scheme), "");
}

#[test]
fn get_and_set_over_tcp_scheme() {
    let addr = amp().to_string();
    let url = format!("tcp://{addr}");
    let out = anyway_control(&["set", &url, "Ch 1/Gain", "Gain", "-6"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout(&out), "-6\n");
    let out = anyway_control(&["get", &addr, "Ch 1/Gain", "Gain"]);
    assert_eq!(stdout(&out), "-6\n");
}

#[test]
fn unsupported_device_forms_exit_64_without_touching_the_network() {
    for device in [
        "udp://127.0.0.1:1",
        "wss://127.0.0.1:1",
        "ws://127.0.0.1:0",
        "h:port",
    ] {
        for command in ["info", "tree", "watch"] {
            let started = std::time::Instant::now();
            let out = anyway_control(&[command, "--timeout", "30", device]);
            assert_eq!(out.status.code(), Some(64), "{command} {device}: {out:?}");
            assert!(out.stdout.is_empty(), "{command} {device}: {out:?}");
            assert!(
                stderr(&out).contains("tcp://host:port") && stderr(&out).contains("ws://host"),
                "{command} {device}: {out:?}"
            );
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
        }
    }
}

/// A name (a character no host name has, or `--instance`) goes to
/// DNS-SD: here, with multicast DNS off, exit 2 at once, nothing sent.
#[test]
fn a_name_is_looked_for_by_dns_sd() {
    for args in [
        &["info", "Amp 1"][..],
        &["tree", "Virtual Amp (2)"][..],
        &["get", "--instance", "Amp: 1", "/"][..],
        &["watch", "Amp 1", "--timeout", "30"][..],
        &["browse"][..],
    ] {
        let started = std::time::Instant::now();
        let out = anyway_control(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert!(
            stderr(&out).contains("ANYWAY_CONTROL_NO_MDNS"),
            "{args:?}: {out:?}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }
    // --no-mdns says the same, with or without the variable, before or
    // after the command.
    for args in [
        &["--no-mdns", "info", "Amp 1"][..],
        &["browse", "--no-mdns"][..],
    ] {
        let out = run::on_simulated_network("Amp 1,amp-1.local,192.0.2.10,65000")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(stderr(&out).contains("--no-mdns"), "{args:?}: {out:?}");
    }
}

/// What could be an address or a host name with its port forgotten is
/// exit 64, before anything is sent, never a multicast query: on the
/// simulated network, nothing is even looked for.
#[test]
fn a_host_without_port_is_exit_64() {
    for device in [
        "192.0.2.10",
        "localhost",
        "amp.local",
        "Amp1",
        "[::1]",
        "::1",
    ] {
        for command in ["info", "watch"] {
            let out = run::on_simulated_network("Amp1,amp-1.local,192.0.2.10,65000")
                .args([command, device])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(64), "{command} {device}: {out:?}");
            assert!(
                stderr(&out).contains("needs :port, or use --instance NAME"),
                "{command} {device}: {out:?}"
            );
        }
    }
}

/// The process's exit status for a name not found: 2, the names seen
/// listed (the simulated network, through the test-hooks build).
#[test]
fn not_found_exit_2() {
    let out = run::on_simulated_network(
        "Virtual Amp,amp-1.local,192.0.2.10,65000;Desk Amp,desk.local,192.0.2.20,65000",
    )
    .args(["info", "Stage Left Amp"])
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(
        stderr(&out).contains("seen (2):\n  \"Desk Amp\"\n  \"Virtual Amp\""),
        "{out:?}"
    );
}

/// Two hosts claiming one name, on the two links: exit 2, each host
/// with its address; nothing connected to.
#[test]
fn ambiguous_exit_2() {
    let out = run::on_simulated_network(
        "Virtual Amp,amp-1.local,192.0.2.10,65000,2;Virtual Amp,amp-2.local,192.0.2.11,65000,3",
    )
    .args(["tree", "Virtual Amp"])
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let err = stderr(&out);
    assert!(
        err.contains("2 hosts claim the name \"Virtual Amp\""),
        "{err}"
    );
    assert!(err.contains("amp-1.local  tcp://192.0.2.10:65000"), "{err}");
    assert!(err.contains("amp-2.local  tcp://192.0.2.11:65000"), "{err}");
}

/// `anyway-control browse --json` from the program: a version, then the devices.
#[test]
fn browse_json() {
    let out = run::on_simulated_network("Virtual Amp,amp-1.local,192.0.2.10,65000")
        .args(["browse", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["version"], 1);
    assert_eq!(v["devices"][0]["instance"], "Virtual Amp");
    assert_eq!(v["devices"][0]["device"], "tcp://192.0.2.10:65000");
}

/// Found by name on the simulated network, then connected to for real:
/// the amplifier on 127.0.0.1, seen on the loopback link.
#[test]
fn a_name_found_is_connected_to() {
    let port = amp().port();
    let spec = format!("Virtual Amp,amp-1.local,127.0.0.1,{port},1");
    let out = run::on_simulated_network(&spec)
        .args(["info", "Virtual Amp"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        stdout(&out).contains("device name: Virtual Amp\n"),
        "{out:?}"
    );
    let out = run::on_simulated_network(&spec)
        .args(["get", "--instance", "virtual amp", "Ch 1/Gain", "Gain"])
        .output()
        .unwrap();
    assert_eq!(stdout(&out), "0\n", "{out:?}");
}

#[test]
fn messages_name_the_device_without_the_scheme() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let out = anyway_control(&["info", "--timeout", "2", &format!("tcp://127.0.0.1:{port}")]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let text = stderr(&out);
    assert!(text.contains(&format!("127.0.0.1:{port}")), "{text}");
    assert!(!text.contains("tcp://"), "{text}");
}

/// Every command takes a `ws://` URL where it takes a TCP address, with
/// the same output.
#[test]
fn ws_url_works_where_an_address_does() {
    let (tcp, web) = amp_both();
    let (tcp, url) = (tcp.to_string(), format!("ws://{web}/"));
    for args in [
        &["tree"][..],
        &["tree", "--json"],
        &["info"],
        &["info", "--json"],
    ] {
        let run = |device: &str| {
            let mut a = args.to_vec();
            a.push(device);
            anyway_control(&a)
        };
        let (over_tcp, over_ws) = (run(&tcp), run(&url));
        assert_eq!(over_ws.status.code(), Some(0), "{args:?}: {over_ws:?}");
        assert_eq!(stdout(&over_ws), stdout(&over_tcp), "{args:?}");
    }
    let out = anyway_control(&["set", &url, "Ch 1/Gain", "Gain", "-6"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let out = anyway_control(&["get", &url, "Ch 1/Gain", "Gain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(stdout(&out).contains("-6"), "{out:?}");
    // And over TCP, the same device: the write was the device's.
    let out = anyway_control(&["get", &tcp, "Ch 1/Gain", "Gain"]);
    assert!(stdout(&out).contains("-6"), "{out:?}");
    let out = anyway_control(&["call", &url, "Ch 1/Gain", "GetGain"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    // The mirror, as `watch` runs it: the starting value of one object.
    let out = anyway_control(&["watch", &url, "Ch 1/Gain", "--timeout", "2"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(stdout(&out).contains("Ch 1/Gain.Gain = -6"), "{out:?}");
}

/// What goes wrong with a `ws://` device, as exits and words.
#[test]
fn ws_failures_are_told() {
    let (tcp, web) = amp_both();
    let says = |out: &Output, code: i32, part: &str| {
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(part), "{part:?} not in {err:?}");
    };
    // TLS: refused before anything is sent.
    let out = anyway_control(&["info", &format!("wss://{web}/")]);
    says(&out, 64, "TLS is not supported");
    for bad in [
        "ws://",
        "ws://h:0/",
        "ws://u@h/",
        "ws://h/#x",
        "ws://127.1/",
    ] {
        let out = anyway_control(&["info", bad]);
        says(&out, 64, "ws://host[:port][/path]");
    }
    // A path the listener does not serve: its 404.
    let out = anyway_control(&["info", "--timeout", "3", &format!("ws://{web}/nope")]);
    says(&out, 2, "404");
    // The TCP port is no web server.
    let out = anyway_control(&["info", "--timeout", "3", &format!("ws://{tcp}/")]);
    says(&out, 2, "cannot connect to ws://");
    // Nothing listens.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let out = anyway_control(&["info", "--timeout", "3", &format!("ws://127.0.0.1:{port}/")]);
    says(&out, 2, "cannot connect to ws://");
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("cannot connect: "),
        "{out:?}"
    );
    // A scheme with a terminal escape in it is not printed raw.
    let out = anyway_control(&["info", "w\u{1b}[2Js://h/"]);
    says(&out, 64, "scheme");
    assert!(!out.stderr.contains(&0x1b), "{out:?}");
    // Nor is a URL past the cap, or a path http would refuse.
    let out = anyway_control(&["info", &format!("ws://127.0.0.1:1/{}", "a".repeat(3000))]);
    says(&out, 64, "longer than 2048");
    let out = anyway_control(&["info", "ws://127.0.0.1:1/a`b"]);
    says(&out, 64, "path");
    // watch over a refused URL: exit 64 for a bad URL, 2 without --retry
    // when the first attempt fails.
    let out = anyway_control(&["watch", "wss://127.0.0.1:1/"]);
    says(&out, 64, "TLS");
    let out = anyway_control(&[
        "watch",
        "--timeout",
        "3",
        &format!("ws://127.0.0.1:{port}/"),
    ]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

/// What `out` wrote to stderr, after checking it is visible ASCII and
/// newlines only: nothing typed reaches the terminal raw.
fn clean_stderr(out: &Output) -> String {
    let text = String::from_utf8(out.stderr.clone()).unwrap();
    assert!(
        text.chars().all(|c| c == '\n' || (' '..='~').contains(&c)),
        "{text:?}"
    );
    text
}

/// Every argument the user typed is printed as visible ASCII wherever a
/// message quotes it: the device (a TCP host is not checked for what a
/// terminal acts on), an object path, a property or method name, a value,
/// a timeout, and the argument parser's own messages.
#[test]
fn arguments_are_escaped_where_printed() {
    let evil = "\x1b[2J\u{9b}\u{202e}\u{e4}";
    let shown = "\\u{1b}[2J\\u{9b}\\u{202e}\\u{e4}";
    let host = format!("127.0.0.1{evil}:1");
    for command in ["info", "tree"] {
        let out = anyway_control(&[command, "--timeout", "2", &host]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let text = clean_stderr(&out);
        assert!(text.contains(&format!("127.0.0.1{shown}:1")), "{text}");
    }
    let out = anyway_control(&["watch", "--timeout", "2", &host]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(clean_stderr(&out).contains(shown), "{out:?}");
    for args in [
        vec![format!("frob{evil}"), "127.0.0.1:1".to_string()],
        vec![
            "tree".into(),
            format!("--timeout{evil}"),
            "127.0.0.1:1".into(),
        ],
        vec![
            "tree".into(),
            "--timeout".into(),
            format!("s{evil}"),
            "127.0.0.1:1".into(),
        ],
        vec!["tree".into(), format!("udp://h{evil}:1")],
    ] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = anyway_control(&args);
        assert_eq!(out.status.code(), Some(64), "{args:?}: {out:?}");
        let text = clean_stderr(&out);
        assert!(!text.is_empty(), "{args:?}");
    }
    let addr = amp().to_string();
    let path = format!("Ch 1/Ga{evil}in");
    let property = format!("Gain{evil}");
    let method = format!("SetGain{evil}");
    let value = format!("1{evil}");
    let cases: [(Vec<&str>, i32, String); 5] = [
        (
            vec!["get", &addr, &path],
            1,
            format!("no object at \"Ch 1/Ga{shown}in\""),
        ),
        (
            vec!["get", &addr, "Ch 1/Gain", &property],
            64,
            format!("has no property Gain{shown}"),
        ),
        (
            vec!["call", &addr, "Ch 1/Gain", &method],
            64,
            format!("has no method SetGain{shown}"),
        ),
        (
            vec!["set", &addr, "Ch 1/Gain", "Gain", &value],
            64,
            format!("not \"1{shown}\""),
        ),
        (
            vec!["watch", "--timeout", "5", &addr, &path],
            1,
            format!("\"Ch 1/Ga{shown}in\""),
        ),
    ];
    for (args, code, want) in &cases {
        let out = anyway_control(args);
        assert_eq!(out.status.code(), Some(*code), "{args:?}: {out:?}");
        let text = clean_stderr(&out);
        assert!(text.contains(want.as_str()), "{args:?}: {text}");
    }
}
