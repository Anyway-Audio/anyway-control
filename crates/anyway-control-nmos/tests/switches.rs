// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The two switches, look and show, turned in every order while the
//! network is quick, slow or refuses.

use std::collections::BTreeSet;
use std::time::Duration;

use anyway_control_nmos::controller::switches::{Act, Config, Hidden, Part, State, Switches};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// What is really on, by what was begun and has ended.
struct World {
    s: Switches,
    now: Duration,
    /// On, or on its way there or back: it may be seen.
    seen: BTreeSet<Part>,
    under_way: Vec<(Duration, Act, bool)>,
}

impl World {
    fn new() -> World {
        World {
            s: Switches::new(Config::default()),
            now: ms(0),
            seen: BTreeSet::new(),
            under_way: Vec::new(),
        }
    }

    /// Lets time pass; each act takes as long, and goes as well, as
    /// `how` says.
    fn pass(&mut self, d: Duration, how: &mut dyn FnMut(&Act) -> (Duration, bool)) {
        let until = self.now + d;
        loop {
            for _ in 0..100 {
                let Some(act) = self.s.poll(self.now) else {
                    break;
                };
                // Never begun for a switch that is off.
                let look = matches!(act.part, Part::BrowseQuery | Part::BrowseNodes | Part::Read);
                let wanted = if look { self.s.look() } else { self.s.show() };
                assert!(!act.on || wanted, "{act:?} and it is off");
                if act.on {
                    // A stop that took too long was given up: dropped.
                    self.under_way.retain(|(_, old, _)| {
                        let given_up = old.part == act.part && !old.on;
                        if given_up {
                            self.seen.remove(&old.part);
                        }
                        !given_up
                    });
                    assert!(self.seen.insert(act.part), "{act:?}, and it is on");
                    if matches!(act.part, Part::Register | Part::Advertise) {
                        assert_eq!(self.s.state(Part::Listen), State::On);
                    }
                } else if act.part == Part::Listen {
                    // The goodbye is out, or was given up.
                    for p in [Part::Register, Part::Advertise] {
                        assert!(matches!(self.s.state(p), State::Off | State::Failed(_)));
                    }
                }
                let (takes, ok) = how(&act);
                self.under_way.push((self.now + takes, act, ok));
            }
            assert!(self.s.poll(self.now).is_none(), "it never rests");
            let ends = self.under_way.iter().map(|(at, ..)| *at).min();
            let wake = self.s.wake_at(self.now);
            assert!(wake.is_none_or(|w| w > self.now), "it would spin");
            let Some(next) = ends.into_iter().chain(wake).min().filter(|n| *n <= until) else {
                break;
            };
            self.now = next;
            let (over, still): (Vec<_>, Vec<_>) =
                self.under_way.drain(..).partition(|(at, ..)| *at <= next);
            self.under_way = still;
            for (_, act, ok) in over {
                if act.on != ok || !act.on {
                    self.seen.remove(&act.part);
                }
                self.s.done(self.now, act.number, ok);
            }
        }
        self.now = until;
    }
}

const LOOK: [Part; 3] = [Part::BrowseQuery, Part::BrowseNodes, Part::Read];
const SHOW: [Part; 4] = [
    Part::BrowseRegister,
    Part::Listen,
    Part::Register,
    Part::Advertise,
];

fn want(look: bool, show: bool) -> BTreeSet<Part> {
    let look = LOOK.into_iter().filter(|_| look);
    look.chain(SHOW.into_iter().filter(|_| show)).collect()
}

#[test]
fn looking_announces_nothing_and_showing_reads_nothing() {
    let mut order = Vec::new();
    let mut w = World::new();
    w.s.set_look(true);
    w.pass(ms(100), &mut |_| (ms(0), true));
    assert_eq!(w.seen, want(true, false));
    assert!(w.s.hidden() == Hidden::Yes && w.s.is_settled());
    w.s.set_look(false);
    w.s.set_show(true);
    w.pass(ms(100), &mut |a| {
        order.push((a.part, a.on));
        (ms(0), true)
    });
    assert_eq!(w.seen, want(false, true));
    assert!(w.s.hidden() == Hidden::No && w.s.is_settled());
    w.s.set_show(false);
    w.pass(ms(100), &mut |a| {
        order.push((a.part, a.on));
        (ms(0), true)
    });
    assert!(w.seen.is_empty() && w.s.hidden() == Hidden::Yes);
    // (The two go on beside each other.)
    let (look, show): (Vec<_>, Vec<_>) = order.into_iter().partition(|(p, _)| LOOK.contains(p));
    assert_eq!(
        look,
        [
            (Part::Read, false),
            (Part::BrowseNodes, false),
            (Part::BrowseQuery, false),
        ]
    );
    assert_eq!(
        show,
        [
            (Part::BrowseRegister, true),
            (Part::Listen, true),
            (Part::Register, true),
            (Part::Advertise, true),
            (Part::Advertise, false),
            (Part::Register, false),
            (Part::Listen, false),
            (Part::BrowseRegister, false),
        ]
    );
}

