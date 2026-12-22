// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

// The device manager answers methods AES70-2-2024 deprecates (they are
// what AES70-2-2018 required), so it names deprecated types.
#![allow(deprecated)]

use crate::base::{cut_text, MAX_TEXT_LEN};
use crate::generated::{OcaDeviceManager, OcaManager, OcaRoot, OcaSubscriptionManager};
use crate::subscriptions::{Delivery, Style, Subscription, Subscriptions, MAX_CONTEXT_LEN};
use crate::{impl_object, Context, DeviceInfo, Grant, SessionId};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{
    oca_device_manager, oca_root, oca_subscription_manager, EventId, MethodId, OcaBlob, OcaClassID,
    OcaDeviceGenericState, OcaDeviceOperationalState, OcaDeviceState, OcaEmptyEventData, OcaEvent,
    OcaManagerDescriptor, OcaManufacturer, OcaMethod, OcaModelDescription, OcaModelGUID,
    OcaNetworkAddress, OcaNotificationDeliveryMode, OcaONo, OcaObjectListEventData, OcaProduct,
    OcaPropertyID, OcaResetCause, OcaStatus, OcaString, OcaUint16, PropertyId, OCA_MANAGER,
};

/// What `GetOcaVersion` answers: [`anyway_control_model::OCA_VERSION`], which
/// discovery also announces. Provisional: the model gives no number for its
/// edition.
const OCA_VERSION: OcaUint16 = anyway_control_model::OCA_VERSION;

/// A device maker's say over the device manager's settable items: set one
/// with [`DeviceManager::set_hook`], and every set of those items, from a
/// controller or from local code, asks it first.
///
/// Each method gets who asked (`None` for local code, through
/// [`crate::Device::with`]) and the value asked for, not the value held: a
/// hook that acts only on a change ("save only when it differs") keeps
/// its own copy. `Ok(value)` accepts:
/// the manager keeps `value`, which may differ from the one asked for,
/// answers `OK` and, when it differs from the value held, raises
/// `PropertyChanged` with it. `Err(status)` refuses: the controller is
/// answered `status` and nothing is kept or announced. Two answers are
/// mistakes and are answered `DeviceError`, keeping nothing: `Err(OK)`, and
/// text longer than [`MAX_TEXT_LEN`] bytes (it is not cut).
///
/// A lock is checked before the hook: a manager another session has locked
/// answers `Locked` and the hook is not asked. With a hook set, text longer
/// than [`MAX_TEXT_LEN`] bytes is refused with `ParameterOutOfRange` before
/// the hook is asked, even by a method left to its default. The defaults
/// otherwise answer as the manager does without a hook: the device name is
/// accepted as asked, every other item refused with `NotImplemented`.
/// `SetResetKey` is not the hook's (a security item that waits for the
/// standard's text): it answers `NotImplemented`.
///
/// # What a hook must not do
///
/// The hook runs while the device handles a command, on the one thread or
/// task that owns the device (in `anyway-control-net`, the server task serving
/// every connection). So it must return quickly: it must not block
/// on I/O (no file writes, no network), sleep or wait on a lock other code
/// may hold while it calls the device. It must not call back into the device:
/// waiting on `anyway_control_net::device::DeviceHandle::with` from inside the hook
/// deadlocks, as that job is queued for the very task running the hook.
/// Decide from what the hook holds in memory, hand slow work (saving the
/// value) to a task of your own, for example over a channel, and return.
/// `Send`, as objects are.
pub trait DeviceManagerHook: Send + 'static {
    /// `SetDeviceName` (3.5).
    fn set_device_name(
        &mut self,
        from: Option<SessionId>,
        name: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let _ = from;
        Ok(name)
    }

    /// `SetDeviceName` (3.5) with what the calling session was granted
    /// (`None` for local code), for a hook that decides by who asks. By
    /// default it calls [`DeviceManagerHook::set_device_name`]; the
    /// manager always calls this one.
    fn set_device_name_granted(
        &mut self,
        from: Option<SessionId>,
        grant: Option<&Grant>,
        name: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let _ = grant;
        self.set_device_name(from, name)
    }

    /// `SetDeviceRole` (3.8). Once accepted, `GetDeviceRole` answers the
    /// value kept (an empty string before).
    fn set_device_role(
        &mut self,
        from: Option<SessionId>,
        role: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let _ = (from, role);
        Err(OcaStatus::NotImplemented)
    }

    /// `SetDeviceRole` (3.8) with what the calling session was granted
    /// (`None` for local code), for a hook that decides by who asks. By
    /// default it calls [`DeviceManagerHook::set_device_role`]; the
    /// manager always calls this one.
    fn set_device_role_granted(
        &mut self,
        from: Option<SessionId>,
        grant: Option<&Grant>,
        role: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let _ = grant;
        self.set_device_role(from, role)
    }

    /// `SetUserInventoryCode` (3.10). `GetUserInventoryCode` answers
    /// `NotImplemented` until a value has been accepted, then the value
    /// kept.
    fn set_user_inventory_code(
        &mut self,
        from: Option<SessionId>,
        code: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let _ = (from, code);
        Err(OcaStatus::NotImplemented)
    }

    /// `SetEnabled` (3.12). `GetEnabled` answers `true` until a value has
    /// been accepted, then the value kept.
    #[deprecated(note = "deprecated in AES70-2024")]
    fn set_enabled(&mut self, from: Option<SessionId>, enabled: bool) -> Result<bool, OcaStatus> {
        let _ = (from, enabled);
        Err(OcaStatus::NotImplemented)
    }

    /// `SetMessage` (3.18). Once accepted, `GetMessage` answers the value
    /// kept (an empty string before).
    fn set_message(
        &mut self,
        from: Option<SessionId>,
        text: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let _ = (from, text);
        Err(OcaStatus::NotImplemented)
    }

    /// `SetLoggingEnabled` (3.25). `GetLoggingEnabled` answers
    /// `NotImplemented` until a value has been accepted, then the value
    /// kept.
    fn set_logging_enabled(
        &mut self,
        from: Option<SessionId>,
        enabled: bool,
    ) -> Result<bool, OcaStatus> {
        let _ = (from, enabled);
        Err(OcaStatus::NotImplemented)
    }
}

