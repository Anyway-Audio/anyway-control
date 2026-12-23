// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A controller's side of IS-08, with no I/O: another maker's Device read
//! under bounds ([`read_io`], [`read_active`]), the per-channel columns it
//! gives ([`columns`]), and what one click takes ([`Click`]).
//!
//! Everything a Device answers is untrusted: the caller reads each answer
//! under [`MAX_ANSWER_BYTES`] and a deadline; this module bounds how much of
//! it is kept, and cleans the text a person is shown.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::Value;

use super::model::{channel_key, is_identifier, Action, Input, InputCaps, Io, Output, Parent};
use super::Route;
use crate::id::Uuid;
use crate::is05::Activation;
use crate::json_memory::answer_fits;

/// The longest answer of a Device to read.
pub const MAX_ANSWER_BYTES: usize = 1024 * 1024;
/// The longest answer read for the text of an error; of a longer one the
/// status is shown alone.
pub const MAX_ERROR_BYTES: usize = 16 * 1024;
/// The most Inputs, and the most Outputs, of one Device.
pub const MAX_ENDS: usize = 1024;
/// The most channels of all its Inputs, and of all its Outputs.
pub const MAX_CHANNELS: usize = 4096;
/// The most characters of an identifier.
pub const MAX_IDENTIFIER: usize = 255;
/// The most characters of a name, a description or a label; more is cut.
pub const MAX_TEXT: usize = 128;
/// The most characters of a Device's own error text; more is cut.
pub const MAX_ERROR_TEXT: usize = 200;

/// Text from a Device, for a person: one line, without control characters,
/// the marks that turn the direction of text or the space that cannot be
/// seen, and cut.
fn clean(text: &str, most: usize) -> String {
    let turns = |c: char| matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !turns(*c))
        .take(most)
        .collect::<String>()
        .trim()
        .to_string()
}

/// A Device's answer that is not what IS-08 says, or past a bound. Nothing
/// of it is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadError(String);

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the device's channel map cannot be read: {}", self.0)
    }
}

impl std::error::Error for ReadError {}

fn bad<T>(what: impl Into<String>) -> Result<T, ReadError> {
    Err(ReadError(what.into()))
}

fn parse(body: &[u8]) -> Result<Value, ReadError> {
    if body.len() > MAX_ANSWER_BYTES {
        return bad(format!("longer than {MAX_ANSWER_BYTES} bytes"));
    }
    if !answer_fits(body) {
        return bad("too many values");
    }
    serde_json::from_slice(body).map_err(|_| ReadError("not JSON".into()))
}

/// The ends of one kind, each with its identifier checked.
fn ends<'v>(v: &'v Value, kind: &str) -> Result<Vec<(&'v String, &'v Value)>, ReadError> {
    let Some(all) = v.get(kind).and_then(Value::as_object) else {
        return bad(format!("no {kind}"));
    };
    if all.len() > MAX_ENDS {
        return bad(format!("more than {MAX_ENDS} {kind}"));
    }
    if all
        .keys()
        .any(|id| !is_identifier(id) || id.len() > MAX_IDENTIFIER)
    {
        return bad(format!("an identifier in {kind} is not one"));
    }
    Ok(all.iter().collect())
}

fn text(v: &Value, key: &str) -> String {
    let t = v.pointer(key).and_then(Value::as_str).unwrap_or("");
    clean(t, MAX_TEXT)
}

fn channels(v: &Value, count: &mut usize) -> Result<Vec<String>, ReadError> {
    let Some(list) = v.get("channels").and_then(Value::as_array) else {
        return bad("no channels");
    };
    *count += list.len();
    if *count > MAX_CHANNELS {
        return bad(format!("more than {MAX_CHANNELS} channels"));
    }
    Ok(list.iter().map(|c| text(c, "/label")).collect())
}

fn uuid(v: Option<&Value>) -> Option<Uuid> {
    v?.as_str()?.parse().ok()
}

