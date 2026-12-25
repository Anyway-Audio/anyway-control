// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-nmos-control`: an NMOS controller with no screen. The rules are
//! `anyway-control-nmos`'s controller, the sockets
//! `anyway-control-nmos-net`'s; this program reads commands and prints.

#![forbid(unsafe_code)]

mod interrupt;
mod journal;
mod output;
mod session;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use anyway_conformance::{id, resolve, DepartureSet, Product, Resolved, Setting, Source, Spec};
use anyway_control_nmos_net::peer::Prefix;
use anyway_dns::Name;
use clap::Parser;
use tokio::sync::watch;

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
    /// with several names them all. Without it one is found, through the
    /// network's DNS server or by multicast DNS, and the Nodes themselves are
    /// read where there is none.
    #[arg(long, value_name = "ADDRESS:PORT")]
    registry: Vec<SocketAddr>,
    /// Go by this network card alone: its name as the system shows it, or its
    /// own address. For a computer with two whose networks have the same
    /// addresses; with --registry too.
    #[arg(long, value_name = "CARD")]
    card: Option<String>,
    /// Look on the interface with this address only.
    #[arg(long, value_name = "ADDRESS", conflicts_with = "registry")]
    interface: Option<Ipv4Addr>,
    /// Ask this DNS server for registries, and not those this computer is set
    /// up with. Repeatable.
    #[arg(long, value_name = "ADDRESS[:PORT]", value_parser = dns_server, conflicts_with = "registry")]
    dns_server: Vec<SocketAddr>,
    /// Look for registries in this domain, and not in this computer's own
    /// search domains. Repeatable.
    #[arg(long, value_name = "DOMAIN", value_parser = dns_domain, conflicts_with = "registry")]
    dns_domain: Vec<Name>,
    /// Ask no DNS server: look by multicast DNS only.
    #[arg(long, conflicts_with_all = ["registry", "dns_server", "dns_domain"])]
    no_dns: bool,
    /// Which standards are followed to the letter: `strict`, `nmos=strict`, or
    /// `anyway`, the default, with the departures that the standards page
    /// lists. Strictly, registries found through a DNS server and by
    /// multicast have one order of priority, and multicast is not asked when
    /// a DNS server names one, though it does not respond.
    #[arg(long, value_name = "SPEC", value_parser = conformance, default_value = "anyway")]
    conformance: Resolved,
    /// Call devices on this prefix (a.b.c.d/len) too, beyond the local
    /// subnets. Repeatable.
    #[arg(long, value_name = "PREFIX")]
    allow: Vec<Prefix>,
    /// Call the --allow prefixes and the --registry only: not the local
    /// subnets, and no registry because a DNS server names it.
    #[arg(long)]
    no_local_subnets: bool,
    /// Call this computer too (a registry or a device that runs here).
    #[arg(long)]
    this_machine: bool,
    /// Seconds to wait for the list before a command gives up.
    #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=600))]
    wait: u64,
    /// Where what an undo needs is kept, instead of the user's own folder
    /// for such things.
    #[arg(long, value_name = "FOLDER")]
    undo_folder: Option<PathBuf>,
    /// Keep it in this run of the program only: when it ends, nothing can be
    /// undone.
    #[arg(long, conflicts_with = "undo_folder")]
    no_undo_file: bool,
    /// The command, and what it is for.
    #[arg(trailing_var_arg = true)]
    command: Vec<String>,
}

fn dns_server(text: &str) -> Result<SocketAddr, String> {
    let addr = text.parse().ok();
    let addr = addr.or_else(|| Some(SocketAddr::new(text.parse().ok()?, 53)));
    addr.ok_or_else(|| "an address, or address:port".into())
}

fn dns_domain(text: &str) -> Result<Name, String> {
    Name::new(text).map_err(|e| e.to_string())
}

