// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use super::*;

fn s(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn good() -> Observation {
    Observation {
        active: true,
        activation: 1,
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
    m.observe(&good(), s(10_000));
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
    // Activated again with the same parameters: the same again.
    let again = Observation { activation: 2, ..o };
    m.observe(&again, s(5_000));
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
