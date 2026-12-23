// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The IS-12 messages: what a controller sends, read and checked whole
//! before any of it is done, and the texts sent back.

use serde_json::{json, Map, Value};

use super::Status;

/// The longest message read from a controller, in bytes, unless
/// [`Device::set_max_message`](super::Device::set_max_message) says
/// otherwise. A listener sets its WebSocket to the same limit.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// The most commands taken in one message.
pub const MAX_COMMANDS: usize = 256;

/// What a message may take in memory while it is read, for each byte of the
/// longest one: JSON grows, `{"":0}` to about 100 times its length. 256
/// commands of the usual shape are within it at [`MAX_MESSAGE_BYTES`].
///
/// 16; 36 in a program that turns on serde_json's `preserve_order`, whose
/// values are larger.
pub const MAX_GROWTH: usize = size_of::<Value>() / 2;

const COMMAND: i64 = 0;
const SUBSCRIPTION: i64 = 3;

/// The level and index of a property, a method or an event
/// (`NcElementId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ElementId {
    /// The level of the class that defines it.
    pub level: u16,
    /// Its index within that class.
    pub index: u16,
}

impl ElementId {
    /// `level` and `index`.
    pub const fn new(level: u16, index: u16) -> ElementId {
        ElementId { level, index }
    }

    /// Read strictly: two integers of 1 to 65535.
    pub(crate) fn read(v: &Value) -> Option<ElementId> {
        let part = |k: &str| {
            v.get(k)?
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|&n| n > 0)
        };
        Some(ElementId::new(part("level")?, part("index")?))
    }

    pub(crate) fn json(self) -> Value {
        json!({ "level": self.level, "index": self.index })
    }
}

/// One command of a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    /// The controller's number for it, 1 to 65535, given back in the
    /// response.
    pub handle: u16,
    /// What it asks, or what is wrong with it (answered under its handle).
    pub call: Result<Call, String>,
}

/// A method called on an object.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    /// The object.
    pub oid: u32,
    /// The method.
    pub method: ElementId,
    /// Its arguments, by name.
    pub arguments: Map<String, Value>,
}

/// A message from a controller.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// `Command`: each is answered under its handle.
    Commands(Vec<Command>),
    /// `Subscription`: the whole list of the objects to be told of.
    /// Entries that are no object ID are left out.
    Subscription(Vec<u32>),
}

/// A message that cannot be answered command by command: an `Error`
/// message is due, and nothing of it was done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    /// The status to answer with.
    pub status: Status,
    /// What is wrong.
    pub why: String,
}

impl Unreadable {
    fn bad(why: impl Into<String>) -> Unreadable {
        Unreadable {
            status: Status::BadCommandFormat,
            why: why.into(),
        }
    }

    /// The `Error` message.
    pub fn to_text(&self) -> String {
        json!({ "messageType": 5, "status": self.status.code(), "errorMessage": self.why })
            .to_string()
    }
}

const VALUE: usize = size_of::<Value>();
/// The first node of a map, and each further entry's share of the nodes.
const MAP: usize = 640;
const ENTRY: usize = if VALUE > 32 {
    3 * (VALUE + 32) + 32
} else {
    160
};

/// At least the bytes `text` takes while it is read, on a 64-bit machine: a
/// map allocates a node of 632 bytes for its first entry and has at least 5
/// in each node after that; an array has 4 values of 32 bytes and then
/// doubles, beside the half it grew out of. serde_json's `preserve_order`,
/// which any crate of a program can turn on, makes a value 72 bytes and a map
/// a hash table beside a list that doubles; the size of a value tells it.
/// What the allocator adds of its own is not counted.
fn weight(text: &str) -> usize {
    let (mut sum, mut quoted, mut escaped) = (text.len(), false, false);
    for b in text.bytes() {
        if quoted {
            quoted = escaped || b != b'"';
            escaped = !escaped && b == b'\\';
            continue;
        }
        sum += match b {
            b'"' => {
                quoted = true;
                0
            }
            b'{' => MAP,
            b'[' => 4 * VALUE,
            b',' => ENTRY,
            _ => 0,
        };
    }
    sum
}

/// Reads a message of at most `longest` bytes, which may take at most
/// [`MAX_GROWTH`] times as many in memory.
///
/// A message with no usable `messageType`, or a command with no usable
/// `handle`, is refused whole (IS-12 "Error messages"): a response could
/// not name what it answers. A command that has its handle but no usable
/// `oid`, `methodId` or `arguments` is answered under that handle.
pub fn parse(text: &str, longest: usize) -> Result<Incoming, Unreadable> {
    let too_large = |why| Unreadable {
        status: Status::BufferOverflow,
        why,
    };
    if text.len() > longest {
        return Err(too_large(format!("a message is at most {longest} bytes")));
    }
    if weight(text) > longest.saturating_mul(MAX_GROWTH) {
        return Err(too_large(
            "too many values in one message: send it in parts".into(),
        ));
    }
    // serde_json bounds the nesting (128).
    let v: Value =
        serde_json::from_str(text).map_err(|_| Unreadable::bad("the message is not JSON"))?;
    let Value::Object(mut m) = v else {
        return Err(Unreadable::bad("the message is not a JSON object"));
    };
    let kind = m.get("messageType").and_then(Value::as_i64);
    let mut array = |key: &str| match m.remove(key) {
        Some(Value::Array(a)) => Ok(a),
        _ => Err(Unreadable::bad(format!("{key} must be an array"))),
    };
    match kind {
        Some(COMMAND) => {
            let commands = array("commands")?;
            if commands.len() > MAX_COMMANDS {
                return Err(Unreadable {
                    status: Status::BufferOverflow,
                    why: format!("a message has at most {MAX_COMMANDS} commands"),
                });
            }
            commands
                .into_iter()
                .map(command)
                .collect::<Result<_, _>>()
                .map(Incoming::Commands)
        }
        Some(SUBSCRIPTION) => Ok(Incoming::Subscription(
            array("subscriptions")?
                .iter()
                .filter_map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect(),
        )),
        _ => Err(Unreadable::bad(
            "messageType must be 0 (Command) or 3 (Subscription)",
        )),
    }
}

fn command(v: Value) -> Result<Command, Unreadable> {
    let handle = v
        .get("handle")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| Unreadable::bad("each command needs a handle of 1 to 65535"))?;
    Ok(Command {
        handle,
        call: call(v),
    })
}

fn call(mut v: Value) -> Result<Call, String> {
    let oid = v
        .get("oid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("oid must be an object ID")?;
    let method = v
        .get("methodId")
        .and_then(ElementId::read)
        .ok_or("methodId must be a level and an index")?;
    let arguments = match v.get_mut("arguments").map(Value::take) {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => return Err("arguments must be an object".into()),
    };
    Ok(Call {
        oid,
        method,
        arguments,
    })
}
