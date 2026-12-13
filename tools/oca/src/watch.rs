// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `oca watch`: the starting value of each watched property, then a line
//! per change, from the controller's live mirror over TCP.

use crate::print::{escape, json_text, value_json};
use crate::text::format_value;
use crate::{readable, refusal, seconds, Failure};
use aes70_controller::mirror::{Change, Mirror, MirrorState, ValueState};
use aes70_controller::model::{PropertyId, ROOT_BLOCK_ONO};
use aes70_controller::ocp1::Value;
use aes70_controller::tcp::{mirror_tcp, MirrorHandle, MirrorOptions};
use aes70_controller::Error;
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
    /// The device, as host:port.
    device: String,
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

/// The objects at `path` in the mirror's tree, as `target::find_object`
/// matches them: per segment the members whose role is the segment, or,
/// when none is, whose role is the segment in any case.
fn find(m: &Mirror, path: &str) -> Vec<u32> {
    let role = |ono: &u32| m.object(*ono).and_then(|e| e.role.as_deref());
    let mut found = vec![ROOT_BLOCK_ONO];
    for segment in path.split('/') {
        let members: Vec<u32> = found
            .iter()
            .filter_map(|b| m.object(*b)?.members.as_ref())
            .flatten()
            .copied()
            .collect();
        let exact: Vec<u32> = members
            .iter()
            .copied()
            .filter(|o| role(o) == Some(segment))
            .collect();
        found = if exact.is_empty() {
            let lower = segment.to_lowercase();
            members
                .into_iter()
                .filter(|o| role(o).is_some_and(|r| r.to_lowercase() == lower))
                .collect()
        } else {
            exact
        };
        found.sort_unstable();
        found.dedup();
    }
    found
}

/// The roles from the root block down to `ono`; `None` when one is not
/// known or the object is not in the tree (a manager).
fn path_of(m: &Mirror, ono: u32) -> Option<Vec<&str>> {
    if ono == ROOT_BLOCK_ONO {
        return Some(Vec::new());
    }
    let mut roles = Vec::new();
    let mut at = m.object(ono)?;
    loop {
        roles.push(at.role.as_deref()?);
        match at.owner? {
            ROOT_BLOCK_ONO => break,
            owner => at = m.object(owner)?,
        }
        // Owners cannot loop in the mirror; this bounds it all the same.
        if roles.len() > m.objects().count() {
            return None;
        }
    }
    roles.reverse();
    Some(roles)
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
        let path = path_of(m, ono);
        let text = if self.json {
            let mut line = serde_json::json!({
                "ono": ono,
                "path": path.as_ref().map(|p| if p.is_empty() { "/".to_string() } else { p.join("/") }),
                "property": label,
            });
            match &now {
                Shown::Value(v) => line["value"] = value_json(&info.ty, v),
                Shown::Unreadable(why) => line["unreadable"] = why.as_str().into(),
            }
            json_text(&line, false)
        } else {
            let path = match path {
                Some(p) if p.is_empty() => "/".to_string(),
                Some(p) => p.iter().map(|r| escape(r)).collect::<Vec<_>>().join("/"),
                None => format!("#{ono}"),
            };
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
                }
                Change::State(state) => self.phase = state,
                Change::Property { ono, id } if self.relevant(ono) => {
                    if self.started && self.phase == MirrorState::Live {
                        lines.extend(self.value(m, ono, id, true));
                    } else {
                        self.pending.insert((ono, id));
                    }
                }
                Change::Overflow => {
                    lines.push(self.note("missed changes"));
                    if self.started {
                        lines.extend(self.all_values(m, true));
                    }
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
            Target::Path(path) => match find(m, path)[..] {
                [] => Err(Failure {
                    code: 1,
                    message: format!("no object at \"{path}\""),
                }),
                [ono] => {
                    self.ono = Some(ono);
                    Ok(Some(ono))
                }
                ref several => {
                    let onos: Vec<String> = several.iter().map(|o| format!("#{o}")).collect();
                    Err(Failure {
                        code: 1,
                        message: format!(
                            "\"{path}\" names {} objects: {}; give an object number instead",
                            several.len(),
                            onos.join(", ")
                        ),
                    })
                }
            },
        }
    }
}

/// Writes one line and flushes it; false once stdout is closed.
fn print(line: &str) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").and_then(|()| out.flush()).is_ok()
}

/// Runs `oca watch`: `Ok` when it stops by `--count`, `--timeout` once
/// connected, or a closed stdout.
pub async fn watch(args: &Watch) -> Result<(), Failure> {
    let deadline = args.timeout.map(|t| Instant::now() + t);
    let handle = mirror_tcp(args.device.clone(), MirrorOptions::default());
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
                                args.device,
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
                message: format!("cannot connect to {}", args.device),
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

/// The lines for the changes waiting, made under the mirror's lock and
/// printed after.
fn batch(handle: &MirrorHandle, run: &mut Run) -> Result<(Vec<Line>, Option<u32>), Failure> {
    let changes = handle.take_changes();
    handle.read(|m| run.batch(m, changes))
}
