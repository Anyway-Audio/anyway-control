// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A simulated mDNS engine: no sockets, its own clock. Registrations are
//! recorded (and refused as the real responder refuses them: one name per
//! type); conflicts are made by hand and rename as that responder does;
//! the network a browse sees is a script of timed changes.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyway_control_discovery::net::{
    Engine, EngineBrowse, EngineError, EngineEvent, EngineRegistration, Interface, Resolved,
    ServiceAd, Wake,
};
use anyway_control_discovery::Transport;

/// How long after a browse starts, or a change is due, its event is
/// delivered (a responder's delay).
pub const DELAY: Duration = Duration::from_millis(30);

/// One registration, as the fake holds it.
#[derive(Clone, Debug)]
pub struct Reg {
    pub id: u64,
    pub ad: ServiceAd,
    /// The name it claims now.
    pub instance: String,
    pub live: bool,
    pub withdrawn: bool,
    /// TXT updates made in place.
    pub updates: u32,
}

/// A change to the simulated network, due at a time.
#[derive(Clone, Debug)]
enum Script {
    Announce(Resolved),
    Lose {
        service_type: String,
        instance: String,
        interface: u32,
    },
    /// The engine stops, for good.
    Stop,
}

#[derive(Default)]
struct State {
    now: Duration,
    interfaces: Vec<Interface>,
    regs: Vec<Reg>,
    next_id: u64,
    /// Changes not yet due, in time order.
    script: Vec<(Duration, Script)>,
    /// The services on the network now, by (type, instance, interface).
    present: Vec<Resolved>,
    browses: Vec<BrowseState>,
    browses_started: u64,
    interface_listings: u64,
    stopped: bool,
    /// The wakes registrations were given, by registration id.
    wakes: Vec<(u64, Wake)>,
    /// Whether registrations take a wake (a waking engine).
    waking: bool,
    /// Whether registrations update their TXT in place.
    no_updates: bool,
    /// `instance` and `is_live` calls on registrations.
    looks: u64,
    /// The next look panics, with this text.
    panic_next_look: Option<String>,
}

struct BrowseState {
    id: u64,
    types: Vec<String>,
    queue: VecDeque<(Duration, EngineEvent)>,
    open: bool,
}

#[derive(Clone, Default)]
pub struct Fake(Arc<Mutex<State>>);

pub fn v4(a: u8, b: u8, c: u8, d: u8) -> Ipv4Addr {
    Ipv4Addr::new(a, b, c, d)
}

pub fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(v4(a, b, c, d))
}

/// The responder's rule for a rename: "Name (N)" becomes "Name (N+1)",
/// anything else "Name (2)" (the real responder reads a number off the
/// name it was given).
pub fn responder_rename(name: &str) -> String {
    let parsed = name
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" ("))
        .and_then(|(base, digits)| Some((base, digits.parse::<u32>().ok()?)))
        .filter(|(base, n)| *n >= 2 && !base.is_empty());
    match parsed {
        Some((base, n)) => format!("{base} ({})", n + 1),
        None => format!("{name} (2)"),
    }
}

fn key_eq(r: &Resolved, service_type: &str, instance: &str, interface: u32) -> bool {
    r.service_type.eq_ignore_ascii_case(service_type)
        && r.instance.eq_ignore_ascii_case(instance)
        && r.interface == interface
}

impl Fake {
    pub fn new(interfaces: Vec<Interface>) -> Fake {
        let f = Fake::default();
        {
            let mut s = f.0.lock().unwrap();
            s.interfaces = interfaces;
            s.waking = true;
        }
        f
    }

    /// The same engine, its registrations not updating TXT in place (the
    /// trait's default: the announcer registers again).
    pub fn without_updates(self) -> Fake {
        self.0.lock().unwrap().no_updates = true;
        self
    }

    /// The same engine, its registrations taking no wake (as
    /// `AnywayEngine`'s): the announcement looks for itself.
    pub fn without_wakes(self) -> Fake {
        self.0.lock().unwrap().waking = false;
        self
    }

