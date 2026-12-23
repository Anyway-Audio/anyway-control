// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-nmos-control`: an NMOS controller with no screen. The rules are
//! `anyway-control-nmos`'s controller, the sockets
//! `anyway-control-nmos-net`'s; this program reads commands and prints.

#![forbid(unsafe_code)]

mod session;

use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::time::Duration;

use anyway_control_nmos_net::peer::Prefix;
use clap::Parser;
use tokio::io::{AsyncBufReadExt, BufReader};

use session::Session;

/// An AMWA NMOS controller for a terminal. With a command it does that and
/// ends; without one it reads commands, one on each line.
///
/// Nothing is changed on any device but by `connect`, `take` and `undo`,
/// and nothing announces this program.
#[derive(Parser, Debug)]
#[command(version, after_help = session::HELP)]
pub struct Args {
    /// Read this registry (its Query API) and no other. Repeatable: a site
    /// with several names them all. Without it one is found by multicast
    /// DNS, and the Nodes themselves are read where there is none.
    #[arg(long, value_name = "ADDRESS:PORT")]
    registry: Vec<SocketAddr>,
    /// Look on the interface with this address only.
    #[arg(long, value_name = "ADDRESS", conflicts_with = "registry")]
    interface: Option<Ipv4Addr>,
    /// Call devices on this prefix (a.b.c.d/len) too, beyond the local
    /// subnets. Repeatable.
    #[arg(long, value_name = "PREFIX")]
    allow: Vec<Prefix>,
    /// Call the --allow prefixes only, not the local subnets.
    #[arg(long)]
    no_local_subnets: bool,
    /// Call this computer too (a registry or a device that runs here).
    #[arg(long)]
    this_machine: bool,
    /// Seconds to wait for the list before a command gives up.
    #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=600))]
    wait: u64,
    /// The command, and what it is for.
    #[arg(trailing_var_arg = true)]
    command: Vec<String>,
}

/// The words of a line: split at spaces, with "..." kept together.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_with(String::new);
            }
            c if c.is_whitespace() && !quoted => out.extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    out.extend(word);
    out
}

async fn run(args: Args) -> Result<bool, String> {
    let command = args.command.clone();
    let mut session = Session::start(&args, Duration::from_secs(args.wait))?;
    if !command.is_empty() {
        return tokio::select! {
            done = session.act(&command) => done,
            _ = tokio::signal::ctrl_c() => Ok(true),
        };
    }
    // Commands from a person, or from a file: each is over before the next
    // is read.
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut good = true;
    while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
        let words = words(&line);
        match words.first().map(String::as_str) {
            None => {}
            Some(w) if w.starts_with('#') => {}
            Some("quit" | "exit") => break,
            Some(_) => match session.act(&words).await {
                Ok(done) => good &= done,
                Err(e) => {
                    good = false;
                    println!("error: {e}");
                }
            },
        }
    }
    session.end();
    Ok(good)
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_line_is_split_at_spaces_outside_quotes() {
        let words = |s: &str| super::words(s).join("|");
        assert_eq!(words("  hold \"In 1\"  Mic "), "hold|In 1|Mic");
        assert_eq!(words("a \"\" \"b c\"d"), "a||b cd");
        assert_eq!(words("   "), "");
    }
}
