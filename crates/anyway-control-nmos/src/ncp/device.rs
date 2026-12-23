// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The device model: the root block, the two managers, a block of Receiver
//! monitors and one of Sender monitors; their properties and methods; and
//! the sessions that read them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::IpAddr;
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::catalogue::{object, Catalogue};
use super::message::{parse, Call, ElementId, Incoming, MAX_MESSAGE_BYTES};
use super::monitor::{Monitor, Observation, DEFAULT_DELAY, MAX_AGE, MAX_DELAY};
use super::{Access, Status, MS_05_02_VERSION};
use crate::id::Uuid;

const ROOT: u32 = 1;
const DEVICE_MANAGER: u32 = 2;
const CLASS_MANAGER: u32 = 3;
const RECEIVERS: u32 = 4;
const SENDERS: u32 = 5;
const FIRST_MONITOR: u32 = 100;

const BLOCK_CLASS: &[i64] = &[1, 1];
const DEVICE_MANAGER_CLASS: &[i64] = &[1, 3, 1];
const CLASS_MANAGER_CLASS: &[i64] = &[1, 3, 2];
const RECEIVER_CLASS: &[i64] = &[1, 2, 2, 1];
const SENDER_CLASS: &[i64] = &[1, 2, 2, 2];

const USER_LABEL: ElementId = ElementId::new(1, 6);
const ENABLED: ElementId = ElementId::new(2, 1);
/// `members` of a block.
const MEMBERS: ElementId = ElementId::new(2, 2);
const DELAY: ElementId = ElementId::new(3, 3);
const AUTO_RESET: ElementId = ElementId::new(4, 14);

/// The longest user label taken, in bytes.
pub const MAX_LABEL_BYTES: usize = 255;
/// The most bytes of results in one response message. A command past it is
/// answered `BufferOverflow` and is not carried out, so that a small
/// message cannot ask for a very large answer.
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// The most notes kept until they are taken.
const MAX_NOTES: usize = 8;

/// What the device manager says. Nothing here changes while the program
/// runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// `manufacturer.name`.
    pub manufacturer: String,
    /// `manufacturer.website`.
    pub website: Option<String>,
    /// `product.name`.
    pub product: String,
    /// `product.key`: the maker's own key for the product.
    pub product_key: String,
    /// `product.revisionLevel`: the program's version.
    pub revision: String,
    /// `serialNumber`: what tells this device from another of its kind.
    pub serial: String,
}

/// A Receiver or a Sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
    /// BCP-008-01.
    Receiver,
    /// BCP-008-02.
    Sender,
}

/// A Receiver or Sender to be monitored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitored {
    /// Its IS-04 ID. The monitor's role is made from it, so the two stay
    /// together for as long as the resource lives.
    pub id: Uuid,
    /// Which of the two it is.
    pub direction: Direction,
    /// Its IS-04 label, shown in the monitor's description.
    pub label: String,
}

/// What a change needs of the program.
pub trait Host {
    /// Keeps the user label of the object at `path` (its role path from
    /// `root`), so that it is there after a restart, before the change is
    /// shown. `Err` refuses it with the reason.
    fn keep_label(&mut self, path: &[String], label: Option<&str>) -> Result<(), String>;

    /// A controller at `peer` changed something of a monitor
    /// ([`Device::take_notes`]): for the program's own record, since a
    /// reset takes a fault's message from every controller. Ignored unless
    /// the program does something with it.
    fn note(&mut self, _peer: IpAddr, _what: &str) {}
}

/// What a controller changed of a monitor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// Whether it took a count or a message away, not only set something.
    pub reset: bool,
    /// What it was, in words.
    pub text: String,
}

/// A host that keeps no labels: each is refused.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoLabels;

impl Host for NoLabels {
    fn keep_label(&mut self, _: &[String], _: Option<&str>) -> Result<(), String> {
        Err("this device keeps no user labels set over NMOS".into())
    }
}

/// The size a notification message is closed at: the next notification
/// begins another, so that many changes are never held whole in the text for
/// one session. One that is larger by itself is a message of its own.
const NOTIFICATIONS_BYTES: usize = 16 * 1024;

/// What waits to be taken from the model.
enum Out {
    /// A message for one session.
    To(SessionId, String),
    /// Notifications, each with its object, for whoever is subscribed. The
    /// messages are made when they are taken, one session after another.
    Told(Vec<(u32, Box<str>)>),
}