/// Reads a Device's `/io`. Its map is empty (every channel `None`) until
/// [`read_active`].
pub fn read_io(body: &[u8]) -> Result<Io, ReadError> {
    let v = parse(body)?;
    let mut io = Io::default();
    let mut count = 0;
    for (id, i) in ends(&v, "inputs")? {
        let parent = uuid(i.pointer("/parent/id"));
        let caps = InputCaps {
            // What is not said is taken as the strictest: never a route the
            // Device cannot make.
            reordering: i.pointer("/caps/reordering") == Some(&Value::Bool(true)),
            block_size: i
                .pointer("/caps/block_size")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .unwrap_or(u32::MAX),
        };
        io.inputs.insert(
            id.clone(),
            Input {
                name: text(i, "/properties/name"),
                description: text(i, "/properties/description"),
                parent: match (i.pointer("/parent/type").and_then(Value::as_str), parent) {
                    (Some("source"), Some(id)) => Parent::Source(id),
                    (Some("receiver"), Some(id)) => Parent::Receiver(id),
                    _ => Parent::None,
                },
                channels: channels(i, &mut count)?,
                caps,
            },
        );
    }
    count = 0;
    for (id, o) in ends(&v, "outputs")? {
        let labels = channels(o, &mut count)?;
        let routable_inputs = match o.pointer("/caps/routable_inputs") {
            Some(Value::Null) => None,
            Some(Value::Array(list)) if list.len() <= MAX_ENDS + 1 => Some(
                list.iter()
                    .filter_map(|i| match i {
                        Value::Null => Some(None),
                        // One it does not have is of no use.
                        Value::String(s) if io.inputs.contains_key(s) => Some(Some(s.clone())),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => return bad(format!("Output {id} has no routable_inputs")),
        };
        io.outputs.insert(
            id.clone(),
            Output {
                name: text(o, "/properties/name"),
                description: text(o, "/properties/description"),
                source_id: uuid(o.get("source_id")),
                map: vec![None; labels.len()],
                channels: labels,
                routable_inputs,
            },
        );
    }
    Ok(io)
}

/// Reads a Device's `/map/active` into `io`. Entries for an Output or a
/// channel `io` does not have are left out (the Device changed between the
/// two reads); a channel the answer does not name carries nothing.
pub fn read_active(body: &[u8], io: &mut Io) -> Result<(), ReadError> {
    let v = parse(body)?;
    let Some(map) = v.get("map").and_then(Value::as_object) else {
        return bad("no map");
    };
    for (id, o) in &mut io.outputs {
        let mut now = vec![None; o.channels.len()];
        for (at, e) in map.get(id).and_then(Value::as_object).into_iter().flatten() {
            let Some(slot) = channel_key(at).and_then(|at| now.get_mut(at as usize)) else {
                continue;
            };
            let input = e.get("input").and_then(Value::as_str);
            let channel = e.get("channel_index").and_then(Value::as_u64);
            if let (Some(i), Some(c)) = (input, channel.and_then(|c| u32::try_from(c).ok())) {
                if is_identifier(i) && i.len() <= MAX_IDENTIFIER {
                    *slot = Some(Route::new(i, c));
                }
            }
        }
        o.map = now;
    }
    Ok(())
}

/// What the controller knows of one of the Device's Receivers, from IS-04
/// and IS-05.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiverState {
    /// Its ID.
    pub id: Uuid,
    /// Whether it is connected (`master_enable` of `/active`).
    pub active: bool,
    /// The stream it is on, by whatever name the controller gives streams.
    pub stream: Option<String>,
    /// The IS-04 Source of that stream, if known: an Input may name it as
    /// its parent in place of the Receiver.
    pub source: Option<Uuid>,
}

/// One channel of an Output: a column of the matrix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// The Output.
    pub output: String,
    /// The channel (from 0).
    pub channel: u32,
    /// The Output's name.
    pub name: String,
    /// The channel's label.
    pub label: String,
}

/// What the matrix draws for a Device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Columns {
    /// Its channels, one column each.
    pub channels: Vec<Column>,
    /// Its Receivers that take only a whole stream: one column each, headed
    /// `ALL`.
    pub whole: Vec<Uuid>,
}

/// The Inputs that come from a Receiver, each with that Receiver. Made once
/// for a Device: a hostile one may have 1024 Inputs, as many Outputs, and
/// lists as long.
struct Receiving<'a>(BTreeMap<&'a str, (&'a Input, &'a ReceiverState)>);