fn conformance(text: &str) -> Result<Resolved, String> {
    let spec = Spec::parse(text).map_err(|e| e.to_string())?;
    let setting = Setting::from_spec(Source::CommandLine, &spec);
    resolve(&setting, Product::Control, DepartureSet::EMPTY).map_err(|e| e.to_string())
}

impl Args {
    /// Whether what the DNS server names comes first, which IS-04 has
    /// otherwise.
    fn dns_registry_first(&self) -> bool {
        self.conformance.is_on(id("nmos.dns-registry-first"))
    }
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
    interrupt::end_at_the_second();
    let (told, pressed) = watch::channel(0);
    let mut presses = interrupt::Presses::new().map_err(|e| format!("Ctrl-C: {e}"))?;
    tokio::spawn(async move {
        while presses.next().await {
            told.send_modify(|n| *n += 1);
        }
    });
    let wait = Duration::from_secs(args.wait);
    let mut session = Session::start(&args, wait, pressed)?;
    if !command.is_empty() {
        return session.act(&command).await;
    }
    // Commands from a person, or from a file: each is over before the next
    // is read.
    let mut good = true;
    while let Some(line) = session.next_line().await? {
        let words = words(&line);
        match words.first().map(String::as_str) {
            None => {}
            Some(w) if w.starts_with('#') => {}
            Some("quit" | "exit") => break,
            Some(_) => {
                match session.act(&words).await {
                    Ok(done) => good &= done,
                    Err(e) => {
                        good = false;
                        println!("error: {e}");
                    }
                }
                // Whoever stops a file of commands wants none of the rest.
                if session.is_over() || (session.was_interrupted() && !session.has_a_person()) {
                    good = false;
                    break;
                }
            }
        }
    }
    session.end();
    Ok(good && !session.was_stopped())
}

#[tokio::main]
async fn main() {
    output::end_when_output_cannot_be_written("anyway-nmos-control");
    let code = match run(Args::parse()).await {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    };
    // (Not by returning: a read of the terminal that is still open would
    // keep the program until the next line.)
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_is_is_04_to_the_letter() {
        let first = |more: &[&str]| {
            let args = ["anyway-nmos-control"].iter().chain(more);
            Args::try_parse_from(args).map(|a| a.dns_registry_first())
        };
        assert!(first(&[]).unwrap());
        assert!(!first(&["--conformance", "strict"]).unwrap());
        assert!(!first(&["--conformance", "nmos=strict"]).unwrap());
        assert!(first(&["--conformance", "strict,nmos.dns-registry-first=on"]).unwrap());
        assert!(first(&["--conformance", "stern"]).is_err());
    }

    #[test]
    fn strict_for_one_standard_is_taken_as_it_is_printed() {
        // B-2026-12-22-x: the statements print `--conformance X=strict`; Base
        // 0.1.0-beta.11 and later take it where a standard stands alone, also
        // for the standards this program has no switch of (they change nothing
        // here), and `nmos=strict` is the program's own.
        let first = |more: &str| {
            let args = ["anyway-nmos-control", "--conformance", more];
            Args::try_parse_from(args).map(|a| a.dns_registry_first())
        };
        for standard in [
            "aes67",
            "ptp",
            "st2059-2",
            "st2110-10",
            "st2110-31",
            "aes70",
        ] {
            let spec = format!("{standard}=strict");
            assert!(first(&spec).unwrap(), "{spec} is refused or changes NMOS");
        }
        assert!(!first("nmos=strict").unwrap());
        assert!(first("nmos=strict,nmos.dns-registry-first=on").unwrap());
        // Another standard's strict leaves NMOS alone, beside nmos's own.
        assert!(!first("aes67=strict,nmos=strict").unwrap());
    }

    #[test]
    fn a_line_is_split_at_spaces_outside_quotes() {
        let words = |s: &str| super::words(s).join("|");
        assert_eq!(words("  hold \"In 1\"  Mic "), "hold|In 1|Mic");
        assert_eq!(words("a \"\" \"b c\"d"), "a||b cd");
        assert_eq!(words("   "), "");
    }
}
