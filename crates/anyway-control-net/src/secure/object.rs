// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AnywaySecurity object (class index 6, role `Anyway Security`,
//! object [`SECURITY_ONO`]): asking to be approved, approving, removing,
//! and the device lock, over AES70. A class derived from OcaAgent with a
//! proprietary class ID, as AnywayDevice; the register of its numbers is
//! `anyway-control-face`'s `NUMBERS.md`. (Provisional.)

#[cfg(not(feature = "device"))]
use anyway_control_client::{model, ocp1};
#[cfg(feature = "device")]
use anyway_control_device::{model, ocp1};
use model::{ClassInfo, FieldDesc, Getter, MethodId, MethodInfo, ParamInfo, PropertyId};
use model::{PropertyInfo, StructDesc, TypeDesc, OCA_AGENT};
use ocp1::{Decode, DecodeError, Encode, EncodeError, Reader};

/// The object's number: fixed, because a controller that may read nothing
/// yet has to find it.
pub const SECURITY_ONO: u32 = 64_000;
/// The object's role.
pub const SECURITY_ROLE: &str = "Anyway Security";
/// The class ID: OcaAgent's, the proprietary fields of the register, index
/// 6.
pub const SECURITY_CLASS_ID: [u16; 6] = [1, 2, 65535, 0, 0, 6];

const fn m(index: u16) -> MethodId {
    MethodId { level: 3, index }
}

/// `GetSecurityInfo() -> SecurityInfo`. Read.
pub const GET_SECURITY_INFO: MethodId = m(1);
/// `RequestPairing(Hello) -> Challenge`, each the bytes of `anyway-trust`'s
/// message. Read, over the secure transport only.
pub const REQUEST_PAIRING: MethodId = m(2);
/// `RevealPairing(Reveal)`. Read, over the secure transport only.
pub const REVEAL_PAIRING: MethodId = m(3);
/// `GetPairingDecision() -> Decision`, for this session's request. Read.
pub const GET_PAIRING_DECISION: MethodId = m(4);
/// `GetRequests() -> list of PairingRequest`. Administer.
pub const GET_REQUESTS: MethodId = m(5);
/// `ApprovePairing(Code, Role) -> name`: the six digits as typed; role 1
/// viewer, 2 operator, 3 admin. Administer.
pub const APPROVE_PAIRING: MethodId = m(6);
/// `DenyPairing(ID)`. Administer.
pub const DENY_PAIRING: MethodId = m(7);
/// `GetPeers() -> list of ApprovedPeer`. Administer.
pub const GET_PEERS: MethodId = m(8);
/// `RemovePeer(Fingerprint)`: closes its sessions. Administer.
pub const REMOVE_PEER: MethodId = m(9);
/// `SetPeerRole(Fingerprint, Role)`. Administer.
pub const SET_PEER_ROLE: MethodId = m(10);
/// `SetDeviceLock(On)`. Administer.
pub const SET_DEVICE_LOCK: MethodId = m(11);
/// `BreakLock(ONo)`: ends another session's AES70 lock on an object.
/// Administer.
pub const BREAK_LOCK: MethodId = m(12);
/// `FollowKeyChange(Rotations)`: this controller's own key changes. Read,
/// over the secure transport only.
pub const FOLLOW_KEY_CHANGE: MethodId = m(13);
/// `GetKeyChanges() -> Rotations`: this device's. Read.
pub const GET_KEY_CHANGES: MethodId = m(14);

/// `SecurityInfo`, raised when it changes.
pub const PROP_SECURITY_INFO: PropertyId = PropertyId { level: 3, index: 1 };
/// `RequestsWaiting`: how many, raised when it changes.
pub const PROP_REQUESTS_WAITING: PropertyId = PropertyId { level: 3, index: 2 };

