// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Ready-made state for the properties every worker and every agent has,
//! and the macros that implement `OcaWorker` and `OcaAgent` from it.

use crate::Context;
use aes70_model::{OcaONo, OcaONoPath, OcaRolePath, OcaStatus, OcaTimeInterval, PropertyId};
use aes70_ocp1::Encode;
use alloc::string::String;
use alloc::vec::Vec;

/// The state behind `OcaWorker`'s properties: `Enabled` (2.1), `Label`
/// (2.3) and `Latency` (2.5); `None` latency: the worker has none, and
/// its methods answer `NotImplemented`. Owner and path come from the
/// device's tree. Implement `OcaWorker` from a field of this type with
/// [`impl_worker!`](crate::impl_worker).
///
/// A label is at most [`MAX_TEXT_LEN`] bytes: [`WorkerBase::new`] cuts a
/// longer one (at a character boundary), and `SetLabel` refuses one. A label
/// longer than 65535 characters written to the field directly makes
/// `GetLabel` answer `DeviceError`.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerBase {
    pub enabled: bool,
    pub label: String,
    pub latency: Option<OcaTimeInterval>,
}

impl WorkerBase {
    /// A worker labelled `label` (cut to its first [`MAX_TEXT_LEN`] bytes,
    /// at a character boundary), enabled, with no latency.
    pub fn new(label: impl Into<String>) -> WorkerBase {
        WorkerBase {
            enabled: true,
            label: cut_text(label.into()),
            latency: None,
        }
    }
}

/// The state behind `OcaAgent`'s `Label` (2.1). Owner and path come from
/// the device's tree. Implement `OcaAgent` from a field of this type with
/// [`impl_agent!`](crate::impl_agent). Labels are bounded as
/// [`WorkerBase`]'s are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentBase {
    pub label: String,
}

impl AgentBase {
    /// An agent labelled `label`, cut to its first [`MAX_TEXT_LEN`] bytes
    /// (at a character boundary).
    pub fn new(label: impl Into<String>) -> AgentBase {
        AgentBase {
            label: cut_text(label.into()),
        }
    }
}

