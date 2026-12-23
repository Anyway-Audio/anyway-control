// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Object locks: which session holds a lock on which object, and what a
//! command from another session may still do there.

use crate::{Context, RaisedEvent, SessionId, Tree};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use anyway_control_model::{oca_root, ClassInfo, MethodId, OcaLockState, OcaStatus};

const DEVICE_MANAGER_ONO: u32 = anyway_control_model::object_numbers::DEVICE_MANAGER;

/// The methods any session may call on an object another session holds
/// `LockNoReadWrite` on.
const ALLOWED_UNDER_NO_READ_WRITE: [MethodId; 4] = [
    oca_root::GET_CLASS_IDENTIFICATION,
    oca_root::GET_LOCKABLE,
    oca_root::GET_ROLE,
    oca_root::GET_LOCK_STATE,
];

/// A lock in force: its kind (never `NoLock`) and the session holding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lock {
    kind: OcaLockState,
    holder: SessionId,
}

/// The sessions that may be sent an object's notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readers {
    All,
    Only(SessionId),
    Nobody,
}

/// The locks in force, by object number.
#[derive(Debug)]
pub(crate) struct Locks {
    held: BTreeMap<u32, Lock>,
}

impl Locks {
    pub(crate) const fn new() -> Locks {
        Locks {
            held: BTreeMap::new(),
        }
    }

    /// The lock on object `ono` and the session holding it; `(NoLock,
    /// None)` when there is none.
    pub(crate) fn state(&self, ono: u32) -> (OcaLockState, Option<SessionId>) {
        self.held
            .get(&ono)
            .map_or((OcaLockState::NoLock, None), |l| (l.kind, Some(l.holder)))
    }

    /// Whether session `s` may call `method` on object `ono` of class
    /// `class`: `Locked` when another session's lock forbids it. Under
    /// `LockNoWrite` only methods whose model name (for the ID as called)
    /// starts with `Get` pass. A method the class does not define passes,
    /// so that its call answers `BadMethod`.
    pub(crate) fn check(
        &self,
        ono: u32,
        class: &ClassInfo,
        s: SessionId,
        method: MethodId,
    ) -> Result<(), OcaStatus> {
        self.check_lock_on(ono, class, s, method)?;
        // A lock on the device manager locks the whole device (AES70-1-2024
        // clause 26 rule 10): the same rule applies to every other object.
        // Locks on the objects themselves are untouched by it (rule 11).
        if ono != DEVICE_MANAGER_ONO {
            self.check_lock_on(DEVICE_MANAGER_ONO, class, s, method)?;
        }
        Ok(())
    }

    /// As [`Locks::check`], for the lock (if any) on object `lock_ono`
    /// against a call of `method` of `class`.
    fn check_lock_on(
        &self,
        lock_ono: u32,
        class: &ClassInfo,
        s: SessionId,
        method: MethodId,
    ) -> Result<(), OcaStatus> {
        let Some(lock) = self.held.get(&lock_ono) else {
            return Ok(());
        };
        if lock.holder == s {
            return Ok(());
        }
        let Some(info) = class.method(method) else {
            return Ok(());
        };
        let allowed = match lock.kind {
            OcaLockState::LockNoWrite => info.name.starts_with("Get"),
            _ => ALLOWED_UNDER_NO_READ_WRITE.contains(&method),
        };
        if allowed {
            Ok(())
        } else {
            Err(OcaStatus::Locked)
        }
    }

    /// Session `s` locks object `ono` as `kind`; `Ok(true)` when the
    /// lock state changed, `Locked` when another session holds a lock.
    fn lock(&mut self, ono: u32, s: SessionId, kind: OcaLockState) -> Result<bool, OcaStatus> {
        match self.held.get(&ono) {
            Some(l) if l.holder != s => Err(OcaStatus::Locked),
            Some(l) if l.kind == kind => Ok(false),
            _ => {
                self.held.insert(ono, Lock { kind, holder: s });
                Ok(true)
            }
        }
    }

