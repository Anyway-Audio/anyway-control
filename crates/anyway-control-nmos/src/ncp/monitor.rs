// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! BCP-008-01 and BCP-008-02: one Receiver's or Sender's statuses, from
//! what the program measures, with the reporting delay, the transition
//! counters and the messages the two documents ask for.
//!
//! No clock of its own: every call is given a monotonic time.
//!
//! **Nothing unknown is shown healthy.** The specification's statuses have
//! no value for "not known". A [`Reading::NotMeasured`] is shown as
//! `PartiallyHealthy` (`SomeDown` for the link) with a message that starts
//! "Not measured: ". There is one exception, and it is the
//! specification's: for `statusReportingDelay` after an activation the
//! statuses MUST read `Healthy` ("status reporting delay").

use std::time::Duration;

use serde_json::{json, Value};

/// How a domain is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// `Healthy`, or `AllUp`.
    Healthy = 1,
    /// `PartiallyHealthy`, or `SomeDown`.
    PartiallyHealthy = 2,
    /// `Unhealthy`, or `AllDown`.
    Unhealthy = 3,
}

/// What the program knows of one domain now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading {
    /// Measured and healthy.
    Healthy,
    /// Measured: working, with something wrong. Why, in words that stay
    /// the same while the cause does (each change is a notification).
    PartiallyHealthy(String),
    /// Measured: not working. Why, likewise.
    Unhealthy(String),
    /// Not measured, and why. Never shown as healthy.
    NotMeasured(String),
    /// Not in use (synchronisation only: `NotUsed`). For another domain it
    /// is taken as not measured.
    NotUsed,
}

impl Reading {
    fn level(&self) -> Option<Level> {
        match self {
            Reading::Healthy => Some(Level::Healthy),
            Reading::PartiallyHealthy(_) | Reading::NotMeasured(_) => Some(Level::PartiallyHealthy),
            Reading::Unhealthy(_) => Some(Level::Unhealthy),
            Reading::NotUsed => None,
        }
    }

    fn message(&self) -> Option<String> {
        match self {
            Reading::Healthy | Reading::NotUsed => None,
            Reading::PartiallyHealthy(m) | Reading::Unhealthy(m) => Some(m.clone()),
            Reading::NotMeasured(m) => Some(format!("{NOT_MEASURED}{m}")),
        }
    }
}

/// A count the program keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Count {
    /// Its name.
    pub name: String,
    /// What it counts.
    pub description: String,
    /// The count as the program has it now.
    pub value: u64,
    /// Which run of the count this is: another number means that it
    /// started again from zero. Within a run a lower value is a
    /// correction (a packet thought lost that came late).
    pub run: u64,
}

/// What the program knows of a Receiver or Sender now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// Its IS-05 `master_enable` as active.
    pub active: bool,
    /// Which activation it is in: another number when an activation
    /// changed something (its address, its transport file), **the same**
    /// when one changed nothing, however often it is made.
    pub activation: u64,
    /// Another number at every activation, also one that changed nothing:
    /// a count of them, say.
    pub taken: u64,
    /// Moves whenever a packet came in (a Receiver) or left (a Sender)
    /// since the last look: a count of packets, say.
    pub alive: u64,
    /// The network interfaces it uses.
    pub link: Reading,
    /// `connectionStatus` or `transmissionStatus`. Not looked at while not
    /// active.
    pub connection: Reading,
    /// `externalSynchronizationStatus`.
    pub synchronization: Reading,
    /// `synchronizationSourceId`: `internal`, or the program's own ID,
    /// when no outside source is used; none when none is found.
    pub source: Option<String>,
    /// `streamStatus` or `essenceStatus`. Not looked at while not active.
    pub stream: Reading,
    /// Packets that never arrived (a Receiver); transmission errors (a
    /// Sender). Empty when they cannot be told.
    pub lost: Vec<Count>,
    /// Packets that arrived too late (a Receiver only).
    pub late: Vec<Count>,
}

