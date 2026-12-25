// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A program whose output cannot be written ends with exit 1 and one line
//! on stderr, not with a panic; one whose reader has closed the pipe ends
//! quietly (exit 141).

#![cfg(unix)]

use std::ffi::OsString;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_anyway-nmos-control");

fn args() -> Vec<OsString> {
    vec![
        "--undo-folder".into(),
        std::env::temp_dir()
            .join("anyway-nmos-control-output-test")
            .into(),
    ]
}

fn run(stdout: Stdio) -> (Option<i32>, String) {
    let mut child = Command::new(BIN)
        .args(args())
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut input = child.stdin.take().unwrap();
        let _ = input.write_all(b"help\nquit\n");
    }
    let out = child.wait_with_output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_place_ends_it_with_exit_1_and_one_line() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let (code, err) = run(Stdio::from(full));
    assert_eq!(code, Some(1), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("anyway-nmos-control: cannot write its output: "),
        "{err}"
    );
    assert!(!err.contains("panicked"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_closed_pipe_ends_it_quietly() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let (code, err) = run(Stdio::from(writer));
    assert_eq!(code, Some(141), "{err}");
    assert_eq!(err, "");
}