/// The ready-made `OcaDeviceManager`, always present at
/// `object_numbers::DEVICE_MANAGER`, filled in from [`DeviceInfo`]. A
/// [`DeviceManagerHook`] set on it decides its settable items.
pub struct DeviceManager {
    info: DeviceInfo,
    role: OcaString,
    /// `None` until a hook accepts one: `GetUserInventoryCode` is then
    /// `NotImplemented`.
    user_inventory_code: Option<OcaString>,
    /// `None` until a hook accepts one: `GetEnabled` is then `true`.
    enabled: Option<bool>,
    message: OcaString,
    /// `None` until a hook accepts one: `GetLoggingEnabled` is then
    /// `NotImplemented`.
    logging_enabled: Option<bool>,
    /// What `GetOperationalState` answers: the device's own say, normal
    /// operation until it sets another.
    operational_state: OcaDeviceOperationalState,
    /// What `GetResetCause` answers: the device's own say, `PowerOn` until
    /// it sets another.
    reset_cause: OcaResetCause,
    hook: Option<Box<dyn DeviceManagerHook>>,
}

impl core::fmt::Debug for DeviceManager {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeviceManager")
            .field("info", &self.info)
            .field("role", &self.role)
            .field("user_inventory_code", &self.user_inventory_code)
            .field("enabled", &self.enabled)
            .field("message", &self.message)
            .field("logging_enabled", &self.logging_enabled)
            .field("operational_state", &self.operational_state)
            .field("reset_cause", &self.reset_cause)
            .field("hook", &self.hook.is_some())
            .finish()
    }
}

