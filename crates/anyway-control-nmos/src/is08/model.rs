// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A Device's Inputs, Outputs and map, and the rules a change must meet.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::id::Uuid;
use crate::is05::{Activation, NmosError};

/// Whether `id` may name an Input, an Output or an activation
/// ("Behaviour: Identifiers").
pub fn is_identifier(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A name from a request, for an error's text: quoted, and cut.
fn quoted(name: &str) -> String {
    let cut: String = name.chars().take(64).collect();
    format!("{cut:?}")
}

/// Where the audio of an Input comes from (`parent`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Parent {
    /// No NMOS Receiver or Source.
    #[default]
    None,
    /// An IS-04 Source.
    Source(Uuid),
    /// An IS-04 Receiver, whose Source is not known.
    Receiver(Uuid),
}

impl Parent {
    pub(super) fn json(&self) -> Value {
        match self {
            Parent::None => json!({"id": null, "type": null}),
            Parent::Source(id) => json!({"id": id, "type": "source"}),
            Parent::Receiver(id) => json!({"id": id, "type": "receiver"}),
        }
    }
}

/// How the channels of an Input may be routed (`caps`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputCaps {
    /// Whether channels may change their order. If not, every channel
    /// routed from the Input to one Output is moved by the same offset.
    pub reordering: bool,
    /// Channels are routed in whole blocks of this many, each block in its
    /// order. 1: singly. Never 0.
    pub block_size: u32,
}

impl InputCaps {
    /// Any channel to any place.
    pub const FREE: InputCaps = InputCaps {
        reordering: true,
        block_size: 1,
    };

    /// Whether each channel can be routed by itself.
    pub fn is_free(&self) -> bool {
        self.reordering && self.block_size <= 1
    }
}

/// An Input of a Device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    /// Its name, for a person.
    pub name: String,
    /// Its description, for a person.
    pub description: String,
    /// Where its audio comes from.
    pub parent: Parent,
    /// The label of each channel; at least one.
    pub channels: Vec<String>,
    /// Its constraints.
    pub caps: InputCaps,
}

/// An Input's channel, as the map names it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Route {
    /// The Input's identifier.
    pub input: String,
    /// The channel's index in the Input's `channels`, from 0.
    pub channel: u32,
}

impl Route {
    /// Channel `channel` (from 0) of `input`.
    pub fn new(input: impl Into<String>, channel: u32) -> Route {
        Route {
            input: input.into(),
            channel,
        }
    }
}

fn entry_json(e: Option<&Route>) -> Value {
    match e {
        Some(r) => json!({"input": r.input, "channel_index": r.channel}),
        None => json!({"input": null, "channel_index": null}),
    }
}

/// An Output of a Device, with what each of its channels carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Its name, for a person.
    pub name: String,
    /// Its description, for a person.
    pub description: String,
    /// The IS-04 Source its audio is, if a Sender may send it.
    pub source_id: Option<Uuid>,
    /// The label of each channel; at least one.
    pub channels: Vec<String>,
    /// The Inputs that may be routed here (`None` in the list: nothing
    /// routed is allowed). No list: anything.
    pub routable_inputs: Option<Vec<Option<String>>>,
    /// What each channel carries (`None`: silence). As long as `channels`.
    pub map: Vec<Option<Route>>,
}

impl Output {
    /// Whether this Output's constraint lets `input` (or nothing) in.
    pub fn takes(&self, input: Option<&str>) -> bool {
        match &self.routable_inputs {
            None => true,
            Some(list) => list.iter().any(|i| i.as_deref() == input),
        }
    }

    pub(super) fn map_json(&self) -> Value {
        Value::Object(
            (0..self.channels.len())
                .map(|i| {
                    let e = self.map.get(i).and_then(Option::as_ref);
                    (i.to_string(), entry_json(e))
                })
                .collect(),
        )
    }
}

/// The Inputs and Outputs of a Device and its active map.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Io {
    /// The Inputs, by identifier.
    pub inputs: BTreeMap<String, Input>,
    /// The Outputs, by identifier.
    pub outputs: BTreeMap<String, Output>,
}

