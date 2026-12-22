// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use core::fmt;
use core::marker::PhantomData;

/// An object of type `T` in a device's tree, as returned by
/// [`Device::add`](crate::Device::add).
pub struct Handle<T> {
    ono: u32,
    _type: PhantomData<fn() -> T>,
}

impl<T> Handle<T> {
    pub(crate) fn new(ono: u32) -> Handle<T> {
        Handle {
            ono,
            _type: PhantomData,
        }
    }

    /// The object's number.
    pub fn ono(self) -> u32 {
        self.ono
    }
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Handle<T> {}

impl<T> PartialEq for Handle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.ono == other.ono
    }
}

impl<T> Eq for Handle<T> {}

impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Handle").field(&self.ono).finish()
    }
}

/// Why an object could not be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddError {
    /// The parent is not in this device.
    UnknownParent,
    /// The parent is not a block.
    NotABlock,
    /// The number is taken (or, for [`Device::add`](crate::Device::add), no
    /// number is left).
    ObjectNumberInUse,
    /// The number is below
    /// [`FIRST_FREE_ONO`](anyway_control_model::FIRST_FREE_ONO) and is not the fixed
    /// number of a manager added as that manager.
    ReservedObjectNumber,
    /// The role is empty: AES70-1-2024 8.3.1 reserves the empty role for
    /// the root block.
    EmptyRole,
    /// Another member of the block has the role (AES70-1-2024 8.3.1:
    /// roles are unique within a block).
    RoleInUse,
    /// The number is a manager's fixed number, and the object is not that
    /// manager (AES70-1-2024 8.2: a manager has its own number).
    WrongManager,
    /// The object's class ID breaks the Lineage Key rules (AES70-1-2024
    /// 6.2.2.5).
    BadClassId(anyway_control_model::ClassIdError),
}

impl fmt::Display for AddError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AddError::UnknownParent => "the parent is not in this device",
            AddError::NotABlock => "the parent is not a block",
            AddError::ObjectNumberInUse => "the object number is in use",
            AddError::ReservedObjectNumber => "the object number is reserved",
            AddError::EmptyRole => "the empty role is the root block's",
            AddError::RoleInUse => "another member of the block has the role",
            AddError::WrongManager => "the number is another manager's",
            AddError::BadClassId(e) => return write!(f, "bad class ID: {e}"),
        })
    }
}

impl core::error::Error for AddError {}