/// `text`, or `ParameterOutOfRange` when it is longer than
/// [`MAX_TEXT_LEN`] bytes.
fn checked(text: OcaString) -> Result<OcaString, OcaStatus> {
    if text.len() > MAX_TEXT_LEN {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    Ok(text)
}

/// The hook's answer, with its mistake `Err(OK)` made `DeviceError`.
fn decided<T>(answer: Result<T, OcaStatus>) -> Result<T, OcaStatus> {
    match answer {
        Err(OcaStatus::OK) => Err(OcaStatus::DeviceError),
        answer => answer,
    }
}

/// The hook's answer for a text item: as [`decided`], and `DeviceError`
/// for text longer than [`MAX_TEXT_LEN`] bytes, which is not cut.
fn decided_text(answer: Result<OcaString, OcaStatus>) -> Result<OcaString, OcaStatus> {
    let text = decided(answer)?;
    if text.len() > MAX_TEXT_LEN {
        return Err(OcaStatus::DeviceError);
    }
    Ok(text)
}

/// Keeps `value` in `held`, raising `PropertyChanged` for `id` when it
/// differs.
fn keep<T: PartialEq + anyway_control_ocp1::Encode>(
    cx: &mut Context<'_>,
    id: PropertyId,
    held: &mut T,
    value: T,
) {
    if value != *held {
        cx.property_changed(id, &value);
        *held = value;
    }
}

impl DeviceManager {
    pub(crate) fn new(mut info: DeviceInfo) -> DeviceManager {
        for s in [
            &mut info.model,
            &mut info.manufacturer,
            &mut info.serial,
            &mut info.name,
            &mut info.version,
        ] {
            *s = cut_text(core::mem::take(s));
        }
        DeviceManager {
            info,
            role: String::new(),
            user_inventory_code: None,
            enabled: None,
            message: String::new(),
            logging_enabled: None,
            operational_state: OcaDeviceOperationalState {
                generic: OcaDeviceGenericState::NormalOperation,
                details: Vec::new(),
            },
            reset_cause: OcaResetCause::PowerOn,
            hook: None,
        }
    }

    /// Sets what `GetResetCause` (3.15) answers: why the device last
    /// started, as its host knows it (a watchdog's `InternalError`, an
    /// `Upgrade` after new firmware, an `ExternalRequest` after a restart
    /// a controller asked for). The device starts with `PowerOn`. The
    /// model gives the property no change event, so nothing is raised.
    pub fn set_reset_cause(&mut self, cause: OcaResetCause) {
        self.reset_cause = cause;
    }

    /// What `GetResetCause` answers.
    pub fn reset_cause(&self) -> OcaResetCause {
        self.reset_cause
    }

    /// Sets the device's operational state (property 3.17), which
    /// `GetOperationalState` answers and any controller can read, for
    /// example `Fault` with details the device maker defines. Subscribers
    /// get `PropertyChanged` for it only when `state` differs from the one
    /// held (the generic state or the details); the device starts with
    /// `NormalOperation` and no details. The details are an `OcaBlob`,
    /// which carries at most 65,535 bytes: longer details are held but
    /// cannot be sent, so `GetOperationalState` answers `DeviceError` and
    /// the change is not raised (it counts in `Context::dropped_events`
    /// when a subscriber wanted it; with none it is not encoded, so not
    /// counted) until a state that fits is set. Call it through
    /// [`crate::Device::with`] on [`crate::Device::device_manager`], or
    /// from an object's own method with its `Context`.
    // At the next breaking release this should return a `Result`,
    // refusing details over 65,535 bytes instead of holding a state that
    // cannot be sent (decided 2026-12-13; changing the signature now would
    // break the published 0.1.0-alpha.5 API).
    pub fn set_operational_state(
        &mut self,
        cx: &mut Context<'_>,
        state: OcaDeviceOperationalState,
    ) {
        keep(
            cx,
            oca_device_manager::PROP_OPERATIONAL_STATE,
            &mut self.operational_state,
            state,
        );
    }

    /// The operational state held.
    pub fn operational_state(&self) -> &OcaDeviceOperationalState {
        &self.operational_state
    }

    /// Sets the hook that decides `SetDeviceName`, `SetDeviceRole`,
    /// `SetUserInventoryCode`, `SetEnabled`, `SetMessage` and
    /// `SetLoggingEnabled`, replacing
    /// any set before; call it through [`crate::Device::with`] on
    /// [`crate::Device::device_manager`].
    pub fn set_hook(&mut self, hook: impl DeviceManagerHook) {
        self.hook = Some(Box::new(hook));
    }

    /// Takes the hook away: the setters other than the name answer
    /// `NotImplemented` again and the name is accepted as asked. The values
    /// kept so far stay, and their getters still answer them, so the
    /// manager is not as one that never had a hook.
    pub fn clear_hook(&mut self) {
        self.hook = None;
    }

    /// The hook, or `NotImplemented` without one.
    fn hook(&mut self) -> Result<&mut dyn DeviceManagerHook, OcaStatus> {
        match &mut self.hook {
            Some(hook) => Ok(&mut **hook),
            None => Err(OcaStatus::NotImplemented),
        }
    }
}

impl OcaRoot for DeviceManager {}
impl OcaManager for DeviceManager {}

impl OcaDeviceManager for DeviceManager {
    fn get_oca_version(&mut self, _cx: &mut Context<'_>) -> Result<OcaUint16, OcaStatus> {
        Ok(OCA_VERSION)
    }

    fn get_serial_number(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.info.serial.clone())
    }

    fn get_device_name(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.info.name.clone())
    }

    fn set_device_name(&mut self, cx: &mut Context<'_>, name: OcaString) -> Result<(), OcaStatus> {
        let mut name = checked(name)?;
        if let Some(hook) = &mut self.hook {
            name = decided_text(hook.set_device_name_granted(cx.session(), cx.grant(), name))?;
        }
        keep(
            cx,
            oca_device_manager::PROP_DEVICE_NAME,
            &mut self.info.name,
            name,
        );
        Ok(())
    }

    fn get_device_role(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.role.clone())
    }

    fn set_device_role(&mut self, cx: &mut Context<'_>, role: OcaString) -> Result<(), OcaStatus> {
        let hook = self.hook()?;
        let role =
            decided_text(hook.set_device_role_granted(cx.session(), cx.grant(), checked(role)?))?;
        keep(
            cx,
            oca_device_manager::PROP_DEVICE_ROLE,
            &mut self.role,
            role,
        );
        Ok(())
    }

    fn get_user_inventory_code(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        self.user_inventory_code
            .clone()
            .ok_or(OcaStatus::NotImplemented)
    }

    fn set_user_inventory_code(
        &mut self,
        cx: &mut Context<'_>,
        code: OcaString,
    ) -> Result<(), OcaStatus> {
        let hook = self.hook()?;
        let code = decided_text(hook.set_user_inventory_code(cx.session(), checked(code)?))?;
        if self.user_inventory_code.as_ref() != Some(&code) {
            cx.property_changed(oca_device_manager::PROP_USER_INVENTORY_CODE, &code);
            self.user_inventory_code = Some(code);
        }
        Ok(())
    }

    /// True until a `DeviceManagerHook` has accepted another value: control
    /// is enabled (AES70-2-2018 B.4.3 requires this method).
    fn get_enabled(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        Ok(self.enabled.unwrap_or(true))
    }

    /// The model description of AES70-2-2018: the manufacturer, model and
    /// version of `DeviceInfo`.
    fn get_model_description(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaModelDescription, OcaStatus> {
        Ok(OcaModelDescription {
            manufacturer: self.info.manufacturer.clone(),
            name: self.info.model.clone(),
            version: self.info.version.clone(),
        })
    }

    /// The model GUID of AES70-2-2018: the manufacturer's company ID and
    /// the model code of `DeviceInfo`.
    fn get_model_guid(&mut self, _cx: &mut Context<'_>) -> Result<OcaModelGUID, OcaStatus> {
        Ok(OcaModelGUID {
            reserved: [0],
            mfr_code: self.info.organization_id,
            model_code: self.info.model_code,
        })
    }

    /// The revision of `DeviceInfo`, as `GetProduct` gives it.
    fn get_device_revision_id(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.info.version.clone())
    }

    /// AES70-2-2018's bit set of the operational state: Initializing,
    /// Updating or Error for those generic states, otherwise Operational;
    /// Disabled in place of Operational, or besides the others, when a hook
    /// has set `Enabled` to false.
    fn get_state(&mut self, _cx: &mut Context<'_>) -> Result<OcaDeviceState, OcaStatus> {
        let base = match self.operational_state.generic {
            OcaDeviceGenericState::Initializaing => OcaDeviceState::Initializing,
            OcaDeviceGenericState::Updating => OcaDeviceState::Updating,
            OcaDeviceGenericState::Fault => OcaDeviceState::Error,
            _ => OcaDeviceState::Operational,
        };
        Ok(match (self.enabled, base) {
            (Some(false), OcaDeviceState::Operational) => OcaDeviceState::Disabled,
            (Some(false), other) => other.union(OcaDeviceState::Disabled),
            (_, other) => other,
        })
    }

    #[allow(deprecated)]
    fn set_enabled(&mut self, cx: &mut Context<'_>, enabled: bool) -> Result<(), OcaStatus> {
        let hook = self.hook()?;
        let enabled = decided(hook.set_enabled(cx.session(), enabled))?;
        if self.enabled != Some(enabled) {
            cx.property_changed(oca_device_manager::PROP_CONTROL_ENABLED, &enabled);
            self.enabled = Some(enabled);
        }
        Ok(())
    }

    fn get_reset_cause(&mut self, _cx: &mut Context<'_>) -> Result<OcaResetCause, OcaStatus> {
        Ok(self.reset_cause)
    }

    fn get_message(&mut self, _cx: &mut Context<'_>) -> Result<OcaString, OcaStatus> {
        Ok(self.message.clone())
    }

    fn set_message(&mut self, cx: &mut Context<'_>, text: OcaString) -> Result<(), OcaStatus> {
        let hook = self.hook()?;
        let text = decided_text(hook.set_message(cx.session(), checked(text)?))?;
        keep(
            cx,
            oca_device_manager::PROP_MESSAGE,
            &mut self.message,
            text,
        );
        Ok(())
    }

    fn get_logging_enabled(&mut self, _cx: &mut Context<'_>) -> Result<bool, OcaStatus> {
        self.logging_enabled.ok_or(OcaStatus::NotImplemented)
    }

    fn set_logging_enabled(
        &mut self,
        cx: &mut Context<'_>,
        enabled: bool,
    ) -> Result<(), OcaStatus> {
        let hook = self.hook()?;
        let enabled = decided(hook.set_logging_enabled(cx.session(), enabled))?;
        if self.logging_enabled != Some(enabled) {
            cx.property_changed(oca_device_manager::PROP_LOGGING_ENABLED, &enabled);
            self.logging_enabled = Some(enabled);
        }
        Ok(())
    }

    /// The managers in the tree, by object number; a manager's name is its
    /// role.
    fn get_managers(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Vec<OcaManagerDescriptor>, OcaStatus> {
        let tree = cx.tree();
        Ok(tree
            .objects()
            .filter_map(|ono| {
                let class = tree.class(ono).filter(|c| c.is_a(&OCA_MANAGER))?;
                Some(OcaManagerDescriptor {
                    object_number: ono,
                    name: tree.role(ono).unwrap_or_default().into(),
                    class_id: OcaClassID::from(class.class_id),
                    class_version: class.version,
                })
            })
            .collect())
    }

    fn get_manufacturer(&mut self, _cx: &mut Context<'_>) -> Result<OcaManufacturer, OcaStatus> {
        Ok(OcaManufacturer {
            name: self.info.manufacturer.clone(),
            organization_id: self.info.organization_id,
            website: String::new(),
            business_contact: String::new(),
            technical_contact: String::new(),
        })
    }

    fn get_product(&mut self, _cx: &mut Context<'_>) -> Result<OcaProduct, OcaStatus> {
        Ok(OcaProduct {
            name: self.info.model.clone(),
            model_id: self.info.model.clone(),
            revision_level: self.info.version.clone(),
            brand_name: self.info.manufacturer.clone(),
            uuid: String::new(),
            description: String::new(),
        })
    }

    fn get_operational_state(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaDeviceOperationalState, OcaStatus> {
        Ok(self.operational_state.clone())
    }
}

impl_object!(
    DeviceManager,
    OcaDeviceManager,
    anyway_control_model::OCA_DEVICE_MANAGER
);

/// The ready-made `OcaSubscriptionManager`, always present at
/// `object_numbers::SUBSCRIPTION_MANAGER`. The subscriptions themselves are
/// the device's, per session; notifications go back over the subscribing
/// session (Normal mode), or, once the transport sends datagrams
/// ([`crate::Device::set_lightweight`]), as UDP datagrams (Lightweight
/// mode). A subscription is the same whatever its delivery: adding one
/// held already gives it the new delivery, and a remove ends it whatever
/// mode and destination it names.
#[derive(Debug, Default)]
pub struct SubscriptionManager {
    _private: (),
}

impl SubscriptionManager {
    pub(crate) fn new() -> SubscriptionManager {
        SubscriptionManager::default()
    }
}

/// The calling session and the subscription table; `InvalidRequest` for
/// the device's own code, which has no session.
fn table<'c>(cx: &'c mut Context<'_>) -> Result<(SessionId, &'c mut Subscriptions), OcaStatus> {
    let session = cx.session().ok_or(OcaStatus::InvalidRequest)?;
    let table = cx.subscriptions().ok_or(OcaStatus::InvalidRequest)?;
    Ok((session, table))
}