fn labels(channels: &[String]) -> Value {
    channels.iter().map(|l| json!({"label": l})).collect()
}

pub(super) fn input_part(i: &Input, part: &str) -> Option<Value> {
    Some(match part {
        "properties" => json!({"name": i.name, "description": i.description}),
        "parent" => i.parent.json(),
        "channels" => labels(&i.channels),
        "caps" => json!({
            "reordering": i.caps.reordering,
            "block_size": i.caps.block_size.max(1),
        }),
        _ => return None,
    })
}

pub(super) fn output_part(o: &Output, part: &str) -> Option<Value> {
    Some(match part {
        "properties" => json!({"name": o.name, "description": o.description}),
        "sourceid" => json!(o.source_id),
        "channels" => labels(&o.channels),
        "caps" => json!({"routable_inputs": o.routable_inputs}),
        _ => return None,
    })
}

impl Io {
    /// The `/io` view.
    pub fn json(&self) -> Value {
        let part = |v: Option<Value>| v.unwrap_or(Value::Null);
        let inputs: Map<String, Value> = self
            .inputs
            .iter()
            .map(|(id, i)| {
                let v = json!({
                    "properties": part(input_part(i, "properties")),
                    "parent": part(input_part(i, "parent")),
                    "channels": part(input_part(i, "channels")),
                    "caps": part(input_part(i, "caps")),
                });
                (id.clone(), v)
            })
            .collect();
        let outputs: Map<String, Value> = self
            .outputs
            .iter()
            .map(|(id, o)| {
                let v = json!({
                    "properties": part(output_part(o, "properties")),
                    "source_id": part(output_part(o, "sourceid")),
                    "channels": part(output_part(o, "channels")),
                    "caps": part(output_part(o, "caps")),
                });
                (id.clone(), v)
            })
            .collect();
        json!({"inputs": inputs, "outputs": outputs})
    }

    /// The active map of every Output (`map` of `/map/active`).
    pub fn map_json(&self) -> Value {
        Value::Object(
            self.outputs
                .iter()
                .map(|(id, o)| (id.clone(), o.map_json()))
                .collect(),
        )
    }

    /// Whether `action` may be made on this Device as it is: 400, naming
    /// what is wrong and where, if an Output, a channel or an Input it
    /// names is not there, or if the map it would leave breaks a
    /// constraint. Nothing is changed.
    ///
    /// A map that breaks an Input's constraint already (a program may give
    /// one) can still be mended channel by channel: what only takes routes
    /// of that Input away, or leaves them as they are, is let through. A
    /// block that is whole is still only taken away whole.
    pub fn check(&self, action: &Action) -> Result<(), NmosError> {
        for (id, entries) in &action.0 {
            let out = self
                .outputs
                .get(id)
                .ok_or_else(|| NmosError::bad_request(format!("no Output {}", quoted(id))))?;
            for (&at, entry) in entries {
                if at as usize >= out.channels.len() {
                    return Err(NmosError::bad_request(format!(
                        "Output {id} has no channel {at}: it has {}",
                        out.channels.len()
                    )));
                }
                let Some(r) = entry else {
                    if !out.takes(None) {
                        return Err(NmosError::bad_request(format!(
                            "Output {id} channel {at}: a channel of this Output cannot be left unrouted"
                        )));
                    }
                    continue;
                };
                let input = self.inputs.get(&r.input).ok_or_else(|| {
                    NmosError::bad_request(format!(
                        "Output {id} channel {at}: no Input {}",
                        quoted(&r.input)
                    ))
                })?;
                if r.channel as usize >= input.channels.len() {
                    return Err(NmosError::bad_request(format!(
                        "Output {id} channel {at}: Input {} has no channel {}: it has {}",
                        r.input,
                        r.channel,
                        input.channels.len()
                    )));
                }
                if !out.takes(Some(&r.input)) {
                    return Err(NmosError::bad_request(format!(
                        "Input {} cannot be routed to Output {id}: it is not one of its routable_inputs",
                        r.input
                    )));
                }
            }
            self.check_constraints(id, &out.map, &after(out, entries))?;
        }
        Ok(())
    }