    /// Handles to this engine alive: this one, its other clones, and
    /// those its registrations and browses hold (each thread of the
    /// async face holds at least one).
    pub fn clones(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// `instance` and `is_live` calls on registrations so far.
    pub fn looks(&self) -> u64 {
        self.0.lock().unwrap().looks
    }

    /// The next look at a registration panics with `text`; the
    /// registrations' wakes are called so that it comes.
    pub fn panic_next_look(&self, text: &str) {
        self.0.lock().unwrap().panic_next_look = Some(text.into());
        self.wake_all();
    }

    /// Calls every wake given, outside the lock.
    fn wake_all(&self) {
        let wakes: Vec<Wake> = {
            let s = self.0.lock().unwrap();
            s.wakes.iter().map(|(_, w)| w.clone()).collect()
        };
        for w in wakes {
            w();
        }
    }

    /// Two interfaces: 2 holds 192.0.2.1, 3 holds 198.51.100.1; and
    /// loopback, 1, holding 127.0.0.1.
    pub fn two_links() -> Fake {
        Fake::new(vec![
            Interface::new(1, vec![v4(127, 0, 0, 1)]).with_loopback(true),
            Interface::new(2, vec![v4(192, 0, 2, 1)]),
            Interface::new(3, vec![v4(198, 51, 100, 1)]),
        ])
    }

    /// Every registration made, withdrawn ones too, in order.
    pub fn regs(&self) -> Vec<Reg> {
        self.0.lock().unwrap().regs.clone()
    }

    /// The registrations not withdrawn.
    pub fn active(&self) -> Vec<Reg> {
        self.regs().into_iter().filter(|r| !r.withdrawn).collect()
    }

    pub fn browses_started(&self) -> u64 {
        self.0.lock().unwrap().browses_started
    }

    pub fn open_browses(&self) -> usize {
        let s = self.0.lock().unwrap();
        s.browses.iter().filter(|b| b.open).count()
    }

    pub fn interface_listings(&self) -> u64 {
        self.0.lock().unwrap().interface_listings
    }

    pub fn set_interfaces(&self, interfaces: Vec<Interface>) {
        self.0.lock().unwrap().interfaces = interfaces;
    }

    /// Every active registration goes live.
    pub fn all_live(&self) {
        for r in &mut self.0.lock().unwrap().regs {
            if !r.withdrawn {
                r.live = true;
            }
        }
        self.wake_all();
    }

    /// Another host claims the name of the active registration of type
    /// `transport`: it is renamed by the responder's rule.
    pub fn conflict(&self, transport: Transport) {
        let mut s = self.0.lock().unwrap();
        let r = s
            .regs
            .iter_mut()
            .find(|r| !r.withdrawn && r.ad.transport == transport)
            .expect("an active registration of that type");
        r.instance = responder_rename(&r.instance);
        r.live = false;
        drop(s);
        self.wake_all();
    }

    /// The clock moves on by `d` (changes due meanwhile are made).
    pub fn advance(&self, d: Duration) {
        let mut s = self.0.lock().unwrap();
        let to = s.now.saturating_add(d);
        s.run_until(to);
    }

    pub fn now(&self) -> Duration {
        self.0.lock().unwrap().now
    }

    /// At `at` (from now), this service is announced or changed.
    pub fn announce_in(&self, at: Duration, r: Resolved) {
        let mut s = self.0.lock().unwrap();
        let when = s.now + at;
        s.schedule(when, Script::Announce(r));
    }

    /// At `at` (from now), this service is lost: a goodbye or its
    /// records' expiry, which a browser reports alike.
    pub fn lose_in(&self, at: Duration, service_type: &str, instance: &str, interface: u32) {
        let mut s = self.0.lock().unwrap();
        let when = s.now + at;
        s.schedule(
            when,
            Script::Lose {
                service_type: service_type.into(),
                instance: instance.into(),
                interface,
            },
        );
    }
}

impl Fake {
    /// The engine stops now: every call fails as stopped from then on.
    pub fn stop(&self) {
        self.0.lock().unwrap().stopped = true;
        self.wake_all();
    }