/// Where a new subscription's notifications go, from its delivery mode and
/// destination.
///
/// - Normal: over the calling session; a destination is refused with
///   `NotImplemented` (Normal mode has no other path).
/// - Lightweight (AES70-3-2024 6.1, 8.4.3.1.3, 8.4.3.4.3): as UDP
///   datagrams to the destination, an `Ocp1IPNetworkAddress` (8.1.1) in
///   the blob; an empty address, or an empty blob, means the subscriber's
///   own address, at the port given (an empty blob: the port it connected
///   from). `NotImplemented` when the transport sends no datagrams
///   ([`crate::Device::set_lightweight`]); `BadFormat` for a destination
///   that does not decode; `ParameterError` for a null address from a
///   session with no address, or a port of 0.
///
/// Read-only sessions rely on this: `crate::is_read` opens every add and
/// remove subscription method to them on the ground that notifications
/// go back to the subscriber (secure control design, §4.2). So a viewer
/// may aim Lightweight notifications only at its own address (any port):
/// any other address is `PermissionDenied`, or the device becomes a
/// reflector. So may an operator. Only a session that may administer the
/// device may aim them at another host or a multicast group. (Provisional.)
/// Aimed at its own address, the peer's IPv6 scope is kept, so a
/// link-local subscriber is reached.
fn delivery(
    cx: &mut Context<'_>,
    mode: OcaNotificationDeliveryMode,
    destination: &OcaNetworkAddress,
) -> Result<Delivery, OcaStatus> {
    match mode {
        OcaNotificationDeliveryMode::Normal if destination.is_empty() => Ok(Delivery::Session),
        OcaNotificationDeliveryMode::Lightweight => {
            // Datagrams are not encrypted: AES70-3-2024 8.4.3.2.4 calls them
            // a loophole of a TLS session, so a secure session has none.
            let secure = cx
                .grant()
                .is_some_and(|g| matches!(g.via, crate::Via::Tls | crate::Via::WebSocketTls));
            if secure || !cx.subscriptions().is_some_and(|t| t.lightweight()) {
                return Err(OcaStatus::NotImplemented);
            }
            let peer = cx.grant().and_then(|g| g.peer);
            let (address, port) = if destination.is_empty() {
                (None, peer.map(|p| p.port()))
            } else {
                let (address, port) = crate::subscriptions::decode_destination(destination)
                    .ok_or(OcaStatus::BadFormat)?;
                (address, Some(port))
            };
            let port = port.filter(|&p| p != 0).ok_or(OcaStatus::ParameterError)?;
            let ip = match address {
                Some(ip) => ip,
                None => peer.ok_or(OcaStatus::ParameterError)?.ip(),
            };
            let own = peer.filter(|p| p.ip().to_canonical() == ip.to_canonical());
            if let Some(mut to) = own {
                // The peer's own address, its IPv6 scope kept.
                to.set_port(port);
                return Ok(Delivery::Datagram(to));
            }
            let admin = cx
                .grant()
                .is_some_and(|g| g.role.meets(crate::Need::Administer));
            if !admin {
                return Err(OcaStatus::PermissionDenied);
            }
            Ok(Delivery::Datagram(core::net::SocketAddr::new(ip, port)))
        }
        _ => Err(OcaStatus::NotImplemented),
    }
}

