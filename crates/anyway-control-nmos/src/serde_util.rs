// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Serde helpers for the two shapes JSON Schema has and Rust's `Option`
//! does not tell apart.

/// A key that may be absent, null, or a value: `Option<Option<T>>`, absent
/// as `None`, null as `Some(None)`. Use with
/// `#[serde(default, skip_serializing_if = "Option::is_none", with = "crate::serde_util::absent_or_null")]`.
pub(crate) mod absent_or_null {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<T: Serialize, S: Serializer>(
        v: &Option<Option<T>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            // Skipped by skip_serializing_if; written as null if not.
            None | Some(None) => s.serialize_none(),
            Some(Some(x)) => x.serialize(s),
        }
    }

    pub(crate) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

/// A key that must be present and may be null: `Option<T>` with no
/// default, so an absent key is an error. Use with
/// `#[serde(deserialize_with = "crate::serde_util::required")]`.
pub(crate) fn required<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    <Option<T> as serde::Deserialize>::deserialize(d)
}