    /// The engine stops at `at` (from now).
    pub fn stop_in(&self, at: Duration) {
        let mut s = self.0.lock().unwrap();
        let when = s.now + at;
        s.schedule(when, Script::Stop);
    }
}

impl State {
    fn schedule(&mut self, when: Duration, change: Script) {
        let i = self.script.partition_point(|(t, _)| *t <= when);
        self.script.insert(i, (when, change));
    }

    /// Makes the changes due by `to`, and sets the clock to it.
    fn run_until(&mut self, to: Duration) {
        while let Some((when, _)) = self.script.first() {
            if *when > to {
                break;
            }
            let (when, change) = self.script.remove(0);
            self.now = when.max(self.now);
            self.make(change);
        }
        self.now = to.max(self.now);
    }

    fn make(&mut self, change: Script) {
        let now = self.now;
        match change {
            Script::Announce(r) => {
                let held = self
                    .present
                    .iter()
                    .position(|p| key_eq(p, &r.service_type, &r.instance, r.interface));
                let event = match held {
                    Some(i) if self.present[i] == r => return,
                    Some(i) => {
                        self.present[i] = r.clone();
                        EngineEvent::Updated(r.clone())
                    }
                    None => {
                        self.present.push(r.clone());
                        EngineEvent::Found(r.clone())
                    }
                };
                self.deliver(now, &r.service_type, event);
            }
            Script::Stop => self.stopped = true,
            Script::Lose {
                service_type,
                instance,
                interface,
            } => {
                let Some(i) = self
                    .present
                    .iter()
                    .position(|p| key_eq(p, &service_type, &instance, interface))
                else {
                    return;
                };
                self.present.remove(i);
                let event = EngineEvent::Lost {
                    service_type: service_type.clone(),
                    instance,
                    interface,
                };
                self.deliver(now, &service_type, event);
            }
        }
    }

    fn deliver(&mut self, now: Duration, service_type: &str, event: EngineEvent) {
        for b in &mut self.browses {
            if b.open && b.types.iter().any(|t| t.eq_ignore_ascii_case(service_type)) {
                b.queue.push_back((now + DELAY, event.clone()));
            }
        }
    }
}

pub struct FakeRegistration {
    fake: Fake,
    id: u64,
}

impl FakeRegistration {
    /// Counts a look; panics (the lock released first) when asked to.
    fn look(&self) {
        let text = {
            let mut s = self.fake.0.lock().unwrap();
            s.looks += 1;
            s.panic_next_look.take()
        };
        if let Some(text) = text {
            panic!("{text}");
        }
    }
}

impl EngineRegistration for FakeRegistration {
    fn instance(&self) -> String {
        self.look();
        let s = self.fake.0.lock().unwrap();
        s.regs
            .iter()
            .find(|r| r.id == self.id)
            .unwrap()
            .instance
            .clone()
    }

    fn is_live(&self) -> bool {
        self.look();
        let s = self.fake.0.lock().unwrap();
        s.regs.iter().find(|r| r.id == self.id).unwrap().live
    }

    fn update_txt(&mut self, txt: Vec<Vec<u8>>) -> Result<bool, EngineError> {
        let mut s = self.fake.0.lock().unwrap();
        if s.no_updates {
            return Ok(false);
        }
        let r = s.regs.iter_mut().find(|r| r.id == self.id).unwrap();
        r.ad.txt = txt;
        r.updates += 1;
        Ok(true)
    }

