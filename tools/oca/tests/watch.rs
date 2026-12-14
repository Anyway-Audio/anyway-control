// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `oca watch` against devices served in this test process on 127.0.0.1.

mod support;

use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::{Block, Device, DeviceInfo, Handle, Limits};
use aes70_net::device::{serve_tcp, DeviceHandle};
use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpListener};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use support::*;

/// How often the meter moves.
const METER_PERIOD: Duration = Duration::from_millis(50);

/// The two-channel amplifier of the `virtual-amp` example, served on an
/// ephemeral port of 127.0.0.1 by a thread of its own; with `meter`, each
/// channel's level moves every 50 ms. Gives the address, a handle, and
/// each channel's gain.
fn amp(meter: bool) -> (SocketAddr, DeviceHandle, Vec<Handle<Gain>>) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let mut device = Device::new(DeviceInfo::default(), Limits::default());
            let root = device.root();
            let mut gains = Vec::new();
            let mut levels = Vec::new();
            for role in ["Ch 1", "Ch 2"] {
                let block = device.add(root, role, Block::new()).unwrap();
                gains.push(
                    device
                        .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
                        .unwrap(),
                );
                device.add(block, "Mute", Mute::new("Mute", false)).unwrap();
                levels.push(
                    device
                        .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
                        .unwrap(),
                );
            }
            let (server, handle) = serve_tcp(device, "127.0.0.1:0").await.unwrap();
            tx.send((server.local_addr(), handle.clone(), gains))
                .unwrap();
            if meter {
                tokio::spawn(async move {
                    let mut reading = -60.0;
                    loop {
                        tokio::time::sleep(METER_PERIOD).await;
                        reading = if reading > -10.0 {
                            -60.0
                        } else {
                            reading + 1.5
                        };
                        let levels = levels.clone();
                        let r = reading;
                        let running = handle
                            .with(move |d| {
                                for (i, level) in levels.iter().enumerate() {
                                    let value = r - i as f32;
                                    d.with(*level, |l, cx| l.set_reading(cx, value));
                                }
                            })
                            .await;
                        if running.is_none() {
                            return;
                        }
                    }
                });
            }
            server.run().await.unwrap();
        });
    });
    rx.recv().unwrap()
}

/// Sets a gain from the device's side, from a plain thread.
fn set_gain(handle: &DeviceHandle, gain: Handle<Gain>, value: f32) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let set = runtime.block_on(handle.with(move |d| d.with(gain, |g, cx| g.set(cx, value))));
    assert_eq!(set, Some(Ok(())));
}

fn oca(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oca"))
        // Never multicast DNS on this machine's network: a name given
        // by mistake fails at once (exit 2) instead of browsing.
        .env("OCA_NO_MDNS", "1")
        .args(args)
        .output()
        .unwrap()
}

