// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The two switches of a program that speaks NMOS, each turned on and
//! off while it runs, with no I/O:
//!
//! - **look**: find registries and Nodes and read them. It announces
//!   nothing and serves nothing.
//! - **show**: serve this program's own Node API and Connection API,
//!   register it, and announce it.
//!
//! [`Switches`] says what to start and stop on the network, one thing at
//! a time for each [`Part`], in an order in which nothing is ever
//! announced that is not served: the listener is up before the Node is
//! registered or advertised, and stays until it is unregistered and its
//! goodbye is out.
//!
//! ```text
//! loop {
//!     while let Some(act) = switches.poll(now) { begin it }
//!     it has ended -> switches.done(now, act.number, ok)
//!     sleep until switches.wake_at(), or until one of the above
//! }
//! ```

use std::time::Duration;

/// One thing on the network that is on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    /// The browse for registries to read (`_nmos-query._tcp`).
    BrowseQuery,
    /// The browse for Nodes (`_nmos-node._tcp`).
    BrowseNodes,
    /// Reading what the two find: [`Sources`](super::sources::Sources).
    Read,
    /// The browse for registries to register with
    /// (`_nmos-register._tcp`).
    BrowseRegister,
    /// The listener of the Node API and the Connection API.
    Listen,
    /// The registration: on, [`Registrar::restart`]; off,
    /// [`Registrar::shutdown`], ended when the Node is unregistered.
    ///
    /// [`Registrar::restart`]: crate::registration::Registrar::restart
    /// [`Registrar::shutdown`]: crate::registration::Registrar::shutdown
    Register,
    /// The announcement of the Node (`_nmos-node._tcp`); off, its
    /// goodbye.
    Advertise,
}

impl Part {
    /// Every part, each after those it needs.
    pub const ALL: [Part; 7] = [
        Part::BrowseQuery,
        Part::BrowseNodes,
        Part::Read,
        Part::BrowseRegister,
        Part::Listen,
        Part::Register,
        Part::Advertise,
    ];

    /// What must be on before it starts, and until it has stopped.
    const fn needs(self) -> &'static [Part] {
        match self {
            Part::Read => &[Part::BrowseQuery, Part::BrowseNodes],
            Part::Register => &[Part::Listen, Part::BrowseRegister],
            Part::Advertise => &[Part::Listen],
            _ => &[],
        }
    }

    /// Whether it is for looking; otherwise for showing.
    const fn is_look(self) -> bool {
        matches!(self, Part::BrowseQuery | Part::BrowseNodes | Part::Read)
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// Something to begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Act {
    /// Its number, for [`Switches::done`].
    pub number: u64,
    /// What.
    pub part: Part,
    /// To start it, or to stop it.
    pub on: bool,
}

/// How a part is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Off.
    Off,
    /// Being started.
    Starting,
    /// On.
    On,
    /// Being stopped.
    Stopping,
    /// It could not be started; tried again at this time.
    Failed(Duration),
}

/// Whether a program can be seen on the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    /// Neither served, registered nor announced.
    Yes,
    /// Nothing is served, and a registry or somebody's list may still
    /// have it: its unregistering or its goodbye was given up, or failed.
    /// A registry drops a Node that sends no more heartbeats (IS-04: 12 s
    /// by default), and an announcement ends with its time to live.
    MayBeListed,
    /// It is served, registered or announced.
    No,
}

/// The bounds of the [`Switches`].
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// How long a part may take to stop before it is taken as stopped
    /// (default 5 s; a registry that says nothing must not keep the
    /// listener up for ever). The caller then drops it.
    pub stop_within: Duration,
    /// The first wait after a part could not be started (default 1 s);
    /// each next one is twice as long.
    pub retry_first: Duration,
    /// The longest (default 64 s).
    pub retry_max: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            stop_within: Duration::from_secs(5),
            retry_first: Duration::from_secs(1),
            retry_max: Duration::from_secs(64),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct One {
    state: State,
    /// The act under way.
    act: u64,
    /// When a stop is taken as done.
    stop_by: Duration,
    retry: Duration,
    /// It was not taken back as it should be.
    left_behind: bool,
}

/// The two switches, and what of the network is on.
#[derive(Clone, Debug)]
pub struct Switches {
    config: Config,
    look: bool,
    show: bool,
    parts: [One; 7],
    next: u64,
}

impl Switches {
    /// Both off, and nothing on.
    pub fn new(config: Config) -> Switches {
        let one = One {
            state: State::Off,
            act: 0,
            stop_by: Duration::ZERO,
            retry: config.retry_first,
            left_behind: false,
        };
        Switches {
            config,
            look: false,
            show: false,
            parts: [one; 7],
            next: 1,
        }
    }

    /// Turns looking on or off.
    pub fn set_look(&mut self, on: bool) {
        self.look = on;
        self.forget_failures(true);
    }

    /// Turns showing on or off.
    pub fn set_show(&mut self, on: bool) {
        self.show = on;
        self.forget_failures(false);
    }

