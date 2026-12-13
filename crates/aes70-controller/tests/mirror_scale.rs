// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The live mirror against large trees: what it holds stays within
//! `MirrorLimits::max_total_bytes` (a counting allocator, as in
//! `hostile.rs`, measures it), and a block re-listed with many members gone
//! is applied in one pass. The counting allocator covers the whole test
//! binary, so this file holds only these tests.

mod support;

use aes70_controller::mirror::{Change, Mirror, MirrorLimits, MirrorState};
use aes70_model::{OCA_BLOCK, OCA_GAIN};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};
use support::mirror::{
    base, changed, member, one, Scripted, GET_MEMBERS, GET_ROLE, MEMBERS, PROPERTY_CHANGED, ROOT,
};
use support::Script;

/// What one thread allocated while counting was on.
#[derive(Clone, Copy, Debug)]
struct Stats {
    on: bool,
    /// Bytes allocated and not yet freed, from the start of counting.
    live: isize,
    /// The highest `live` reached.
    peak: isize,
}

const OFF: Stats = Stats {
    on: false,
    live: 0,
    peak: 0,
};

thread_local! {
    static STATS: Cell<Stats> = const { Cell::new(OFF) };
}

/// The system allocator, counting for threads inside [`measure`].
struct Counting;

fn record(delta: isize) {
    let _ = STATS.try_with(|cell| {
        let mut s = cell.get();
        if s.on {
            s.live += delta;
            s.peak = s.peak.max(s.live);
            cell.set(s);
        }
    });
}

// SAFETY: every call is passed on to `System` unchanged; the counters are
// thread-local cells that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize);
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize);
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(-(layout.size() as isize));
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size as isize - layout.size() as isize);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Runs `f` and reports what this thread allocated meanwhile.
fn measure<R>(f: impl FnOnce() -> R) -> (R, Stats) {
    STATS.with(|cell| cell.set(Stats { on: true, ..OFF }));
    let result = f();
    let stats = STATS.with(|cell| cell.replace(OFF));
    (result, stats)
}

/// Members per block in [`two_blocks`].
const EACH: u32 = 49_990;

/// A mirror with `limits` synced, nothing watched, to a device whose root
/// lists two blocks of [`EACH`] gains each (about 100,000 objects), every
/// role "m". Only the mirror is kept: the connection and the script are
/// dropped inside the measurement, so `live` is what the mirror holds.
fn two_blocks(limits: MirrorLimits) -> (Mirror, Stats) {
    measure(|| {
        let mut s = Scripted::new(limits);
        let blocks = vec![
            member(200, OCA_BLOCK.class_id),
            member(201, OCA_BLOCK.class_id),
        ];
        s.serve(|c| match (c.target, c.method) {
            (ROOT, GET_MEMBERS) => one(&blocks),
            (b @ 200..=201, GET_MEMBERS) => {
                let first = 1_000_000 + (b - 200) * EACH;
                let list: Vec<_> = (first..first + EACH)
                    .map(|o| member(o, OCA_GAIN.class_id))
                    .collect();
                one(&list)
            }
            (_, GET_ROLE) => one(&String::from("m")),
            _ => base(c),
        });
        let Scripted {
            conn,
            script,
            mirror,
        } = s;
        drop(conn);
        drop(script);
        mirror
    })
}

/// What the allocator gives beyond what the mirror counts: the free room
/// in the object map's nodes and in vectors and strings, and the mirror's
/// own fixed parts. Stated: a quarter of the budget, and 1 MiB.
fn slack(budget: usize) -> usize {
    budget / 4 + (1 << 20)
}

/// With the default limits and nothing watched, about 100,000 objects
/// leave the mirror within `max_total_bytes` (64 MiB).
#[test]
fn unwatched_tree_fits_the_default_budget() {
    let limits = MirrorLimits::default();
    let budget = limits.max_total_bytes;
    let (mirror, stats) = two_blocks(limits);
    assert_eq!(mirror.state(), MirrorState::Live);
    let held = mirror.objects().count();
    println!(
        "{held} objects: {} B live, {} B peak, truncated {}",
        stats.live,
        stats.peak,
        mirror.truncated()
    );
    assert!(held > 99_000, "{held} objects");
    let live = usize::try_from(stats.live).unwrap();
    assert!(live <= budget + slack(budget), "{live} B live");
    assert!(mirror.objects().all(|o| o.properties.is_empty()));
}

/// With a 4 MiB budget the same tree is cut short by the budget: the
/// mirror says so, and what it holds stays within the budget.
#[test]
fn byte_budget_stops_an_unwatched_tree() {
    const BUDGET: usize = 4 << 20;
    let limits = MirrorLimits {
        max_total_bytes: BUDGET,
        ..MirrorLimits::default()
    };
    let max_objects = limits.max_objects;
    let (mut mirror, stats) = two_blocks(limits);
    assert_eq!(mirror.state(), MirrorState::Live);
    let held = mirror.objects().count();
    println!(
        "{held} objects: {} B live, {} B peak",
        stats.live, stats.peak
    );
    // Not the object limit: the budget.
    assert!(held < max_objects / 2, "{held} objects");
    assert!(mirror.truncated());
    let changes: Vec<Change> = std::iter::from_fn(|| mirror.poll_change()).collect();
    assert_eq!(
        changes.iter().filter(|c| **c == Change::Truncated).count(),
        1
    );
    let live = usize::try_from(stats.live).unwrap();
    assert!(live <= BUDGET + slack(BUDGET), "{live} B live");
}

/// A block of 50,000 members re-listed with every other one gone: the
/// one `Mirror::handle` call that applies it takes well under a second
/// (it was about 0.45 s in release and several seconds in debug when
/// each dropped member was taken out of the list one by one).
#[test]
fn relisting_half_of_a_large_block_is_quick() {
    const N: u32 = 50_000;
    let all: Vec<_> = (0..N)
        .map(|i| member(1_000_000 + i, OCA_GAIN.class_id))
        .collect();
    let half: Vec<_> = all.iter().step_by(2).cloned().collect();
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&all),
        (_, GET_ROLE) => one(&String::from("m")),
        _ => base(c),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.objects().count(), N as usize + 1);
    // The device says the root's members changed; the mirror reads them.
    let note = changed(MEMBERS, &[0, 0]);
    s.notify(&Script::notification2(ROOT, PROPERTY_CHANGED, false, &note));
    let sent = s.script.read(&mut s.conn);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (status, count, params) = one(&half);
    let answer = Script::answer(sent[0].handle, status, count, &params);
    s.conn.receive(&answer, 0);
    let mut longest = Duration::ZERO;
    while let Some(e) = s.conn.poll_event() {
        let started = Instant::now();
        s.mirror.handle(&mut s.conn, &e, 0);
        longest = longest.max(started.elapsed());
    }
    println!(
        "re-list dropping {} of {N}: longest handle {longest:?}",
        N / 2
    );
    assert_eq!(s.mirror.objects().count(), half.len() + 1);
    assert_eq!(
        s.mirror.root().unwrap().members.as_ref().map(Vec::len),
        Some(half.len())
    );
    assert!(longest < Duration::from_millis(1000), "{longest:?}");
}
