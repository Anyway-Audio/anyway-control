// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The second Ctrl-C ends the program, whatever hangs in it.
//!
//! The first one, and mostly the second too, is the session's: it cancels,
//! and says what is still set to happen. For when the session does not come
//! to that, a thread of its own counts the presses. It shares two numbers
//! with the rest of the program and no lock, and waits for nothing but the
//! next press and its own clock.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// How often Ctrl-C was pressed.
static PRESSED: AtomicU32 = AtomicU32::new(0);
/// How often when the last command began.
static BEFORE: AtomicU32 = AtomicU32::new(0);

/// How long the session has from the second one, to say what it leaves.
const TO_SAY_SO: Duration = Duration::from_millis(1_500);

/// The presses before this do not count for the command that begins.
pub fn a_command_begins() {
    BEFORE.store(PRESSED.load(Ordering::SeqCst), Ordering::SeqCst);
}

/// Starts the thread.
pub fn end_at_the_second() {
    let thread = std::thread::Builder::new().name("ctrl-c".into());
    let started = thread.spawn(|| {
        // (Its own: the program's may have no thread left that runs.)
        let own = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build();
        let Ok(own) = own else { return };
        while own.block_on(tokio::signal::ctrl_c()).is_ok() {
            let pressed = PRESSED.fetch_add(1, Ordering::SeqCst) + 1;
            if pressed.wrapping_sub(BEFORE.load(Ordering::SeqCst)) >= 2 {
                std::thread::sleep(TO_SAY_SO);
                end();
            }
        }
    });
    if let Err(e) = started {
        eprintln!("note: a second Ctrl-C may not end this program: {e}");
    }
}

fn end() {
    // (By another thread: whoever hangs may hold the terminal's lock.)
    let _ = std::thread::Builder::new().spawn(|| {
        eprintln!(
            "ended without an answer; what is set on the devices happens, and `undo` in a new \
             run cancels it or puts it back"
        );
    });
    std::thread::sleep(Duration::from_millis(200));
    std::process::exit(1);
}
