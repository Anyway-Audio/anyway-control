//! The built `oca` binary against a two-channel amplifier served in this
//! test process on 127.0.0.1.

mod support;

#[allow(deprecated)]
use aes70_controller::model::OcaModelDescription;
use aes70_controller::model::OcaStatus;
use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::tcp::serve_tcp;
use aes70_device::{Block, Device, DeviceInfo, Limits};
use std::net::{SocketAddr, TcpListener};
use std::process::{Command, Output};
use std::sync::mpsc;
use std::thread;
use support::*;

/// A device built as the `virtual-amp` example builds it, served on an
/// ephemeral port of 127.0.0.1 by a thread of its own for the rest of the
/// test process.
fn amp() -> SocketAddr {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let info = DeviceInfo {
                model: "Virtual Amp".into(),
                manufacturer: "Primo Mobile".into(),
                serial: "0001".into(),
                name: "Virtual Amp".into(),
                version: "1.2.3".into(),
            };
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
            let (server, _handle) = serve_tcp(device, "127.0.0.1:0").await.unwrap();
            tx.send(server.local_addr()).unwrap();
            server.run().await.unwrap();
        });
    });
    rx.recv().unwrap()
}

fn oca(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oca"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn tree_of_two_channel_amp() {
    let addr = amp().to_string();
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n\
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
    let out = oca(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "model: Virtual Amp\n\
         manufacturer: Primo Mobile\n\
         serial: 0001\n\
         device name: Virtual Amp\n\
         version: 1.2.3\n\
         objects: 9\n"
    );
    let out = oca(&["info", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let info: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        info,
        serde_json::json!({
            "model": "Virtual Amp",
            "manufacturer": "Primo Mobile",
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
        let out = oca(&[command, "--timeout", "2", &addr]);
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
        let out = oca(args);
        assert_eq!(out.status.code(), Some(64), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    }
}

#[test]
fn json_tree_parses() {
    let addr = amp().to_string();
    let out = oca(&["tree", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let tree: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let leaf = |ono: u32, role: &str, class: &str, class_id: &[u16]| {
        serde_json::json!({
            "ono": ono, "role": role, "class": class, "class_id": class_id,
            "exact": true, "members": [],
        })
    };
    let channel = |ono: u32, role: &str| {
        serde_json::json!({
            "ono": ono, "role": role, "class": "OcaBlock", "class_id": [1, 1, 3],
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
            "ono": 100, "role": "Root", "class": "OcaBlock", "class_id": [1, 1, 3],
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
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  A  OcaGain  #4096\n  ?  OcaGain  #4097\n"
    );
    assert_eq!(stderr(&out), "");
    let out = oca(&["tree", "--json", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let tree = json(&out);
    assert_eq!(tree["members"][0]["role"], "A");
    assert_eq!(tree["members"][1]["role"], serde_json::Value::Null);
}

#[test]
fn control_characters_are_escaped() {
    let evil = "Evil\n  Fake  OcaGain  #1\x1b[31m\t\r\\\u{202e}";
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN)])
        .role(4096, evil)
        .answer(1, GET_DEVICE_NAME, &("Amp\x1b]0;x\x07".to_string(),))
        .serve()
        .to_string();
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Evil\\n  Fake  OcaGain  #1\\u{1b}[31m\\t\\r\\\\\\u{202e}  OcaGain  #4096\n"
    );
    // JSON carries the string as it came.
    let out = oca(&["tree", "--json", &addr]);
    assert_eq!(json(&out)["members"][0]["role"], evil);
    let out = oca(&["info", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        stdout(&out).contains("\ndevice name: Amp\\u{1b}]0;x\\u{7}\n"),
        "{out:?}"
    );
    let out = oca(&["info", "--json", &addr]);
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
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "(no role)  OcaBlock  #100\n  Gain  OcaGain  #4096\n"
    );
    let out = oca(&["tree", "--json", &addr]);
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
    let out = oca(&["info", &addr]);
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
    let out = oca(&["info", &addr]);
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
        let out = oca(&[command, &addr]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert_eq!(
            stderr(&out),
            format!(
                "oca: {addr}: cannot read the members of the root block: the device answered DeviceError\n"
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
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Ch  OcaBlock  #4096\n  G  OcaGain  #4097\n"
    );
    assert_eq!(
        stderr(&out),
        "oca: cannot read the members of #4096: the device answered DeviceError\n"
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
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  Loop  OcaBlock  #4096\n    G  OcaGain  #4097\n"
    );
    assert_eq!(
        stderr(&out),
        "oca: skipped 2 repeated listings of objects already in the tree\n"
    );
    let out = oca(&["info", &addr]);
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
    let out = oca(&["tree", &addr]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        stdout(&out),
        "Root  OcaBlock  #100\n  A  OcaBlock  #4096\n    Shared  OcaGain  #4098\n  B  OcaBlock  #4097\n    Own  OcaGain  #4099\n"
    );
    assert_eq!(
        stderr(&out),
        "oca: skipped 1 repeated listing of objects already in the tree\n"
    );
}