/// The default `statusReportingDelay`, in seconds.
pub const DEFAULT_DELAY: u32 = 3;
/// The longest `statusReportingDelay` taken, in seconds. The delay also
/// holds back a fault after an activation, and anyone who may operate a
/// monitor may set it, so it is short.
pub const MAX_DELAY: u32 = 10;
/// Turned off and on again within this, with no packet since it was last
/// turned on, it is the same activation: no new time to settle.
pub const LEAST_OFF: Duration = Duration::from_secs(1);
/// While it is on, an activation that changes nothing, or that comes with no
/// packet since the last new start, is a new start once in this time.
/// Otherwise a controller that repeats itself would show a dead stream as
/// healthy for good ([`Monitor::set_every_activation`]).
pub const LEAST_AGAIN: Duration = Duration::from_secs(30);
/// How old a reading may be. After this, what was read is not known any
/// more ([`Monitor::expire`]).
pub const MAX_AGE: Duration = Duration::from_secs(2);

/// The four domains, in the order of their properties.
const LINK: usize = 0;
const CONNECTION: usize = 1;
const SYNC: usize = 2;
const STREAM: usize = 3;
const DOMAINS: [&str; 4] = ["Link", "Connection", "Synchronization", "Stream"];

/// Beside `Healthy`, while an activation's grace runs and no packet came.
const JUST_ON: &str = "Just switched on: no packets yet";

const NOT_MEASURED: &str = "Not measured: ";

/// What is left of a message after a recovery. That something was not
/// measured before is no news, alone or among the causes of `sum_up`.
fn previously(message: &str) -> Option<String> {
    let bare = message.strip_prefix("Previously: ").unwrap_or(message);
    let faults: Vec<&str> = bare
        .split("; ")
        .filter(|cause| !cause.contains(NOT_MEASURED))
        .collect();
    (!faults.is_empty()).then(|| format!("Previously: {}", faults.join("; ")))
}

/// One domain as shown.
#[derive(Clone, Debug, Default)]
struct Domain {
    /// None: the neutral state (`Inactive`, `NotUsed`).
    shown: Option<Level>,
    message: Option<String>,
    transitions: u64,
    /// Since when what is read has been this good or better, without a
    /// break: for `Healthy`, and for `PartiallyHealthy`.
    since: [Option<Duration>; 2],
    /// The message of the last reading: a message that was reset comes
    /// back when what is read changes, not at the next look.
    read: Option<String>,
}

impl Domain {
    fn show(&mut self, level: Level) {
        if self.shown.is_some_and(|s| level > s) {
            self.transitions = self.transitions.saturating_add(1);
        }
        self.shown = Some(level);
    }

    /// Takes a reading at `now`. In the grace after an activation nothing
    /// worse than what is shown is taken.
    fn read(&mut self, reading: &Reading, now: Duration, delay: Duration, grace: bool) {
        let Some(level) = reading.level() else {
            *self = Domain {
                transitions: self.transitions,
                ..Domain::default()
            };
            return;
        };
        for (i, bound) in [Level::Healthy, Level::PartiallyHealthy].iter().enumerate() {
            if level <= *bound {
                self.since[i].get_or_insert(now);
            } else {
                self.since[i] = None;
            }
        }
        let message = reading.message();
        let Some(shown) = self.shown else {
            // Out of the neutral state: shown at once, but nothing bad in
            // the grace.
            self.shown = Some(if grace { Level::Healthy } else { level });
            self.message = if grace { None } else { message.clone() };
            self.read = if grace { None } else { message };
            return;
        };
        if level > shown {
            if !grace {
                self.show(level);
                self.message.clone_from(&message);
                self.read = message;
            }
            return;
        }
        // Better: the best level that has held for the whole delay.
        let held = |s: Option<Duration>| s.is_some_and(|t| now.saturating_sub(t) >= delay);
        let to = if held(self.since[0]) {
            Level::Healthy
        } else if held(self.since[1]) {
            Level::PartiallyHealthy
        } else {
            shown
        };
        if to < shown {
            self.show(to);
            self.message = if to == Level::Healthy || message.is_none() {
                self.message.as_deref().and_then(previously)
            } else {
                message.clone()
            };
            self.read = message;
        } else if level == shown && level != Level::Healthy && message != self.read {
            self.message.clone_from(&message);
            self.read = message;
        }
    }

    /// The source of the synchronisation changed: at least
    /// `PartiallyHealthy`, until healthy for the whole delay from now.
    fn source_changed(&mut self, from: &str, now: Duration) {
        let Some(shown) = self.shown else { return };
        self.since[0] = Some(now);
        if shown == Level::Healthy {
            self.show(Level::PartiallyHealthy);
            self.message = Some(format!("Source change from: {from}"));
        }
    }

