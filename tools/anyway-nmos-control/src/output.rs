// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Output that cannot be written. `println!` panics when it fails (exit 101,
//! and its message goes to the same place that was full): a program that
//! cannot write its output ends with exit 1 and one line on stderr instead,
//! and one whose reader has closed the pipe ends quietly, as `head` closing
//! a pipe ends a shell command (exit 141). The same file is in each of the
//! three programs of the release (`anyway-control`, `anyway-nmos-control`,
//! `anyway-nmos-registry`).

use std::io::Write;
use std::panic;
use std::process;

/// What the standard library's panic says when a print fails.
const PREFIX: &str = "failed printing to ";

/// The error codes of a closed pipe (EPIPE, and on Windows ERROR_NO_DATA and
/// ERROR_BROKEN_PIPE), as `std` words them.
const CLOSED: [&str; 3] = ["(os error 32)", "(os error 232)", "(os error 109)"];

/// Sets the panic hook; call first in `main`.
pub fn end_when_output_cannot_be_written(program: &'static str) {
    let before = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let text = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("");
        match text.strip_prefix(PREFIX) {
            Some(why) if CLOSED.iter().any(|c| why.contains(c)) => process::exit(141),
            Some(why) => {
                // (If this one cannot be written either, nothing can.)
                let _ = writeln!(
                    std::io::stderr(),
                    "{program}: cannot write its output: {why}"
                );
                process::exit(1);
            }
            None => before(info),
        }
    }));
}
