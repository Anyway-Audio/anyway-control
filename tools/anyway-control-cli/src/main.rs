// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-control`: a command-line AES70 controller.
//!
//! `anyway-control info <device>` prints the device's identity and how many
//! objects its tree holds; `anyway-control tree <device>` prints the tree; a device
//! is `host:port`, `tcp://host:port`, `ws://host[:port][/path]`, or a
//! device's name, found by DNS-SD (`anyway-control browse` lists them);
//! `anyway-control get`, `anyway-control set` and `anyway-control call` read, write and call on one object;
//! `anyway-control watch` prints values and their changes as they come.
//! Exit codes: 0 ok, 1 the device answered with an error (or no object
//! matches), 2 could not connect or lost the connection (or no outcome
//! within `--timeout`, or a device's name not found or claimed by several
//! hosts), 64 bad usage (a value that does not parse, a name the class
//! does not have).

mod device_arg;
mod discover;
mod engine;
#[cfg(any(test, feature = "test-hooks"))]
#[path = "../../../crates/anyway-control-discovery/tests/fake/mod.rs"]
mod fake;
mod identity;
mod output;
mod print;
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
mod target;
mod text;
mod walk;
mod watch;

use anyway_control_client::generic::{self, Reading};
use anyway_control_client::model::{ClassInfo, PropertyInfo, TypeDesc};
use anyway_control_client::{Caller, Error, Limits};
use anyway_control_net::controller::{connect_tcp, connect_ws, Client};
use clap::{Parser, Subcommand};
use device_arg::{Device, DeviceArg, Read};
use identity::identity;
use print::Info;
use std::process::ExitCode;
use std::time::Duration;
use target::find_object;
use text::{format_value, parse_value};
use tokio::time::Instant;
use walk::{walk, Walk, WalkError, WalkLimits};

/// A command-line AES70 (OCA) controller.
#[derive(Parser)]
#[command(name = "anyway-control", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Never use multicast DNS: a device given by name fails (exit 2)
    /// instead of being looked for, and `browse` fails. As does setting
    /// ANYWAY_CONTROL_NO_MDNS (or its old name, OCA_NO_MDNS).
    #[arg(long, global = true)]
    no_mdns: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Prints the device's model, manufacturer, serial number, name,
    /// version and how many objects its tree holds.
    Info(Target),
    /// Prints the device's object tree, from the root block down, with
    /// each object's label where it differs from the role.
    Tree(Tree),
    /// Prints every property of an object that has a getter, or one
    /// property's value.
    Get(Get),
    /// Writes a property, then prints the value the device holds.
    Set(Set),
    /// Calls a method of an object and prints its outputs, one per line.
    Call(CallMethod),
    /// Prints the value of each property of an object, or of every
    /// object, then "<role path>.<Property> = <value>" for each change,
    /// with "# lost connection", "# reconnected", "# missed changes" and
    /// "# incomplete" as they happen, "# notifications off" and
    /// "# notifications back" when the device stops and resumes telling of
    /// changes, and "# notifications ended: <path>" and "# notifications
    /// back: <path>" when it does for one object; reconnects once the device has been
    /// reached. An object with no known role path prints as #<number>, a
    /// property that cannot be read as "<path>.<Property> unreadable (why)".
    Watch(watch::Watch),
    /// Lists the AES70 devices announced on the local network (DNS-SD
    /// over multicast DNS, IPv4), each with its name and the ways to
    /// reach it, as the device argument takes them.
    Browse(discover::Browse),
}

#[derive(clap::Args)]
struct Tree {
    #[command(flatten)]
    target: Target,
    /// Read no labels. Without it the labels are read after the tree,
    /// within the time left of --timeout; those not read by then are left
    /// out.
    #[arg(long)]
    no_labels: bool,
}

#[derive(clap::Args)]
struct Get {
    #[command(flatten)]
    target: Target,
    /// The object: a role path from the root block ("Ch 1/Gain"), "/" for
    /// the root block, or an object number (4097 or #4097).
    object: String,
    /// The property, by name in any case (OcaRoot.Role names an
    /// ancestor's); every readable property when left out.
    property: Option<String>,
}