    fn wake_on_change(&mut self, wake: Wake) -> bool {
        let mut s = self.fake.0.lock().unwrap();
        if !s.waking {
            return false;
        }
        s.wakes.push((self.id, wake));
        true
    }
}

impl Drop for FakeRegistration {
    fn drop(&mut self) {
        let mut s = self.fake.0.lock().unwrap();
        if let Some(r) = s.regs.iter_mut().find(|r| r.id == self.id) {
            r.withdrawn = true;
        }
        s.wakes.retain(|(id, _)| *id != self.id);
    }
}

pub struct FakeBrowse {
    fake: Fake,
    id: u64,
}

impl EngineBrowse for FakeBrowse {
    fn recv(&mut self, wait: Duration) -> Result<Option<EngineEvent>, EngineError> {
        let mut s = self.fake.0.lock().unwrap();
        let deadline = s.now.saturating_add(wait);
        loop {
            if s.stopped {
                return Err(EngineError::Stopped);
            }
            let b = s.browses.iter_mut().find(|b| b.id == self.id).unwrap();
            if let Some((t, _)) = b.queue.front() {
                if *t <= deadline {
                    let t = *t;
                    let (_, e) = b.queue.pop_front().unwrap();
                    s.run_until(t);
                    if s.stopped {
                        return Err(EngineError::Stopped);
                    }
                    return Ok(Some(e));
                }
            }
            // The next change due before the deadline, if any.
            match s.script.first().map(|(t, _)| *t) {
                Some(t) if t <= deadline => s.run_until(t),
                _ => {
                    s.run_until(deadline);
                    drop(s);
                    // A browse thread that loops on this does not race the
                    // simulated clock at full speed.
                    std::thread::sleep(Duration::from_millis(1));
                    return Ok(None);
                }
            }
        }
    }
}

impl Drop for FakeBrowse {
    fn drop(&mut self) {
        let mut s = self.fake.0.lock().unwrap();
        if let Some(b) = s.browses.iter_mut().find(|b| b.id == self.id) {
            b.open = false;
            b.queue.clear();
        }
    }
}

impl Engine for Fake {
    type Registration = FakeRegistration;
    type Browse = FakeBrowse;

    fn interfaces(&self) -> Result<Vec<Interface>, EngineError> {
        let mut s = self.0.lock().unwrap();
        if s.stopped {
            return Err(EngineError::Stopped);
        }
        s.interface_listings += 1;
        Ok(s.interfaces.clone())
    }

    fn register(&self, ad: ServiceAd) -> Result<FakeRegistration, EngineError> {
        let mut s = self.0.lock().unwrap();
        if s.stopped {
            return Err(EngineError::Stopped);
        }
        let taken = s.regs.iter().any(|r| {
            !r.withdrawn
                && r.ad.transport == ad.transport
                && r.instance.eq_ignore_ascii_case(&ad.instance)
        });
        if taken || ad.instance.is_empty() || ad.instance.len() > 63 {
            return Err(EngineError::Refused(
                "instance name taken or unusable".into(),
            ));
        }
        s.next_id += 1;
        let id = s.next_id;
        s.regs.push(Reg {
            id,
            instance: ad.instance.clone(),
            ad,
            live: false,
            withdrawn: false,
            updates: 0,
        });
        Ok(FakeRegistration {
            fake: self.clone(),
            id,
        })
    }

    fn browse(&self, types: &[Transport]) -> Result<FakeBrowse, EngineError> {
        let mut s = self.0.lock().unwrap();
        if s.stopped {
            return Err(EngineError::Stopped);
        }
        s.browses_started += 1;
        let id = s.browses_started;
        let types: Vec<String> = types.iter().map(|t| t.service_type().to_string()).collect();
        let now = s.now;
        let queue = s
            .present
            .iter()
            .filter(|r| {
                types
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(&r.service_type))
            })
            .map(|r| (now + DELAY, EngineEvent::Found(r.clone())))
            .collect();
        s.browses.push(BrowseState {
            id,
            types,
            queue,
            open: true,
        });
        Ok(FakeBrowse {
            fake: self.clone(),
            id,
        })
    }

    fn now(&self) -> Duration {
        self.0.lock().unwrap().now
    }

    fn check(&self) -> Result<(), EngineError> {
        if self.0.lock().unwrap().stopped {
            Err(EngineError::Stopped)
        } else {
            Ok(())
        }
    }
}
