// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Building the face on a device, and telling controllers what changed.

use alloc::boxed::Box;
use alloc::string::ToString;
use alloc::vec::Vec;

use anyway_control_device::controls::IdentificationActuator;
use anyway_control_device::generated::OcaDeviceManager;
use anyway_control_device::model::object_numbers::SUBSCRIPTION_MANAGER;
use anyway_control_device::model::{
    OcaDeviceGenericState, OcaDeviceOperationalState, OcaStatus, OcaString,
};
use anyway_control_device::{AddError, Device, DeviceManagerHook, Grant, Handle, SessionId};

use crate::change::{Change, ChangeSource};
use crate::control_network::ControlNetwork;
use crate::device::{self, AnywayDevice};
use crate::host::{with, Cell, HostCell};
use crate::model::{DeviceState, Notice};
use crate::numbers::{objects, roles};
use crate::transport::{self, submit, Transport};
use crate::wire::HistoryEntry;

/// How the face is built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FaceOptions {
    /// Leave every object lockable, as the standard has it. Off, the
    /// default: the device manager, the subscription manager and the root
    /// block are not lockable (they answer so, and refuse a lock with
    /// NotImplemented), so that no controller can lock the whole device.
    ///
    /// Off is a departure a host declares: a lock on the device manager
    /// locks the device (AES70-1-2024 clause 26 rule 10), and only a
    /// read-only object may say it is not lockable (AES70-2-2024 B.3.1).
    /// It is the default because these three locks are an administrator's
    /// to take, every session is one unless the host's policy says
    /// otherwise, and a device core cannot yet tell an administrator a
    /// person approved from any program on the network.
    ///
    /// What on opens: one session calls SetLockNoReadWrite on the device
    /// manager and every other controller is answered Locked by every
    /// object, reads included, for as long as that session keeps talking
    /// (a holder that goes silent loses its locks after
    /// `Limits::lock_silence_ms`, 5 minutes by default; one that
    /// sends keep-alives never does). Turn it on for strict conformance,
    /// or where the host's authorizer lets only sessions it knows lock
    /// these three objects.
    pub lock_everything: bool,
}

/// The face's objects on a device.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Face {
    pub transport: Handle<Transport>,
    pub device: Handle<AnywayDevice>,
    /// The OcaControlNetwork object.
    pub control_network: Handle<ControlNetwork>,
    #[cfg(feature = "engine")]
    pub engine: Option<Handle<crate::engine::AnywayEngine>>,
    /// The AnywayRoutes object, for a host with [`Host::routes`](crate::Host::routes).
    #[cfg(feature = "engine")]
    pub routes: Option<Handle<crate::routes::AnywayRoutes>>,
    /// The Identify object, for a host that
    /// [identifies](crate::Host::identifies).
    pub identify: Option<Handle<IdentificationActuator>>,
}