/// One controller's connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub u64);

struct Watched {
    what: Monitored,
    monitor: Monitor,
}

type Refusal = (Status, String);

fn refuse<T>(status: Status, why: impl Into<String>) -> Result<T, Refusal> {
    Err((status, why.into()))
}

/// The device model and its sessions.
pub struct Device {
    config: Config,
    name: String,
    /// `operationalState`: the generic state and the details.
    state: (u8, Option<String>),
    state_told: Option<Duration>,
    monitors: BTreeMap<u32, Watched>,
    next_oid: u32,
    labels: BTreeMap<u32, String>,
    sessions: BTreeMap<SessionId, BTreeSet<u32>>,
    next_session: u64,
    max_response: usize,
    max_message: usize,
    outgoing: Vec<Out>,
    /// What controllers changed, in words, for the program's own record.
    notes: Vec<Note>,
    /// The notifications made since they were last given out.
    /// Each change is one, in its order; the members of a block are read
    /// once, when they are told, and have no value here.
    changes: Vec<(u32, ElementId, Option<Value>)>,
    /// Whether every activation is a new start for the monitors.
    every_activation: bool,
}

fn role_of(what: &Monitored) -> String {
    match what.direction {
        Direction::Receiver => format!("receiver-{}", what.id),
        Direction::Sender => format!("sender-{}", what.id),
    }
}

impl Device {
    /// A device with no Receivers or Senders yet, called `name`.
    pub fn new(config: Config, name: impl Into<String>) -> Device {
        Device {
            config,
            name: name.into(),
            state: (0, None),
            state_told: None,
            notes: Vec::new(),
            monitors: BTreeMap::new(),
            next_oid: FIRST_MONITOR,
            labels: BTreeMap::new(),
            sessions: BTreeMap::new(),
            next_session: 1,
            max_response: MAX_RESPONSE_BYTES,
            max_message: MAX_MESSAGE_BYTES,
            outgoing: Vec::new(),
            changes: Vec::new(),
            every_activation: false,
        }
    }

    // ---- What the program tells it. ----

    /// The device's name (`deviceName`).
    pub fn set_name(&mut self, name: &str) {
        if self.name != name {
            self.name = name.into();
            self.changed(DEVICE_MANAGER, ElementId::new(3, 6), json!(name));
        }
    }

    /// `operationalState`: `healthy` is `NormalOperation`, not healthy
    /// `InternalError`, none `Unknown` (the state before this is first
    /// called, and once it was not called for [`MAX_AGE`]); and the
    /// details. `now` is monotonic.
    pub fn set_state(&mut self, healthy: Option<bool>, details: Option<String>, now: Duration) {
        self.state_told = Some(now);
        self.show_state(healthy, details);
    }

    fn show_state(&mut self, healthy: Option<bool>, details: Option<String>) {
        let state = (healthy.map_or(0, |h| if h { 1 } else { 5 }), details);
        if self.state != state {
            self.state = state;
            self.changed(
                DEVICE_MANAGER,
                ElementId::new(3, 8),
                self.operational_state(),
            );
        }
    }

    /// The bytes of results in one answer, 256 KiB unless
    /// told: a command past it is not carried out. The result that passes
    /// it is still given whole, so an answer may be larger by one result.
    pub fn set_max_response(&mut self, bytes: usize) {
        self.max_response = bytes;
    }

    /// The longest message taken from a controller, [`MAX_MESSAGE_BYTES`]
    /// unless told. One that is longer, or that would take more than
    /// [`MAX_GROWTH`](super::message::MAX_GROWTH) times as much in memory,
    /// is answered with an error and not carried out.
    pub fn set_max_message(&mut self, bytes: usize) {
        self.max_message = bytes;
    }

    /// Whether every activation is a new start for a monitor, as BCP-008 has
    /// it ([`Monitor::set_every_activation`]). Off unless told.
    pub fn set_every_activation(&mut self, every: bool) {
        self.every_activation = every;
        for w in self.monitors.values_mut() {
            w.monitor.set_every_activation(every);
        }
    }