fn exists(cx: &Context<'_>, ono: OcaONo) -> Result<(), OcaStatus> {
    if cx.tree().contains(ono) {
        Ok(())
    } else {
        Err(OcaStatus::BadONo)
    }
}

fn event_of(event: &OcaEvent) -> (u32, EventId) {
    (
        event.emitter_o_no,
        EventId {
            level: event.event_id.def_level,
            index: event.event_id.event_index,
        },
    )
}

fn property_of(property: &OcaPropertyID) -> PropertyId {
    PropertyId {
        level: property.def_level,
        index: property.property_index,
    }
}

fn old_style(subscriber: &OcaMethod, context: OcaBlob) -> Style {
    Style::Old {
        target: subscriber.o_no,
        method: MethodId {
            level: subscriber.method_id.def_level,
            index: subscriber.method_id.method_index,
        },
        context,
    }
}

/// A subscription to event `event`.
fn on_event(event: &OcaEvent, style: Style, delivery: Delivery) -> Subscription {
    let (emitter, event) = event_of(event);
    Subscription {
        emitter,
        event,
        property: None,
        style,
        delivery,
    }
}

/// A subscription to changes of `property` of `emitter`.
fn on_property(
    emitter: OcaONo,
    property: &OcaPropertyID,
    style: Style,
    delivery: Delivery,
) -> Subscription {
    Subscription {
        emitter,
        event: oca_root::EVENT_PROPERTY_CHANGED,
        property: Some(property_of(property)),
        style,
        delivery,
    }
}

