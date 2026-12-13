//! The built `oca` binary against a two-channel amplifier served in this
//! test process on 127.0.0.1.

use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::tcp::serve_tcp;
use aes70_device::{Block, Device, DeviceInfo, Limits};
use std::net::{SocketAddr, TcpListener};
use std::process::{Command, Output};
use std::sync::mpsc;
use std::thread;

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