#[derive(clap::Args)]
struct Set {
    #[command(flatten)]
    target: Target,
    /// The object: a role path from the root block ("Ch 1/Gain"), "/" for
    /// the root block, or an object number (4097 or #4097).
    object: String,
    /// The property, by name in any case.
    property: String,
    /// The value, in the form `get` prints it; a string as it is, without
    /// quotes.
    #[arg(allow_hyphen_values = true)]
    value: String,
}

#[derive(clap::Args)]
struct CallMethod {
    #[command(flatten)]
    target: Target,
    /// The object: a role path from the root block ("Ch 1/Gain"), "/" for
    /// the root block, or an object number (4097 or #4097).
    object: String,
    /// The method, by name in any case.
    method: String,
    /// The method's inputs, in order.
    #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
    inputs: Vec<String>,
}

#[derive(clap::Args)]
struct Target {
    /// The device, as host:port, tcp://host:port or ws://host[:port][/path],
    /// or its name as `anyway-control browse` lists it (found by DNS-SD).
    device: DeviceArg,
    /// Read the device argument as a name, whatever it looks like (a name
    /// with ":" or "/" in it, or one that looks like an address).
    #[arg(long)]
    instance: bool,
    /// Print JSON.
    #[arg(long)]
    json: bool,
    /// Give up after this many seconds, connecting included.
    #[arg(long, default_value = "5", value_parser = seconds)]
    timeout: Duration,
}

/// A positive number of seconds.
fn seconds(s: &str) -> Result<Duration, String> {
    let shown = print::escape_arg(s);
    let secs: f64 = s.parse().map_err(|_| format!("not a number: {shown}"))?;
    if secs.is_nan() || secs <= 0.0 {
        return Err(format!("not a positive number of seconds: {shown}"));
    }
    Duration::try_from_secs_f64(secs).map_err(|e| format!("{shown}: {e}"))
}

/// Why a command failed: its exit code and message.
#[derive(Debug)]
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

/// Why the walk failed, not naming the device.
fn walk_failed(e: WalkError) -> Failure {
    match e {
        WalkError::RootMembers(e) => Failure {
            code: exit_code(&e),
            message: format!("cannot read the members of the root block: {e}"),
        },
        WalkError::Lost(e) => Failure {
            code: 2,
            message: format!("lost the connection: {e}"),
        },
    }
}

/// `device` is printed: give its `Display` (escaped), not its address.
fn walk_failure(device: &str, e: WalkError) -> Failure {
    let f = walk_failed(e);
    Failure {
        code: f.code,
        message: format!("{device}: {}", f.message),
    }
}

/// Bad usage found once the object's class is known (exit 64).
fn usage(message: String) -> Failure {
    Failure { code: 64, message }
}

/// The device did not do what was asked of `what` on `ono`.
fn failed(ono: u32, what: &str, e: &Error) -> Failure {
    Failure {
        code: exit_code(e),
        message: format!("#{ono} {what}: {e}"),
    }
}

/// As [`failed`], but a value that does not encode is bad usage: nothing
/// went to the device.
fn not_sent(ono: u32, what: &str, e: &Error) -> Failure {
    match e {
        Error::Encode(e) => usage(format!(
            "#{ono} {what}: the value does not fit its type ({e}); nothing was sent"
        )),
        e => failed(ono, what, e),
    }
}

/// The write was accepted but the read-back got no answer (exit 2 for a
/// lost connection or a timeout).
fn lost_read_back(ono: u32, name: &str, e: &Error) -> Failure {
    Failure {
        code: exit_code(e),
        message: format!(
            "#{ono} {name}: the device accepted the write, but reading it back failed: {e}"
        ),
    }
}

/// JSON, pretty, with a newline.
fn json_line(json: &serde_json::Value) -> String {
    format!("{}\n", print::json_text(json, true))
}