fn spawn(args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_oca"))
        // Never multicast DNS on this machine's network: a name given
        // by mistake fails at once (exit 2) instead of browsing.
        .env("OCA_NO_MDNS", "1")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Reads `child`'s lines until one is `line`, then sets `gain` to -6 and
/// reads the rest; the lines, and the exit code.
fn change_after(
    mut child: Child,
    line: &str,
    dev: &DeviceHandle,
    gain: Handle<Gain>,
) -> (Vec<String>, Option<i32>) {
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut lines = Vec::new();
    loop {
        let mut next = String::new();
        if out.read_line(&mut next).unwrap() == 0 {
            break;
        }
        let next = next.trim_end_matches('\n').to_string();
        let seen = next == line;
        lines.push(next);
        if seen {
            set_gain(dev, gain, -6.0);
        }
    }
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(stderr, "", "{lines:?}");
    (lines, status.code())
}

#[test]
fn watch_prints_a_change() {
    let (addr, dev, gains) = amp(false);
    let addr = addr.to_string();
    let child = spawn(&[
        "watch",
        &addr,
        "Ch 1/Gain",
        "--count",
        "1",
        "--timeout",
        "20",
    ]);
    let (lines, code) = change_after(child, "Ch 1/Gain.Gain = 0", &dev, gains[0]);
    assert_eq!(code, Some(0), "{lines:?}");
    // The starting values first, every one under the object's path.
    assert!(
        lines.contains(&"Ch 1/Gain.Role = \"Gain\"".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.iter().all(|l| l.starts_with("Ch 1/Gain.")),
        "{lines:?}"
    );
    assert_eq!(
        lines.last().map(String::as_str),
        Some("Ch 1/Gain.Gain = -6")
    );
}

#[test]
fn watch_json_prints_objects() {
    let (addr, dev, gains) = amp(false);
    let addr = addr.to_string();
    let child = spawn(&[
        "watch",
        "--json",
        &addr,
        "#4097",
        "--count",
        "1",
        "--timeout",
        "20",
    ]);
    let start = r#"{"ono":4097,"path":"Ch 1/Gain","property":"Gain","value":0.0}"#;
    let (lines, code) = change_after(child, start, &dev, gains[0]);
    assert_eq!(code, Some(0), "{lines:?}");
    let last: serde_json::Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    assert_eq!(
        last,
        serde_json::json!({"ono": 4097, "path": "Ch 1/Gain", "property": "Gain", "value": -6.0})
    );
}

#[test]
fn watch_all_shows_the_meter_moving() {
    let (addr, _dev, _gains) = amp(true);
    let out = oca(&[
        "watch",
        &addr.to_string(),
        "--count",
        "5",
        "--timeout",
        "20",
    ]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    // Starting values of every object, in ascending object number.
    let gain_1 = lines.iter().position(|l| *l == "Ch 1/Gain.Gain = 0");
    let mute_2 = lines.iter().position(|l| *l == "Ch 2/Mute.State = Unmuted");
    assert!(gain_1.unwrap() < mute_2.unwrap(), "{text}");
    assert!(lines.contains(&"/.Role = \"Root\""), "{text}");
    // Then five changes, all of them the meters.
    assert!(lines.len() > 5, "{text}");
    for line in &lines[lines.len() - 5..] {
        let (name, value) = line.split_once(" = ").unwrap();
        assert!(
            name == "Ch 1/Level.Reading" || name == "Ch 2/Level.Reading",
            "{text}"
        );
        assert!(value.parse::<f32>().is_ok(), "{text}");
    }
}

/// A reader that goes away ends the command quietly.
#[test]
fn closed_stdout_ends_watch_with_0() {
    let (addr, _dev, _gains) = amp(true);
    let mut child = spawn(&["watch", &addr.to_string(), "--timeout", "20"]);
    let started = Instant::now();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    assert!(!first.is_empty());
    drop(out);
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(stderr, "");
}

#[test]
fn watch_until_timeout_exits_0_once_connected() {
    let (addr, _dev, _gains) = amp(false);
    let started = Instant::now();
    let out = oca(&["watch", &addr.to_string(), "Ch 2/Mute", "--timeout", "1"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().lines().last(),
        Some("Ch 2/Mute.State = Unmuted")
    );
}

#[test]
fn watch_unreachable_exits_2() {
    // A port nothing listens on: bound, then let go.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr = format!("127.0.0.1:{port}");
    let started = Instant::now();
    let out = oca(&["watch", &addr]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(String::from_utf8(out.stderr).unwrap().contains(&addr));
    assert!(started.elapsed() < Duration::from_secs(5));
    // With --retry it keeps trying, until the timeout.
    let out = oca(&["watch", &addr, "--retry", "--timeout", "0.5"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn watch_unknown_or_ambiguous_path_exits_1() {
    let (addr, _dev, _gains) = amp(false);
    let out = oca(&["watch", &addr.to_string(), "Ch 3/Gain", "--timeout", "20"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("no object at \"Ch 3/Gain\""),
        "unknown path"
    );
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN), (4097, GAIN)])
        .role(4096, "A")
        .role(4097, "A")
        .serve()
        .to_string();
    let out = oca(&["watch", &addr, "A", "--timeout", "20"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("#4096, #4097"), "{stderr}");
    // Ambiguous in a middle segment, though only one "A" has an "X".
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, BLOCK), (4097, GAIN)])
        .role(4096, "A")
        .role(4097, "A")
        .members(4096, &[(4098, GAIN)])
        .role(4098, "X")
        .serve()
        .to_string();
    let out = oca(&["watch", &addr, "A/X", "--timeout", "20"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("\"A\" in \"A/X\" names 2 objects: #4096, #4097"),
        "{stderr}"
    );
}

#[test]
fn watch_escapes_device_strings() {
    let evil = "Evil\n\x1b[31m";
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN)])
        .role(4096, evil)
        .answer(4096, GET_GAIN, &(-3.0f32, -10.0f32, 10.0f32))
        .serve()
        .to_string();
    let out = oca(&["watch", &addr, "#4096", "--timeout", "1"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Evil\\n\\u{1b}[31m.Gain = -3\n"), "{text}");
    assert!(text.contains(".Role = \"Evil\\n\\u001b[31m\"\n"), "{text}");
}

#[test]
fn watch_prints_unreadable_values() {
    let addr = Script::new()
        .role(100, "Root")
        .members(100, &[(4096, GAIN)])
        .role(4096, "G")
        .answer(4096, GET_GAIN, &(-3.0f32, -10.0f32, 10.0f32))
        .refuse(
            4096,
            GET_LABEL,
            aes70_controller::model::OcaStatus::DeviceError,
        )
        .serve()
        .to_string();
    let out = oca(&["watch", &addr, "G", "--timeout", "1"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("\nG.Label unreadable (DeviceError)\n"),
        "{text}"
    );
    assert!(text.contains("\nG.Gain = -3\n"), "{text}");
    let out = oca(&["watch", "--json", &addr, "G", "--timeout", "1"]);
    let text = String::from_utf8(out.stdout).unwrap();
    let label = text
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .find(|j| j["property"] == "Label")
        .expect("a Label line");
    assert_eq!(
        label,
        serde_json::json!({"ono": 4096, "path": "G", "property": "Label", "unreadable": "DeviceError"})
    );
}

#[test]
fn watch_over_tcp_scheme_prints_a_change() {
    let (addr, dev, gains) = amp(false);
    let url = format!("tcp://{addr}");
    let child = spawn(&[
        "watch",
        &url,
        "Ch 1/Gain",
        "--count",
        "1",
        "--timeout",
        "20",
    ]);
    let (lines, code) = change_after(child, "Ch 1/Gain.Gain = 0", &dev, gains[0]);
    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(
        lines.last().map(String::as_str),
        Some("Ch 1/Gain.Gain = -6")
    );
}
