// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Per-session access: what each method needs ([`Need`]), what each
//! session's role meets ([`Role`]), and which methods a read-only session
//! may call.
//!
//! AES70-1-2024 clause 25 (its Note 2) leaves access control to the
//! application; the status a refused call answers, `PermissionDenied`
//! (15), is the model's own (`OcaStatus`). The rule here is Anyway Control's:
//! deny by default, so a method is a read only when [`is_read`] says so,
//! a write is [`Need::Operate`] only when [`method_access`] lists it, and
//! every other method, including any a later model adds, is
//! [`Need::Administer`].

use anyway_control_model::{ClassInfo, MethodId};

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

/// What calling a method needs: read, operate (everyday show changes) or
/// administer (everything else). Ordered: `Read < Operate < Administer`.
/// Deny by default: a method nobody sorted is [`Need::Administer`].
/// (Provisional: the sort of writes into operate and administer is a first
/// cut.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Need {
    /// Reads only ([`is_read`]).
    Read,
    /// An everyday change: an actuator's value, a route, a recall, a
    /// transport control (see [`method_access`]).
    Operate,
    /// Everything else: names, structure, locks, managers, security.
    Administer,
}

/// What a session's principal may do: viewer (reads), operator (reads and
/// everyday changes) or admin (everything). Ordered: `Viewer < Operator <
/// Admin`. Today's [`Access::ReadOnly`] is [`Role::Viewer`] and
/// [`Access::Full`] is [`Role::Admin`]; nothing gives [`Role::Operator`]
/// yet but a host's own policy. (Provisional.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Meets [`Need::Read`] only.
    Viewer,
    /// Meets [`Need::Read`] and [`Need::Operate`].
    Operator,
    /// Meets every need.
    Admin,
}

impl Role {
    /// Whether this role may call a method that needs `need`.
    pub fn meets(self, need: Need) -> bool {
        match self {
            Role::Admin => true,
            Role::Operator => matches!(need, Need::Read | Need::Operate),
            Role::Viewer => need == Need::Read,
        }
    }

    /// The role's name, lower case: `"viewer"`, `"operator"`, `"admin"`.
    pub fn name(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Operator => "operator",
            Role::Admin => "admin",
        }
    }
}

impl From<Access> for Role {
    /// [`Access::ReadOnly`] is a viewer, [`Access::Full`] an admin.
    fn from(access: Access) -> Role {
        match access {
            Access::ReadOnly => Role::Viewer,
            Access::Full => Role::Admin,
        }
    }
}

impl From<Role> for Access {
    /// A viewer is [`Access::ReadOnly`]; an operator or admin is
    /// [`Access::Full`] (it is not read-only).
    fn from(role: Role) -> Access {
        match role {
            Role::Viewer => Access::ReadOnly,
            _ => Access::Full,
        }
    }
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
    let list: &[&str] = match owner.name {
        "OcaBlock" => BLOCK_READS,
        "OcaSubscriptionManager" => SUBSCRIPTION_READS,
        "OcaLog" => LOG_READS,
        _ => return false,
    };
    list.contains(&name)
}

/// Writes that are [`Need::Operate`], by the class that defines them; an
/// actuator's own writes (a class at or below `OcaActuator`) are too,
/// except those of [`ACTUATOR_ADMINISTER`]. Everyday show changes: a value,
/// a matrix crosspoint, a preset recall, a connection, a transport control,
/// a ramp. (Provisional: a first cut.)
const OPERATE: &[(&str, &[&str])] = &[
    (
        "OcaBlock",
        &["ApplyParamSet", "ApplyParamDataset", "ApplyParameterData"],
    ),
    ("OcaMatrix", &["SetCurrentXY"]),
    (
        "OcaMediaTransportApplication",
        &[
            "AddEndpoint",
            "DeleteEndpoint",
            "ApplyEndpointCommand",
            "SetEndpointChannelMap",
            "SetEndpointAdaptationData",
            "SetEndpointMediaStreamMode",
            "SetEndpointAlignmentLevel",
        ],
    ),
    (
        "OcaMediaTransportSessionAgent",
        &[
            "AddConnection",
            "ConfigureConnection",
            "DeleteConnection",
            "DeleteConnections",
            "SetStreamingEnabled",
            "StartStreaming",
            "StopStreaming",
        ],
    ),
    ("OcaStreamConnector", &["ConnectStream", "DisconnectStream"]),
    (
        "OcaNetworkSignalChannel",
        &["AddToConnector", "RemoveFromConnector"],
    ),
    (
        "OcaMediaRecorderPlayer",
        &["Play", "Stop", "Record", "SetPosition", "SetPlayOption"],
    ),
    (
        "OcaRamper",
        &[
            "Control",
            "SetGoal",
            "SetDuration",
            "SetStartTime",
            "SetStartWhen",
            "SetInterpolationLaw",
            "SetTimeMode",
        ],
    ),
];