    /// A person's word is a reason to try at once.
    fn forget_failures(&mut self, look: bool) {
        for part in Part::ALL {
            let one = &mut self.parts[part.index()];
            if part.is_look() == look && matches!(one.state, State::Failed(_)) {
                one.state = State::Off;
                one.retry = self.config.retry_first;
            }
        }
    }

    /// Whether looking is turned on.
    pub fn look(&self) -> bool {
        self.look
    }

    /// Whether showing is turned on.
    pub fn show(&self) -> bool {
        self.show
    }

    /// How a part is.
    pub fn state(&self, part: Part) -> State {
        self.parts[part.index()].state
    }

    /// Whether everything is as the switches say.
    pub fn is_settled(&self) -> bool {
        Part::ALL.into_iter().all(|p| {
            let want = if self.wants(p) { State::On } else { State::Off };
            self.state(p) == want
        })
    }

    /// Whether anything of this program can be seen on the network.
    pub fn hidden(&self) -> Hidden {
        let parts = [Part::Listen, Part::Register, Part::Advertise];
        let off = |p: &Part| matches!(self.state(*p), State::Off | State::Failed(_));
        if !parts.iter().all(off) {
            return Hidden::No;
        }
        if parts.iter().any(|p| self.parts[p.index()].left_behind) {
            return Hidden::MayBeListed;
        }
        Hidden::Yes
    }

    fn wants(&self, part: Part) -> bool {
        if part.is_look() {
            self.look
        } else {
            self.show
        }
    }

    /// The next thing to begin, if any. Call it until it gives `None`.
    pub fn poll(&mut self, now: Duration) -> Option<Act> {
        for one in &mut self.parts {
            if one.state == State::Stopping && now >= one.stop_by {
                one.state = State::Off;
                one.left_behind = true;
            }
        }
        // Stops first, the last started first.
        for part in Part::ALL.into_iter().rev() {
            if self.must_stop(part) {
                self.parts[part.index()].stop_by = now + self.config.stop_within;
                return Some(self.begin(part, false));
            }
            if !self.wants(part) && matches!(self.state(part), State::Failed(_)) {
                self.parts[part.index()].state = State::Off;
            }
        }
        for part in Part::ALL {
            if self.wants(part) && self.starts_at(part, now).is_some_and(|at| at <= now) {
                return Some(self.begin(part, true));
            }
        }
        None
    }

    fn begin(&mut self, part: Part, on: bool) -> Act {
        let number = self.next;
        self.next += 1;
        let one = &mut self.parts[part.index()];
        one.act = number;
        one.state = if on { State::Starting } else { State::Stopping };
        Act { number, part, on }
    }

    /// Whether a part is on, is not wanted or has lost what it needs,
    /// and nothing that needs it is on.
    fn must_stop(&self, part: Part) -> bool {
        let lost = part.needs().iter().any(|p| self.state(*p) != State::On);
        self.state(part) == State::On
            && (lost || !self.wants(part))
            && Part::ALL.into_iter().all(|p| {
                !p.needs().contains(&part) || matches!(self.state(p), State::Off | State::Failed(_))
            })
    }

    /// When a part that is wanted may be started.
    fn starts_at(&self, part: Part, now: Duration) -> Option<Duration> {
        if !part.needs().iter().all(|p| self.state(*p) == State::On) {
            return None;
        }
        match self.state(part) {
            State::Off => Some(now),
            State::Failed(at) => Some(at.max(now)),
            _ => None,
        }
    }

    /// An act has ended: well, or not. One that was given up is ignored.
    pub fn done(&mut self, now: Duration, number: u64, ok: bool) {
        let Some(one) = self.parts.iter_mut().find(|o| o.act == number) else {
            return;
        };
        match (one.state, ok) {
            (State::Starting, true) => {
                one.state = State::On;
                one.retry = self.config.retry_first;
                one.left_behind = false;
            }
            (State::Starting, false) => {
                one.state = State::Failed(now + one.retry);
                one.retry = (one.retry * 2).min(self.config.retry_max);
            }
            // Off, however it went: there is no more to be done.
            (State::Stopping, ok) => {
                one.state = State::Off;
                one.left_behind = !ok;
            }
            // Given up, and it ended well after all.
            (State::Off, true) => one.left_behind = false,
            _ => {}
        }
    }

    /// A part that was on has ended by itself (the listener's socket
    /// failed): what needs it is stopped, and it is started again.
    pub fn lost(&mut self, now: Duration, part: Part) {
        let one = &mut self.parts[part.index()];
        if one.state == State::On {
            one.state = State::Failed(now + one.retry);
            one.retry = (one.retry * 2).min(self.config.retry_max);
        }
    }

    /// When to [`poll`](Self::poll) next if nothing ends before.
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        Part::ALL
            .into_iter()
            .filter_map(|p| {
                let one = &self.parts[p.index()];
                match one.state {
                    State::Stopping => Some(one.stop_by.max(now)),
                    _ if self.must_stop(p) => Some(now),
                    _ if self.wants(p) => self.starts_at(p, now),
                    _ => None,
                }
            })
            .min()
    }
}
