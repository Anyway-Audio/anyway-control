// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What a device keeps beside the keys it approves: what each may do, who
//! may change the device at all, and its lock. `anyway-trust` keeps them in
//! its store as they are written here, and gives them no meaning.

use super::trust::{By, Fingerprint, PeerBook, Use};
use serde::{Deserialize, Serialize};

/// What an approved controller may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Role {
    /// Reads.
    Viewer,
    /// Reads and everyday changes.
    Operator,
    /// Everything, pairing others included.
    Admin,
}

/// The terms a controller is approved on. A role, or anything else here,
/// that an older version does not know gives that controller nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Terms {
    /// What it may do.
    pub role: Role,
}

impl Terms {
    /// With `role`.
    pub fn new(role: Role) -> Terms {
        Terms { role }
    }
}

/// Who may change a device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Mode {
    /// Everyone who can reach it, as before secure control.
    #[default]
    Open,
    /// Approved controllers by their role; everyone else reads.
    Secure,
    /// Approved controllers only; nobody else reads either.
    SecureStrict,
}

/// A device lock: operators change nothing until an admin takes it off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct DeviceLock {
    /// Who set it, to show.
    pub by: By,
    /// When, in seconds since 1970 by this device's clock, to show only.
    pub at: u64,
}

impl DeviceLock {
    /// A lock set by `by`, at `at`.
    pub fn new(by: By, at: u64) -> DeviceLock {
        DeviceLock { by, at }
    }
}

/// The device's own part of the store. Anything here that a version does not
/// know makes the store damaged for it: a mode is not to be guessed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Settings {
    /// Who may change the device.
    pub mode: Mode,
    /// The device lock, when on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<DeviceLock>,
}

/// The store of a device: whom it approves, and the rest above.
pub type Book = PeerBook<Terms, Settings>;

/// What the rules ask of the store.
pub(super) trait Roles {
    /// The role `key` controls this device with; `None` for a stranger, a
    /// link or a device.
    fn role(&self, key: &Fingerprint) -> Option<Role>;
    /// Changes the role of an approved controller; whether `key` is one.
    fn set_role(&mut self, key: &Fingerprint, role: Role) -> bool;
    /// Whether an admin is approved.
    fn has_admin(&self) -> bool;
}

impl Roles for Book {
    fn role(&self, key: &Fingerprint) -> Option<Role> {
        self.control(key).map(|t| t.role)
    }

    fn set_role(&mut self, key: &Fingerprint, role: Role) -> bool {
        self.control_mut(key).map(|t| t.role = role).is_some()
    }

    fn has_admin(&self) -> bool {
        let admin = Use::Control(Terms::new(Role::Admin));
        self.peers().iter().any(|p| p.r#use == admin)
    }
}

#[cfg(test)]
mod tests {
    use super::super::trust::{BookError, Peer};
    use super::*;

    /// The file, pinned: one written today reads in every later version.
    #[test]
    fn the_store_file() {
        let key = Fingerprint([0x11; 32]);
        let mut b = Book::default();
        assert_eq!(b.settings.mode, Mode::Open);
        let admin = Use::Control(Terms::new(Role::Admin));
        b.approve(Peer::new(key, "FOH", admin, 7, By::ThisMachine))
            .unwrap();
        b.settings.mode = Mode::SecureStrict;
        let name = "FOH".into();
        b.settings.lock = Some(DeviceLock::new(By::Peer { name, key }, 5));
        let want = r#"{
  "anyway_trust": 1,
  "settings": {
    "mode": "secure-strict",
    "lock": {
      "by": {
        "as": "peer",
        "name": "FOH",
        "key": "1111111111111111111111111111111111111111111111111111111111111111"
      },
      "at": 5
    }
  },
  "peers": [
    {
      "key": "1111111111111111111111111111111111111111111111111111111111111111",
      "name": "FOH",
      "use": {"for":"control","role":"admin"},
      "added": 7,
      "added_by": {
        "as": "this-machine"
      }
    }
  ]
}
"#;
        assert_eq!(b.to_json().unwrap(), want);
        assert_eq!(Book::from_json(want.as_bytes()), Ok(b));

        // A mode or a setting not known is not guessed at.
        for (from, to) in [
            ("\"secure-strict\"", "\"off\""),
            ("    \"mode\": \"secure-strict\",\n", ""),
            ("\"at\": 5", "\"at\": 5, \"until\": 6"),
            ("\"settings\": {", "\"settings\": {\"new\": 1, "),
        ] {
            let bad = want.replacen(from, to, 1);
            assert_ne!(bad, want);
            assert_eq!(Book::from_json(bad.as_bytes()), Err(BookError::Damaged));
        }
        // Without a lock the field is left out; `null` was not written here.
        let i = want.find(",\n    \"lock\"").unwrap();
        let j = want.find("\n  },\n  \"peers\"").unwrap();
        let unlocked = [&want[..i], &want[j..]].concat();
        let b = Book::from_json(unlocked.as_bytes()).unwrap();
        assert_eq!(b.settings.lock, None);
        assert_eq!(b.to_json().unwrap(), unlocked);
        // A role not known gives its controller nothing.
        let newer = want.replacen("\"admin\"", "\"steward\"", 1);
        let b = Book::from_json(newer.as_bytes()).unwrap();
        assert_eq!((b.role(&key), b.has_admin()), (None, false));
        assert_eq!(b.to_json().unwrap(), newer);
    }
}