/// Adds `sub` for the caller after checking that its emitter exists.
fn add(cx: &mut Context<'_>, sub: Subscription) -> Result<(), OcaStatus> {
    exists(cx, sub.emitter)?;
    let (session, table) = table(cx)?;
    table.add(session, sub).map(|_| ())
}

/// As [`add`], but `InvalidRequest` when the caller holds `sub` already.
fn add_new(cx: &mut Context<'_>, sub: Subscription) -> Result<(), OcaStatus> {
    exists(cx, sub.emitter)?;
    let (session, table) = table(cx)?;
    match table.add(session, sub)? {
        true => Ok(()),
        false => Err(OcaStatus::InvalidRequest),
    }
}

fn remove(cx: &mut Context<'_>, sub: &Subscription) -> Result<(), OcaStatus> {
    let (session, table) = table(cx)?;
    table.remove(session, sub);
    Ok(())
}

fn check_context(context: &OcaBlob) -> Result<(), OcaStatus> {
    if context.len() > usize::from(MAX_CONTEXT_LEN) {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    Ok(())
}

/// Emitters and properties paired by position; `ParameterError` when the
/// lists differ in length.
fn pairs<'p>(
    emitters: &'p [OcaONo],
    properties: &'p [OcaPropertyID],
) -> Result<impl Iterator<Item = (OcaONo, &'p OcaPropertyID)>, OcaStatus> {
    if emitters.len() != properties.len() {
        return Err(OcaStatus::ParameterError);
    }
    Ok(emitters.iter().copied().zip(properties))
}

