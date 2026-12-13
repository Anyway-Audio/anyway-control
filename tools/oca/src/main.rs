//! `oca`: a command-line AES70 controller.
//!
//! `oca info <host:port>` prints the device's identity and how many
//! objects its tree holds; `oca tree <host:port>` prints the tree. Exit
//! codes: 0 ok, 1 the device answered with an error, 2 could not connect
//! or lost the connection (or no outcome within `--timeout`), 64 bad
//! usage.

mod print;
mod walk;

use aes70_controller::generated::calls::oca_device_manager;
use aes70_controller::model::object_numbers::DEVICE_MANAGER;
use aes70_controller::tcp::{connect_tcp, Client};
use aes70_controller::{Caller, Error, Limits};
use clap::{Parser, Subcommand};
use print::Info;
use std::process::ExitCode;
use std::time::Duration;
use walk::{walk, Walk, WalkError};

/// A command-line AES70 (OCA) controller.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Prints the device's model, manufacturer, serial number, name,
    /// version and how many objects its tree holds.
    Info(Target),
    /// Prints the device's object tree, from the root block down.
    Tree(Target),
}

#[derive(clap::Args)]
struct Target {
    /// The device, as host:port.
    device: String,
    /// Print JSON.
    #[arg(long)]
    json: bool,
    /// Give up after this many seconds, connecting included.
    #[arg(long, default_value = "5", value_parser = seconds)]
    timeout: Duration,
}

/// A positive number of seconds.
fn seconds(s: &str) -> Result<Duration, String> {
    let secs: f64 = s.parse().map_err(|_| format!("not a number: {s}"))?;
    if secs.is_nan() || secs <= 0.0 {
        return Err(format!("not a positive number of seconds: {s}"));
    }
    Duration::try_from_secs_f64(secs).map_err(|e| format!("{s}: {e}"))
}

/// Why a command failed: its exit code and message.
struct Failure {
    code: u8,
    message: String,
}

/// 1 when the device answered, with an error or something that does not
/// decode; 2 when there was no answer.
fn exit_code(e: &Error) -> u8 {
    match e {
        Error::Status(_) | Error::UnknownStatus(_) | Error::Decode(_) | Error::Encode(_) => 1,
        _ => 2,
    }
}

fn walk_failure(device: &str, e: WalkError) -> Failure {
    match e {
        WalkError::RootMembers(e) => Failure {
            code: exit_code(&e),
            message: format!("{device}: cannot read the members of the root block: {e}"),
        },
        WalkError::Lost(e) => Failure {
            code: 2,
            message: format!("{device}: lost the connection: {e}"),
        },
    }
}

async fn connect(target: &Target) -> Result<Client, Failure> {
    let limits = Limits {
        command_timeout_ms: u64::try_from(target.timeout.as_millis()).unwrap_or(u64::MAX),
        ..Limits::default()
    };
    connect_tcp(target.device.as_str(), limits)
        .await
        .map_err(|e| Failure {
            code: 2,
            message: format!("cannot connect to {}: {e}", target.device),
        })
}

/// The value, or empty when the device did not give it.
fn or_empty(value: Result<String, Error>) -> String {
    value.unwrap_or_default()
}

async fn info(target: &Target, client: &Client) -> Result<String, Failure> {
    let dm = DEVICE_MANAGER;
    let (product, manufacturer, serial, name, walked) = tokio::join!(
        client.call(oca_device_manager::get_product(dm)),
        client.call(oca_device_manager::get_manufacturer(dm)),
        client.call(oca_device_manager::get_serial_number(dm)),
        client.call(oca_device_manager::get_device_name(dm)),
        walk(client),
    );
    let walked = walked.map_err(|e| walk_failure(&target.device, e))?;
    notes(&walked);
    let (model, version) = match product {
        Ok(p) => (p.name, p.revision_level),
        Err(_) => Default::default(),
    };
    let info = Info {
        model,
        manufacturer: or_empty(manufacturer.map(|m| m.name)),
        serial: or_empty(serial),
        device_name: or_empty(name),
        version,
        objects: walked.count,
    };
    Ok(if target.json {
        format!("{}\n", print::info_json(&info))
    } else {
        print::info_text(&info)
    })
}

async fn tree(target: &Target, client: &Client) -> Result<String, Failure> {
    let walked = walk(client)
        .await
        .map_err(|e| walk_failure(&target.device, e))?;
    notes(&walked);
    Ok(if target.json {
        let json = print::tree_json(&walked.root);
        // A Value always serializes.
        format!(
            "{}\n",
            serde_json::to_string_pretty(&json).unwrap_or_default()
        )
    } else {
        print::tree_text(&walked.root)
    })
}

/// What the walk left out, on stderr.
fn notes(walked: &Walk) {
    for note in &walked.notes {
        eprintln!("oca: {note}");
    }
}

async fn run(command: &Command) -> Result<String, Failure> {
    let target = match command {
        Command::Info(t) | Command::Tree(t) => t,
    };
    let work = async {
        let client = connect(target).await?;
        let out = match command {
            Command::Info(_) => info(target, &client).await,
            Command::Tree(_) => tree(target, &client).await,
        };
        client.close();
        out
    };
    tokio::time::timeout(target.timeout, work)
        .await
        .unwrap_or_else(|_| {
            Err(Failure {
                code: 2,
                message: format!(
                    "{}: no outcome within {} s",
                    target.device,
                    target.timeout.as_secs_f64()
                ),
            })
        })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() { 64 } else { 0 });
        }
    };
    match run(&cli.command).await {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(f) => {
            eprintln!("oca: {}", f.message);
            ExitCode::from(f.code)
        }
    }
}
