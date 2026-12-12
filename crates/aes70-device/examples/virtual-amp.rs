//! A bare virtual amplifier: the root block holding two empty blocks,
//! "Ch 1" and "Ch 2", served over TCP on all interfaces.
//!
//! `cargo run -p aes70-device --features tokio --example virtual-amp -- [--port N]`
//!
//! Listens on port 65000 unless `--port` says otherwise; `--port 0` lets
//! the system choose. Prints `listening on <port>` once it accepts
//! connections. Ctrl-C stops it.

use aes70_device::tcp::serve_tcp;
use aes70_device::{Block, Device, DeviceInfo, Limits};
use std::process::ExitCode;

const DEFAULT_PORT: u16 = 65000;

/// The port asked for on the command line.
fn port(mut args: impl Iterator<Item = String>) -> Result<u16, String> {
    let mut port = DEFAULT_PORT;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                let value = args.next().ok_or("--port needs a value")?;
                port = value
                    .parse()
                    .map_err(|_| format!("not a port number: {value}"))?;
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    Ok(port)
}

fn virtual_amp() -> Device {
    let info = DeviceInfo {
        model: "Virtual Amp".into(),
        manufacturer: "Primo Mobile".into(),
        serial: "0001".into(),
        name: "Virtual Amp".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    };
    let mut device = Device::new(info, Limits::default());
    let root = device.root();
    for role in ["Ch 1", "Ch 2"] {
        device
            .add(root, role, Block::new())
            .expect("the root block takes members");
    }
    device
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let port = match port(std::env::args().skip(1)) {
        Ok(port) => port,
        Err(e) => {
            eprintln!("virtual-amp: {e}\nusage: virtual-amp [--port N]");
            return ExitCode::from(2);
        }
    };
    let (server, _handle) = match serve_tcp(virtual_amp(), ("0.0.0.0", port)).await {
        Ok(served) => served,
        Err(e) => {
            eprintln!("virtual-amp: cannot listen on port {port}: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("listening on {}", server.local_addr().port());
    tokio::select! {
        result = server.run() => {
            if let Err(e) = result {
                eprintln!("virtual-amp: stopped: {e}");
                return ExitCode::FAILURE;
            }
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