impl OcaRoot for SubscriptionManager {}
impl OcaManager for SubscriptionManager {}

#[allow(deprecated)]
impl OcaSubscriptionManager for SubscriptionManager {
    fn add_subscription(
        &mut self,
        cx: &mut Context<'_>,
        event: OcaEvent,
        subscriber: OcaMethod,
        subscriber_context: OcaBlob,
        notification_delivery_mode: OcaNotificationDeliveryMode,
        destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        let to = delivery(cx, notification_delivery_mode, &destination_information)?;
        check_context(&subscriber_context)?;
        add(
            cx,
            on_event(&event, old_style(&subscriber, subscriber_context), to),
        )
    }

    fn remove_subscription(
        &mut self,
        cx: &mut Context<'_>,
        event: OcaEvent,
        subscriber: OcaMethod,
    ) -> Result<(), OcaStatus> {
        remove(
            cx,
            &on_event(
                &event,
                old_style(&subscriber, OcaBlob::new()),
                Delivery::Session,
            ),
        )
    }

    /// Turns every subscriber's notifications off, not the caller's alone,
    /// and raises `NotificationsDisabled` (3.1); nothing happens when they
    /// are off already. The manager's own events still go out.
    fn disable_notifications(&mut self, cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        let (session, table) = table(cx)?;
        if table.disable(session) {
            cx.event(
                oca_subscription_manager::EVENT_NOTIFICATIONS_DISABLED,
                &OcaEmptyEventData {},
            );
        }
        Ok(())
    }

    /// Turns notifications back on for everyone and raises
    /// `SynchronizeState` (3.2) with the objects that raised events
    /// meanwhile; nothing happens when they are on.
    fn re_enable_notifications(&mut self, cx: &mut Context<'_>) -> Result<(), OcaStatus> {
        let (_, table) = table(cx)?;
        if let Some(object_list) = table.enable() {
            cx.event(
                oca_subscription_manager::EVENT_SYNCHRONIZE_STATE,
                &OcaObjectListEventData { object_list },
            );
        }
        Ok(())
    }

    fn add_property_change_subscription(
        &mut self,
        cx: &mut Context<'_>,
        emitter: OcaONo,
        property: OcaPropertyID,
        subscriber: OcaMethod,
        subscriber_context: OcaBlob,
        notification_delivery_mode: OcaNotificationDeliveryMode,
        destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        let to = delivery(cx, notification_delivery_mode, &destination_information)?;
        check_context(&subscriber_context)?;
        let style = old_style(&subscriber, subscriber_context);
        add(cx, on_property(emitter, &property, style, to))
    }

    fn remove_property_change_subscription(
        &mut self,
        cx: &mut Context<'_>,
        emitter: OcaONo,
        property: OcaPropertyID,
        subscriber: OcaMethod,
    ) -> Result<(), OcaStatus> {
        let style = old_style(&subscriber, OcaBlob::new());
        remove(
            cx,
            &on_property(emitter, &property, style, Delivery::Session),
        )
    }