/// Builds the face on `device`: the transport object (role `Streams`), the
/// AnywayDevice object, the control network object (role `Control
/// Network`) and, with feature `engine` and a host that has engine facts
/// and capability bit 4, the AnywayEngine object, at the
/// register's object numbers when they are free, else at the next free
/// ones (controllers find them by role: the numbers are not contract); the
/// device manager's name set through the host ([`Change::Rename`]) and its
/// operational state from the host's device states and update.
///
/// # Errors
///
/// [`AddError::RoleInUse`] when the root block already has a member with
/// one of the face's roles (a second `build` on one device, or a host
/// object of that name): checked before anything is added, so the device
/// is then as it was. Any other [`AddError`] (no free object number left)
/// may come after some of the objects are added: the device has no call
/// that removes an object, so make a new [`Device`] and do not serve this
/// one.
pub fn build<C: HostCell + Clone + Send + 'static>(
    device: &mut Device,
    host: C,
    options: FaceOptions,
) -> Result<Face, AddError> {
    let boxed = |c: &C| -> Cell { Box::new(c.clone()) };
    let root = device.root();
    #[cfg(feature = "engine")]
    let with_engine =
        host.with(|h| h.engine().is_some() && h.info().has_cap(crate::numbers::caps::ENGINE_FACTS));
    #[cfg(not(feature = "engine"))]
    let with_engine = false;
    #[cfg(feature = "engine")]
    let with_routes = host.with(|h| h.routes().is_some());
    #[cfg(not(feature = "engine"))]
    let with_routes = false;
    let identifies = host.with(|h| h.identifies());
    let wanted = [
        (roles::STREAMS, true),
        (roles::DEVICE, true),
        (roles::CONTROL_NETWORK, true),
        (roles::ENGINE, with_engine),
        (roles::ROUTES, with_routes),
        (roles::IDENTIFY, identifies.is_some()),
    ];
    let tree = device.tree();
    let taken = tree
        .children(root.ono())
        .iter()
        .filter_map(|&ono| tree.role(ono))
        .any(|role| wanted.iter().any(|&(w, on)| on && w == role));
    if taken {
        return Err(AddError::RoleInUse);
    }
    let transport = place(
        device,
        objects::STREAMS,
        roles::STREAMS,
        Transport::new(boxed(&host)),
    )?;
    let anyway = place(
        device,
        objects::DEVICE,
        roles::DEVICE,
        AnywayDevice::new(boxed(&host)),
    )?;
    let control_network = place(
        device,
        objects::CONTROL_NETWORK,
        roles::CONTROL_NETWORK,
        ControlNetwork::new(boxed(&host)),
    )?;
    #[cfg(feature = "engine")]
    let engine = {
        if with_engine {
            Some(place(
                device,
                objects::ENGINE,
                roles::ENGINE,
                crate::engine::AnywayEngine::new(boxed(&host)),
            )?)
        } else {
            None
        }
    };
    #[cfg(feature = "engine")]
    let routes = if with_routes {
        Some(place(
            device,
            objects::ROUTES,
            roles::ROUTES,
            crate::routes::AnywayRoutes::new(boxed(&host)),
        )?)
    } else {
        None
    };
    let identify = match identifies {
        Some(label) => Some(place(
            device,
            objects::IDENTIFY,
            roles::IDENTIFY,
            IdentificationActuator::new(label),
        )?),
        None => None,
    };
    let manager = device.device_manager();
    let initial = host.with(|h| operational_state(h.device_states(), h.info().updating));
    let hook = ManagerHook { cell: boxed(&host) };
    let role = host.with(|h| h.device_role().to_string());
    device.with(manager, |m, cx| {
        m.set_hook(hook);
        if !role.is_empty() {
            // The hook sees the host's own value and submits nothing; a
            // role over the text limit is refused here and not served.
            let _ = OcaDeviceManager::set_device_role(m, cx, role);
        }
        m.set_operational_state(cx, initial);
    });
    if !options.lock_everything {
        for ono in [manager.ono(), SUBSCRIPTION_MANAGER, root.ono()] {
            device.set_lockable(ono, false);
        }
    }
    Ok(Face {
        transport,
        device: anyway,
        control_network,
        #[cfg(feature = "engine")]
        engine,
        #[cfg(feature = "engine")]
        routes,
        identify,
    })
}

/// Adds `object` to the root block at `ono`, or at the next free number
/// when `ono` is taken.
fn place<T: anyway_control_device::Object>(
    device: &mut Device,
    ono: u32,
    role: &str,
    object: T,
) -> Result<Handle<T>, AddError> {
    let root = device.root();
    if device.tree().role(ono).is_some() {
        device.add(root, role, object)
    } else {
        device.add_at(root, ono, role, object)
    }
}

/// Sends a set device name or role through the host: kept only once saved.
struct ManagerHook {
    cell: Cell,
}

impl DeviceManagerHook for ManagerHook {
    fn set_device_name_granted(
        &mut self,
        _from: Option<SessionId>,
        grant: Option<&Grant>,
        name: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        if name.trim().is_empty() {
            return Err(OcaStatus::ParameterError);
        }
        let src = ChangeSource::of(grant);
        with(&*self.cell, |h| {
            if h.name() == name {
                return Ok(());
            }
            submit(h, &src, Change::Rename(name.clone()))
                .map(|_| ())
                // The manager's answers carry no reason: it is not the next one's.
                .inspect_err(|_| drop(h.refusal()))
        })?;
        Ok(name)
    }

    fn set_device_role_granted(
        &mut self,
        _from: Option<SessionId>,
        grant: Option<&Grant>,
        role: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        let src = ChangeSource::of(grant);
        with(&*self.cell, |h| {
            if h.device_role() == role {
                return Ok(());
            }
            submit(h, &src, Change::SetDeviceRole(role.clone()))
                .map(|_| ())
                // The manager's answers carry no reason: it is not the next one's.
                .inspect_err(|_| drop(h.refusal()))
        })?;
        Ok(role)
    }
}

/// The device manager's operational state: Updating with no details while
/// a firmware update is under way (`updating`), else NormalOperation with
/// no details when there is no device state, else Fault with their codes
/// as big-endian 16-bit numbers, in code order.
pub fn operational_state(states: &[DeviceState], updating: bool) -> OcaDeviceOperationalState {
    if updating {
        return OcaDeviceOperationalState {
            generic: OcaDeviceGenericState::Updating,
            details: Vec::new(),
        };
    }
    if states.is_empty() {
        return OcaDeviceOperationalState {
            generic: OcaDeviceGenericState::NormalOperation,
            details: Vec::new(),
        };
    }
    OcaDeviceOperationalState {
        generic: OcaDeviceGenericState::Fault,
        details: states.iter().flat_map(|d| d.code.to_be_bytes()).collect(),
    }
}

