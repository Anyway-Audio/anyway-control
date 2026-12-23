// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What an undo needs, in a file: written before the first change of a take
//! goes out, so that another run of the program can put it back or cancel
//! it, whatever became of this one. One file for a take. An undo takes the
//! newest, and removes it when there is nothing left of it to undo; a take
//! that changed something removes those before it, but for one whose time
//! has not come.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyway_control_nmos::controller::connect::Saved;
use anyway_control_nmos::TaiTime;
use serde::{Deserialize, Serialize};

/// The largest file read (1,024 changes of 32 KiB would be 32 MiB).
const MOST_BYTES: u64 = 64 << 20;

/// One change, and its names for a person.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub saved: Saved,
    /// "Out 1-2 on Stagebox".
    pub on: String,
    /// What it had before, and what it was given: "Mic from Stage", "off".
    pub before: String,
    pub given: String,
}

/// One take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    /// The version of this file's form.
    form: u32,
    /// When it was taken.
    pub taken: TaiTime,
    pub changes: Vec<Change>,
}

impl Journal {
    pub fn new(taken: TaiTime, changes: Vec<Change>) -> Journal {
        Journal {
            form: 1,
            taken,
            changes,
        }
    }
}

/// The folder these files are in, by the system's custom.
pub fn folder() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home = |rest: &str| Some(PathBuf::from(set("HOME")?).join(rest));
    let base = if cfg!(windows) {
        set("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home("Library/Application Support")
    } else {
        // (One that is not absolute is to be ignored: XDG.)
        let xdg = set("XDG_STATE_HOME").map(PathBuf::from);
        xdg.filter(|p| p.is_absolute())
            .or_else(|| home(".local/state"))
    };
    Some(base?.join("anyway-nmos-control"))
}

/// The files in `folder`, the newest last.
fn files(folder: &Path) -> Vec<PathBuf> {
    let Ok(all) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = all
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.starts_with("take-") && name.ends_with(".json")
        })
        .collect();
    files.sort();
    files
}

/// Writes a take, whole or not at all, for its owner alone to read.
pub fn write(folder: &Path, journal: &Journal) -> Result<PathBuf, String> {
    let said = |e: std::io::Error| format!("{}: {e}", folder.display());
    fs::create_dir_all(folder).map_err(said)?;
    let (secs, nanos) = (journal.taken.secs(), journal.taken.nanos());
    let name = format!("take-{secs:012}-{nanos:09}-{}", std::process::id());
    let (whole, part) = (
        folder.join(format!("{name}.json")),
        folder.join(format!("{name}.part")),
    );
    let text = serde_json::to_vec(journal).map_err(|e| e.to_string())?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let done = options.open(&part).and_then(|mut f| {
        f.write_all(&text)?;
        f.sync_all()?;
        fs::rename(&part, &whole)
    });
    if let Err(e) = done {
        let _ = fs::remove_file(&part);
        return Err(said(e));
    }
    Ok(whole)
}

fn read(path: &Path) -> Result<Journal, String> {
    let said = |e: String| format!("{}: {e}; remove it to go on without it", path.display());
    let size = fs::metadata(path).map_err(|e| said(e.to_string()))?.len();
    if size > MOST_BYTES {
        return Err(said("too large".into()));
    }
    let text = fs::read(path).map_err(|e| said(e.to_string()))?;
    let journal: Journal = serde_json::from_slice(&text).map_err(|e| said(e.to_string()))?;
    if journal.form != 1 {
        return Err(said("written by another version of this program".into()));
    }
    Ok(journal)
}

/// The newest take, and its file.
pub fn newest(folder: &Path) -> Result<Option<(PathBuf, Journal)>, String> {
    let path = files(folder).pop();
    path.map(|p| Ok((p.clone(), read(&p)?))).transpose()
}

/// Removes the takes before this one: only the last can be undone. One that
/// is still to switch stays, so that it can be cancelled.
pub fn forget_before(path: &Path, now: TaiTime) {
    let Some(folder) = path.parent() else { return };
    for old in files(folder).iter().take_while(|p| *p != path) {
        let waits = |j: Journal| j.changes.iter().any(|c| c.saved.time > Some(now));
        if !read(old).is_ok_and(waits) {
            let _ = fs::remove_file(old);
        }
    }
}

/// Keeps of a take only what is left of it to undo; with nothing left, no
/// file.
pub fn keep(path: &Path, rest: &Journal) {
    if rest.changes.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }
    // (Over the old one, or beside it if another run wrote that.)
    if let Some(Ok(new)) = path.parent().map(|folder| write(folder, rest)) {
        if new != path {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_is_given_and_none_before_it_but_what_still_waits() {
        let dir = std::env::temp_dir().join(format!("anyway-nmos-journal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(newest(&dir), Ok(None));
        let at = |n: u64| TaiTime::new(1_800_000_000 + n, 0).unwrap();
        for n in 1..=3 {
            write(&dir, &Journal::new(at(n), Vec::new())).unwrap();
        }
        let (path, journal) = newest(&dir).unwrap().unwrap();
        assert_eq!((files(&dir).len(), journal.taken), (3, at(3)));
        forget_before(&path, at(4));
        assert_eq!(files(&dir), std::slice::from_ref(&path));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // One that cannot be read is said, and not passed over: what is
        // undone would be another take than the last.
        fs::write(&path, b"{").unwrap();
        assert!(newest(&dir).unwrap_err().contains("remove it to go on"));
        keep(&path, &journal);
        assert!(files(&dir).is_empty(), "nothing is left of it");
        fs::remove_dir_all(&dir).unwrap();
    }
}
