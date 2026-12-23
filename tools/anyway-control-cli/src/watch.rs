// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-control watch`: the starting value of each watched property, then a line
//! per change, from the controller's live mirror over TCP.

use crate::device_arg::{Device, DeviceArg, Read};
use crate::discover;
use crate::print::{escape, json_text, value_json};
use crate::target::path_failure;
use crate::text::format_value;
use crate::{readable, refusal, seconds, Failure};
use anyway_control_client::mirror::{Change, Mirror, MirrorState, ValueState};
use anyway_control_client::model::{PropertyId, ROOT_BLOCK_ONO};
use anyway_control_client::ocp1::Value;
use anyway_control_client::Error;
use anyway_control_discovery::net::Connector;
use anyway_control_net::controller::{mirror, mirror_tcp, mirror_ws, MirrorHandle, MirrorOptions};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::{timeout_at, Instant};

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;

#[derive(clap::Args)]
pub struct Watch {
    /// The device, as host:port, tcp://host:port or ws://host[:port][/path],
    /// or its name as `anyway-control browse` lists it (found by DNS-SD, and found
    /// again at each reconnection).
    device: DeviceArg,
    /// Read the device argument as a name, whatever it looks like.
    #[arg(long)]
    instance: bool,
    /// The object: a role path from the root block ("Ch 1/Gain"), "/" for
    /// the root block, or an object number (4097 or #4097); every object
    /// when left out.
    object: Option<String>,
    /// Print one JSON object per line.
    #[arg(long)]
    json: bool,
    /// Stop after this many seconds in all: exit 0 if the device was
    /// reached by then, 2 if not. Without it, watch until interrupted.
    #[arg(long, value_parser = seconds)]
    timeout: Option<Duration>,
    /// Stop after this many changes.
    #[arg(long)]
    count: Option<u64>,
    /// Keep trying when the first attempt to connect fails (once the
    /// device has been reached it is reconnected to, whatever this says).
    #[arg(long)]
    retry: bool,
}

/// What is watched.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    All,
    Number(u32),
    Path(String),
}

fn target(object: Option<&str>) -> Target {
    let Some(object) = object else {
        return Target::All;
    };
    if object == "/" {
        return Target::Number(ROOT_BLOCK_ONO);
    }
    match object.strip_prefix('#').unwrap_or(object).parse() {
        Ok(ono) => Target::Number(ono),
        Err(_) => Target::Path(object.to_string()),
    }
}

/// How `ono` is printed, given the mirror's [`Mirror::role_paths`]:
/// `/` for the root block, its role path when that path, given back to
/// `anyway-control`, names `ono` again (a path anyway-control would read as an object number
/// does not), and `#<number>` otherwise: same-role siblings and what is
/// under them, a role not known, a manager.
fn printed_path(paths: &BTreeMap<u32, String>, ono: u32) -> String {
    if ono == ROOT_BLOCK_ONO {
        return "/".to_string();
    }
    match paths.get(&ono) {
        Some(p) if target(Some(p)) == Target::Path(p.clone()) => p.clone(),
        _ => format!("#{ono}"),
    }
}

/// What was last printed for a property.
#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Value(Value),
    /// Why it cannot be read.
    Unreadable(String),
}

/// Why a read failed, as `get` prints it.
fn why(e: &Error) -> String {
    refusal(e).unwrap_or_else(|| e.to_string())
}

/// One line to print; `change` lines count against `--count`.
struct Line {
    text: String,
    change: bool,
}

/// What the command has seen so far.
struct Run {
    target: Target,
    json: bool,
    retry: bool,
    /// The objects printed, once known.
    ono: Option<u32>,
    ever_live: bool,
    /// The latest state the feed has told of.
    phase: MirrorState,
    /// The starting values have been printed.
    started: bool,
    /// Properties that changed while not live, to print once live again.
    pending: BTreeSet<(u32, PropertyId)>,
    told_incomplete: bool,
    /// What was last printed per property.
    shown: BTreeMap<(u32, PropertyId), Shown>,
    /// The mirror's role paths and the tree generation they were built at,
    /// built again when first needed after the generation moved, so a line
    /// costs a lookup, not a walk of its blocks.
    paths: Option<(u64, BTreeMap<u32, String>)>,
    /// How many times `paths` was built.
    path_builds: usize,
    /// Objects printed whose notifications the device ended, until they
    /// are followed again.
    ended: BTreeSet<u32>,
}