    fn code(&self) -> u8 {
        self.shown.map_or(0, |l| l as u8)
    }
}

/// A count since the last reset, whatever runs it came in.
#[derive(Clone, Debug)]
struct Meter {
    name: String,
    description: String,
    total: u64,
    last: u64,
    run: u64,
}

fn count(meters: &mut Vec<Meter>, counts: &[Count]) {
    for c in counts {
        match meters.iter_mut().find(|m| m.name == c.name) {
            Some(m) => {
                if m.run != c.run {
                    m.run = c.run;
                    m.last = 0;
                }
                m.total = if c.value >= m.last {
                    m.total.saturating_add(c.value - m.last)
                } else {
                    m.total.saturating_sub(m.last - c.value)
                };
                m.last = c.value;
            }
            // First seen: what was counted before the monitor began is
            // not this monitor's.
            None => meters.push(Meter {
                name: c.name.clone(),
                description: c.description.clone(),
                total: 0,
                last: c.value,
                run: c.run,
            }),
        }
    }
    meters.retain(|m| counts.iter().any(|c| c.name == m.name));
}

fn counters(meters: &[Meter]) -> Value {
    meters
        .iter()
        .map(|m| json!({"name": m.name, "value": m.total, "description": m.description}))
        .collect()
}

/// The statuses of one Receiver or Sender.
#[derive(Clone, Debug)]
pub struct Monitor {
    domains: [Domain; 4],
    active: bool,
    activation: Option<u64>,
    taken: u64,
    /// Whether each activation is a new start, whatever came before.
    every_activation: bool,
    /// When the last new start was.
    began: Option<Duration>,
    /// Until when an activation holds bad news back.
    grace_until: Option<Duration>,
    /// When it was turned off.
    off_since: Option<Duration>,
    /// Whether a packet was seen since that grace began.
    heard: bool,
    /// Whether [`JUST_ON`] was said in that grace.
    said_on: bool,
    alive: u64,
    /// When it was last observed, and with what.
    last: Option<(Duration, Observation)>,
    /// The source shown, and the last one there was.
    source: Option<String>,
    last_source: Option<String>,
    /// A change of source seen in the grace, told at its end.
    changed_from: Option<String>,
    overall: u8,
    overall_message: Option<String>,
    delay: u32,
    auto_reset: bool,
    lost: Vec<Meter>,
    late: Vec<Meter>,
}

impl Default for Monitor {
    fn default() -> Monitor {
        Monitor::new()
    }
}

impl Monitor {
    /// A monitor that has been told nothing yet: inactive, its link and
    /// its synchronisation not measured.
    pub fn new() -> Monitor {
        let unknown = Domain {
            shown: Some(Level::PartiallyHealthy),
            message: Some("Not measured: nothing was read yet".into()),
            read: Some("Not measured: nothing was read yet".into()),
            ..Domain::default()
        };
        Monitor {
            domains: [
                unknown.clone(),
                Domain::default(),
                unknown,
                Domain::default(),
            ],
            active: false,
            activation: None,
            taken: 0,
            every_activation: false,
            began: None,
            grace_until: None,
            off_since: None,
            heard: false,
            said_on: false,
            alive: 0,
            last: None,
            source: None,
            last_source: None,
            changed_from: None,
            overall: 0,
            overall_message: None,
            delay: DEFAULT_DELAY,
            auto_reset: true,
            lost: Vec::new(),
            late: Vec::new(),
        }
    }

    /// Whether every activation is a new start, as BCP-008 has it: healthy
    /// for the reporting delay, with counters and messages reset. Off unless
    /// told: one that is repeated is held back ([`LEAST_AGAIN`]).
    pub fn set_every_activation(&mut self, every: bool) {
        self.every_activation = every;
    }

    /// Takes what is known at `now` (monotonic).
    pub fn observe(&mut self, o: &Observation, now: Duration) {
        self.last = Some((now, o.clone()));
        self.take(o, now);
    }

