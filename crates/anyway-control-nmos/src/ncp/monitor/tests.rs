// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use super::*;

/// The seeds of a random test: `runs` from `first` on; or those given,
/// `ANYWAY_TEST_RUNS` from `ANYWAY_TEST_SEED` on (each night's are new ones; a
/// failure names its seed).
fn seeds(first: u64, runs: u64) -> std::ops::Range<u64> {
    let given = |name| Some(std::env::var(name).ok()?.parse::<u64>().expect("a number"));
    let first = given("ANYWAY_TEST_SEED").unwrap_or(first);
    first..first + given("ANYWAY_TEST_RUNS").unwrap_or(runs)
}

fn s(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn good() -> Observation {
    Observation {
        active: true,
        activation: 1,
        taken: 0,
        alive: 0,
        link: Reading::Healthy,
        connection: Reading::Healthy,
        synchronization: Reading::Healthy,
        source: Some("A".into()),
        stream: Reading::Healthy,
        lost: vec![],
        late: vec![],
    }
}

fn idle() -> Observation {
    Observation {
        active: false,
        activation: 0,
        taken: 0,
        alive: 0,
        ..good()
    }
}

fn bad(why: &str) -> Reading {
    Reading::Unhealthy(why.into())
}

/// overall, link, connection, synchronization, stream.
fn shown(m: &Monitor) -> [u8; 5] {
    [
        m.overall,
        m.domains[LINK].code(),
        m.domains[CONNECTION].code(),
        m.domains[SYNC].code(),
        m.domains[STREAM].code(),
    ]
}

fn transitions(m: &Monitor) -> [u64; 4] {
    [0, 1, 2, 3].map(|i| m.domains[i].transitions)
}

/// Active and healthy since long ago: the grace is over at 10 s.
fn settled() -> Monitor {
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    m.observe(&good(), s(1_000));
    // Packets came: `alive` moved.
    m.observe(&Observation { alive: 1, ..good() }, s(10_000));
    assert_eq!(shown(&m), [1, 1, 1, 1, 1]);
    m
}

#[test]
fn before_anything_is_read_nothing_is_healthy() {
    let m = Monitor::new();
    assert_eq!(shown(&m), [0, 2, 0, 2, 0]);
}

#[test]
fn what_is_not_measured_is_never_healthy() {
    let mut m = Monitor::new();
    let o = Observation {
        link: Reading::NotMeasured("eth0".into()),
        connection: Reading::NotMeasured("c".into()),
        synchronization: Reading::NotMeasured("p".into()),
        stream: Reading::NotUsed,
        ..good()
    };
    // The device's own domains at once, the stream's after the grace the
    // specification asks for.
    m.observe(&o, s(0));
    assert_eq!(shown(&m), [2, 2, 1, 2, 1]);
    m.observe(&o, s(3_000));
    assert_eq!(shown(&m), [2, 2, 2, 2, 2]);
    assert_eq!(m.property(4, 2), Some(json!("Not measured: eth0")));
    assert!(m.overall_message.unwrap().contains("Not measured: c"));
}

#[test]
fn an_activation_is_healthy_at_once_and_bad_news_waits_for_the_delay() {
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    assert_eq!(shown(&m), [0, 1, 0, 1, 0]);
    let o = Observation {
        connection: bad("no packets"),
        ..good()
    };
    m.observe(&o, s(1_000));
    assert_eq!(shown(&m), [1, 1, 1, 1, 1]);
    m.observe(&o, s(3_999));
    assert_eq!(shown(&m), [1, 1, 1, 1, 1]);
    m.observe(&o, s(4_000));
    assert_eq!(shown(&m), [3, 1, 3, 1, 1]);
    assert_eq!(m.property(4, 5), Some(json!("no packets")));
    assert_eq!(m.property(3, 2), Some(json!("Connection: no packets")));
    assert_eq!(transitions(&m), [0, 1, 0, 0]);
    // Changed while no packet has come: judged at once, though the
    // counters and messages start again.
    let again = Observation { activation: 2, ..o };
    m.observe(&again, s(5_000));
    assert_eq!(shown(&m), [3, 1, 3, 1, 1]);
    // Packets came, and it is changed again: healthy, as an activation is.
    let again = Observation { alive: 1, ..again };
    m.observe(&again, s(5_250));
    let again = Observation {
        activation: 3,
        ..again
    };
    m.observe(&again, s(5_500));
    assert_eq!(shown(&m), [1, 1, 1, 1, 1]);
    assert_eq!(transitions(&m), [0; 4]);
    assert_eq!(m.property(4, 5), Some(json!(null)));
}

#[test]
fn worse_is_shown_at_once_and_better_only_once_it_has_held() {
    let mut m = settled();
    let o = Observation {
        connection: bad("no packets"),
        ..good()
    };
    m.observe(&o, s(11_000));
    assert_eq!(shown(&m)[2], 3);
    // Back, then gone again before the delay: the wait starts afresh.
    m.observe(&good(), s(12_000));
    m.observe(&o, s(14_000));
    m.observe(&good(), s(14_500));
    m.observe(&good(), s(17_499));
    assert_eq!(shown(&m), [3, 1, 3, 1, 1]);
    m.observe(&good(), s(17_500));
    assert_eq!(shown(&m), [1, 1, 1, 1, 1]);
    assert_eq!(m.property(4, 5), Some(json!("Previously: no packets")));
    assert_eq!(
        m.property(3, 2),
        Some(json!("Previously: Connection: no packets"))
    );
    assert_eq!(transitions(&m), [0, 1, 0, 0]);
}

#[test]
fn what_was_not_measured_is_not_recalled_as_a_fault() {
    let mut m = settled();
    let o = Observation {
        stream: Reading::NotMeasured("no packets".into()),
        ..good()
    };
    m.observe(&o, s(11_000));
    assert_eq!(m.property(4, 12), Some(json!("Not measured: no packets")));
    m.observe(&good(), s(12_000));
    m.observe(&good(), s(15_000));
    assert_eq!(shown(&m)[4], 1);
    assert_eq!(m.property(4, 12), Some(json!(null)));
    assert_eq!(m.property(3, 2), Some(json!(null)));
}

#[test]
fn a_recovery_goes_to_the_best_level_that_held() {
    let mut m = settled();
    let partly = Observation {
        connection: Reading::PartiallyHealthy("one path".into()),
        ..good()
    };
    m.observe(
        &Observation {
            connection: bad("none"),
            ..good()
        },
        s(20_000),
    );
    m.observe(&partly, s(21_000));
    m.observe(&good(), s(23_000));
    m.observe(&good(), s(24_000));
    assert_eq!(shown(&m)[2], 2);
    m.observe(&good(), s(26_000));
    assert_eq!(shown(&m)[2], 1);
    assert_eq!(transitions(&m)[1], 1);
}

#[test]
fn a_deactivation_is_inactive_at_once_and_counts_nothing() {
    let mut m = settled();
    let o = Observation {
        active: false,
        connection: bad("left"),
        stream: bad("left"),
        ..good()
    };
    m.observe(&o, s(11_000));
    assert_eq!(shown(&m), [0, 1, 0, 1, 0]);
    assert_eq!(transitions(&m), [0; 4]);
    // The device's own domains go on, and do not make it active.
    m.observe(
        &Observation {
            link: bad("eth0 is down"),
            ..o
        },
        s(12_000),
    );
    assert_eq!(shown(&m), [0, 3, 0, 1, 0]);
    assert_eq!(m.property(3, 2), Some(json!(null)));
}

#[test]
fn the_overall_status_is_the_worst_and_a_neutral_one_does_not_count() {
    let mut m = settled();
    let o = Observation {
        synchronization: Reading::NotUsed,
        source: Some("internal".into()),
        ..good()
    };
    m.observe(&o, s(11_000));
    assert_eq!(shown(&m), [1, 1, 1, 0, 1]);
    m.observe(
        &Observation {
            link: Reading::PartiallyHealthy("eth1 is down".into()),
            stream: bad("format"),
            ..o
        },
        s(12_000),
    );
    assert_eq!(shown(&m), [3, 2, 1, 0, 3]);
    assert_eq!(m.property(3, 2), Some(json!("Stream: format")));
}

#[test]
fn a_change_of_source_is_partially_healthy_for_the_delay() {
    let mut m = settled();
    let b = Observation {
        source: Some("B".into()),
        ..good()
    };
    m.observe(&b, s(11_000));
    assert_eq!(shown(&m), [2, 1, 1, 2, 1]);
    assert_eq!(m.property(4, 8), Some(json!("Source change from: A")));
    assert_eq!(m.property(4, 10), Some(json!("B")));
    m.observe(&b, s(13_999));
    assert_eq!(shown(&m)[3], 2);
    m.observe(&b, s(14_000));
    assert_eq!(shown(&m)[3], 1);
    assert_eq!(transitions(&m), [0, 0, 1, 0]);
}

#[test]
fn a_change_of_source_is_seen_across_a_loss_and_with_no_delay_and_in_the_grace() {
    // Through a time with none: the recovery is held for the whole delay.
    let mut m = settled();
    let none = Observation {
        source: None,
        synchronization: bad("no leader"),
        ..good()
    };
    let b = Observation {
        source: Some("B".into()),
        ..good()
    };
    m.observe(&none, s(11_000));
    assert_eq!((shown(&m)[3], m.property(4, 10)), (3, Some(json!(null))));
    m.observe(&b, s(12_000));
    assert_eq!(shown(&m)[3], 3);
    m.observe(&b, s(15_000));
    assert_eq!(shown(&m)[3], 1);
    // With a delay of 0 it is still told.
    let mut m = settled();
    m.set_delay(0);
    m.observe(&b, s(11_000));
    assert_eq!(shown(&m)[3], 2);
    m.observe(&b, s(11_250));
    assert_eq!(shown(&m)[3], 1);
    // In the grace after an activation: at its end.
    let mut m = settled();
    let b = Observation { activation: 2, ..b };
    m.observe(&b, s(11_000));
    assert_eq!(shown(&m)[3], 1);
    m.observe(&b, s(14_000));
    assert_eq!(shown(&m)[3], 2);
}

fn n(value: u64, run: u64) -> Vec<Count> {
    vec![Count {
        name: "lost".into(),
        description: "d".into(),
        value,
        run,
    }]
}

#[test]
fn counts_are_since_the_reset_over_runs_and_corrections() {
    let mut m = settled();
    let at = |m: &mut Monitor, value, run, activation| {
        let o = Observation {
            lost: n(value, run),
            activation,
            ..good()
        };
        m.observe(&o, s(20_000));
        m.lost()[0]["value"].as_u64().unwrap()
    };
    assert_eq!(at(&mut m, 7, 1, 1), 0, "counted before the monitor began");
    assert_eq!(at(&mut m, 9, 1, 1), 2);
    assert_eq!(at(&mut m, 8, 1, 1), 1, "one came late after all");
    assert_eq!(at(&mut m, 3, 2, 1), 4, "a new run counts from zero");
    m.reset();
    assert_eq!(m.lost()[0]["value"], 0);
    assert_eq!(at(&mut m, 5, 2, 1), 2);
    assert_eq!(at(&mut m, 5, 2, 2), 0, "an activation resets");
    m.set_auto_reset(false);
    assert_eq!(at(&mut m, 6, 2, 3), 1);
    assert_eq!(at(&mut m, 6, 2, 4), 1, "unless it was told not to");
    assert_eq!(m.late(), json!([]));
}

#[test]
fn a_reset_message_comes_back_only_with_news() {
    let mut m = settled();
    let o = Observation {
        stream: bad("format"),
        ..good()
    };
    m.observe(&o, s(11_000));
    m.reset();
    m.observe(&o, s(12_000));
    assert_eq!(shown(&m), [3, 1, 1, 1, 3]);
    assert_eq!(m.property(4, 12), Some(json!(null)));
    assert_eq!(m.property(3, 2), Some(json!(null)));
    let o = Observation {
        stream: bad("another"),
        ..good()
    };
    m.observe(&o, s(13_000));
    assert_eq!(m.property(4, 12), Some(json!("another")));
}

#[test]
fn whatever_is_read_the_rules_hold() {
    // Every order of readings over a few steps, from a small set.
    let readings = [
        Reading::Healthy,
        Reading::PartiallyHealthy("p".into()),
        bad("u"),
        Reading::NotMeasured("n".into()),
    ];
    for seed in 0..4096u32 {
        let mut m = settled();
        let mut last_bad = 0u64;
        for step in 0..6u64 {
            let r = &readings[(seed >> (2 * step)) as usize & 3];
            let now = 11_000 + step * 1_000;
            if *r != Reading::Healthy {
                last_bad = now;
            }
            let before = m.domains[CONNECTION].clone();
            m.observe(
                &Observation {
                    connection: r.clone(),
                    ..good()
                },
                s(now),
            );
            let after = &m.domains[CONNECTION];
            assert!(after.shown >= r.level(), "never better than what is read");
            if after.shown == Some(Level::Healthy) && last_bad > 0 {
                assert!(now >= last_bad + 1_000 + 3_000, "too soon");
            }
            let worse = after.shown > before.shown;
            assert_eq!(after.transitions, before.transitions + u64::from(worse));
            assert_eq!(m.overall, after.code().max(1));
        }
    }
}

/// What a dead stream reads, alone or with other trouble.
fn dead(activation: u64) -> Observation {
    Observation {
        activation,
        connection: bad("no packets"),
        stream: Reading::NotMeasured("no packets to look at".into()),
        ..good()
    }
}

#[test]
fn looking_again_is_no_activation() {
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    for t in (1_000..4_000).step_by(250) {
        m.observe(&dead(1), s(t));
        assert_eq!(shown(&m)[0], 1, "{t}");
    }
    for t in (4_000..600_000).step_by(250) {
        m.observe(&dead(1), s(t));
        assert_eq!(shown(&m)[0], 3, "{t}");
    }
    assert_eq!(transitions(&m)[1], 1);
}

#[test]
fn changing_a_dead_stream_again_and_again_does_not_hide_it() {
    for (delay, every) in [(3, 2_900), (3, 250), (10, 9_900), (0, 250)] {
        let mut m = Monitor::new();
        m.set_delay(delay);
        m.observe(&idle(), s(0));
        // A new start is the first activation 30 s after the last one.
        let (mut began, mut number) = (None, None);
        for t in (1_000..600_000).step_by(50) {
            let n = 1 + (t - 1_000) / every;
            if number.replace(n) != Some(n) && began.is_none_or(|b| t >= b + 30_000) {
                began = Some(t);
            }
            m.observe(&dead(n), s(t));
            let healthy = t < began.unwrap() + u64::from(delay) * 1_000;
            assert_eq!(shown(&m)[0] == 1, healthy, "{delay} {every} {t}");
        }
    }
}

/// The departure `nmos.monitor-new-start` of Anyway Base's registry, as it is
/// written there.
#[test]
fn a_take_that_changes_nothing_is_a_new_start_but_not_again_and_again() {
    let take = |taken| Observation { taken, ..dead(1) };
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    m.observe(&take(1), s(1_000));
    m.observe(&take(1), s(40_000));
    assert_eq!((shown(&m)[0], transitions(&m)[1]), (3, 1));
    // As BCP-008 has it: healthy, the counters reset, then what is true.
    m.observe(&take(2), s(41_000));
    assert_eq!((shown(&m)[0], transitions(&m)[1]), (1, 0));
    m.observe(&take(2), s(43_999));
    assert_eq!(shown(&m)[0], 1);
    m.observe(&take(2), s(44_000));
    assert_eq!((shown(&m)[0], transitions(&m)[1]), (3, 1));
    // Repeated: what is true stays, and nothing is reset.
    m.observe(&take(3), s(70_999));
    assert_eq!((shown(&m)[0], transitions(&m)[1]), (3, 1));
    m.observe(&take(4), s(71_000));
    assert_eq!((shown(&m)[0], transitions(&m)[1]), (1, 0));
    // Off for less than a second and on again is a repeat too.
    m.observe(&take(4), s(80_000));
    let off = Observation {
        active: false,
        ..take(4)
    };
    m.observe(&off, s(80_100));
    m.observe(&take(5), s(81_000));
    assert_eq!((shown(&m)[0], transitions(&m)[1]), (3, 1));
}

#[test]
fn a_stream_with_loss_is_not_healthy_because_it_is_taken_again_and_again() {
    let mut m = settled();
    let mut healthy = 0;
    for i in 0..400u64 {
        let o = Observation {
            alive: 2 + i,
            taken: 1 + i / 8,
            connection: bad("packets lost"),
            ..good()
        };
        m.observe(&o, s(20_000 + i * 250));
        healthy += u64::from(shown(&m)[0] == 1);
    }
    // 100 s: at most 4 times 3 s.
    assert!((1..=48).contains(&healthy), "{healthy}");
}

#[test]
fn a_stream_with_loss_is_not_healthy_because_it_is_turned_off_for_moments() {
    // Off for 250 ms every 3 s, for 10 minutes, while packets come.
    let mut m = settled();
    let mut seen = [0; 4];
    for i in 0..2_400u64 {
        let o = Observation {
            active: i % 12 != 11,
            alive: 2 + i,
            connection: bad("packets lost"),
            ..good()
        };
        m.observe(&o, s(20_000 + i * 250));
        seen[usize::from(shown(&m)[0])] += 1;
    }
    // Healthy for one delay in 30 s at most, inactive while it is off.
    assert_eq!(seen[0], 200);
    assert!((1..=21 * 12).contains(&seen[1]), "{seen:?}");
}

#[test]
fn every_activation_can_be_a_new_start() {
    let mut m = Monitor::new();
    m.set_every_activation(true);
    m.observe(&idle(), s(0));
    for t in (1_000..100_000).step_by(100) {
        let taken = (t - 1_000) / 2_900;
        m.observe(&Observation { taken, ..dead(1) }, s(t));
        assert_eq!(shown(&m)[0], 1, "{t}");
    }
}

#[test]
fn turned_off_for_a_moment_is_not_a_new_start() {
    let off = Observation {
        active: false,
        ..dead(1)
    };
    let mut m = Monitor::new();
    m.observe(&off, s(0));
    m.observe(&dead(1), s(1_000));
    m.observe(&dead(1), s(5_000));
    assert_eq!(shown(&m)[0], 3);
    m.observe(&off, s(6_000));
    assert_eq!(shown(&m)[0], 0);
    m.observe(&dead(2), s(6_500));
    assert_eq!(shown(&m)[0], 3, "off for half a second");
    // Off for a second, which everybody saw: a new start.
    m.observe(&off, s(7_000));
    m.observe(&dead(2), s(8_000));
    assert_eq!(shown(&m)[0], 1);
    m.observe(&dead(2), s(11_000));
    assert_eq!(shown(&m)[0], 3);
}

#[test]
fn what_is_not_said_again_is_not_known_after_two_seconds() {
    let mut m = settled();
    m.observe(&good(), s(20_000));
    assert!(!m.expire(s(22_000)));
    assert_eq!(shown(&m), [1, 1, 1, 1, 1]);
    assert!(m.expire(s(22_001)));
    assert_eq!(shown(&m), [2, 2, 2, 2, 2]);
    let said = m.property(3, 2).unwrap().to_string();
    assert!(
        said.contains("Not measured: the device has stopped"),
        "{said}"
    );
    // An inactive one stays inactive, and says it of the device's own.
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    m.expire(s(3_000));
    assert_eq!(shown(&m), [0, 2, 0, 2, 0]);
    // Heard from again: healthy after the delay, as any recovery.
    let mut m = settled();
    m.observe(&good(), s(20_000));
    m.expire(s(23_000));
    m.observe(&good(), s(24_000));
    assert_eq!(shown(&m)[0], 2);
    m.observe(&good(), s(27_000));
    assert_eq!(shown(&m)[0], 1);
}

/// With no packet for longer than one delay and the grace, nothing a peer
/// does makes a monitor say healthy but one new start in 30 s, for one delay
/// at most: activations that change something or
/// nothing, resets, other delays, turning it off for a moment, in any order
/// and at any pace.
#[test]
fn nothing_a_peer_does_keeps_a_dead_stream_healthy() {
    // The two longest delays there are, whatever was set.
    let settled_by = 2 * 1_000 * u64::from(MAX_DELAY);
    let mut looked = 0;
    for seed in seeds(1, 400) {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut roll = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut m = Monitor::new();
        let (mut now, mut activation, mut off) = (0, 1, false);
        let mut taken = 0;
        // When it last began to be healthy.
        let mut began: Option<u64> = None;
        // Alive for a while first, half of the time.
        if roll(2) == 0 {
            m.observe(&good(), s(0));
            for i in 1..40 {
                now = i * 250;
                let o = Observation { alive: i, ..good() };
                m.observe(&o, s(now));
            }
        }
        let alive = 1_000;
        // The last packet, and what follows it.
        let died = now;
        for _ in 0..400 {
            // Off for less than a second: the next step ends it.
            now += roll(900);
            let was_off = std::mem::take(&mut off);
            match roll(9) {
                0 | 1 => activation += 1,
                2 => m.reset(),
                3 => m.set_delay(roll(u64::from(MAX_DELAY) + 5) as u32),
                4 => m.set_auto_reset(roll(2) == 0),
                5 => off = !was_off,
                7 => taken += 1,
                6 => {
                    m.expire(s(now));
                }
                _ => {}
            }
            let mut o = Observation {
                active: !off,
                alive,
                taken,
                ..dead(activation)
            };
            if roll(3) == 0 {
                o.connection = Reading::NotMeasured("?".into());
            }
            m.observe(&o, s(now));
            if now > died + settled_by {
                looked += 1;
                if shown(&m)[0] == 1 || shown(&m)[2] == 1 {
                    let since = began.map(|b| now - b);
                    match since {
                        Some(0..=10_000) => {}
                        // The first may have begun before this looks.
                        None | Some(29_000..) => began = Some(now),
                        Some(_) => panic!("seed {seed} at {now}: {since:?}"),
                    }
                }
            }
        }
    }
    assert!(looked > 50_000, "{looked}");
}

#[test]
fn healthy_with_no_packet_yet_says_so() {
    let said = |m: &Monitor| {
        let text = |l, i| {
            m.property(l, i)
                .and_then(|v| v.as_str().map(str::to_string))
        };
        (shown(m)[0], text(3, 2), text(4, 5))
    };
    let just = Some(JUST_ON.to_string());
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    // The activation resets every message; the next look says why.
    m.observe(&dead(1), s(1_000));
    assert_eq!(said(&m), (1, None, None));
    m.observe(&dead(1), s(1_250));
    assert_eq!(said(&m), (1, just.clone(), just.clone()));
    // Packets come: nothing more to say.
    let o = Observation { alive: 1, ..good() };
    m.observe(&o, s(1_500));
    assert_eq!(said(&m), (1, None, None));
    // None come: the fault takes its place at the end of the delay.
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    for t in (1_000..4_000).step_by(250) {
        m.observe(&dead(1), s(t));
    }
    assert_eq!(said(&m), (1, just.clone(), just));
    m.observe(&dead(1), s(4_000));
    let fault = Some("no packets".to_string());
    assert_eq!(said(&m), (3, Some("Connection: no packets".into()), fault));
    // A reset in the delay takes it away for good, as any message.
    let mut m = Monitor::new();
    m.observe(&idle(), s(0));
    m.observe(&dead(1), s(1_000));
    m.observe(&dead(1), s(1_250));
    m.reset();
    m.observe(&dead(1), s(1_500));
    assert_eq!(said(&m), (1, None, None));
}