/// Writes of actuator classes that are [`Need::Administer`]: the names and
/// enable flags of a switch's positions.
const ACTUATOR_ADMINISTER: &[(&str, &[&str])] = &[(
    "OcaSwitch",
    &[
        "SetPositionNames",
        "SetPositionName",
        "SetPositionEnableFlags",
        "SetPositionEnableFlag",
    ],
)];

/// Whether `list` holds `name` for class `owner`.
fn listed(list: &[(&str, &[&str])], owner: &str, name: &str) -> bool {
    list.iter()
        .any(|(class, names)| *class == owner && names.contains(&name))
}

/// What calling `method` on an object of class `class` needs, by the rule
/// of the crate: [`Need::Read`] when [`is_read`]; [`Need::Operate`] for an
/// actuator's own writes (methods defined at or below `OcaActuator`, the
/// names and enable flags of `OcaSwitch`'s positions excepted) and for these
/// writes of other classes: `OcaBlock`'s `ApplyParamSet`,
/// `ApplyParamDataset`, `ApplyParameterData`; `OcaMatrix.SetCurrentXY`;
/// `OcaMediaTransportApplication`'s endpoint add, delete, command, channel
/// map, adaptation data, stream mode and alignment level;
/// `OcaMediaTransportSessionAgent`'s connection add, configure, delete and
/// streaming methods; `OcaStreamConnector`'s connect and disconnect;
/// `OcaNetworkSignalChannel`'s add to and remove from a connector;
/// `OcaMediaRecorderPlayer`'s play, stop, record, position and play option;
/// `OcaRamper`'s control and ramp settings (not its target). Everything
/// else, a method the class does not define included, is
/// [`Need::Administer`]: every lock method, labels and names, structure,
/// every manager's writes. What
/// [`Object::method_access`](crate::Object::method_access) answers unless
/// an object says otherwise. (Provisional: a first cut.)
pub fn method_access(class: &ClassInfo, method: MethodId) -> Need {
    if is_read(class, method) {
        return Need::Read;
    }
    let Some((owner, name)) = defined_by(class, method) else {
        return Need::Administer;
    };
    let operate = if under_actuator(owner) {
        !listed(ACTUATOR_ADMINISTER, owner.name, name)
    } else {
        listed(OPERATE, owner.name, name)
    };
    if operate {
        Need::Operate
    } else {
        Need::Administer
    }
}

/// Whether `class` is `OcaActuator` or derives from it.
fn under_actuator(class: &ClassInfo) -> bool {
    let mut level = Some(class);
    while let Some(k) = level {
        if k.name == "OcaActuator" {
            return true;
        }
        level = k.parent;
    }
    false
}

/// The class (of `class` and its ancestors) that defines `method`, and the
/// method's current name, as [`ClassInfo::method`] finds it.
fn defined_by(class: &ClassInfo, method: MethodId) -> Option<(&ClassInfo, &'static str)> {
    let info = class.method(method)?;
    let mut level = Some(class);
    while let Some(k) = level {
        if k.methods.iter().any(|m| core::ptr::eq(m, info)) {
            return Some((k, info.name));
        }
        level = k.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyway_control_model::{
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
        assert_eq!(method_access(&OCA_GAIN, oca_gain::SET_GAIN), Need::Operate);
        assert_eq!(method_access(&OCA_GAIN, oca_gain::GET_GAIN), Need::Read);
        assert_eq!(
            method_access(&OCA_GAIN, oca_root::SET_LOCK_NO_WRITE),
            Need::Administer
        );
        assert!(Access::ReadOnly < Access::Full);
        assert!(Need::Read < Need::Operate && Need::Operate < Need::Administer);
    }

    #[test]
    fn roles_meet_needs() {
        let needs = [Need::Read, Need::Operate, Need::Administer];
        let meets = |r: Role| needs.map(|n| r.meets(n));
        assert_eq!(meets(Role::Viewer), [true, false, false]);
        assert_eq!(meets(Role::Operator), [true, true, false]);
        assert_eq!(meets(Role::Admin), [true, true, true]);
        assert_eq!(Role::from(Access::ReadOnly), Role::Viewer);
        assert_eq!(Role::from(Access::Full), Role::Admin);
        assert_eq!(Access::from(Role::Operator), Access::Full);
    }
}
