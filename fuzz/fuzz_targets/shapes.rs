// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The layouts of the Take, the sets, the place, the checks, the report
//! and the clocks heard: the first byte chooses one, the rest is read as
//! it. What reads is written again and reads back to the same bytes (not
//! to an equal value: a clock's numbers may be NaN); a set that passes
//! `check_set` passes it again once kept.

#![no_main]

use anyway_control_device::ocp1::{from_bytes, to_bytes, Decode, Encode};
use anyway_control_face::routes::{check_set, check_take};
use anyway_control_face::wire::*;
use libfuzzer_sys::fuzz_target;

fn round<T: Encode + Decode>(bytes: &[u8]) -> Option<T> {
    let v: T = from_bytes(bytes).ok()?;
    let once = to_bytes(&v).expect("what was read is written");
    let again: T = from_bytes(&once).expect("what was written reads");
    assert_eq!(to_bytes(&again).unwrap(), once);
    Some(v)
}

fuzz_target!(|data: &[u8]| {
    let Some((which, bytes)) = data.split_first() else {
        return;
    };
    match which % 8 {
        0 => {
            if let Some(t) = round::<TakeEntry>(bytes) {
                let _ = check_take(&t);
            }
        }
        1 => {
            if let Some(s) = round::<SetEntry>(bytes) {
                let good = check_set(&s);
                for l in s.devices.iter().flat_map(|d| &d.lines) {
                    let _ = l.read();
                }
                if good.is_ok() {
                    let kept = from_kept::<SetEntry>(&to_bytes(&s).unwrap());
                    assert_eq!(check_set(&kept.expect("a good set is kept")), Ok(()));
                }
            }
        }
        2 => drop(round::<PlaceEntry>(bytes)),
        3 => drop(round::<PlaceStateEntry>(bytes)),
        4 => drop(round::<Vec<CheckEntry>>(bytes)),
        5 => drop(round::<ReportEntry>(bytes)),
        6 => drop(round::<Vec<ClockHeardEntry>>(bytes)),
        _ => drop(round::<TakeAnswerEntry>(bytes)),
    }
});