    /// Lets go of a reading older than [`MAX_AGE`] at `now`: every domain
    /// is not measured until the program is heard from again. To be called
    /// by something that does not depend on what reads the statuses.
    /// Whether anything was let go.
    pub fn expire(&mut self, now: Duration) -> bool {
        let Some((at, o)) = &self.last else {
            return false;
        };
        if now.saturating_sub(*at) <= MAX_AGE {
            return false;
        }
        let unknown = || Reading::NotMeasured("the device has stopped saying".into());
        let o = Observation {
            link: unknown(),
            connection: unknown(),
            synchronization: unknown(),
            stream: unknown(),
            source: None,
            ..o.clone()
        };
        self.take(&o, now);
        true
    }

    fn take(&mut self, o: &Observation, now: Duration) {
        let first = self.activation.is_none();
        let started = o.active && !self.active;
        let changed = o.active && self.activation != Some(o.activation);
        let activated = started || changed || (o.active && self.taken != o.taken);
        if o.alive != self.alive {
            self.alive = o.alive;
            // What moved before this activation is not of it.
            self.heard |= !first && !activated;
        }
        let delay = Duration::from_secs(u64::from(self.delay));
        count(&mut self.lost, &o.lost);
        count(&mut self.late, &o.late);
        if first {
            // The first look at the device domains is what they are; it is
            // no recovery that must be waited for.
            self.domains[LINK] = Domain::default();
            self.domains[SYNC] = Domain::default();
        }
        // Each activation is a new start: a grace of one delay, and what was
        // counted and said is reset. But one that is repeated while it is on
        // (nothing changed, or no packet came since the last) is that only
        // once in a while: otherwise a stream that is dead could be kept
        // healthy by activating it again and again.
        let moment = started
            && !self.heard
            && self.began.is_some()
            && self
                .off_since
                .is_some_and(|t| now.saturating_sub(t) < LEAST_OFF);
        let recent = self
            .began
            .is_some_and(|t| now.saturating_sub(t) < LEAST_AGAIN);
        let anew = activated
            && ((started && !moment)
                || (changed && self.heard)
                || !recent
                || self.every_activation);
        if anew {
            self.began = Some(now);
            self.grace_until = Some(now + delay);
            self.heard = false;
            self.said_on = false;
            for d in [CONNECTION, STREAM] {
                let d = &mut self.domains[d];
                d.shown = Some(Level::Healthy);
                d.message = None;
                d.read = None;
                d.since = [None; 2];
            }
            if self.auto_reset {
                self.reset();
            }
        } else if activated && self.grace_until.is_some_and(|t| now < t) {
            // Turned off for a moment in the grace: that goes on.
            for d in [CONNECTION, STREAM] {
                self.domains[d].shown = Some(Level::Healthy);
            }
        }
        if !o.active {
            if self.active || self.off_since.is_none() {
                self.off_since = Some(now);
            }
            for d in [CONNECTION, STREAM] {
                let d = &mut self.domains[d];
                *d = Domain {
                    transitions: d.transitions,
                    ..Domain::default()
                };
            }
        }
        self.active = o.active;
        self.activation = Some(o.activation);
        self.taken = o.taken;
        let grace = o.active && self.grace_until.is_some_and(|t| now < t);

        let used = |r: &Reading| match r {
            Reading::NotUsed => Reading::NotMeasured("no reading".into()),
            r => r.clone(),
        };
        // The first look shows the device's own domains as they are: there is
        // no state before it for an activation to hold.
        let own_grace = grace && !first;
        self.domains[LINK].read(&used(&o.link), now, delay, own_grace);
        self.synchronization(o, now, delay, own_grace);
        if o.active {
            self.domains[CONNECTION].read(&used(&o.connection), now, delay, grace);
            self.domains[STREAM].read(&used(&o.stream), now, delay, grace);
        }
        self.say_just_on(o, grace && !anew);
        self.sum_up();
    }

    /// `Healthy` in the grace is the specification's word, not a
    /// measurement. While no packet came, the message says so ("the reason
    /// and further details as to why the current status value was chosen"),
    /// from the look after the activation on, whose own messages are reset.
    /// Once in a grace: a reset takes it away for good.
    fn say_just_on(&mut self, o: &Observation, grace: bool) {
        let d = &mut self.domains[CONNECTION];
        let silent = grace && !self.heard && o.connection != Reading::Healthy;
        if silent && !self.said_on && d.shown == Some(Level::Healthy) {
            self.said_on = true;
            d.message = Some(JUST_ON.into());
        } else if !silent && d.message.as_deref() == Some(JUST_ON) {
            d.message = None;
        }
    }

