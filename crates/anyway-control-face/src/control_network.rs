// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The control network object (role `Control Network`): an
//! OcaControlNetwork, which AES70-1-2018 clause 7.3.1 requires of every
//! device and AES70-2-2024 deprecates. It is here so a 2018-era controller
//! or compliance tool finds the object it looks for. It says what the host
//! says of the control port and its system interfaces and nothing else;
//! it is read-only.

#![allow(deprecated)]

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use anyway_control_device::generated::{OcaApplicationNetwork, OcaControlNetwork, OcaRoot};
use anyway_control_device::model::{
    oca_application_network as an, MethodId, OcaApplicationNetworkServiceID,
    OcaNetworkControlProtocol, OcaNetworkLinkType, OcaNetworkSystemInterfaceDescriptor, OcaStatus,
    OCA_CONTROL_NETWORK,
};
use anyway_control_device::ocp1::Encode;
use anyway_control_device::{ClassDispatch, Context, Object, MAX_TEXT_LEN};
use anyway_control_discovery::instance_name;

use crate::host::{with, Cell};
use crate::model::SystemInterface;
use crate::numbers::roles;

/// The version of the AES70-3-2018 5.6.4.1 parameters structure.
const PARAMETERS_VERSION: u16 = 1;

/// The control network object. It holds the host and reads it at each
/// call.
pub struct ControlNetwork {
    cell: Cell,
}

impl ControlNetwork {
    pub(crate) fn new(cell: Cell) -> ControlNetwork {
        ControlNetwork { cell }
    }
}

/// `text` cut to at most `max` bytes at a character boundary.
pub(crate) fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// One interface as the descriptor's bytes: the AES70-3-2018 5.6.4.1
/// parameters as a blob, then the 5.6.2 network address (the interface's
/// address and the control port) as a blob. The model gives the descriptor
/// as one OcaBlob, so these bytes are its content. Provisional.
fn descriptor(
    i: &SystemInterface,
    port: u16,
) -> Result<OcaNetworkSystemInterfaceDescriptor, OcaStatus> {
    let mut params = Vec::new();
    let link = if i.wireless {
        OcaNetworkLinkType::EthernetWireless
    } else {
        OcaNetworkLinkType::EthernetWired
    };
    let built = (|| {
        PARAMETERS_VERSION.encode(&mut params)?;
        cut(&i.hostname, MAX_TEXT_LEN)
            .to_string()
            .encode(&mut params)?;
        i.index.encode(&mut params)?;
        i.prefix_len.encode(&mut params)?;
        // Gateway, DNS servers and domain: the host does not know them.
        String::new().encode(&mut params)?;
        String::new().encode(&mut params)?;
        String::new().encode(&mut params)?;
        i.link_up.encode(&mut params)?;
        i.speed_bps.encode(&mut params)?;
        // How the address was assigned: not known (Unknown, 0).
        0u8.encode(&mut params)?;
        i.mac.encode(&mut params)?;
        link.value().encode(&mut params)?;
        let mut address = Vec::new();
        cut(&i.address, MAX_TEXT_LEN)
            .to_string()
            .encode(&mut address)?;
        port.encode(&mut address)?;
        let mut out = Vec::new();
        params.encode(&mut out)?;
        address.encode(&mut out)?;
        Ok::<_, anyway_control_device::ocp1::EncodeError>(out)
    })();
    built.map_err(|_| OcaStatus::DeviceError)
}

impl OcaRoot for ControlNetwork {}

impl OcaApplicationNetwork for ControlNetwork {
    /// The role: this object's label is not settable.
    fn get_label(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(roles::CONTROL_NETWORK.to_string())
    }

    fn get_owner(&mut self, cx: &mut Context<'_>) -> Result<u32, OcaStatus> {
        Ok(cx.tree().parent(cx.this()).unwrap_or(0))
    }

    /// The DNS-SD service name the device announces (AES70-3-2018 5.2.2
    /// registers the service under this property's value): the host's
    /// `service_name`, which follows a conflict rename, else the instance
    /// name the device's name gives ([`instance_name`]).
    fn get_service_id(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaApplicationNetworkServiceID, OcaStatus> {
        Ok(with(&*self.cell, |h| {
            service_name(h.control_network().service_name, h.name()).into_bytes()
        }))
    }

    /// From the root block's member down to it, the root block not in it.
    fn get_path(&mut self, cx: &mut Context<'_>) -> Result<(Vec<String>, Vec<u32>), OcaStatus> {
        let tree = cx.tree();
        let (mut names, mut onos) = (Vec::new(), Vec::new());
        let mut ono = cx.this();
        while let Some(parent) = tree.parent(ono) {
            names.push(tree.role(ono).unwrap_or_default().to_string());
            onos.push(ono);
            ono = parent;
        }
        names.reverse();
        onos.reverse();
        Ok((names, onos))
    }
}

impl OcaControlNetwork for ControlNetwork {
    /// OCP.1: the only protocol the device speaks.
    fn get_control_protocol(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaNetworkControlProtocol, OcaStatus> {
        Ok(OcaNetworkControlProtocol::OCP01)
    }
}

/// The service name: the one the host announces, else the instance name
/// of the device's name (control characters as spaces, invisible ends
/// trimmed, cut to one DNS label, a default when nothing shows). A name the
/// host gives that shows nothing is not used.
fn service_name(announced: Option<String>, device_name: &str) -> String {
    match announced {
        Some(n) if !instance_name(&n, "").is_empty() && n.chars().any(|c| !c.is_whitespace()) => n,
        _ => instance_name(device_name, ""),
    }
}

impl Object for ControlNetwork {
    fn class(&self) -> &'static anyway_control_device::model::ClassInfo {
        &OCA_CONTROL_NETWORK
    }

    /// GetSystemInterfaces is written here: the model types a descriptor
    /// as one blob, which would put a length before the 2018 structure a
    /// 2018 controller reads (two blobs, no length of their own). Every
    /// other method is the generated class dispatch.
    fn dispatch(
        &mut self,
        cx: &mut Context<'_>,
        method: MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus> {
        if method != an::GET_SYSTEM_INTERFACES {
            return <Self as ClassDispatch<dyn OcaControlNetwork>>::dispatch_class(
                self,
                cx,
                method,
                param_count,
                params,
                out,
            );
        }
        if param_count != 0 || !params.is_empty() {
            return Err(OcaStatus::BadFormat);
        }
        let facts = with(&*self.cell, |h| h.control_network());
        let items = facts
            .interfaces
            .iter()
            .map(|i| descriptor(i, facts.port))
            .collect::<Result<Vec<_>, _>>()?;
        let count = u16::try_from(items.len()).map_err(|_| OcaStatus::DeviceError)?;
        count.encode(out).map_err(|_| OcaStatus::DeviceError)?;
        for item in items {
            out.extend_from_slice(&item);
        }
        Ok(1)
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}