    /// The Receivers and Senders there are now. One that stays keeps its
    /// monitor and its object ID; the ID of one that went is not used
    /// again.
    pub fn set_monitors(&mut self, now_there: &[Monitored]) {
        let key = |m: &Monitored| (m.direction, m.id);
        let gone: Vec<u32> = self
            .monitors
            .iter()
            .filter(|(_, w)| !now_there.iter().any(|m| key(m) == key(&w.what)))
            .map(|(oid, _)| *oid)
            .collect();
        let mut moved = BTreeSet::new();
        for oid in gone {
            self.settle();
            if let Some(w) = self.monitors.remove(&oid) {
                moved.insert(block_of(w.what.direction));
            }
            self.labels.remove(&oid);
            for subscribed in self.sessions.values_mut() {
                subscribed.remove(&oid);
            }
        }
        for m in now_there {
            match self.monitors.values_mut().find(|w| key(&w.what) == key(m)) {
                Some(w) if w.what.label != m.label => {
                    w.what.label.clone_from(&m.label);
                    moved.insert(block_of(m.direction));
                }
                Some(_) => {}
                None => {
                    let mut monitor = Monitor::new();
                    monitor.set_every_activation(self.every_activation);
                    let watched = Watched {
                        what: m.clone(),
                        monitor,
                    };
                    self.monitors.insert(self.next_oid, watched);
                    self.next_oid += 1;
                    moved.insert(block_of(m.direction));
                }
            }
        }
        for block in moved {
            self.change(block, MEMBERS, None);
        }
    }

    /// What is known of a Receiver or Sender at `now` (monotonic). To be
    /// told at least a few times a second: the reporting delay runs on
    /// these calls. False when there is no such monitor.
    pub fn observe(
        &mut self,
        direction: Direction,
        id: Uuid,
        observation: &Observation,
        now: Duration,
    ) -> bool {
        let Some(oid) = self.oid_of(direction, id) else {
            return false;
        };
        self.change_monitor(oid, |m| m.observe(observation, now));
        true
    }

    /// Lets go of what was told longer ago than [`MAX_AGE`] at `now`: it
    /// is not known any more. To be called about twice a second by
    /// something other than what tells it, so that a program that has
    /// stopped looking is not shown as it once was.
    pub fn expire(&mut self, now: Duration) {
        let oids: Vec<u32> = self.monitors.keys().copied().collect();
        for oid in oids {
            self.change_monitor(oid, |m| {
                m.expire(now);
            });
        }
        if self
            .state_told
            .is_some_and(|t| now.saturating_sub(t) > MAX_AGE)
        {
            self.show_state(None, Some("the device has stopped saying".into()));
        }
    }

    /// What controllers changed since the last call: a setting of a
    /// monitor, or a reset that took a count or a message away.
    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    fn note(&mut self, oid: u32, reset: bool, what: &str) {
        if self.notes.len() < MAX_NOTES {
            let label = self
                .monitors
                .get(&oid)
                .map(|w| w.what.label.clone())
                .unwrap_or_default();
            let text = format!("the status monitor of {label}: {what}");
            self.notes.push(Note { reset, text });
        }
    }

    /// Gives a kept user label back at start, by the object's role path.
    /// Not a change: nobody is told.
    pub fn restore_label(&mut self, path: &[String], label: &str) {
        let found = self.oids().find(|&o| self.path(o) == path);
        if let Some(oid) = found {
            self.labels.insert(oid, label.into());
        }
    }

    /// The monitor of a Receiver or Sender.
    pub fn monitor(&self, direction: Direction, id: Uuid) -> Option<&Monitor> {
        self.monitors
            .get(&self.oid_of(direction, id)?)
            .map(|w| &w.monitor)
    }

    fn oid_of(&self, direction: Direction, id: Uuid) -> Option<u32> {
        self.monitors
            .iter()
            .find(|(_, w)| w.what.direction == direction && w.what.id == id)
            .map(|(oid, _)| *oid)
    }

    // ---- Sessions. ----

    /// A new session, subscribed to nothing.
    pub fn connect(&mut self) -> SessionId {
        let id = SessionId(self.next_session);
        self.next_session += 1;
        self.sessions.insert(id, BTreeSet::new());
        id
    }

    /// The session's connection ended.
    pub fn disconnect(&mut self, session: SessionId) {
        self.flush();
        self.sessions.remove(&session);
        self.outgoing
            .retain(|o| !matches!(o, Out::To(s, _) if *s == session));
    }