    fn get_maximum_subscriber_context_length(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaUint16, OcaStatus> {
        Ok(MAX_CONTEXT_LEN)
    }

    fn add_subscription2(
        &mut self,
        cx: &mut Context<'_>,
        event: OcaEvent,
        notification_delivery_mode: OcaNotificationDeliveryMode,
        destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        let to = delivery(cx, notification_delivery_mode, &destination_information)?;
        add(cx, on_event(&event, Style::New, to))
    }

    fn remove_subscription2(
        &mut self,
        cx: &mut Context<'_>,
        event: OcaEvent,
        _notification_delivery_mode: OcaNotificationDeliveryMode,
        _destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        remove(cx, &on_event(&event, Style::New, Delivery::Session))
    }

    fn add_property_change_subscription2(
        &mut self,
        cx: &mut Context<'_>,
        emitter: OcaONo,
        property: OcaPropertyID,
        notification_delivery_mode: OcaNotificationDeliveryMode,
        destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        let to = delivery(cx, notification_delivery_mode, &destination_information)?;
        add_new(cx, on_property(emitter, &property, Style::New, to))
    }

    fn remove_property_change_subscription2(
        &mut self,
        cx: &mut Context<'_>,
        emitter: OcaONo,
        property: OcaPropertyID,
        _notification_delivery_mode: OcaNotificationDeliveryMode,
        _destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        remove(
            cx,
            &on_property(emitter, &property, Style::New, Delivery::Session),
        )
    }

    fn add_subscription2_list(
        &mut self,
        cx: &mut Context<'_>,
        events: Vec<OcaEvent>,
        notification_delivery_mode: OcaNotificationDeliveryMode,
        destination_information: OcaNetworkAddress,
    ) -> Result<Vec<OcaStatus>, OcaStatus> {
        let to = delivery(cx, notification_delivery_mode, &destination_information)?;
        Ok(events
            .iter()
            .map(|event| match add(cx, on_event(event, Style::New, to)) {
                Ok(()) => OcaStatus::OK,
                Err(status) => status,
            })
            .collect())
    }

    fn remove_subscription2_list(
        &mut self,
        cx: &mut Context<'_>,
        events: Vec<OcaEvent>,
        _notification_delivery_mode: OcaNotificationDeliveryMode,
        _destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        for event in &events {
            remove(cx, &on_event(event, Style::New, Delivery::Session))?;
        }
        Ok(())
    }

    /// Answers `OK` with one status per pair: `OK` for one added,
    /// `InvalidRequest` for one the session holds already (or an earlier
    /// pair of this call), `BadONo` or `BufferOverflow` for one that could
    /// not be. Lists of different lengths, or a refused delivery mode, make
    /// the call fail with no attempt made.
    fn add_property_change_subscription2_list(
        &mut self,
        cx: &mut Context<'_>,
        emitters: Vec<OcaONo>,
        properties: Vec<OcaPropertyID>,
        notification_delivery_mode: OcaNotificationDeliveryMode,
        destination_information: OcaNetworkAddress,
    ) -> Result<Vec<OcaStatus>, OcaStatus> {
        let to = delivery(cx, notification_delivery_mode, &destination_information)?;
        let pairs = pairs(&emitters, &properties)?.collect::<Vec<_>>();
        Ok(pairs
            .into_iter()
            .map(|(emitter, property)| {
                match add_new(cx, on_property(emitter, property, Style::New, to)) {
                    Ok(()) => OcaStatus::OK,
                    Err(status) => status,
                }
            })
            .collect())
    }

    fn remove_property_change_subscription2_list(
        &mut self,
        cx: &mut Context<'_>,
        emitters: Vec<OcaONo>,
        properties: Vec<OcaPropertyID>,
        _notification_delivery_mode: OcaNotificationDeliveryMode,
        _destination_information: OcaNetworkAddress,
    ) -> Result<(), OcaStatus> {
        let (session, table) = table(cx)?;
        for (emitter, property) in pairs(&emitters, &properties)? {
            table.remove(
                session,
                &on_property(emitter, property, Style::New, Delivery::Session),
            );
        }
        Ok(())
    }
}

impl_object!(
    SubscriptionManager,
    OcaSubscriptionManager,
    anyway_control_model::OCA_SUBSCRIPTION_MANAGER
);