macro_rules! wire {
    ($(#[$d:meta])* $name:ident, $desc:ident, $wire:literal {
        $($(#[$fd:meta])* $f:ident: $ty:ty = $n:literal => $t:expr,)*
    }) => {
        $(#[$d])*
        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        pub struct $name { $($(#[$fd])* pub $f: $ty,)* }

        impl Encode for $name {
            fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
                $(self.$f.encode(out)?;)*
                Ok(())
            }
        }

        impl Decode for $name {
            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                Ok($name { $($f: Decode::decode(r)?,)* })
            }
        }

        static $desc: StructDesc = StructDesc {
            name: $wire,
            fields: &[$(FieldDesc { name: $n, ty: $t },)*],
        };
    };
}

wire! {
    /// What anyone who may read may know. Over plain AES70 it is not
    /// proved: it says where to look, never whom to trust.
    SecurityInfo, INFO, "AnywaySecurityInfo" {
        /// 0 open, 1 secure, 2 secure-strict.
        mode: u8 = "Mode" => TypeDesc::U8,
        /// The device key's fingerprint, 64 hex digits.
        fingerprint: String = "Fingerprint" => TypeDesc::String,
        /// The secure listener's port; 0 for none.
        port: u16 = "SecurePort" => TypeDesc::U16,
        /// The device lock.
        locked: bool = "Locked" => TypeDesc::Bool,
        /// Who set it, to show; a controller's name is its own claim, so
        /// go by the kind.
        locked_by: String = "LockedBy" => TypeDesc::String,
        /// 0 nobody or unknown, 1 the device's own machine, 2 an approved
        /// controller, 3 anyone else.
        locked_by_kind: u8 = "LockedByKind" => TypeDesc::U8,
        /// Whether an admin is approved.
        has_admin: bool = "HasAdmin" => TypeDesc::Bool,
    }
}

wire! {
    /// A controller waiting for its digits to be typed.
    PairingRequest, REQUEST, "AnywayPairingRequest" {
        /// Its number, for `DenyPairing`.
        id: u32 = "ID" => TypeDesc::U32,
        /// What it calls itself.
        name: String = "Name" => TypeDesc::String,
        /// Its key's fingerprint.
        fingerprint: String = "Fingerprint" => TypeDesc::String,
        /// How long ago it asked, in seconds.
        age_s: u16 = "Age" => TypeDesc::U16,
        /// Its key was approved once and then removed.
        was_removed: bool = "WasRemoved" => TypeDesc::Bool,
    }
}

wire! {
    /// An approved controller.
    ApprovedPeer, PEER, "AnywayApprovedPeer" {
        /// Its key's fingerprint.
        fingerprint: String = "Fingerprint" => TypeDesc::String,
        /// Its name.
        name: String = "Name" => TypeDesc::String,
        /// 1 viewer, 2 operator, 3 admin.
        role: u8 = "Role" => TypeDesc::U8,
        /// When it was approved, in seconds since 1970 by the device's
        /// clock.
        added: u64 = "Added" => TypeDesc::U64,
        /// Who approved it, to show.
        added_by: String = "AddedBy" => TypeDesc::String,
        /// As `SecurityInfo::locked_by_kind`.
        added_by_kind: u8 = "AddedByKind" => TypeDesc::U8,
    }
}

const fn p(name: &'static str, type_name: &'static str, ty: TypeDesc) -> ParamInfo {
    ParamInfo {
        name,
        type_name,
        ty,
    }
}

const fn method(
    name: &'static str,
    id: MethodId,
    inputs: &'static [ParamInfo],
    outputs: &'static [ParamInfo],
) -> MethodInfo {
    MethodInfo {
        name,
        id,
        inputs,
        outputs,
        deprecated: false,
        alias_of: None,
    }
}

const fn property(
    name: &'static str,
    id: PropertyId,
    type_name: &'static str,
    ty: TypeDesc,
    getter: Option<Getter>,
) -> PropertyInfo {
    PropertyInfo {
        name,
        id,
        type_name,
        ty,
        deprecated: false,
        alias_of: None,
        getter,
        setter: None,
    }
}

const ROLE: ParamInfo = p("Role", "OcaUint8", TypeDesc::U8);
const FINGERPRINT: ParamInfo = p("Fingerprint", "OcaString", TypeDesc::String);
const INFO_TYPE: TypeDesc = TypeDesc::Struct(&INFO);

/// The class: AnywaySecurity, derived from OcaAgent.
pub static ANYWAY_SECURITY: ClassInfo = ClassInfo {
    name: "AnywaySecurity",
    class_id: &SECURITY_CLASS_ID,
    version: 1,
    parent: Some(&OCA_AGENT),
    is_abstract: false,
    deprecated: false,
    properties: &[
        property(
            "SecurityInfo",
            PROP_SECURITY_INFO,
            "AnywaySecurityInfo",
            INFO_TYPE,
            Some(Getter {
                method: GET_SECURITY_INFO,
                value: 0,
                min: None,
                max: None,
            }),
        ),
        property(
            "RequestsWaiting",
            PROP_REQUESTS_WAITING,
            "OcaUint16",
            TypeDesc::U16,
            None,
        ),
    ],
    methods: &[
        method(
            "GetSecurityInfo",
            GET_SECURITY_INFO,
            &[],
            &[p("Info", "AnywaySecurityInfo", INFO_TYPE)],
        ),
        method(
            "RequestPairing",
            REQUEST_PAIRING,
            &[p("Hello", "OcaBlob", TypeDesc::Blob)],
            &[p("Challenge", "OcaBlob", TypeDesc::Blob)],
        ),
        method(
            "RevealPairing",
            REVEAL_PAIRING,
            &[p("Reveal", "OcaBlob", TypeDesc::Blob)],
            &[],
        ),
        method(
            "GetPairingDecision",
            GET_PAIRING_DECISION,
            &[],
            &[p("Decision", "OcaBlob", TypeDesc::Blob)],
        ),
        method(
            "GetRequests",
            GET_REQUESTS,
            &[],
            &[p(
                "Requests",
                "Vec<AnywayPairingRequest>",
                TypeDesc::List(&TypeDesc::Struct(&REQUEST)),
            )],
        ),
        method(
            "ApprovePairing",
            APPROVE_PAIRING,
            &[p("Code", "OcaString", TypeDesc::String), ROLE],
            &[p("Name", "OcaString", TypeDesc::String)],
        ),
        method(
            "DenyPairing",
            DENY_PAIRING,
            &[p("ID", "OcaUint32", TypeDesc::U32)],
            &[],
        ),
        method(
            "GetPeers",
            GET_PEERS,
            &[],
            &[p(
                "Peers",
                "Vec<AnywayApprovedPeer>",
                TypeDesc::List(&TypeDesc::Struct(&PEER)),
            )],
        ),
        method("RemovePeer", REMOVE_PEER, &[FINGERPRINT], &[]),
        method("SetPeerRole", SET_PEER_ROLE, &[FINGERPRINT, ROLE], &[]),
        method(
            "SetDeviceLock",
            SET_DEVICE_LOCK,
            &[p("On", "OcaBoolean", TypeDesc::Bool)],
            &[],
        ),
        method(
            "BreakLock",
            BREAK_LOCK,
            &[p("ObjectNumber", "OcaONo", TypeDesc::U32)],
            &[],
        ),
        method(
            "FollowKeyChange",
            FOLLOW_KEY_CHANGE,
            &[p("KeyChanges", "OcaBlob", TypeDesc::Blob)],
            &[],
        ),
        method(
            "GetKeyChanges",
            GET_KEY_CHANGES,
            &[],
            &[p("KeyChanges", "OcaBlob", TypeDesc::Blob)],
        ),
    ],
    events: &[],
};

#[cfg(feature = "device")]
pub(super) use served::by_kind;
#[cfg(feature = "device")]
pub use served::AnywaySecurity;

#[cfg(feature = "device")]
mod served {
    use super::super::book::{Role as Stored, Terms};
    use super::super::state::{ChangeError, FollowError, Security};
    use super::super::trust::{
        name_ok, ApproveError, BookError, By, Fingerprint, Hello, PairingError, RequestId, Reveal,
        Use,
    };
    use super::*;
    use anyway_control_device::generated::{dispatch_oca_agent, OcaRoot};
    use anyway_control_device::model::OcaStatus;
    use anyway_control_device::ocp1::Params;
    use anyway_control_device::{
        impl_agent, AgentBase, Context, Need, Object, PrincipalKind, SessionId, Via,
    };

    /// The object. [`Server::secured`](crate::device::Server::secured)
    /// puts it on the device.
    pub struct AnywaySecurity {
        base: AgentBase,
        security: Security,
        info: SecurityInfo,
        waiting: u16,
    }

    fn inputs<P: Params>(count: u8, params: &[u8]) -> Result<P, OcaStatus> {
        P::decode_params(count, params).map_err(|_| OcaStatus::BadFormat)
    }

    fn output<T: Encode>(out: &mut Vec<u8>, value: &T) -> Result<u8, OcaStatus> {
        let start = out.len();
        value.encode(out).map(|()| 1).map_err(|_| {
            out.truncate(start);
            OcaStatus::DeviceError
        })
    }

    fn role(number: u8) -> Result<Stored, OcaStatus> {
        match number {
            1 => Ok(Stored::Viewer),
            2 => Ok(Stored::Operator),
            3 => Ok(Stored::Admin),
            _ => Err(OcaStatus::ParameterOutOfRange),
        }
    }

    fn key(text: &str) -> Result<Fingerprint, OcaStatus> {
        text.parse().map_err(|_| OcaStatus::ParameterOutOfRange)
    }

    fn refused(e: ChangeError) -> OcaStatus {
        match e {
            ChangeError::Code(ApproveError::Paused) => OcaStatus::Busy,
            ChangeError::Code(ApproveError::Wrong { .. }) | ChangeError::Unknown => {
                OcaStatus::ParameterOutOfRange
            }
            ChangeError::Save(_) | ChangeError::Book(BookError::Full) => {
                OcaStatus::ProcessingFailed
            }
            _ => OcaStatus::InvalidRequest,
        }
    }

    fn not_paired(e: PairingError) -> OcaStatus {
        match e {
            PairingError::Busy => OcaStatus::Busy,
            PairingError::NeedsLine | PairingError::BadLine | PairingError::WrongDevice => {
                OcaStatus::PermissionDenied
            }
            PairingError::Lapsed => OcaStatus::InvalidRequest,
            _ => OcaStatus::ParameterOutOfRange,
        }
    }

    /// The calling session, when it came over the secure transport.
    fn secure(cx: &Context<'_>) -> Result<SessionId, OcaStatus> {
        let tls = cx
            .grant()
            .is_some_and(|g| matches!(g.via, Via::Tls | Via::WebSocketTls));
        cx.session()
            .filter(|_| tls)
            .ok_or(OcaStatus::PermissionDenied)
    }

    /// Who asks. By what the session proved or where it comes from, never by
    /// what it calls itself.
    fn who(cx: &Context<'_>) -> By {
        // The device's own code.
        let Some(grant) = cx.grant() else {
            return By::ThisMachine;
        };
        let (kind, name) = (grant.principal.kind, grant.principal.name.clone());
        let name = name.filter(|n| name_ok(n));
        match (kind, grant.principal.id, grant.peer) {
            (PrincipalKind::Paired, Some(key), _) => By::Peer {
                name: name.unwrap_or_else(|| "controller".into()),
                key: Fingerprint(key),
            },
            (PrincipalKind::Local, ..) => By::ThisMachine,
            (_, _, Some(peer)) => By::Other {
                name: peer.ip().to_string(),
            },
            _ => By::Other {
                name: name.unwrap_or_else(|| "a controller".into()),
            },
        }
    }

    /// The register's number of who did something.
    pub(in super::super) fn by_kind(by: Option<&By>) -> u8 {
        match by {
            Some(By::ThisMachine) => 1,
            Some(By::Peer { .. }) => 2,
            Some(By::Other { .. }) => 3,
            _ => 0,
        }
    }

    impl AnywaySecurity {
        pub(in super::super) fn new(security: Security) -> AnywaySecurity {
            AnywaySecurity {
                base: AgentBase::new(SECURITY_ROLE),
                info: security.info(),
                security,
                waiting: 0,
            }
        }

        /// Raises what changed.
        pub(in super::super) fn tell(
            &mut self,
            cx: &mut Context<'_>,
            info: &SecurityInfo,
            waiting: u16,
        ) {
            if self.info != *info {
                self.info = info.clone();
                cx.property_changed(PROP_SECURITY_INFO, info);
            }
            if self.waiting != waiting {
                self.waiting = waiting;
                cx.property_changed(PROP_REQUESTS_WAITING, &waiting);
            }
        }
    }

    impl OcaRoot for AnywaySecurity {}
    impl_agent!(AnywaySecurity, base);

    impl Object for AnywaySecurity {
        fn class(&self) -> &'static ClassInfo {
            &ANYWAY_SECURITY
        }

        /// Asking to be approved and following one's own key change are
        /// open to those who may only read: they change nothing by
        /// themselves. The lists of requests and peers are an admin's.
        fn method_access(&self, method: MethodId) -> Need {
            match method {
                REQUEST_PAIRING | REVEAL_PAIRING | FOLLOW_KEY_CHANGE => Need::Read,
                GET_REQUESTS | GET_PEERS => Need::Administer,
                _ => anyway_control_device::method_access(&ANYWAY_SECURITY, method),
            }
        }

        fn dispatch(
            &mut self,
            cx: &mut Context<'_>,
            method: MethodId,
            count: u8,
            params: &[u8],
            out: &mut Vec<u8>,
        ) -> Result<u8, OcaStatus> {
            let s = &self.security;
            match method {
                GET_SECURITY_INFO => {
                    inputs::<()>(count, params)?;
                    output(out, &s.info())
                }
                REQUEST_PAIRING => {
                    let session = secure(cx)?;
                    let (hello,) = inputs::<(Vec<u8>,)>(count, params)?;
                    let hello = Hello::decode(&hello).map_err(|_| OcaStatus::BadFormat)?;
                    let challenge = s.hello(session, hello).map_err(not_paired)?;
                    output(out, &challenge.encode())
                }
                REVEAL_PAIRING => {
                    let session = secure(cx)?;
                    let (reveal,) = inputs::<(Vec<u8>,)>(count, params)?;
                    let reveal = Reveal::decode(&reveal).map_err(|_| OcaStatus::BadFormat)?;
                    s.reveal(session, &reveal).map_err(not_paired)?;
                    Ok(0)
                }
                GET_PAIRING_DECISION => {
                    inputs::<()>(count, params)?;
                    let session = secure(cx)?;
                    output(out, &s.decision(session).encode())
                }
                GET_REQUESTS => {
                    inputs::<()>(count, params)?;
                    let requests: Vec<PairingRequest> = s
                        .requests()
                        .into_iter()
                        .map(|r| PairingRequest {
                            id: r.id.0,
                            was_removed: s.was_removed(&r.fingerprint),
                            name: r.name,
                            fingerprint: r.fingerprint.to_string(),
                            age_s: u16::try_from(r.age_ms / 1000).unwrap_or(u16::MAX),
                        })
                        .collect();
                    output(out, &requests)
                }
                APPROVE_PAIRING => {
                    let (code, as_role) = inputs::<(String, u8)>(count, params)?;
                    let code = code.parse().map_err(|_| OcaStatus::ParameterOutOfRange)?;
                    let peer = s
                        .approve_by(who(cx), &code, role(as_role)?)
                        .map_err(refused)?;
                    output(out, &peer.name)
                }
                DENY_PAIRING => {
                    let (id,) = inputs::<(u32,)>(count, params)?;
                    if s.deny(RequestId(id)) {
                        Ok(0)
                    } else {
                        Err(OcaStatus::ParameterOutOfRange)
                    }
                }
                GET_PEERS => {
                    inputs::<()>(count, params)?;
                    let peers: Vec<ApprovedPeer> = s
                        .peers()
                        .into_iter()
                        .filter_map(|p| {
                            let Use::Control(Terms { role, .. }) = p.r#use else {
                                return None;
                            };
                            Some(ApprovedPeer {
                                fingerprint: p.key.to_string(),
                                name: p.name,
                                role: match role {
                                    Stored::Viewer => 1,
                                    Stored::Operator => 2,
                                    Stored::Admin => 3,
                                },
                                added: p.added,
                                added_by: p.added_by.to_string(),
                                added_by_kind: by_kind(Some(&p.added_by)),
                            })
                        })
                        .collect();
                    output(out, &peers)
                }
                REMOVE_PEER => {
                    let (fingerprint,) = inputs::<(String,)>(count, params)?;
                    s.remove_by(who(cx), &key(&fingerprint)?).map_err(refused)?;
                    Ok(0)
                }
                SET_PEER_ROLE => {
                    let (fingerprint, to) = inputs::<(String, u8)>(count, params)?;
                    s.set_role_by(who(cx), &key(&fingerprint)?, role(to)?)
                        .map_err(refused)?;
                    Ok(0)
                }
                SET_DEVICE_LOCK => {
                    let (on,) = inputs::<(bool,)>(count, params)?;
                    s.set_device_lock_by(who(cx), on).map_err(refused)?;
                    Ok(0)
                }
                BREAK_LOCK => {
                    let (ono,) = inputs::<(u32,)>(count, params)?;
                    if cx.tree().class(ono).is_none() {
                        return Err(OcaStatus::BadONo);
                    }
                    s.break_lock(ono);
                    Ok(0)
                }
                FOLLOW_KEY_CHANGE => {
                    let session = secure(cx)?;
                    let (chain,) = inputs::<(Vec<u8>,)>(count, params)?;
                    s.follow(session, &chain).map_err(|e| match e {
                        FollowError::TooMany => OcaStatus::Busy,
                        FollowError::Refused => OcaStatus::PermissionDenied,
                    })?;
                    Ok(0)
                }
                GET_KEY_CHANGES => {
                    inputs::<()>(count, params)?;
                    output(out, &s.rotations())
                }
                _ => dispatch_oca_agent(self, cx, method, count, params, out),
            }
        }

        fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
            self
        }
    }
}