impl<'a> Receiving<'a> {
    fn new(io: &'a Io, receivers: &'a [ReceiverState]) -> Receiving<'a> {
        let (mut ids, mut sources) = (BTreeMap::new(), BTreeMap::new());
        for r in receivers {
            ids.entry(r.id).or_insert(r);
            if let Some(s) = r.source {
                sources.entry(s).or_insert(r);
            }
        }
        let of = |i: &Input| match i.parent {
            Parent::Receiver(id) => ids.get(&id).copied(),
            Parent::Source(id) => sources.get(&id).copied(),
            Parent::None => None,
        };
        let all = io.inputs.iter();
        Receiving(
            all.filter_map(|(id, i)| Some((id.as_str(), (i, of(i)?))))
                .collect(),
        )
    }

    /// Those that may be routed to `out`, in the order of their identifiers.
    fn to(&self, out: &Output) -> Vec<(&'a str, &'a Input, &'a ReceiverState)> {
        let entry = |(id, (i, r)): (&&'a str, &(&'a Input, &'a ReceiverState))| (*id, *i, *r);
        match &out.routable_inputs {
            None => self.0.iter().map(entry).collect(),
            Some(list) => {
                let listed: BTreeSet<&str> = list.iter().flatten().map(String::as_str).collect();
                let known = listed
                    .into_iter()
                    .filter_map(|id| self.0.get_key_value::<str>(id));
                known.map(entry).collect()
            }
        }
    }
}

/// Orders text as a person counts: "out-3" before "out-11".
fn counted(s: &str) -> (&str, usize, &str, &str) {
    let digits = s.len() - s.bytes().rev().take_while(u8::is_ascii_digit).count();
    let number = s[digits..].trim_start_matches('0');
    (&s[..digits], number.len(), number, s)
}

/// The columns of a Device. `sent` holds the Sources of the Device's own
/// Senders: an Output that feeds one is not a place to listen, and gives no
/// column. An Output is drawn channel by channel when an Input of a Receiver
/// can be routed to it and every such Input can be routed channel by
/// channel; a Receiver that reaches no such Output takes a whole stream.
pub fn columns(io: &Io, receivers: &[ReceiverState], sent: &[Uuid]) -> Columns {
    let mut all = Columns::default();
    let sent: BTreeSet<&Uuid> = sent.iter().collect();
    let receiving = Receiving::new(io, receivers);
    let mut by_channel: BTreeSet<Uuid> = BTreeSet::new();
    // Of an Output that takes anything: the same each time.
    let mut to_any = None;
    let mut outputs: Vec<_> = io.outputs.iter().collect();
    outputs.sort_by_key(|(id, _)| counted(id));
    for (id, out) in outputs {
        if out.source_id.is_some_and(|s| sent.contains(&s)) {
            continue;
        }
        // Whether every Input that can come here can come channel by channel.
        let mut free = || {
            let inputs = receiving.to(out);
            let free = !inputs.is_empty() && inputs.iter().all(|(_, i, _)| i.caps.is_free());
            if free {
                by_channel.extend(inputs.iter().map(|(_, _, r)| r.id));
            }
            free
        };
        let free = match &out.routable_inputs {
            None => *to_any.get_or_insert_with(free),
            Some(_) => free(),
        };
        if !free {
            continue;
        }
        all.channels
            .extend(out.channels.iter().enumerate().map(|(at, label)| Column {
                output: id.clone(),
                channel: at as u32,
                name: out.name.clone(),
                label: label.clone(),
            }));
    }
    all.whole = receivers
        .iter()
        .map(|r| r.id)
        .filter(|id| !by_channel.contains(id))
        .collect();
    all
}

/// Why a click was not done. Its text is the words for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// Every Receiver that reaches the Output is on another stream.
    NoFreeReceiver {
        /// How many are in use.
        in_use: usize,
        /// Of how many.
        of: usize,
    },
    /// The Device's own constraint, seen before asking.
    Cannot(String),
    /// The Device refused, with its status and its own text.
    Refused {
        /// The HTTP status.
        status: u16,
        /// The Device's `error`, cleaned and cut.
        text: String,
    },
    /// The Receiver could not be connected (the IS-05 client's words).
    NotConnected(String),
    /// No answer in time.
    NoAnswer,
    /// An answer that is not IS-08.
    Unreadable(String),
    /// It said yes, and its active map does not show it.
    NotDone,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoFreeReceiver { in_use, of } => {
                write!(f, "no free receiver: {in_use} of {of} in use")
            }
            Refusal::Cannot(why) => f.write_str(why),
            Refusal::Refused { status, text } => match status {
                423 => f.write_str("locked: a change is scheduled by another controller"),
                401 | 403 => f.write_str("needs sign-in"),
                404 => f.write_str("the device no longer has it"),
                500..=599 => write!(f, "the device failed: {text}"),
                _ => write!(f, "refused: {text}"),
            },
            Refusal::NotConnected(why) => f.write_str(why),
            Refusal::NoAnswer => f.write_str("the device did not answer"),
            Refusal::Unreadable(why) => f.write_str(why),
            Refusal::NotDone => f.write_str("accepted, not done"),
        }
    }
}