/// Tells subscribed controllers what the host's notices say. The host is
/// held only to take the notices and read what they point at, never while
/// the device is called. A value already raised, by a controller's own
/// edit or an earlier announce, is not raised again. Call it whenever the
/// host has pushed a notice (after each command is enough for a device
/// that changes only by commands).
pub fn announce<C: HostCell>(dev: &mut Device, face: &Face, host: &C) {
    let since = dev.with(face.device, |x, _| x.told_seq());
    let transport_ono = face.transport.ono();
    #[cfg(feature = "engine")]
    let since_event = face
        .engine
        .map(|e| dev.with(e, |x, _| x.told_event()))
        .unwrap_or(0);
    let found = host.with(|h| {
        let mut notices = Vec::new();
        h.take_notices(&mut notices);
        let any = |n: &[Notice]| notices.iter().any(|x| n.contains(x));
        let endpoints = any(&[Notice::Endpoints, Notice::Status])
            .then(|| (transport::endpoints(&*h), transport::statuses(&*h)));
        let ports = any(&[Notice::Ports]).then(|| transport::ports(&*h, transport_ono));
        let mut shown = device::Shown::default();
        if any(&[Notice::Endpoints, Notice::Status]) {
            shown.states = Some(device::states(&*h));
            shown.sends = Some(device::send_states(&*h));
        }
        if any(&[Notice::DeviceStates]) {
            shown.device = Some(device::device_states(&*h));
        }
        // Raised only when it differs from what the manager holds.
        let operational = any(&[Notice::DeviceStates, Notice::DeviceInfo])
            .then(|| operational_state(h.device_states(), h.info().updating));
        if any(&[Notice::DeviceInfo]) {
            shown.info = Some(device::info(&*h));
        }
        if any(&[Notice::Clock]) {
            shown.clock = Some(device::clock(&*h));
        }
        if any(&[Notice::Checks]) {
            shown.checks = device::checks(&*h);
        }
        if any(&[Notice::PowerLossRestore]) {
            shown.power = Some(device::power_loss(&*h));
        }
        let lines: Vec<HistoryEntry> = if any(&[Notice::History]) {
            h.history().since(since).map(HistoryEntry::from).collect()
        } else {
            Vec::new()
        };
        #[cfg(feature = "engine")]
        let sets = any(&[Notice::Sets])
            .then(|| crate::routes::sets_of(&*h))
            .flatten();
        #[cfg(not(feature = "engine"))]
        let sets = ();
        #[cfg(feature = "engine")]
        let engine = h.engine().map(|e| {
            let mut s = crate::engine::EngineShown::default();
            if any(&[Notice::StreamsSeen]) {
                s.streams_seen = Some(e.streams_seen(0, 0, &mut Vec::new()).generation);
            }
            if any(&[Notice::DevicesFound]) {
                s.devices_found = Some(e.devices_found(0, 0, &mut Vec::new()).generation);
            }
            if any(&[Notice::Alerts]) {
                s.alerts = Some(crate::engine::alerts(e));
            }
            if any(&[Notice::Event]) {
                e.events_since(since_event, &mut s.events);
            }
            if any(&[Notice::ClockGuards]) {
                s.trusted = Some(crate::engine::trusted_of(e));
                s.held = Some(crate::engine::held_of(e));
            }
            if any(&[Notice::Ports]) {
                s.groups = Some(crate::engine::groups_of(e));
            }
            if any(&[Notice::DanteLines]) {
                s.dante = e.dante_lines();
                s.blocks = e.dante_blocks();
            }
            s
        });
        #[cfg(not(feature = "engine"))]
        let engine = ();
        (endpoints, ports, shown, operational, lines, (engine, sets))
    });
    let (endpoints, ports, shown, operational, lines, (engine, sets)) = found;
    if let Some((endpoints, statuses)) = endpoints {
        dev.with(face.transport, |t, cx| t.tell(cx, endpoints, statuses));
    }
    if let Some(ports) = ports {
        dev.with(face.transport, |t, cx| t.tell_ports(cx, ports));
    }
    if let Some(state) = operational {
        let manager = dev.device_manager();
        dev.with(manager, |m, cx| {
            if m.operational_state() != &state {
                m.set_operational_state(cx, state);
            }
        });
    }
    dev.with(face.device, |x, cx| x.tell(cx, shown, lines));
    #[cfg(feature = "engine")]
    if let (Some(handle), Some(shown)) = (face.engine, engine) {
        dev.with(handle, |x, cx| x.tell(cx, shown));
    }
    #[cfg(feature = "engine")]
    if let Some(handle) = face.routes {
        dev.with(handle, |x, cx| x.tell(cx, sets));
    }
    #[cfg(not(feature = "engine"))]
    let ((), ()) = (engine, sets);
}