impl Run {
    fn new(target: Target, json: bool, retry: bool) -> Run {
        Run {
            target,
            json,
            retry,
            ono: None,
            ever_live: false,
            phase: MirrorState::Connecting,
            started: false,
            pending: BTreeSet::new(),
            told_incomplete: false,
            shown: BTreeMap::new(),
            paths: None,
            path_builds: 0,
            ended: BTreeSet::new(),
        }
    }

    fn relevant(&self, ono: u32) -> bool {
        self.target == Target::All || self.ono == Some(ono)
    }

    fn note(&self, what: &str) -> Line {
        let text = if self.json {
            json_text(&serde_json::json!({ "event": what }), false)
        } else {
            format!("# {what}")
        };
        Line {
            text,
            change: false,
        }
    }

    /// How `ono` is printed (see [`printed_path`]).
    fn path_of(&mut self, m: &Mirror, ono: u32) -> String {
        let generation = m.tree_generation();
        if self.paths.as_ref().is_some_and(|(g, _)| *g != generation) {
            self.paths = None;
        }
        let (_, paths) = self.paths.get_or_insert_with(|| {
            self.path_builds += 1;
            (generation, m.role_paths())
        });
        printed_path(paths, ono)
    }

    /// As [`Run::note`], about object `ono`.
    fn note_of(&mut self, what: &str, m: &Mirror, ono: u32) -> Line {
        let path = self.path_of(m, ono);
        let text = if self.json {
            json_text(
                &serde_json::json!({ "event": what, "ono": ono, "path": path }),
                false,
            )
        } else {
            format!("# {what}: {}", escape(&path))
        };
        Line {
            text,
            change: false,
        }
    }

    /// The line for a property whose current value, or why it cannot be
    /// read, differs from what was last printed.
    fn value(&mut self, m: &Mirror, ono: u32, id: PropertyId, change: bool) -> Option<Line> {
        let entry = m.object(ono)?;
        let now = match &entry.property(id)?.state {
            ValueState::Current(value) => Shown::Value(value.clone()),
            ValueState::Unreadable(e) => Shown::Unreadable(why(e)),
            _ => return None,
        };
        if self.shown.get(&(ono, id)) == Some(&now) {
            return None;
        }
        let (label, info) = readable(entry.class)
            .into_iter()
            .find(|(_, p)| p.id == id)?;
        let path = self.path_of(m, ono);
        let text = if self.json {
            let mut line = serde_json::json!({
                "ono": ono,
                "path": path,
                "property": label,
            });
            match &now {
                Shown::Value(v) => line["value"] = value_json(&info.ty, v),
                Shown::Unreadable(why) => line["unreadable"] = why.as_str().into(),
            }
            json_text(&line, false)
        } else {
            let path = escape(&path);
            match &now {
                Shown::Value(v) => format!("{path}.{label} = {}", format_value(&info.ty, v)),
                Shown::Unreadable(why) => format!("{path}.{label} unreadable ({})", escape(why)),
            }
        };
        self.shown.insert((ono, id), now);
        Some(Line { text, change })
    }

    /// Every watched value of the objects printed that differs from the
    /// one last printed, in ascending object number.
    fn all_values(&mut self, m: &Mirror, change: bool) -> Vec<Line> {
        let keys: Vec<(u32, PropertyId)> = m
            .objects()
            .filter(|e| self.relevant(e.ono))
            .flat_map(|e| e.properties.iter().map(move |p| (e.ono, p.info.id)))
            .collect();
        keys.into_iter()
            .filter_map(|(ono, id)| self.value(m, ono, id, change))
            .collect()
    }