/// What a click asks: this channel of this stream on this column, or, with
/// no stream, nothing on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// The column's Output.
    pub output: String,
    /// Its channel (from 0).
    pub at: u32,
    /// The stream, by the controller's name for it, and its channel (from 0).
    pub from: Option<(String, u32)>,
}

/// The next thing a [`Click`] needs done.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// Connect this Receiver to the stream over IS-05, then
    /// [`Click::connected`].
    Connect(Uuid),
    /// Read `/io` and `/map/active`, and the Receivers again, then
    /// [`Click::device`]. After a map was accepted this is how it is
    /// checked.
    Read,
    /// `POST` this to `/map/activations`, then [`Click::mapped`].
    Map(Vec<u8>),
    /// Turn this Receiver off over IS-05 (it was connected for this click,
    /// which failed), then [`Click::disconnected`].
    Disconnect(Uuid),
    /// Finished: what to show. An error's `left_on` is a Receiver that was
    /// connected for this click and could not be turned off again.
    Done(Result<(), Failed>),
}

/// A click that was not done.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Failed {
    /// Why.
    pub why: Refusal,
    /// A Receiver this click connected that is still on.
    pub left_on: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Connecting,
    ReadingToMap,
    Mapping(Vec<u8>),
    ReadingToCheck,
    Undoing(Refusal),
    Done(Result<(), Failed>),
}

/// One click on a per-channel column: find a Receiver already on the
/// stream, or a free one and connect it; map the channel; check it. If the
/// map fails, a Receiver connected for it is turned off again. Ask
/// [`step`](Self::step), do it, and say how it went.
#[derive(Clone, Debug)]
pub struct Click {
    wanted: Wanted,
    /// The Receiver the stream comes in on.
    receiver: Option<Uuid>,
    /// Connected by this click.
    ours: bool,
    /// What the column is to carry, once known.
    to: Option<Route>,
    phase: Phase,
}

impl Click {
    /// Starts from the Device as last read.
    pub fn new(wanted: Wanted, io: &Io, receivers: &[ReceiverState]) -> Click {
        let mut c = Click {
            wanted,
            receiver: None,
            ours: false,
            to: None,
            phase: Phase::Connecting,
        };
        if let Err(why) = c.begin(io, receivers) {
            c.fail(why);
        }
        c
    }

    fn begin(&mut self, io: &Io, receivers: &[ReceiverState]) -> Result<(), Refusal> {
        let gone = || Refusal::Cannot("the device no longer has it".into());
        let out = io.outputs.get(&self.wanted.output).ok_or_else(gone)?;
        if self.wanted.at as usize >= out.channels.len() {
            return Err(gone());
        }
        let Some((stream, _)) = &self.wanted.from else {
            return self.map(io);
        };
        let inputs = Receiving::new(io, receivers).to(out);
        let on = |r: &ReceiverState| r.active && r.stream.as_ref() == Some(stream);
        if let Some((_, _, r)) = inputs.iter().find(|(_, _, r)| on(r)) {
            self.receiver = Some(r.id);
            return self.map_from(io, receivers);
        }
        // Free: not connected, and nothing is routed from its Input.
        let all = io.outputs.values().flat_map(|o| o.map.iter().flatten());
        let routed: BTreeSet<&str> = all.map(|r| r.input.as_str()).collect();
        let mut mine: BTreeMap<Uuid, bool> = BTreeMap::new();
        for (id, _, r) in &inputs {
            *mine.entry(r.id).or_insert(true) &= !r.active && !routed.contains(id);
        }
        // In the Receivers' own order.
        let free = receivers.iter().find(|r| mine.get(&r.id) == Some(&true));
        let Some(free) = free else {
            return Err(Refusal::NoFreeReceiver {
                in_use: mine.len(),
                of: mine.len(),
            });
        };
        self.receiver = Some(free.id);
        self.phase = Phase::Connecting;
        Ok(())
    }