    /// "Input Constraints", on the map of one Output as it is and as it
    /// would be.
    fn check_constraints(
        &self,
        id: &str,
        before: &[Option<Route>],
        after: &[Option<Route>],
    ) -> Result<(), NmosError> {
        let used: BTreeSet<&str> = after.iter().flatten().map(|r| r.input.as_str()).collect();
        for name in used {
            let Some(caps) = self.inputs.get(name).map(|i| i.caps) else {
                continue;
            };
            if caps.is_free() {
                continue;
            }
            if let Err(e) = Self::holds(id, name, caps, after) {
                let was = |at: usize| before.get(at).and_then(Option::as_ref);
                let nothing_new = after.iter().enumerate().all(|(at, r)| {
                    r.as_ref()
                        .is_none_or(|r| r.input != name || was(at) == Some(r))
                });
                if !nothing_new
                    || Self::holds(id, name, caps, before).is_ok()
                    || cuts_a_block(name, caps, before, after)
                {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Whether `map`, of Output `id`, meets the constraints of Input `name`.
    fn holds(
        id: &str,
        name: &str,
        caps: InputCaps,
        map: &[Option<Route>],
    ) -> Result<(), NmosError> {
        {
            let mine = |at: usize| {
                map.get(at)
                    .and_then(Option::as_ref)
                    .filter(|r| r.input == name)
                    .map(|r| u64::from(r.channel))
            };
            if !caps.reordering {
                let mut offsets =
                    (0..map.len()).filter_map(|at| Some((at, at as i64 - mine(at)? as i64)));
                if let Some((first, offset)) = offsets.next() {
                    if let Some((at, _)) = offsets.find(|(_, o)| *o != offset) {
                        return Err(NmosError::bad_request(format!(
                            "Input {name} cannot reorder its channels: Output {id} channels {first} and {at} would take them at different offsets"
                        )));
                    }
                }
            }
            let block = u64::from(caps.block_size.max(1));
            let mut at = 0;
            while at < map.len() {
                let Some(channel) = mine(at) else {
                    at += 1;
                    continue;
                };
                let whole = channel % block == 0
                    && (1..block).all(|k| mine(at + k as usize) == Some(channel + k));
                if !whole {
                    return Err(NmosError::bad_request(format!(
                        "Input {name} is routed in blocks of {block} channels: Output {id} channel {at} would take channel {channel} without its whole block in order"
                    )));
                }
                at += block as usize;
            }
        }
        Ok(())
    }
}

/// Whether a block of Input `name` that is whole in `before` is there in part
/// in `after`, which has no route of the Input that `before` has not.
fn cuts_a_block(
    name: &str,
    caps: InputCaps,
    before: &[Option<Route>],
    after: &[Option<Route>],
) -> bool {
    let of = |map: &[Option<Route>], at: usize| {
        let r = map.get(at)?.as_ref()?;
        (r.input == name).then_some(u64::from(r.channel))
    };
    let block = u64::from(caps.block_size.max(1));
    let mut at = 0;
    while at < before.len() {
        let whole = of(before, at).is_some_and(|c| {
            c % block == 0 && (1..block).all(|k| of(before, at + k as usize) == Some(c + k))
        });
        if !whole {
            at += 1;
            continue;
        }
        let end = at + block as usize;
        let left = (at..end).filter(|&i| of(after, i).is_some()).count();
        if left != 0 && left != end - at {
            return true;
        }
        at = end;
    }
    false
}

/// The map of `out` with `entries` made.
fn after(out: &Output, entries: &BTreeMap<u32, Option<Route>>) -> Vec<Option<Route>> {
    (0..out.channels.len())
        .map(|i| {
            entries
                .get(&(i as u32))
                .cloned()
                .unwrap_or_else(|| out.map.get(i).cloned().flatten())
        })
        .collect()
}

/// The entries an activation changes: by Output, by channel index. What it
/// does not name stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Action(BTreeMap<String, BTreeMap<u32, Option<Route>>>);

impl Action {
    /// One that changes nothing.
    pub fn new() -> Action {
        Action::default()
    }

    /// With channel `channel` (from 0) of `output` carrying `to`.
    #[must_use]
    pub fn with(mut self, output: impl Into<String>, channel: u32, to: Option<Route>) -> Action {
        self.0.entry(output.into()).or_default().insert(channel, to);
        self
    }

    /// With each Input named as `to` says; where it says nothing, as it was.
    #[must_use]
    pub fn with_inputs(mut self, to: impl Fn(&str) -> Option<String>) -> Action {
        for route in self.0.values_mut().flat_map(|m| m.values_mut()).flatten() {
            if let Some(id) = to(&route.input) {
                route.input = id;
            }
        }
        self
    }

    /// Whether it names no channel.
    pub fn is_empty(&self) -> bool {
        self.outputs().next().is_none()
    }

    /// The Outputs it changes: those it names a channel of.
    pub fn outputs(&self) -> impl Iterator<Item = &str> {
        let changed = self.0.iter().filter(|(_, entries)| !entries.is_empty());
        changed.map(|(id, _)| id.as_str())
    }

    /// Its entries: the Output, the channel (from 0), what it is to carry.
    pub fn entries(&self) -> impl Iterator<Item = (&str, u32, Option<&Route>)> {
        self.0
            .iter()
            .flat_map(|(o, m)| m.iter().map(move |(c, e)| (o.as_str(), *c, e.as_ref())))
    }

    /// Reads a map (`map-entries-schema.json`); 400 if it does not meet the
    /// schema, or if one of `input` and `channel_index` is null and the
    /// other is not ("Activation Responses").
    pub fn from_value(v: &Value) -> Result<Action, NmosError> {
        let bad = |what: String| NmosError::bad_request(what);
        let outputs = v
            .as_object()
            .ok_or_else(|| bad("action is not an object".into()))?;
        let mut all = BTreeMap::new();
        for (id, channels) in outputs {
            if !is_identifier(id) {
                return Err(bad(format!("{} is not an identifier", quoted(id))));
            }
            let channels = channels
                .as_object()
                .ok_or_else(|| bad(format!("Output {} is not an object", quoted(id))))?;
            let mut entries = BTreeMap::new();
            for (at, entry) in channels {
                let place = || format!("Output {} channel {}", quoted(id), quoted(at));
                let index = channel_key(at)
                    .ok_or_else(|| bad(format!("{}: not a channel index", place())))?;
                let (Some(input), Some(channel)) = (entry.get("input"), entry.get("channel_index"))
                else {
                    return Err(bad(format!(
                        "{}: both input and channel_index are needed",
                        place()
                    )));
                };
                let to = match (input, channel) {
                    (Value::Null, Value::Null) => None,
                    (Value::String(i), Value::Number(n)) => {
                        let channel = n.as_u64().and_then(|n| u32::try_from(n).ok());
                        let channel = channel.ok_or_else(|| {
                            bad(format!("{}: channel_index is not a channel", place()))
                        })?;
                        Some(Route::new(i.clone(), channel))
                    }
                    (Value::Null, _) | (_, Value::Null) => {
                        return Err(bad(format!(
                            "{}: input and channel_index are both null or neither",
                            place()
                        )))
                    }
                    _ => {
                        return Err(bad(format!(
                            "{}: input is a string or null, channel_index an integer or null",
                            place()
                        )))
                    }
                };
                entries.insert(index, to);
            }
            // Also with no channel: whether there is such an Output is for
            // `Io::check` to say.
            all.insert(id.clone(), entries);
        }
        Ok(Action(all))
    }

    /// As the API writes it.
    pub fn json(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|(id, m)| {
                    let entries: Map<String, Value> = m
                        .iter()
                        .map(|(c, e)| (c.to_string(), entry_json(e.as_ref())))
                        .collect();
                    (id.clone(), Value::Object(entries))
                })
                .collect(),
        )
    }

    /// The body of a `POST /map/activations` that makes it.
    pub fn request(&self, activation: Activation) -> Value {
        json!({"activation": activation, "action": self.json()})
    }
}

/// A channel's key in a map: a decimal index with no leading zero.
pub(super) fn channel_key(key: &str) -> Option<u32> {
    let plain = key == "0" || !key.starts_with('0');
    (plain && !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()))
        .then(|| key.parse().ok())
        .flatten()
}
