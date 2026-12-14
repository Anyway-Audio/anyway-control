// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A virtual amplifier served over TCP on all interfaces. The root block
//! holds two channel blocks, "Ch 1" and "Ch 2"; each holds a gain "Gain"
//! (-80 to +12 dB, starting at 0 dB), a mute "Mute" and a level sensor
//! "Level" (-120 to +20 dB).
//!
//! The example's own code, not the library, couples them: ten times a
//! second it sets each channel's level to
//! `-18 + 12 sin(2 pi t / 4 s + channel pi / 2) + gain` dB (channel 0 or 1),
//! or -120 dB when the channel is muted, through `DeviceHandle::with`, so
//! that subscribed controllers see a moving meter.
//!
//! `cargo run -p aes70-net --features device --example virtual-amp -- [--port N] [--bind IP] [--web ADDR]`
//!
//! Listens on port 65000 unless `--port` says otherwise; `--port 0` lets
//! the system choose. `--bind IP` is the address of the TCP listener
//! (default 0.0.0.0, all interfaces). Prints `listening on <port>` once it
//! accepts connections. Ctrl-C stops it.
//!
//! With `--web ADDR` (an address and port, as `127.0.0.1:0`; needs the
//! feature `web`: `--features web`) it also runs a web listener there,
//! with no page: the WebSocket upgrade to OCP.1 at `/`, for controllers
//! such as `oca ws://127.0.0.1:PORT/`, and prints
//! `web listening on <port>`. The listener's rules about `Host` and
//! `Origin` are the library's defaults (see `aes70_net::web`).

use aes70_device::controls::{Gain, LevelSensor, Mute};
use aes70_device::{Block, Device, DeviceInfo, Handle, Limits};
use aes70_net::device::{serve_tcp, DeviceHandle, Server};
use std::f32::consts::PI;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::time::Duration;
use tokio::time::{interval, Instant, MissedTickBehavior};

const DEFAULT_PORT: u16 = 65000;

/// How often the levels are updated.
const METER_PERIOD: Duration = Duration::from_millis(100);

/// One channel's objects.
#[derive(Clone, Copy)]
struct Channel {
    gain: Handle<Gain>,
    mute: Handle<Mute>,
    level: Handle<LevelSensor>,
}

/// What the command line asks for.
struct Options {
    port: u16,
    bind: IpAddr,
    web: Option<SocketAddr>,
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        port: DEFAULT_PORT,
        bind: Ipv4Addr::UNSPECIFIED.into(),
        web: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                let value = args.next().ok_or("--port needs a value")?;
                options.port = value
                    .parse()
                    .map_err(|_| format!("not a port number: {value}"))?;
            }
            "--bind" => {
                let value = args.next().ok_or("--bind needs a value")?;
                options.bind = value
                    .parse()
                    .map_err(|_| format!("not an IP address: {value}"))?;
            }
            "--web" => {
                let value = args.next().ok_or("--web needs a value")?;
                options.web = Some(
                    value
                        .parse()
                        .map_err(|_| format!("not an address and port: {value}"))?,
                );
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    Ok(options)
}

/// The server: TCP on `bind:port`, and the web listener when asked for.
async fn serve(device: Device, o: &Options) -> Result<(Server, DeviceHandle), String> {
    let tcp = SocketAddr::new(o.bind, o.port);
    match o.web {
        None => serve_tcp(device, tcp)
            .await
            .map_err(|e| format!("cannot listen on {tcp}: {e}")),
        #[cfg(feature = "web")]
        Some(web) => Server::builder(device)
            .tcp(tcp)
            .web(web, aes70_net::web::WebOptions::new(&[]))
            .start()
            .await
            .map_err(|e| format!("cannot listen on {tcp} and {web}: {e}")),
        #[cfg(not(feature = "web"))]
        Some(_) => Err("--web needs the feature web: cargo run -p aes70-net --features web --example virtual-amp".into()),
    }
}

fn virtual_amp() -> (Device, Vec<Channel>) {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Primo Mobile".into();
    info.serial = "0001".into();
    info.name = "Virtual Amp".into();
    info.version = env!("CARGO_PKG_VERSION").into();
    let mut device = Device::new(info, Limits::default());
    let root = device.root();
    let mut channels = Vec::new();
    for role in ["Ch 1", "Ch 2"] {
        // Adding to a block of this device never fails.
        let block = device.add(root, role, Block::new()).expect("a new block");
        let gain = device
            .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .expect("a new gain");
        let mute = device
            .add(block, "Mute", Mute::new("Mute", false))
            .expect("a new mute");
        let level = device
            .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
            .expect("a new level sensor");
        channels.push(Channel { gain, mute, level });
    }
    (device, channels)
}

/// The level of channel `index` at `t` seconds: a slow sine plus the gain
/// in dB, or the bottom of the range when muted.
fn level(index: usize, t: f32, gain: f32, muted: bool) -> f32 {
    if muted {
        return -120.0;
    }
    let phase = 2.0 * PI * t / 4.0 + index as f32 * PI / 2.0;
    -18.0 + 12.0 * phase.sin() + gain
}

/// Updates every channel's level ten times a second, until the server
/// stops.
async fn meter(handle: DeviceHandle, channels: Vec<Channel>) {
    let start = Instant::now();
    let mut tick = interval(METER_PERIOD);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let t = start.elapsed().as_secs_f32();
        let channels = channels.clone();
        let running = handle
            .with(move |device| {
                for (index, c) in channels.iter().enumerate() {
                    let gain = device.with(c.gain, |g, _| g.get());
                    let muted = device.with(c.mute, |m, _| m.is_muted());
                    let reading = level(index, t, gain, muted);
                    device.with(c.level, |l, cx| l.set_reading(cx, reading));
                }
            })
            .await;
        if running.is_none() {
            return;
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let options = match options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("virtual-amp: {e}\nusage: virtual-amp [--port N] [--bind IP] [--web ADDR]");
            return ExitCode::from(2);
        }
    };
    let (device, channels) = virtual_amp();
    let (server, handle) = match serve(device, &options).await {
        Ok(served) => served,
        Err(e) => {
            eprintln!("virtual-amp: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("listening on {}", server.local_addr().port());
    for bound in server.bound() {
        #[cfg(feature = "web")]
        if bound.kind == aes70_net::device::ListenerKind::WebSocket {
            println!("web listening on {}", bound.addr.port());
        }
        let _ = bound;
    }
    tokio::select! {
        result = server.run() => {
            if let Err(e) = result {
                eprintln!("virtual-amp: stopped: {e}");
                return ExitCode::FAILURE;
            }
        }
        () = meter(handle, channels) => {
            eprintln!("virtual-amp: the server stopped");
            return ExitCode::FAILURE;
        }
        result = tokio::signal::ctrl_c() => {
            if let Err(e) = result {
                eprintln!("virtual-amp: cannot wait for Ctrl-C: {e}");
                return ExitCode::FAILURE;
            }
            println!("stopped");
        }
    }
    ExitCode::SUCCESS
}