    /// The route from the Receiver's Input, then the map.
    fn map_from(&mut self, io: &Io, receivers: &[ReceiverState]) -> Result<(), Refusal> {
        let gone = || Refusal::Cannot("the device no longer has it".into());
        let (_, channel) = *self.wanted.from.as_ref().ok_or_else(gone)?;
        let out = io.outputs.get(&self.wanted.output).ok_or_else(gone)?;
        let inputs = Receiving::new(io, receivers).to(out).into_iter();
        let mut inputs = inputs.filter(|(_, _, r)| Some(r.id) == self.receiver);
        let (id, input, _) = inputs.next().ok_or_else(|| {
            Refusal::Cannot("the device does not show the stream as an input".into())
        })?;
        if channel as usize >= input.channels.len() {
            return Err(Refusal::Cannot(format!(
                "the device takes {} of the stream's channels, not channel {}",
                input.channels.len(),
                u64::from(channel) + 1
            )));
        }
        self.to = Some(Route::new(id, channel));
        self.map(io)
    }

    fn map(&mut self, io: &Io) -> Result<(), Refusal> {
        let action =
            Action::new().with(self.wanted.output.clone(), self.wanted.at, self.to.clone());
        io.check(&action)
            .map_err(|e| Refusal::Cannot(format!("cannot: {}", clean(&e.error, MAX_ERROR_TEXT))))?;
        let body = action.request(Activation::IMMEDIATE).to_string();
        self.phase = Phase::Mapping(body.into_bytes());
        Ok(())
    }

    fn fail(&mut self, why: Refusal) {
        self.phase = if self.ours {
            Phase::Undoing(why)
        } else {
            Phase::Done(Err(Failed { why, left_on: None }))
        };
    }

    /// What to do next. The same until its answer is given.
    pub fn step(&self) -> Step {
        match (&self.phase, self.receiver) {
            (Phase::Connecting, Some(r)) => Step::Connect(r),
            (Phase::Undoing(_), Some(r)) => Step::Disconnect(r),
            (Phase::Mapping(body), _) => Step::Map(body.clone()),
            (Phase::Done(r), _) => Step::Done(r.clone()),
            // Without a Receiver neither of the first two is ever entered.
            (Phase::ReadingToMap | Phase::ReadingToCheck, _) | (_, None) => Step::Read,
        }
    }

    /// The Receiver was connected, or why not (the words for the screen).
    /// One that did not answer may be on: it is turned off.
    pub fn connected(&mut self, result: Result<(), String>) {
        if self.phase != Phase::Connecting {
            return;
        }
        self.ours = true;
        match result {
            Ok(()) => self.phase = Phase::ReadingToMap,
            Err(why) => self.fail(Refusal::NotConnected(clean(&why, MAX_ERROR_TEXT))),
        }
    }

    /// The Device read again, or why it could not be.
    pub fn device(&mut self, read: Result<(&Io, &[ReceiverState]), Refusal>) {
        let result = match (&self.phase, read) {
            (Phase::ReadingToMap, Ok((io, receivers))) => self.map_from(io, receivers),
            (Phase::ReadingToCheck, Ok((io, _))) => {
                let out = io.outputs.get(&self.wanted.output);
                let now = out.and_then(|o| o.map.get(self.wanted.at as usize));
                if now == Some(&self.to) {
                    self.phase = Phase::Done(Ok(()));
                    Ok(())
                } else {
                    Err(Refusal::NotDone)
                }
            }
            (Phase::ReadingToMap | Phase::ReadingToCheck, Err(why)) => Err(why),
            _ => Ok(()),
        };
        if let Err(why) = result {
            self.fail(why);
        }
    }

    /// The answer to the map: its status and body, or none in time.
    pub fn mapped(&mut self, answer: Option<(u16, &[u8])>) {
        if !matches!(self.phase, Phase::Mapping(_)) {
            return;
        }
        match answer {
            Some((200..=299, _)) => self.phase = Phase::ReadingToCheck,
            Some((status, body)) => {
                let short = body.len() <= MAX_ERROR_BYTES;
                let text = short
                    .then(|| parse(body).ok())
                    .flatten()
                    .and_then(|v| Some(clean(v.get("error")?.as_str()?, MAX_ERROR_TEXT)))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| format!("status {status}"));
                self.fail(Refusal::Refused { status, text });
            }
            None => self.fail(Refusal::NoAnswer),
        }
    }

    /// The Receiver was turned off again, or not.
    pub fn disconnected(&mut self, done: bool) {
        if let Phase::Undoing(why) = &self.phase {
            self.phase = Phase::Done(Err(Failed {
                why: why.clone(),
                left_on: self.receiver.filter(|_| !done),
            }));
        }
    }
}