async fn connect(target: &Target, device: &Device) -> Result<Client, Failure> {
    let mut limits = Limits::default();
    limits.command_timeout_ms = u64::try_from(target.timeout.as_millis()).unwrap_or(u64::MAX);
    let connected = if device.is_ws() {
        connect_ws(device.addr(), limits)
            .await
            .map_err(|e| e.to_string())
    } else {
        connect_tcp(device.addr(), limits)
            .await
            .map_err(|e| e.to_string())
    };
    connected.map_err(|e| Failure {
        code: 2,
        message: format!("cannot connect to {device}: {e}"),
    })
}

/// What the device argument names, or bad usage (exit 64): nothing is
/// sent.
fn read_device(device: &DeviceArg, instance: bool) -> Result<Read, Failure> {
    device.read(instance).map_err(|e| {
        usage(format!(
            "invalid value '{}' for '<DEVICE>': {e}",
            device.shown()
        ))
    })
}

async fn info(target: &Target, device: &Device, client: &Client) -> Result<String, Failure> {
    // Only the count is printed: no labels.
    let limits = WalkLimits::default();
    let (identity, walked) = tokio::join!(identity(client), walk(client, limits));
    let walked = walked.map_err(|e| walk_failure(&device.to_string(), e))?;
    notes(&walked);
    let info = Info {
        identity,
        objects: walked.count,
    };
    Ok(if target.json {
        format!("{}\n", print::json_text(&print::info_json(&info), false))
    } else {
        print::info_text(&info)
    })
}

/// The labels are read until `until` (none with `--no-labels`).
async fn tree(
    args: &Tree,
    device: &Device,
    client: &Client,
    until: Instant,
) -> Result<String, Failure> {
    let target = &args.target;
    let limits = WalkLimits {
        labels_until: (!args.no_labels).then_some(until),
        ..WalkLimits::default()
    };
    let walked = walk(client, limits)
        .await
        .map_err(|e| walk_failure(&device.to_string(), e))?;
    notes(&walked);
    Ok(if target.json {
        json_line(&print::tree_json(&walked.root))
    } else {
        print::tree_text(&walked.root)
    })
}

/// What the walk left out, on stderr.
fn notes(walked: &Walk) {
    for note in &walked.notes {
        eprintln!("anyway-control: {note}");
    }
}