/// Implements `OcaWorker` for a type from its [`WorkerBase`] field:
/// `impl_worker!(Type, field)`, where `field` is a named field (not a
/// tuple index) of type `WorkerBase`. The type must also implement
/// `OcaRoot`. Answers 2.1 and 2.2 (enabled), 2.8 and 2.9 (label; a label
/// past [`MAX_TEXT_LEN`] bytes is `ParameterOutOfRange`), 2.10 (owner), 2.11 and
/// 2.12 (latency) and 2.13 (path); the port methods keep their default
/// (`NotImplemented`). A set that changes a
/// value raises `PropertyChanged` for its property.
#[macro_export]
macro_rules! impl_worker {
    ($ty:ty, $field:ident $(,)?) => {
        impl $crate::generated::OcaWorker for $ty {
            fn get_enabled(
                &mut self,
                _cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<bool, $crate::__private::OcaStatus> {
                ::core::result::Result::Ok(self.$field.enabled)
            }

            fn set_enabled(
                &mut self,
                cx: &mut $crate::Context<'_>,
                enabled: bool,
            ) -> ::core::result::Result<(), $crate::__private::OcaStatus> {
                $crate::__private::set_property(
                    cx,
                    &mut self.$field.enabled,
                    enabled,
                    $crate::__private::oca_worker::PROP_ENABLED,
                );
                ::core::result::Result::Ok(())
            }

            fn get_label(
                &mut self,
                _cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<$crate::__private::String, $crate::__private::OcaStatus>
            {
                ::core::result::Result::Ok(::core::clone::Clone::clone(&self.$field.label))
            }

            fn set_label(
                &mut self,
                cx: &mut $crate::Context<'_>,
                label: $crate::__private::String,
            ) -> ::core::result::Result<(), $crate::__private::OcaStatus> {
                $crate::__private::set_label(
                    cx,
                    &mut self.$field.label,
                    label,
                    $crate::__private::oca_worker::PROP_LABEL,
                )
            }

            fn get_owner(
                &mut self,
                cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<u32, $crate::__private::OcaStatus> {
                ::core::result::Result::Ok($crate::__private::owner(cx))
            }

            fn get_latency(
                &mut self,
                _cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<f32, $crate::__private::OcaStatus> {
                self.$field
                    .latency
                    .ok_or($crate::__private::OcaStatus::NotImplemented)
            }

            fn set_latency(
                &mut self,
                cx: &mut $crate::Context<'_>,
                latency: f32,
            ) -> ::core::result::Result<(), $crate::__private::OcaStatus> {
                $crate::__private::set_latency(cx, &mut self.$field.latency, latency)
            }

            fn get_path(
                &mut self,
                cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<
                (
                    $crate::__private::Vec<$crate::__private::String>,
                    $crate::__private::Vec<u32>,
                ),
                $crate::__private::OcaStatus,
            > {
                ::core::result::Result::Ok($crate::__private::path(cx))
            }
        }
    };
}

/// Implements `OcaAgent` for a type from its [`AgentBase`] field:
/// `impl_agent!(Type, field)`, where `field` is a named field (not a
/// tuple index) of type `AgentBase`. The type must also implement
/// `OcaRoot`. Answers 2.1 and 2.2 (label; a label past
/// [`MAX_TEXT_LEN`] bytes is `ParameterOutOfRange`), 2.3 (owner)
/// and 2.4 (path). A label set that changes it raises `PropertyChanged`
/// for property 2.1.
#[macro_export]
macro_rules! impl_agent {
    ($ty:ty, $field:ident $(,)?) => {
        impl $crate::generated::OcaAgent for $ty {
            fn get_label(
                &mut self,
                _cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<$crate::__private::String, $crate::__private::OcaStatus>
            {
                ::core::result::Result::Ok(::core::clone::Clone::clone(&self.$field.label))
            }

            fn set_label(
                &mut self,
                cx: &mut $crate::Context<'_>,
                label: $crate::__private::String,
            ) -> ::core::result::Result<(), $crate::__private::OcaStatus> {
                $crate::__private::set_label(
                    cx,
                    &mut self.$field.label,
                    label,
                    $crate::__private::oca_agent::PROP_LABEL,
                )
            }

            fn get_owner(
                &mut self,
                cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<u32, $crate::__private::OcaStatus> {
                ::core::result::Result::Ok($crate::__private::owner(cx))
            }

            fn get_path(
                &mut self,
                cx: &mut $crate::Context<'_>,
            ) -> ::core::result::Result<
                (
                    $crate::__private::Vec<$crate::__private::String>,
                    $crate::__private::Vec<u32>,
                ),
                $crate::__private::OcaStatus,
            > {
                ::core::result::Result::Ok($crate::__private::path(cx))
            }
        }
    };
}

// Helpers of the macros above.

/// The most characters, bits or list entries a 16-bit wire length allows.
pub(crate) const MAX_LEN: usize = u16::MAX as usize;

/// The longest text, in bytes, the device holds in an identity string, a
/// role or a label. A longer one given by local code is cut at a character
/// boundary; a label set over the network that is longer is refused with
/// `ParameterOutOfRange`. (The same as the longest subscriber context.)
pub const MAX_TEXT_LEN: usize = 255;

/// `s` cut to at most [`MAX_TEXT_LEN`] bytes, at a character boundary.
pub(crate) fn cut_text(mut s: String) -> String {
    if s.len() > MAX_TEXT_LEN {
        let mut end = MAX_TEXT_LEN;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// Whether `s` fits a 16-bit wire length.
pub(crate) fn fits(s: &str) -> bool {
    s.chars().nth(MAX_LEN).is_none()
}

/// `s` cut to the first 65535 characters.
pub(crate) fn truncated(s: String) -> String {
    if fits(&s) {
        s
    } else {
        s.chars().take(MAX_LEN).collect()
    }
}

/// Sets a label as `SetLabel` does: `ParameterOutOfRange` past
/// [`MAX_TEXT_LEN`] bytes, else [`set_property`] for property `id`.
pub fn set_label(
    cx: &mut Context<'_>,
    slot: &mut String,
    label: String,
    id: PropertyId,
) -> Result<(), OcaStatus> {
    if label.len() > MAX_TEXT_LEN {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    set_property(cx, slot, label, id);
    Ok(())
}

/// Sets `*slot` to `value`; when that changes it, raises `PropertyChanged`
/// for property `id`.
pub fn set_property<T: PartialEq + Encode>(
    cx: &mut Context<'_>,
    slot: &mut T,
    value: T,
    id: PropertyId,
) {
    if *slot != value {
        *slot = value;
        cx.property_changed(id, slot);
    }
}

/// Sets a worker's latency: `NotImplemented` when it has none,
/// `ParameterOutOfRange` for a negative or non-finite value.
pub fn set_latency(
    cx: &mut Context<'_>,
    slot: &mut Option<OcaTimeInterval>,
    latency: OcaTimeInterval,
) -> Result<(), OcaStatus> {
    let Some(current) = slot else {
        return Err(OcaStatus::NotImplemented);
    };
    if !latency.is_finite() || latency < 0.0 {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    set_property(cx, current, latency, aes70_model::oca_worker::PROP_LATENCY);
    Ok(())
}

/// The block holding the called object; 0 for an object in no block (the
/// root block) and for an object not in the tree (a test context).
pub fn owner(cx: &Context<'_>) -> OcaONo {
    cx.tree().parent(cx.this()).unwrap_or(0)
}

/// The roles and object numbers of the called object and the blocks
/// holding it, from the root block's member down; the root block itself is
/// not in them.
pub fn path(cx: &Context<'_>) -> (OcaRolePath, OcaONoPath) {
    let tree = cx.tree();
    let mut roles = Vec::new();
    let mut onos = Vec::new();
    let mut ono = cx.this();
    // The tree has no cycles: every parent was in it before its members.
    while let Some(parent) = tree.parent(ono) {
        roles.push(String::from(tree.role(ono).unwrap_or_default()));
        onos.push(ono);
        ono = parent;
    }
    roles.reverse();
    onos.reverse();
    (roles, onos)
}