    /// Session `s` unlocks object `ono`; `Ok(true)` when a lock ended,
    /// `Locked` when another session holds it.
    fn unlock(&mut self, ono: u32, s: SessionId) -> Result<bool, OcaStatus> {
        match self.held.get(&ono) {
            None => Ok(false),
            Some(l) if l.holder != s => Err(OcaStatus::Locked),
            Some(_) => {
                self.held.remove(&ono);
                Ok(true)
            }
        }
    }

    /// Who may be sent what object `ono` raises (AES70-1-2024 clause 26
    /// rule 5: under `LockNoReadWrite` only the lockholder reads the
    /// object, and a notification is a read). The lock on the device
    /// manager counts for every object (rule 10), beside the object's own
    /// (rule 11): two holders, and nobody reads it.
    pub(crate) fn readers(&self, ono: u32) -> Readers {
        // The subscription manager's events (NotificationsDisabled,
        // SynchronizeState) carry no value of a locked object, and a
        // controller that missed them would not know what to read again.
        if ono == anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER {
            return Readers::All;
        }
        let holder = |o: u32| {
            self.held
                .get(&o)
                .filter(|l| l.kind == OcaLockState::LockNoReadWrite)
                .map(|l| l.holder)
        };
        let own = holder(ono);
        let device = holder(DEVICE_MANAGER_ONO).filter(|_| ono != DEVICE_MANAGER_ONO);
        match (own, device) {
            (None, None) => Readers::All,
            (Some(s), None) | (None, Some(s)) => Readers::Only(s),
            (Some(a), Some(b)) if a == b => Readers::Only(a),
            _ => Readers::Nobody,
        }
    }

    /// Ends the lock on object `ono`, whoever holds it; whether there was
    /// one.
    pub(crate) fn release(&mut self, ono: u32) -> bool {
        self.held.remove(&ono).is_some()
    }

    /// The sessions holding a lock, each once; one pass over the locks.
    pub(crate) fn holders(&self) -> alloc::collections::BTreeSet<SessionId> {
        self.held.values().map(|l| l.holder).collect()
    }

    /// The objects locked, in number order.
    pub(crate) fn objects(&self) -> Vec<u32> {
        self.held.keys().copied().collect()
    }

    /// Whether any lock is in force.
    pub(crate) fn any(&self) -> bool {
        !self.held.is_empty()
    }

    /// Ends every lock session `s` holds; the objects that were locked.
    /// Walks the locks in force (not the whole tree).
    pub(crate) fn release_session(&mut self, s: SessionId) -> Vec<u32> {
        let mut released = Vec::new();
        self.held.retain(|&ono, l| {
            let keep = l.holder != s;
            if !keep {
                released.push(ono);
            }
            keep
        });
        released
    }
}

/// Runs lock method `method` (1.3, 1.4 or 1.6) for session `s` on object
/// `ono`, raising the change of lock state onto `events`. The tree's
/// `lockable` decides whether 1.3 and 1.6 may lock at all.
pub(crate) fn lock_method(
    tree: &mut Tree,
    ono: u32,
    s: SessionId,
    method: MethodId,
    events: &mut Vec<RaisedEvent>,
) -> Result<(), OcaStatus> {
    let kind = match method {
        oca_root::SET_LOCK_NO_READ_WRITE => OcaLockState::LockNoReadWrite,
        oca_root::SET_LOCK_NO_WRITE => OcaLockState::LockNoWrite,
        _ => OcaLockState::NoLock,
    };
    let changed = if kind == OcaLockState::NoLock {
        tree.locks_mut().unlock(ono, s)?
    } else {
        if tree.lockable(ono) != Some(true) {
            return Err(OcaStatus::NotImplemented);
        }
        tree.locks_mut().lock(ono, s, kind)?
    };
    if changed {
        lock_changed(tree, ono, kind, events);
    }
    Ok(())
}

/// Raises `PropertyChanged` for property 1.6 (`LockState`) of object
/// `ono`, now `state`, onto `events`.
pub(crate) fn lock_changed(
    tree: &Tree,
    ono: u32,
    state: OcaLockState,
    events: &mut Vec<RaisedEvent>,
) {
    Context::new(ono, None, tree, events, None).property_changed(oca_root::PROP_LOCK_STATE, &state);
}