    fn synchronization(&mut self, o: &Observation, now: Duration, delay: Duration, grace: bool) {
        self.domains[SYNC].read(&o.synchronization, now, delay, grace);
        self.source.clone_from(&o.source);
        if o.synchronization == Reading::NotUsed {
            self.last_source = None;
            self.changed_from = None;
            return;
        }
        if let Some(new) = &o.source {
            if let Some(old) = self.last_source.replace(new.clone()) {
                if &old != new {
                    self.changed_from.get_or_insert(old);
                }
            }
        }
        if !grace {
            if let Some(from) = self.changed_from.take() {
                self.domains[SYNC].source_changed(&from, now);
            }
        }
    }

    /// `overallStatus` and its message, from the domains.
    fn sum_up(&mut self) {
        let worst = self.domains.iter().map(Domain::code).max().unwrap_or(0);
        let overall = if self.active { worst.max(1) } else { 0 };
        let causes: Vec<String> = self
            .domains
            .iter()
            .zip(DOMAINS)
            .filter(|(d, _)| overall > 1 && d.code() == overall)
            .filter_map(|(d, name)| d.message.as_ref().map(|m| format!("{name}: {m}")))
            .collect();
        if overall > 1 {
            // With no cause left to name (the messages were reset), none.
            self.overall_message = (!causes.is_empty()).then(|| causes.join("; "));
        } else if overall == 0 {
            self.overall_message = None;
        } else if self.domains[CONNECTION].message.as_deref() == Some(JUST_ON) {
            self.overall_message = Some(JUST_ON.into());
        } else if self.overall_message.as_deref() == Some(JUST_ON) {
            self.overall_message = None;
        } else if self.overall > 1 {
            self.overall_message = self.overall_message.as_deref().and_then(previously);
        }
        self.overall = overall;
    }

    /// `ResetCountersAndMessages`.
    pub fn reset(&mut self) {
        for d in &mut self.domains {
            d.transitions = 0;
            d.message = None;
        }
        self.overall_message = None;
        for m in self.lost.iter_mut().chain(&mut self.late) {
            m.total = 0;
        }
    }

    /// `statusReportingDelay`, in seconds; at most [`MAX_DELAY`].
    pub fn set_delay(&mut self, seconds: u32) {
        self.delay = seconds.min(MAX_DELAY);
    }

    /// `autoResetCountersAndMessages`.
    pub fn set_auto_reset(&mut self, on: bool) {
        self.auto_reset = on;
    }

    /// `GetLostPacketCounters`, or `GetTransmissionErrorCounters`.
    pub fn lost(&self) -> Value {
        counters(&self.lost)
    }

    /// `GetLatePacketCounters`.
    pub fn late(&self) -> Value {
        counters(&self.late)
    }

    /// Whether a reset would take anything away: a count, a message.
    pub fn has_history(&self) -> bool {
        self.overall_message.is_some()
            || self
                .domains
                .iter()
                .any(|d| d.transitions > 0 || d.message.is_some())
            || self.lost.iter().chain(&self.late).any(|m| m.total > 0)
    }

    /// `overallStatus`: 0 inactive, else the worst [`Level`].
    pub fn overall(&self) -> u8 {
        self.overall
    }

    /// The property of `NcStatusMonitor` (level 3), or of
    /// `NcReceiverMonitor` or `NcSenderMonitor` (level 4: the two have the
    /// same indices), if there is one.
    pub fn property(&self, level: u16, index: u16) -> Option<Value> {
        Some(match (level, index) {
            (3, 1) => json!(self.overall),
            (3, 2) => json!(self.overall_message),
            (3, 3) => json!(self.delay),
            (4, 10) => json!(self.source),
            (4, 14) => json!(self.auto_reset),
            (4, 1..=13) => {
                // Three to a domain; the source's ID stands between the
                // third and the fourth.
                let i = usize::from(if index > 10 { index - 2 } else { index - 1 });
                let d = &self.domains[i / 3];
                match i % 3 {
                    0 => json!(d.code()),
                    1 => json!(d.message),
                    _ => json!(d.transitions),
                }
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests;