    /// The object printed is watched with every value read, or could not
    /// be watched (the mirror is truncated).
    fn ready(&self, m: &Mirror) -> bool {
        match self.ono {
            None => self.target == Target::All,
            Some(ono) => m.object(ono).is_some_and(|e| {
                if !e.watched {
                    return m.truncated();
                }
                readable(e.class).iter().all(|(_, p)| {
                    e.property(p.id)
                        .is_none_or(|q| q.state != ValueState::NotRead)
                })
            }),
        }
    }

    /// The lines for one batch of changes, and the object to watch when a
    /// path has just been found.
    fn batch(
        &mut self,
        m: &Mirror,
        changes: Vec<Change>,
    ) -> Result<(Vec<Line>, Option<u32>), Failure> {
        let mut lines = Vec::new();
        let mut to_watch = None;
        for change in changes {
            match change {
                Change::State(MirrorState::Live) => {
                    if !self.ever_live {
                        self.ever_live = true;
                        to_watch = self.resolve(m)?;
                    } else {
                        lines.push(self.note("reconnected"));
                        if self.started {
                            for (ono, id) in core::mem::take(&mut self.pending) {
                                lines.extend(self.value(m, ono, id, true));
                            }
                        }
                    }
                    self.phase = MirrorState::Live;
                }
                Change::State(MirrorState::Lost) => {
                    if self.ever_live {
                        lines.push(self.note("lost connection"));
                    } else if !self.retry {
                        return Err(Failure {
                            code: 2,
                            message: "lost the connection before the device's tree was read".into(),
                        });
                    }
                    self.phase = MirrorState::Lost;
                    self.ended.clear();
                }
                Change::State(state) => self.phase = state,
                Change::Property { ono, id } if self.relevant(ono) => {
                    if self.started && self.phase == MirrorState::Live {
                        lines.extend(self.value(m, ono, id, true));
                    } else {
                        self.pending.insert((ono, id));
                    }
                }
                Change::Notifications { on: false } if self.ever_live => {
                    lines.push(self.note("notifications off"));
                }
                Change::Notifications { on: true } if self.ever_live => {
                    lines.push(self.note("notifications back"));
                    if self.started {
                        lines.extend(self.all_values(m, true));
                    }
                }
                Change::Locked { ono, locked } if self.relevant(ono) && self.ever_live => {
                    let what = if locked {
                        "locked by another controller"
                    } else {
                        "lock ended"
                    };
                    lines.push(self.note_of(what, m, ono));
                }
                // Told once until they are back: a device may end them
                // again and again.
                Change::Exception(ono)
                    if self.relevant(ono)
                        && m.object(ono).is_some_and(|e| !e.followed)
                        && self.ended.insert(ono) =>
                {
                    lines.push(self.note_of("notifications ended", m, ono));
                }
                Change::Object(ono)
                    if self.ended.contains(&ono) && m.object(ono).is_some_and(|e| e.followed) =>
                {
                    self.ended.remove(&ono);
                    lines.push(self.note_of("notifications back", m, ono));
                }
                Change::Overflow => {
                    lines.push(self.note("missed changes"));
                    if self.started {
                        lines.extend(self.all_values(m, true));
                    }
                }
                // Only a panic ends the task (it reconnects by itself):
                // nothing more will come.
                Change::Ended => {
                    return Err(Failure {
                        code: 2,
                        message: "the mirror's task ended".into(),
                    });
                }
                Change::Truncated if !self.told_incomplete => {
                    self.told_incomplete = true;
                    lines.push(self.note("incomplete"));
                }
                _ => {}
            }
        }
        if !self.started && self.phase == MirrorState::Live && to_watch.is_none() && self.ready(m) {
            self.started = true;
            self.pending.clear();
            lines.extend(self.all_values(m, false));
        }
        Ok((lines, to_watch))
    }

