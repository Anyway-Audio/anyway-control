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
/// A read-only session's notifications go over the session itself or, in
/// Lightweight mode, to its own address only: the subscription manager
/// refuses any other destination to a session that may not administer the
/// device (`managers.rs`, `delivery`), so it cannot have notifications
/// sent elsewhere.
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
///
/// The rule for media transport, the same in every model (the older
/// `OcaMediaTransportNetwork` and `OcaStreamNetwork` families and the 2023
/// `OcaMediaTransportApplication` and `OcaMediaTransportSessionAgent`):
/// routing is [`Need::Operate`] (adding, deleting, connecting and
/// disconnecting a connector, endpoint or connection, its channel or pin
/// map, its connection parameters, starting and stopping it);
/// configuration is [`Need::Administer`] (coding, stream modes, alignment
/// and calibration, timing, names, network and interface settings, the
/// structure of a network's connector lists).
const OPERATE: &[(&str, &[&str])] = &[
    ("OcaBlock", &["ApplyParamSet", "ApplyParamDataset"]),
    ("OcaMatrix", &["SetCurrentXY"]),
    (
        "OcaMediaTransportApplication",
        &[
            "AddEndpoint",
            "DeleteEndpoint",
            "ApplyEndpointCommand",
            "SetEndpointChannelMap",
            "SetEndpointAdaptationData",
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
    (
        "OcaMediaTransportNetwork",
        &[
            "AddSourceConnector",
            "AddSinkConnector",
            "DeleteConnector",
            "SetConnectorConnection",
            "ControlConnector",
            "SetSourceConnectorPinMap",
            "SetSinkConnectorPinMap",
        ],
    ),
    ("OcaStreamConnector", &["ConnectStream", "DisconnectStream"]),
    (
        "OcaNetworkSignalChannel",
        &["AddToConnector", "RemoveFromConnector"],
    ),
    (
        "OcaMediaRecorderPlayer",
        &[
            "Close",
            "Play",
            "Stop",
            "Record",
            "SetPosition",
            "SetPlayOption",
        ],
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
/// enable flags of a switch's positions, and a filter's sample rate
/// (configuration, not a show change).
const ACTUATOR_ADMINISTER: &[(&str, &[&str])] = &[
    (
        "OcaSwitch",
        &[
            "SetPositionNames",
            "SetPositionName",
            "SetPositionEnableFlags",
            "SetPositionEnableFlag",
        ],
    ),
    ("OcaFilterFIR", &["SetSampleRate"]),
    ("OcaFilterArbitraryCurve", &["SetSampleRate"]),
    ("OcaFilterPolynomial", &["SetSampleRate"]),
];

/// The lock methods of an object: [`Need::Operate`] on an object that has
/// an everyday change (a method that needs [`Need::Operate`]), so that an
/// operator may lock and unlock what it may operate; [`Need::Administer`]
/// on every other object, and on every block, though a block has everyday
/// changes (its recalls): a lock on the root block, held by an operator,
/// would keep every admin out of it.
const LOCKS: &[(&str, &[&str])] = &[
    (
        "OcaRoot",
        &["SetLockNoWrite", "SetLockNoReadWrite", "Unlock"],
    ),
    ("OcaMatrix", &["SetCurrentXYLock", "UnlockCurrent"]),
];

/// Whether `list` holds `name` for class `owner`.
fn listed(list: &[(&str, &[&str])], owner: &str, name: &str) -> bool {
    list.iter()
        .any(|(class, names)| *class == owner && names.contains(&name))
}

/// What calling `method` on an object of class `class` needs, by the rule
/// of the crate (Provisional: a first cut):
///
/// - [`Need::Read`] when [`is_read`];
/// - [`Need::Operate`] for an actuator's own writes (methods defined at or
///   below `OcaActuator`), except the names and enable flags of
///   `OcaSwitch`'s positions and the filters' `SetSampleRate`;
/// - [`Need::Operate`] for these writes of other classes: `OcaBlock`'s
///   `ApplyParamSet` and `ApplyParamDataset` (recalls; not
///   `ApplyParameterData`, whose data can reach any member's settings);
///   `OcaMatrix.SetCurrentXY`; media transport routing, by one rule in every
///   model (see below); `OcaMediaRecorderPlayer`'s close, play, stop,
///   record, position and play option (not its open, which names a file: an
///   object that opens nothing but its own media may say
///   [`Need::Operate`] for it); `OcaRamper`'s control and ramp settings (not
///   its target);
/// - the lock methods (`OcaRoot`'s `SetLockNoWrite`, `SetLockNoReadWrite`,
///   `Unlock`, and `OcaMatrix`'s `SetCurrentXYLock` and `UnlockCurrent`):
///   [`Need::Operate`] on a class that has a method needing
///   [`Need::Operate`], so an operator may lock and unlock what it may
///   operate, and [`Need::Administer`] on any other and on every block;
/// - [`Need::Administer`] for everything else, a method the class does not
///   define included: labels and names, structure, configuration, every
///   manager's writes, `OcaLockManager`'s waits.
///
/// Media transport routing is [`Need::Operate`]: adding, deleting,
/// connecting and disconnecting a connector, endpoint or connection, its
/// channel or pin map, its connection parameters, starting and stopping it
/// (`OcaMediaTransportNetwork`'s connector add, delete, connection, control
/// and pin maps; `OcaMediaTransportApplication`'s endpoint add, delete,
/// command, channel map and adaptation data;
/// `OcaMediaTransportSessionAgent`'s connection and streaming methods;
/// `OcaStreamConnector`'s connect and disconnect;
/// `OcaNetworkSignalChannel`'s add to and remove from a connector).
/// Media transport configuration is [`Need::Administer`]: coding, stream
/// modes, alignment and calibration, timing, names, network and interface
/// settings.
///
/// What [`Object::method_access`](crate::Object::method_access) answers
/// unless an object says otherwise. Whether `OcaMediaRecorderPlayer.Record`
/// should rather be administer (recording a room) is open.
pub fn method_access(class: &ClassInfo, method: MethodId) -> Need {
    if is_read(class, method) {
        return Need::Read;
    }
    let Some((owner, name)) = defined_by(class, method) else {
        return Need::Administer;
    };
    let operate = if listed(LOCKS, owner.name, name) {
        !class.is_a(&anyway_control_model::OCA_BLOCK) && has_operate(class)
    } else {
        operates(owner, name)
    };
    if operate {
        Need::Operate
    } else {
        Need::Administer
    }
}

/// Whether `name`, a write defined by `owner` and not a lock method, is
/// [`Need::Operate`].
fn operates(owner: &ClassInfo, name: &str) -> bool {
    if under_actuator(owner) {
        !listed(ACTUATOR_ADMINISTER, owner.name, name)
    } else {
        listed(OPERATE, owner.name, name)
    }
}

/// Whether `class` (with its ancestors) has a method, not a read and not a
/// lock method, that is [`Need::Operate`].
fn has_operate(class: &ClassInfo) -> bool {
    let mut level = Some(class);
    while let Some(k) = level {
        let found = k.methods.iter().any(|m| {
            m.alias_of.is_none()
                && !listed(LOCKS, k.name, m.name)
                && !is_read(class, m.id)
                && operates(k, m.name)
        });
        if found {
            return true;
        }
        level = k.parent;
    }
    false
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
        // Locks: operate on what has an everyday change, else administer.
        assert_eq!(
            method_access(&OCA_GAIN, oca_root::SET_LOCK_NO_WRITE),
            Need::Operate
        );
        assert_eq!(
            method_access(&OCA_SUBSCRIPTION_MANAGER, oca_root::SET_LOCK_NO_WRITE),
            Need::Administer
        );
        // A block has everyday changes, and still is an admin's to lock.
        assert_eq!(
            method_access(&OCA_BLOCK, oca_block::APPLY_PARAM_DATASET),
            Need::Operate
        );
        assert_eq!(
            method_access(&OCA_BLOCK, oca_root::SET_LOCK_NO_READ_WRITE),
            Need::Administer
        );
        assert_eq!(
            method_access(&OCA_BLOCK, oca_block::APPLY_PARAMETER_DATA),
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