/// The property of `class` named `name`, or bad usage.
fn property(class: &'static ClassInfo, name: &str) -> Result<&'static PropertyInfo, Failure> {
    generic::property_by_name(class, name).ok_or_else(|| {
        usage(format!(
            "{} has no property {}",
            class.name,
            print::escape_arg(name)
        ))
    })
}

/// The properties of `class` that have a getter, each with the name it
/// prints under: its own, or `OcaRoot.Role` (say) where a nearer class has
/// a property of the same name, so the line can be told apart.
fn readable(class: &'static ClassInfo) -> Vec<(String, &'static PropertyInfo)> {
    let all = generic::properties(class);
    all.iter()
        .enumerate()
        .filter(|(_, p)| p.getter.is_some())
        .map(|(i, p)| {
            let hidden = all[i + 1..]
                .iter()
                .any(|q| q.name.eq_ignore_ascii_case(p.name));
            let owner = std::iter::successors(Some(class), |c| c.parent)
                .find(|c| c.properties.iter().any(|q| std::ptr::eq(q, *p)));
            let label = match owner {
                Some(owner) if hidden => format!("{}.{}", owner.name, p.name),
                _ => p.name.to_string(),
            };
            (label, *p)
        })
        .collect()
}

/// Why one property of many could not be read, when that is the device's
/// answer rather than a lost connection.
fn refusal(e: &Error) -> Option<String> {
    match e {
        Error::Status(s) => Some(format!("{s:?}")),
        Error::UnknownStatus(b) => Some(format!("status {b}")),
        Error::Decode(e) => Some(format!("does not decode: {e}")),
        _ => None,
    }
}

async fn get(args: &Get, client: &Client) -> Result<String, Failure> {
    let json = args.target.json;
    let (ono, class) = find_object(client, &args.object).await?;
    let class = class.class;
    if let Some(name) = &args.property {
        let p = property(class, name)?;
        let call = generic::read(ono, class, p)
            .ok_or_else(|| usage(format!("{} cannot be read", p.name)))?;
        let reading = client
            .call(call)
            .await
            .map_err(|e| failed(ono, p.name, &e))?;
        return Ok(if json {
            json_line(&print::reading_json(p.name, &p.ty, &reading))
        } else {
            format!("{}\n", format_value(&p.ty, &reading.value))
        });
    }
    let mut text = String::new();
    let mut lines = Vec::new();
    for (label, p) in readable(class) {
        let Some(call) = generic::read(ono, class, p) else {
            continue;
        };
        match client.call(call).await {
            Ok(reading) => {
                text.push_str(&print::reading_text(&label, &p.ty, &reading));
                lines.push(print::reading_json(&label, &p.ty, &reading));
            }
            Err(e) => {
                let why = refusal(&e).ok_or_else(|| failed(ono, &label, &e))?;
                text.push_str(&format!("{label}: ! {why}\n"));
                lines.push(serde_json::json!({"name": label, "error": why}));
            }
        }
    }
    Ok(if json {
        json_line(&serde_json::json!({
            "ono": ono,
            "class": class.name,
            "properties": lines,
        }))
    } else {
        text
    })
}

async fn set(args: &Set, client: &Client) -> Result<String, Failure> {
    let (ono, class) = find_object(client, &args.object).await?;
    let class = class.class;
    let p = property(class, &args.property)?;
    if p.setter.is_none() {
        return Err(usage(format!("{} cannot be set", p.name)));
    }
    let value = parse_value(&p.ty, &args.value).map_err(|e| usage(format!("{}: {e}", p.name)))?;
    let call = generic::write(ono, class, p, &value)
        .ok_or_else(|| usage(format!("{} cannot be set", p.name)))?;
    client
        .call(call)
        .await
        .map_err(|e| not_sent(ono, p.name, &e))?;
    // The device may hold something other than what was sent (clamped, say).
    // A refused read-back still printed what was sent; a lost one is exit 2.
    let read = match generic::read(ono, class, p) {
        Some(call) => match client.call(call).await {
            Ok(reading) => Ok(reading),
            Err(e) => match refusal(&e) {
                Some(why) => Err(why),
                None => return Err(lost_read_back(ono, p.name, &e)),
            },
        },
        None => Err("it has no getter".to_string()),
    };
    let (reading, read_back) = match read {
        Ok(reading) => (reading, true),
        Err(why) => {
            eprintln!(
                "anyway-control: #{ono} {}: set, but it could not be read back ({why}); printing the value sent",
                p.name
            );
            let sent = Reading {
                value,
                min: None,
                max: None,
            };
            (sent, false)
        }
    };
    Ok(if args.target.json {
        let mut out = print::reading_json(p.name, &p.ty, &reading);
        if !read_back {
            out["read_back"] = serde_json::json!(false);
        }
        json_line(&out)
    } else {
        format!("{}\n", format_value(&p.ty, &reading.value))
    })
}

async fn call(args: &CallMethod, client: &Client) -> Result<String, Failure> {
    let (ono, class) = find_object(client, &args.object).await?;
    let class = class.class;
    let (_, m) = generic::method_by_name(class, &args.method).ok_or_else(|| {
        usage(format!(
            "{} has no method {}",
            class.name,
            print::escape_arg(&args.method)
        ))
    })?;
    if matches!(m.inputs.last(), Some(p) if matches!(p.ty, TypeDesc::Opaque(_))) {
        return Err(usage(format!(
            "{} takes an input of no fixed layout; it cannot be called from the command line",
            m.name
        )));
    }
    if args.inputs.len() != m.inputs.len() {
        let wanted: Vec<String> = m.inputs.iter().map(|p| p.name.to_string()).collect();
        return Err(usage(format!(
            "{} takes {} input{}, not {}{}{}",
            m.name,
            m.inputs.len(),
            if m.inputs.len() == 1 { "" } else { "s" },
            args.inputs.len(),
            if wanted.is_empty() { "" } else { ": " },
            wanted.join(", ")
        )));
    }
    let inputs = m
        .inputs
        .iter()
        .zip(&args.inputs)
        .map(|(p, text)| parse_value(&p.ty, text).map_err(|e| usage(format!("{}: {e}", p.name))))
        .collect::<Result<Vec<_>, _>>()?;
    let outputs = client
        .call(generic::invoke(ono, m, &inputs))
        .await
        .map_err(|e| not_sent(ono, m.name, &e))?;
    let pairs = m.outputs.iter().zip(&outputs);
    Ok(if args.target.json {
        json_line(&serde_json::Value::Array(
            pairs.map(|(p, v)| print::value_json(&p.ty, v)).collect(),
        ))
    } else {
        pairs
            .map(|(p, v)| format!("{}\n", format_value(&p.ty, v)))
            .collect()
    })
}

/// The multicast DNS engine, if it may start (see [`engine::start_engine`]).
fn mdns(no_mdns: bool) -> Result<engine::OcaEngine, Failure> {
    engine::start_engine(no_mdns, &engine::process_env)
}

async fn run(command: &Command, no_mdns: bool) -> Result<String, Failure> {
    let target = match command {
        Command::Watch(args) => return watch::watch(args, no_mdns).await.map(|()| String::new()),
        Command::Browse(args) => {
            let engine = mdns(no_mdns)?;
            return discover::browse(&engine, args).await;
        }
        Command::Info(t) => t,
        Command::Tree(t) => &t.target,
        Command::Get(g) => &g.target,
        Command::Set(s) => &s.target,
        Command::Call(c) => &c.target,
    };
    // Bad usage before anything touches the network.
    let read = read_device(&target.device, target.instance)?;
    // Labels stop a little before --timeout, leaving time to print the
    // tree with those read.
    let margin = (target.timeout / 10).min(Duration::from_millis(250));
    let labels_until = Instant::now() + target.timeout.saturating_sub(margin);
    let named = match &read {
        Read::Address(device) => device.to_string(),
        Read::Name(name) => format!("\"{}\"", print::escape_arg(name)),
    };
    let work = async {
        // A name is found first (within the time of --timeout too), on a
        // multicast DNS driver kept until the command ends.
        let (device, _engine) = match read {
            Read::Address(device) => (device, None),
            Read::Name(name) => {
                let engine = mdns(no_mdns)?;
                let wait = discover::find_wait(Some(target.timeout));
                let (_, device) = discover::resolve(&engine, &name, wait).await?;
                (device, Some(engine))
            }
        };
        let client = connect(target, &device).await?;
        let out = match command {
            Command::Info(_) => info(target, &device, &client).await,
            Command::Tree(args) => tree(args, &device, &client, labels_until).await,
            Command::Get(args) => get(args, &client).await,
            Command::Set(args) => set(args, &client).await,
            Command::Call(args) => call(args, &client).await,
            Command::Watch(_) | Command::Browse(_) => Ok(String::new()),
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
                    "{named}: no outcome within {} s",
                    target.timeout.as_secs_f64()
                ),
            })
        })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    output::end_when_output_cannot_be_written("anyway-control");
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // Its messages quote what was typed: escaped, newlines kept.
            // Rendered without colour (to_string), so nothing but text.
            let text = print::escape_arg_lines(&e.render().to_string());
            if e.use_stderr() {
                eprint!("{text}");
            } else {
                print!("{text}");
            }
            return ExitCode::from(if e.use_stderr() { 64 } else { 0 });
        }
    };
    match run(&cli.command, cli.no_mdns).await {
        Ok(out) => {
            // `watch` prints as it goes, and leaves nothing (a closed
            // stdout included) for here.
            if !out.is_empty() {
                print!("{out}");
            }
            ExitCode::SUCCESS
        }
        Err(f) => {
            eprintln!("anyway-control: {}", f.message);
            ExitCode::from(f.code)
        }
    }
}