    /// At the first `Live`: the object printed, and the one to watch now
    /// (a path, found only once the tree is read).
    fn resolve(&mut self, m: &Mirror) -> Result<Option<u32>, Failure> {
        match &self.target {
            Target::All => Ok(None),
            Target::Number(ono) => {
                if m.object(*ono).is_none() {
                    return Err(Failure {
                        code: 1,
                        message: format!("no object #{ono}"),
                    });
                }
                self.ono = Some(*ono);
                Ok(None)
            }
            Target::Path(path) => {
                let ono = m.find(path).map_err(|e| path_failure(path, &e))?;
                self.ono = Some(ono);
                Ok(Some(ono))
            }
        }
    }
}

/// Writes one line and flushes it; false once stdout is closed.
fn print(line: &str) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").and_then(|()| out.flush()).is_ok()
}

/// Runs `anyway-control watch`: `Ok` when it stops by `--count`, `--timeout` once
/// connected, or a closed stdout.
pub async fn watch(args: &Watch, no_mdns: bool) -> Result<(), Failure> {
    let deadline = args.timeout.map(|t| Instant::now() + t);
    // Bad usage before anything touches the network.
    let read = crate::read_device(&args.device, args.instance)?;
    let (device, handle, _engine) = match read {
        Read::Address(device) => {
            let handle = mirror_to(&device)?;
            (device, handle, None)
        }
        Read::Name(name) => {
            // Found once now (not found or ambiguous: exit 2, listed),
            // then found again at each attempt to connect, on the same
            // host only.
            let engine = crate::mdns(no_mdns)?;
            let wait = discover::find_wait(args.timeout);
            let (found, device) = discover::resolve(&engine, &name, wait).await?;
            let handle = if device.is_ws() {
                mirror_to(&device)?
            } else {
                let connector = Connector::from_found(&engine, &found);
                mirror(move || connector.connect(), MirrorOptions::default())
            };
            (device, handle, Some(engine))
        }
    };
    // Woken after each batch of changes and each failed attempt.
    let woken = Arc::new(Notify::new());
    let w = Arc::clone(&woken);
    handle.set_waker(move || w.notify_one());
    let target = target(args.object.as_deref());
    match target {
        Target::All => handle.watch_all(),
        Target::Number(ono) => handle.watch(ono),
        Target::Path(_) => {}
    }
    let mut run = Run::new(target, args.json, args.retry);
    let mut changes_printed = 0;
    loop {
        if run.started && args.count.is_some_and(|n| changes_printed >= n) {
            return Ok(());
        }
        match deadline {
            Some(d) => {
                if timeout_at(d, woken.notified()).await.is_err() {
                    return if run.ever_live {
                        Ok(())
                    } else {
                        Err(Failure {
                            code: 2,
                            message: format!(
                                "{}: not reached within {} s",
                                device,
                                args.timeout.unwrap_or_default().as_secs_f64()
                            ),
                        })
                    };
                }
            }
            None => woken.notified().await,
        }
        let (lines, to_watch) = batch(&handle, &mut run)?;
        if !run.ever_live && !args.retry && handle.failed_attempts() > 0 {
            return Err(Failure {
                code: 2,
                message: format!("cannot connect to {device}"),
            });
        }
        if let Some(ono) = to_watch {
            handle.watch(ono);
        }
        for line in lines {
            if !print(&line.text) {
                return Ok(());
            }
            if line.change {
                changes_printed += 1;
                if args.count.is_some_and(|n| changes_printed >= n) {
                    return Ok(());
                }
            }
        }
    }
}

/// The live mirror of a device given by its address.
fn mirror_to(device: &Device) -> Result<MirrorHandle, Failure> {
    if device.is_ws() {
        mirror_ws(device.addr(), MirrorOptions::default()).map_err(|e| Failure {
            code: 64,
            message: format!("{device}: {e}"),
        })
    } else {
        Ok(mirror_tcp(
            device.addr().to_string(),
            MirrorOptions::default(),
        ))
    }
}

/// The lines for the changes waiting, made under the mirror's lock and
/// printed after.
fn batch(handle: &MirrorHandle, run: &mut Run) -> Result<(Vec<Line>, Option<u32>), Failure> {
    let changes = handle.take_changes();
    handle.read(|m| run.batch(m, changes))
}