    /// Takes a message from a session. Its answer, and the notifications
    /// it caused, are in [`take_outgoing`](Device::take_outgoing), the
    /// answer first.
    pub fn receive(&mut self, session: SessionId, text: &str, access: Access, host: &mut dyn Host) {
        if !self.sessions.contains_key(&session) {
            return;
        }
        // What changed before this message is told before its answer.
        self.flush();
        let answer = match parse(text, self.max_message) {
            Err(e) => e.to_text(),
            Ok(Incoming::Subscription(oids)) => {
                let valid: BTreeSet<u32> = oids.into_iter().filter(|&o| self.exists(o)).collect();
                // What is told already is for what was subscribed to then.
                self.settle();
                let text = json!({ "messageType": 4, "subscriptions": &valid }).to_string();
                self.sessions.insert(session, valid);
                text
            }
            Ok(Incoming::Commands(commands)) => {
                // Into one text: what is held twice is one result.
                let mut text = String::from("{\"messageType\":1,\"responses\":[");
                let start = text.len();
                for c in commands {
                    let result = if text.len() - start >= self.max_response {
                        refuse(
                            Status::BufferOverflow,
                            "answer full, not carried out: send it again in a message of its own",
                        )
                    } else {
                        c.call
                            .map_err(|why| (Status::BadCommandFormat, why))
                            .and_then(|call| self.call(&call, access, host))
                    };
                    let result = match result {
                        Ok(None) => json!({ "status": 200 }),
                        Ok(Some(v)) => object([("status", json!(200)), ("value", v)]),
                        Err((s, why)) => json!({ "status": s.code(), "errorMessage": why }),
                    };
                    if text.len() > start {
                        text.push(',');
                    }
                    // Writing to a String does not fail.
                    let _ = write!(text, "{{\"handle\":{},\"result\":{result}}}", c.handle);
                }
                text.push_str("]}");
                text
            }
        };
        self.outgoing.push(Out::To(session, answer));
        self.flush();
    }

    /// The texts to send, in order.
    pub fn take_outgoing(&mut self) -> Vec<(SessionId, String)> {
        let mut all = Vec::new();
        self.each_outgoing(|session, text, _| all.push((session, text)));
        all
    }

    /// Gives `take` the texts to send, in order, one made at a time; with
    /// whether it goes on with the notifications of the one before it for
    /// that session.
    pub(crate) fn each_outgoing(&mut self, mut take: impl FnMut(SessionId, String, bool)) {
        self.flush();
        for out in std::mem::take(&mut self.outgoing) {
            let told = match out {
                Out::To(session, text) => {
                    take(session, text, false);
                    continue;
                }
                Out::Told(told) => told,
            };
            for (session, subscribed) in &self.sessions {
                let mut mine = told
                    .iter()
                    .filter(|(oid, _)| subscribed.contains(oid))
                    .map(|(_, t)| t)
                    .peekable();
                let mut goes_on = false;
                while let Some(first) = mine.next() {
                    let mut text = String::from("{\"messageType\":2,\"notifications\":[");
                    text.push_str(first);
                    while let Some(next) =
                        mine.next_if(|t| text.len() + t.len() < NOTIFICATIONS_BYTES)
                    {
                        text.push(',');
                        text.push_str(next);
                    }
                    text.push_str("]}");
                    take(*session, text, goes_on);
                    goes_on = true;
                }
            }
        }
    }

    /// Makes the messages of the notifications that wait, for a program that
    /// has not taken them, before subscriptions change.
    fn settle(&mut self) {
        if self.outgoing.iter().any(|o| matches!(o, Out::Told(_))) {
            let all = self.take_outgoing();
            self.outgoing = all.into_iter().map(|(s, t)| Out::To(s, t)).collect();
        }
    }

    fn changed(&mut self, oid: u32, property: ElementId, value: Value) {
        self.change(oid, property, Some(value));
    }

    fn change(&mut self, oid: u32, property: ElementId, value: Option<Value>) {
        // Told each time, a block's members (one label among them changed,
        // say) would be read and sent whole for each of 256 commands.
        let told = value.is_none()
            && self
                .changes
                .iter()
                .any(|(o, p, v)| v.is_none() && *o == oid && *p == property);
        if !told {
            self.changes.push((oid, property, value));
        }
    }

