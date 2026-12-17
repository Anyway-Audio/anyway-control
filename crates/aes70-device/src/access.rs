// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Per-session access levels: which methods a read-only session may call.
//!
//! AES70-1-2024 clause 25 (its Note 2) leaves access control to the
//! application; the status a refused call answers, `PermissionDenied`
//! (15), is the model's own (`OcaStatus`). The rule here is Primo's:
//! deny by default, so a method is a read only when [`is_read`] says so,
//! and every other method, including any a later model adds, needs
//! [`Access::Full`].

use aes70_model::{ClassInfo, MethodId};

/// What a session may do on the device: set per session when it is
/// admitted ([`Device::connect_with`](crate::Device::connect_with)) and
/// changed with [`Device::set_access`](crate::Device::set_access).
///
/// Ordered: `ReadOnly < Full`. An object's
/// [`Object::method_access`](crate::Object::method_access) says the least
/// a session needs to call a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Access {
    /// Reads only: every method that is not a read ([`is_read`]) answers
    /// `PermissionDenied`, the session staying open.
    ReadOnly,
    /// Every method, as before access levels existed.
    Full,
}

/// The methods of `OcaBlock` that search its members, and
/// `FetchCurrentParameterData`, which uploads the block's parameter values
/// to the controller (AES70-2-2024 Annex E, clause E.7): reads, though
/// their names do not start with `Get`.
const BLOCK_READS: &[&str] = &[
    "FetchCurrentParameterData",
    "FindObjectsByRole",
    "FindObjectsByRoleRecursive",
    "FindObjectsByLabelRecursive",
    "FindObjectsByPath",
    "FindActionObjectsByRole",
    "FindActionObjectsByRoleRecursive",
    "FindActionObjectsByLabelRecursive",
    "FindActionObjectsByRolePath",
    "FindDatasets",
    "FindDatasetsRecursive",
];

/// The methods of `OcaSubscriptionManager` that add or remove the calling
/// session's own subscriptions. `DisableNotifications` and
/// `ReEnableNotifications` act on the whole device here and are writes.
/// Notifications go over the session itself only: the subscription manager
/// refuses delivery mode Lightweight and any destination, for every
/// session, so a read-only session cannot have notifications sent
/// elsewhere.
const SUBSCRIPTION_READS: &[&str] = &[
    "AddSubscription",
    "RemoveSubscription",
    "AddPropertyChangeSubscription",
    "RemovePropertyChangeSubscription",
    "AddSubscription2",
    "RemoveSubscription2",
    "AddPropertyChangeSubscription2",
    "RemovePropertyChangeSubscription2",
    "AddSubscription2List",
    "RemoveSubscription2List",
    "AddPropertyChangeSubscription2List",
    "RemovePropertyChangeSubscription2List",
];

/// The methods of `OcaLog` that read its records (no ready-made log
/// exists; listed so that one is readable when it does).
const LOG_READS: &[&str] = &[
    "OpenRetrievalSession",
    "RetrieveRecords",
    "CloseRetrievalSession",
];

/// Whether `method`, called on an object of class `class`, only reads: its
/// model name (the current name for the ID, searched in `class` then its
/// ancestors) starts with `Get`, or it is one of the search methods of
/// `OcaBlock` or its `FetchCurrentParameterData`, the own-session subscription methods of
/// `OcaSubscriptionManager` or the record retrieval methods of `OcaLog`.
/// A method ID the class does not define is not a read.
///
/// Everything else is a write, among them every lock method (`SetLockNoWrite`,
/// `SetLockNoReadWrite`, `Unlock`, `LockTotal`, `LockReadOnly`,
/// `OcaLockManager.LockWait`, `AbortWaits`),
/// `DisableNotifications` and `ReEnableNotifications`, and
/// `OcaDataset.OpenRead`, `Read` and `Close`.
pub fn is_read(class: &ClassInfo, method: MethodId) -> bool {
    let Some((owner, name)) = defined_by(class, method) else {
        return false;
    };
    if name.starts_with("Get") {
        return true;
    }
    let list: &[&str] = match owner {
        "OcaBlock" => BLOCK_READS,
        "OcaSubscriptionManager" => SUBSCRIPTION_READS,
        "OcaLog" => LOG_READS,
        _ => return false,
    };
    list.contains(&name)
}

/// The access a session needs to call `method` on an object of class
/// `class` by the rule of [`is_read`]: what
/// [`Object::method_access`](crate::Object::method_access) answers unless
/// an object says otherwise.
pub fn method_access(class: &ClassInfo, method: MethodId) -> Access {
    if is_read(class, method) {
        Access::ReadOnly
    } else {
        Access::Full
    }
}

/// The class (of `class` and its ancestors) that defines `method`, and the
/// method's current name, as [`ClassInfo::method`] finds it.
fn defined_by(class: &ClassInfo, method: MethodId) -> Option<(&'static str, &'static str)> {
    let info = class.method(method)?;
    let mut level = Some(class);
    while let Some(k) = level {
        if k.methods.iter().any(|m| core::ptr::eq(m, info)) {
            return Some((k.name, info.name));
        }
        level = k.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes70_model::{
        oca_block, oca_gain, oca_root, oca_subscription_manager, OCA_BLOCK, OCA_GAIN,
        OCA_SUBSCRIPTION_MANAGER,
    };

    #[test]
    fn gets_finds_and_subscriptions_read() {
        assert!(is_read(&OCA_GAIN, oca_gain::GET_GAIN));
        assert!(!is_read(&OCA_GAIN, oca_gain::SET_GAIN));
        assert!(is_read(&OCA_GAIN, oca_root::GET_ROLE));
        assert!(!is_read(&OCA_GAIN, oca_root::SET_LOCK_NO_WRITE));
        assert!(!is_read(&OCA_GAIN, oca_root::UNLOCK));
        assert!(is_read(&OCA_BLOCK, oca_block::FIND_ACTION_OBJECTS_BY_ROLE));
        assert!(is_read(
            &OCA_SUBSCRIPTION_MANAGER,
            oca_subscription_manager::ADD_SUBSCRIPTION2
        ));
        assert!(!is_read(
            &OCA_SUBSCRIPTION_MANAGER,
            oca_subscription_manager::DISABLE_NOTIFICATIONS
        ));
        // Not defined by the class: a write.
        assert!(!is_read(
            &OCA_GAIN,
            MethodId {
                level: 4,
                index: 99
            }
        ));
        assert_eq!(method_access(&OCA_GAIN, oca_gain::SET_GAIN), Access::Full);
        assert!(Access::ReadOnly < Access::Full);
    }
}