#[test]
fn every_order_of_changes_ends_as_the_switches_say() {
    // Every sequence of six turns, each at every one of three moments
    // against acts that take 70 ms, and with an act that takes too long.
    for turns in 0..4u32.pow(6) {
        for gap in [0, 30, 100] {
            let mut w = World::new();
            let (mut look, mut show) = (false, false);
            let mut n = turns;
            let mut acts = 0u32;
            for _ in 0..6 {
                match n % 4 {
                    0 => look = true,
                    1 => look = false,
                    2 => show = true,
                    _ => show = false,
                }
                n /= 4;
                w.s.set_look(look);
                w.s.set_show(show);
                w.pass(ms(gap), &mut |_| {
                    acts += 1;
                    // Every fifth says nothing for a minute.
                    (
                        if acts.is_multiple_of(5) {
                            ms(60_000)
                        } else {
                            ms(70)
                        },
                        true,
                    )
                });
            }
            w.pass(ms(200_000), &mut |_| (ms(70), true));
            assert!(w.s.is_settled(), "{turns} {gap}");
            assert_eq!(w.seen, want(look, show), "{turns} {gap}");
            assert_eq!(w.s.hidden() == Hidden::No, show);
        }
    }
}

#[test]
fn a_registry_that_says_nothing_does_not_keep_the_listener_up() {
    let mut w = World::new();
    w.s.set_show(true);
    w.pass(ms(100), &mut |_| (ms(0), true));
    w.s.set_show(false);
    let slow = &mut |a: &Act| {
        let never = a.part == Part::Register && !a.on;
        (if never { ms(3_600_000) } else { ms(0) }, true)
    };
    w.pass(ms(4_900), slow);
    assert_eq!(w.s.state(Part::Listen), State::On);
    assert_eq!(w.s.hidden(), Hidden::No);
    w.pass(ms(200), slow);
    // Nothing is served; the registry may have it still.
    assert_eq!(w.s.hidden(), Hidden::MayBeListed);
    // The answer comes after all.
    w.pass(ms(3_600_000), slow);
    assert_eq!(w.s.hidden(), Hidden::Yes);
    // A registry that says no, and one that is asked again.
    let refuses = &mut |a: &Act| (ms(0), a.part != Part::Register || a.on);
    w.s.set_show(true);
    w.pass(ms(10), refuses);
    w.s.set_show(false);
    w.pass(ms(10), refuses);
    assert_eq!(w.s.hidden(), Hidden::MayBeListed);
    w.s.set_show(true);
    w.pass(ms(10), &mut |_| (ms(0), true));
    w.s.set_show(false);
    w.pass(ms(10), &mut |_| (ms(0), true));
    assert_eq!(w.s.hidden(), Hidden::Yes);
}

#[test]
fn what_cannot_start_is_tried_again_and_nothing_that_needs_it_starts() {
    let mut w = World::new();
    w.s.set_show(true);
    let mut tries = Vec::new();
    let mut at = Vec::new();
    w.pass(ms(8_000), &mut |a| {
        tries.push(a.part);
        (ms(0), a.part != Part::Listen)
    });
    // At 0, 1, 3 and 7 s.
    let listens = tries.iter().filter(|p| **p == Part::Listen).count();
    assert_eq!((listens, tries.len()), (4, 5));
    // A person turns it off and on: at once.
    w.s.set_show(true);
    w.pass(ms(10), &mut |a| {
        at.push(a.part);
        (ms(0), true)
    });
    assert_eq!(at, [Part::Listen, Part::Register, Part::Advertise]);

    // The listener ends by itself: nothing stays announced that is not
    // served, and all of it comes back.
    w.seen.remove(&Part::Listen);
    w.s.lost(w.now, Part::Listen);
    let mut acts = Vec::new();
    w.pass(ms(900), &mut |a| {
        acts.push((a.part, a.on));
        (ms(0), true)
    });
    assert_eq!(acts, [(Part::Advertise, false), (Part::Register, false)]);
    assert!(w.s.hidden() == Hidden::Yes && !w.s.is_settled());
    w.pass(ms(200), &mut |_| (ms(0), true));
    assert!(w.s.is_settled());
    assert_eq!(w.seen, want(false, true));
}