    /// Turns the changes into notifications.
    fn flush(&mut self) {
        let changes = std::mem::take(&mut self.changes);
        if changes.is_empty() {
            return;
        }
        let told = changes
            .into_iter()
            .map(|(oid, property, value)| {
                let value = value.unwrap_or_else(|| self.members(oid, false));
                let v = json!({
                    "oid": oid,
                    "eventId": { "level": 1, "index": 1 },
                    "eventData": {
                        "propertyId": property.json(),
                        "changeType": 0,
                        "value": value,
                        "sequenceItemIndex": null,
                    },
                });
                (oid, v.to_string().into_boxed_str())
            })
            .collect();
        self.outgoing.push(Out::Told(told));
    }

    // ---- The objects. ----

    fn oids(&self) -> impl Iterator<Item = u32> + '_ {
        (ROOT..=SENDERS).chain(self.monitors.keys().copied())
    }

    fn exists(&self, oid: u32) -> bool {
        (ROOT..=SENDERS).contains(&oid) || self.monitors.contains_key(&oid)
    }

    fn class(&self, oid: u32) -> Option<&'static [i64]> {
        Some(match oid {
            ROOT | RECEIVERS | SENDERS => BLOCK_CLASS,
            DEVICE_MANAGER => DEVICE_MANAGER_CLASS,
            CLASS_MANAGER => CLASS_MANAGER_CLASS,
            _ => match self.monitors.get(&oid)?.what.direction {
                Direction::Receiver => RECEIVER_CLASS,
                Direction::Sender => SENDER_CLASS,
            },
        })
    }

    fn owner(&self, oid: u32) -> Option<u32> {
        match oid {
            ROOT => None,
            DEVICE_MANAGER..=SENDERS => Some(ROOT),
            _ => self.monitors.get(&oid).map(|w| block_of(w.what.direction)),
        }
    }

    fn role(&self, oid: u32) -> String {
        match oid {
            ROOT => "root".into(),
            DEVICE_MANAGER => "DeviceManager".into(),
            CLASS_MANAGER => "ClassManager".into(),
            RECEIVERS => "receivers".into(),
            SENDERS => "senders".into(),
            _ => self
                .monitors
                .get(&oid)
                .map(|w| role_of(&w.what))
                .unwrap_or_default(),
        }
    }

    fn description(&self, oid: u32) -> String {
        match oid {
            ROOT => "Root block".into(),
            DEVICE_MANAGER => "What this device is".into(),
            CLASS_MANAGER => "The classes and datatypes of this device".into(),
            RECEIVERS => "Status of each Receiver".into(),
            SENDERS => "Status of each Sender".into(),
            _ => self
                .monitors
                .get(&oid)
                .map(|w| format!("Status of {}", w.what.label))
                .unwrap_or_default(),
        }
    }

    /// The role path, from `root`.
    fn path(&self, oid: u32) -> Vec<String> {
        let mut path = vec![self.role(oid)];
        let mut at = oid;
        while let Some(owner) = self.owner(at) {
            path.insert(0, self.role(owner));
            at = owner;
        }
        path
    }

    /// The members of a block; with `recurse`, those of its blocks too,
    /// each after its block.
    fn member_oids(&self, block: u32, recurse: bool) -> Vec<u32> {
        let mut out = Vec::new();
        for oid in self.oids().filter(|&o| self.owner(o) == Some(block)) {
            out.push(oid);
            if recurse {
                out.extend(self.member_oids(oid, true));
            }
        }
        out
    }

    fn member(&self, oid: u32) -> Value {
        json!({
            "description": self.description(oid),
            "role": self.role(oid),
            "oid": oid,
            "constantOid": oid < FIRST_MONITOR,
            "classId": self.class(oid),
            "userLabel": self.labels.get(&oid),
            "owner": self.owner(oid),
        })
    }

    fn members(&self, block: u32, recurse: bool) -> Value {
        self.describe(self.member_oids(block, recurse))
    }

    fn describe(&self, oids: Vec<u32>) -> Value {
        oids.into_iter().map(|o| self.member(o)).collect()
    }

    fn operational_state(&self) -> Value {
        json!({ "generic": self.state.0, "deviceSpecificDetails": self.state.1 })
    }

    /// The value of a property its class has.
    fn value(&self, oid: u32, at: ElementId) -> Value {
        let watched = self.monitors.get(&oid);
        match (at.level, at.index) {
            (1, 1) => json!(self.class(oid)),
            (1, 2) => json!(oid),
            (1, 3) => json!(oid < FIRST_MONITOR),
            (1, 4) => json!(self.owner(oid)),
            (1, 5) => json!(self.role(oid)),
            (1, 6) => json!(self.labels.get(&oid)),
            (1, 7) => watched.map_or(Value::Null, |w| {
                json!([{
                    "contextNamespace": "x-nmos",
                    "resource": {
                        "resourceType": match w.what.direction {
                            Direction::Receiver => "receiver",
                            Direction::Sender => "sender",
                        },
                        "id": w.what.id.to_string(),
                    },
                }])
            }),
            (1, 8) => watched.map_or(Value::Null, |_| {
                json!([{
                    "propertyId": DELAY.json(),
                    "defaultValue": DEFAULT_DELAY,
                    "maximum": MAX_DELAY,
                    "minimum": 0,
                    "step": 1,
                }])
            }),
            // A block is functional; a worker is enabled.
            (2, 1) => json!(true),
            (2, 2) => self.members(oid, false),
            _ if oid == DEVICE_MANAGER => self.device_manager(at.index),
            _ if oid == CLASS_MANAGER => match at.index {
                1 => Catalogue::get().control_classes(),
                _ => Catalogue::get().datatypes(),
            },
            _ => watched
                .and_then(|w| w.monitor.property(at.level, at.index))
                .unwrap_or(Value::Null),
        }
    }

    fn device_manager(&self, index: u16) -> Value {
        let c = &self.config;
        match index {
            1 => json!(MS_05_02_VERSION),
            2 => json!({ "name": c.manufacturer, "organizationId": null, "website": c.website }),
            3 => json!({
                "name": c.product,
                "key": c.product_key,
                "revisionLevel": c.revision,
                "brandName": null,
                "uuid": null,
                "description": null,
            }),
            4 => json!(c.serial),
            6 => json!(self.name),
            8 => self.operational_state(),
            // resetCause: Unknown. The program is not told why it started.
            9 => json!(0),
            _ => Value::Null,
        }
    }

    /// Changes a monitor, and notes each property that moved.
    fn change_monitor(&mut self, oid: u32, change: impl FnOnce(&mut Monitor)) {
        let Some(class) = self.class(oid) else { return };
        let Some(w) = self.monitors.get_mut(&oid) else {
            return;
        };
        let before = w.monitor.clone();
        change(&mut w.monitor);
        let mut moved: Vec<(ElementId, Value)> = Vec::new();
        for level in [3, 4] {
            for index in 1..=14 {
                let after = w.monitor.property(level, index);
                if after != before.property(level, index) {
                    moved.extend(after.map(|v| (ElementId::new(level, index), v)));
                }
            }
        }
        debug_assert!(moved
            .iter()
            .all(|(p, _)| Catalogue::get().property(class, *p).is_some()));
        for (property, value) in moved {
            self.changed(oid, property, value);
        }
    }

    // ---- The methods. ----

    fn call(
        &mut self,
        call: &Call,
        access: Access,
        host: &mut dyn Host,
    ) -> Result<Option<Value>, Refusal> {
        let oid = call.oid;
        let Some(class) = self.class(oid) else {
            return refuse(Status::BadOid, format!("there is no object {oid}"));
        };
        if !Catalogue::get().has_method(class, call.method) {
            return refuse(
                Status::MethodNotImplemented,
                format!(
                    "object {oid} has no method {}m{}",
                    call.method.level, call.method.index
                ),
            );
        }
        let args = Arguments(&call.arguments);
        match (call.method.level, call.method.index) {
            (1, _) => self.object_method(oid, class, call.method.index, &args, access, host),
            (2, index) => self.block_method(oid, index, &args).map(Some),
            (3, 1) => {
                let id = args.class_id("classId")?;
                let inherited = args.boolean("includeInherited")?;
                match Catalogue::get().class(&id, inherited) {
                    Some(v) => Ok(Some(v)),
                    None => refuse(Status::ParameterError, "this device has no such class"),
                }
            }
            (3, 2) => {
                let name = args.text("name")?;
                let inherited = args.boolean("includeInherited")?;
                match Catalogue::get().datatype(name, inherited) {
                    Some(v) => Ok(Some(v)),
                    None => refuse(Status::ParameterError, "this device has no such datatype"),
                }
            }
            (4, index) => self.monitor_method(oid, class, index, access),
            _ => refuse(Status::MethodNotImplemented, "not implemented"),
        }
    }

    fn monitor_method(
        &mut self,
        oid: u32,
        class: &[i64],
        index: u16,
        access: Access,
    ) -> Result<Option<Value>, Refusal> {
        let receiver = class == RECEIVER_CLASS;
        let reset = if receiver { 3 } else { 2 };
        if index == reset {
            may(access, Access::Operate)?;
            if let Some(m) = self.monitors.get(&oid).map(|w| &w.monitor) {
                if m.has_history() {
                    let said = m.property(3, 2).and_then(|v| v.as_str().map(String::from));
                    let said = said.map_or(String::new(), |s| format!(" (it said: {s})"));
                    self.note(oid, true, &format!("counters and messages reset{said}"));
                }
            }
            self.change_monitor(oid, Monitor::reset);
            return Ok(None);
        }
        let Some(w) = self.monitors.get(&oid) else {
            return refuse(Status::BadOid, format!("there is no object {oid}"));
        };
        Ok(Some(if index == 1 {
            w.monitor.lost()
        } else {
            w.monitor.late()
        }))
    }

    fn block_method(&self, block: u32, index: u16, args: &Arguments) -> Result<Value, Refusal> {
        let found = match index {
            1 => self.member_oids(block, args.boolean("recurse")?),
            2 => {
                let path = args.path("path")?;
                let mut at = block;
                let found = path.iter().try_for_each(|role| {
                    at = self
                        .member_oids(at, false)
                        .into_iter()
                        .find(|&m| self.role(m) == **role)
                        .ok_or(())?;
                    Ok::<(), ()>(())
                });
                found.map(|()| vec![at]).unwrap_or_default()
            }
            3 => {
                let role = args.text("role")?;
                let exact_case = args.boolean("caseSensitive")?;
                let whole = args.boolean("matchWholeString")?;
                let fold = |s: &str| {
                    if exact_case {
                        s.to_string()
                    } else {
                        s.to_lowercase()
                    }
                };
                let wanted = fold(role);
                let mut m = self.member_oids(block, args.boolean("recurse")?);
                m.retain(|&o| {
                    let have = fold(&self.role(o));
                    if whole {
                        have == wanted
                    } else {
                        have.contains(&wanted)
                    }
                });
                m
            }
            _ => {
                let id = args.class_id("classId")?;
                let derived = args.boolean("includeDerived")?;
                let mut m = self.member_oids(block, args.boolean("recurse")?);
                m.retain(|&o| {
                    self.class(o)
                        .is_some_and(|c| c == id || (derived && c.starts_with(&id)))
                });
                m
            }
        };
        Ok(self.describe(found))
    }

    fn object_method(
        &mut self,
        oid: u32,
        class: &[i64],
        method: u16,
        args: &Arguments,
        access: Access,
        host: &mut dyn Host,
    ) -> Result<Option<Value>, Refusal> {
        let at = args.property()?;
        let Some(p) = Catalogue::get().property(class, at) else {
            return refuse(
                Status::PropertyNotImplemented,
                format!("object {oid} has no property {}p{}", at.level, at.index),
            );
        };
        // 3 to 7 are for sequences.
        if method > 2 && !p.sequence {
            return refuse(
                Status::InvalidRequest,
                format!("{} is not a sequence", p.name),
            );
        }
        match method {
            1 => Ok(Some(self.value(oid, at))),
            2 => {
                if p.read_only {
                    return refuse(Status::Readonly, format!("{} is read-only", p.name));
                }
                let Some(value) = args.0.get("value") else {
                    return refuse(Status::ParameterError, "value is missing");
                };
                self.set(oid, at, &p.name, value, access, host)?;
                Ok(None)
            }
            3 => {
                let index = args.index("index")?;
                match self.value(oid, at).get(index) {
                    Some(v) => Ok(Some(v.clone())),
                    None => refuse(
                        Status::IndexOutOfBounds,
                        format!("{} has no item {index}", p.name),
                    ),
                }
            }
            7 => Ok(Some(json!(self.value(oid, at).as_array().map(Vec::len)))),
            // Every sequence of these classes is read-only.
            _ => refuse(Status::Readonly, format!("{} is read-only", p.name)),
        }
    }

    fn set(
        &mut self,
        oid: u32,
        at: ElementId,
        name: &str,
        value: &Value,
        access: Access,
        host: &mut dyn Host,
    ) -> Result<(), Refusal> {
        match at {
            USER_LABEL => {
                may(access, Access::Administer)?;
                let label = match value {
                    Value::Null => None,
                    Value::String(s)
                        if s.len() <= MAX_LABEL_BYTES && !s.chars().any(char::is_control) =>
                    {
                        Some(s.as_str())
                    }
                    _ => {
                        return refuse(
                            Status::ParameterError,
                            format!(
                                "userLabel must be null or text of at most {MAX_LABEL_BYTES} bytes with no control character"
                            ),
                        )
                    }
                };
                if self.labels.get(&oid).map(String::as_str) == label {
                    return Ok(());
                }
                host.keep_label(&self.path(oid), label)
                    .map_err(|why| (Status::DeviceError, why))?;
                match label {
                    Some(l) => self.labels.insert(oid, l.into()),
                    None => self.labels.remove(&oid),
                };
                self.changed(oid, USER_LABEL, json!(label));
                if let Some(block) = self.owner(oid) {
                    self.change(block, MEMBERS, None);
                }
                Ok(())
            }
            DELAY => {
                may(access, Access::Operate)?;
                let seconds = value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n <= MAX_DELAY);
                let Some(seconds) = seconds else {
                    return refuse(
                        Status::ParameterError,
                        format!("{name} must be a whole number of seconds from 0 to {MAX_DELAY}"),
                    );
                };
                if self.value(oid, DELAY) != json!(seconds) {
                    self.note(oid, false, &format!("reporting delay set to {seconds} s"));
                }
                self.change_monitor(oid, |m| m.set_delay(seconds));
                Ok(())
            }
            AUTO_RESET => {
                may(access, Access::Operate)?;
                let Some(on) = value.as_bool() else {
                    return refuse(Status::ParameterError, format!("{name} must be a boolean"));
                };
                if self.value(oid, AUTO_RESET) != json!(on) {
                    self.note(oid, false, &format!("automatic reset set to {on}"));
                }
                self.change_monitor(oid, |m| m.set_auto_reset(on));
                Ok(())
            }
            // BCP-008: `enabled` has no meaning for a monitor.
            ENABLED => refuse(
                Status::InvalidRequest,
                "a monitor's enabled cannot be changed",
            ),
            _ => refuse(
                Status::InvalidRequest,
                format!("{name} is set on the device, not over NMOS"),
            ),
        }
    }
}

fn block_of(direction: Direction) -> u32 {
    match direction {
        Direction::Receiver => RECEIVERS,
        Direction::Sender => SENDERS,
    }
}

fn may(access: Access, need: Access) -> Result<(), Refusal> {
    if access >= need {
        Ok(())
    } else {
        refuse(
            Status::Unauthorized,
            "this controller may not change this over NMOS",
        )
    }
}

/// A command's arguments, read by name and type.
struct Arguments<'a>(&'a Map<String, Value>);

impl<'a> Arguments<'a> {
    fn get<T>(
        &self,
        name: &str,
        what: &str,
        read: impl FnOnce(&'a Value) -> Option<T>,
    ) -> Result<T, Refusal> {
        match self.0.get(name).and_then(read) {
            Some(v) => Ok(v),
            None => refuse(Status::ParameterError, format!("{name} must be {what}")),
        }
    }

    fn boolean(&self, name: &str) -> Result<bool, Refusal> {
        self.get(name, "a boolean", Value::as_bool)
    }

    fn text(&self, name: &str) -> Result<&'a str, Refusal> {
        self.get(name, "text", Value::as_str)
    }

    fn index(&self, name: &str) -> Result<usize, Refusal> {
        self.get(name, "an index", |v| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .and_then(|n| usize::try_from(n).ok())
        })
    }

    fn property(&self) -> Result<ElementId, Refusal> {
        self.get("id", "a property ID", ElementId::read)
    }

    fn class_id(&self, name: &str) -> Result<Vec<i64>, Refusal> {
        self.get(name, "a class ID", |v| {
            let id: Vec<i64> = v
                .as_array()?
                .iter()
                .map(|n| n.as_i64().filter(|n| i32::try_from(*n).is_ok()))
                .collect::<Option<_>>()?;
            (!id.is_empty()).then_some(id)
        })
    }

    fn path(&self, name: &str) -> Result<Vec<&'a str>, Refusal> {
        self.get(name, "a role path", |v| {
            let p: Vec<&str> = v
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<_>>()?;
            (!p.is_empty()).then_some(p)
        })
    }
}
