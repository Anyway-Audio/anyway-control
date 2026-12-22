// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;

#[rustfmt::skip]
mod generated;

pub use generated::classes::*;
pub use generated::desc::*;
pub use generated::types::*;

/// The AES70 version number a device reports: what its device manager
/// answers to `GetOcaVersion` and what discovery announces as `protovers`
/// (AES70-3-2024 8.5.5, Table 5). One constant, so the two cannot differ.
/// Provisional: the model gives no number for its edition.
pub const OCA_VERSION: u16 = 3;

/// The object number of the root block, which every device has.
pub const ROOT_BLOCK_ONO: u32 = 100;

/// The first object number free for a device's own objects: numbers below it
/// are reserved.
pub const FIRST_FREE_ONO: u32 = 4096;

/// A map carried as its entries in wire order (`OcaMap<K, V>`).
#[derive(Clone, Debug, PartialEq)]
pub struct OcaMap<K, V>(pub alloc::vec::Vec<(K, V)>);

/// A map whose keys may repeat, carried as its entries in wire order
/// (`OcaMultiMap<K, V>`).
#[derive(Clone, Debug, PartialEq)]
pub struct OcaMultiMap<K, V>(pub alloc::vec::Vec<(K, V)>);

/// A value of one of two types (`OcaVariant<A, B>`).
#[derive(Clone, Debug, PartialEq)]
pub enum OcaVariant<A, B> {
    First(A),
    Second(B),
}

/// A list with a 32-bit count (`OcaList32<T>`), unlike [`Vec`](alloc::vec::Vec) for `OcaList<T>`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcaList32<T>(pub alloc::vec::Vec<T>);

/// A blob with a 32-bit length (`OcaLongBlob`), unlike `OcaBlob`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcaLongBlob(pub alloc::vec::Vec<u8>);

/// A string of bits (`OcaBitstring`), one `bool` per bit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcaBitstring(pub alloc::vec::Vec<bool>);

/// An array whose length is not part of its type (`OcaArray1D<T>`); the sized
/// form `OcaArray1D<T, N>` is `[T; N]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcaArray1D<T>(pub alloc::vec::Vec<T>);

/// A two-dimensional list (`OcaList2D<T>`): a list of lists, the outer list
/// being the columns (each inner list is one column and may differ in length).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcaList2D<T>(pub alloc::vec::Vec<alloc::vec::Vec<T>>);

/// A two-dimensional array (`OcaArray2D<T>`), as rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcaArray2D<T>(pub alloc::vec::Vec<alloc::vec::Vec<T>>);

/// A class ID: the list of u16 fields from the root class down (1.1.1.5 is
/// `[1, 1, 1, 5]`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct OcaClassID(pub alloc::vec::Vec<u16>);

impl From<&[u16]> for OcaClassID {
    fn from(fields: &[u16]) -> Self {
        OcaClassID(fields.to_vec())
    }
}

/// The wire bytes of a value whose type only the context gives (for example
/// the new value in a property-changed event, whose type is that of the
/// property).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OcaAnyValue(pub alloc::vec::Vec<u8>);

/// A value in the proprietary range of an open enum. Only the enum's
/// `TryFrom` makes one, so a value the enum lists never sits inside one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProprietaryValue<T>(T);

impl<T> ProprietaryValue<T> {
    /// For the generated `TryFrom` impls only.
    pub(crate) const fn new(value: T) -> Self {
        ProprietaryValue(value)
    }
}

impl<T: Copy> ProprietaryValue<T> {
    /// The raw number.
    pub const fn get(self) -> T {
        self.0
    }
}

/// A number that names no item of the enum it was converted to; the error type
/// of every generated `TryFrom`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownValue(pub u32);

/// A method ID: definition level and index within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MethodId {
    pub level: u16,
    pub index: u16,
}

/// A property ID: definition level and index within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PropertyId {
    pub level: u16,
    pub index: u16,
}

/// An event ID: definition level and index within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId {
    pub level: u16,
    pub index: u16,
}

macro_rules! display_id {
    ($($t:ty),+) => {$(
        /// Prints as `level.index`, for example `4.1`.
        impl core::fmt::Display for $t {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                write!(f, "{}.{}", self.level, self.index)
            }
        }
    )+};
}
display_id!(MethodId, PropertyId, EventId);

impl From<MethodId> for OcaMethodID {
    fn from(id: MethodId) -> Self {
        OcaMethodID {
            def_level: id.level,
            method_index: id.index,
        }
    }
}

impl From<OcaMethodID> for MethodId {
    fn from(id: OcaMethodID) -> Self {
        MethodId {
            level: id.def_level,
            index: id.method_index,
        }
    }
}

impl From<PropertyId> for OcaPropertyID {
    fn from(id: PropertyId) -> Self {
        OcaPropertyID {
            def_level: id.level,
            property_index: id.index,
        }
    }
}

impl From<OcaPropertyID> for PropertyId {
    fn from(id: OcaPropertyID) -> Self {
        PropertyId {
            level: id.def_level,
            index: id.property_index,
        }
    }
}

impl From<EventId> for OcaEventID {
    fn from(id: EventId) -> Self {
        OcaEventID {
            def_level: id.level,
            event_index: id.index,
        }
    }
}

impl From<OcaEventID> for EventId {
    fn from(id: OcaEventID) -> Self {
        EventId {
            level: id.def_level,
            index: id.event_index,
        }
    }
}

/// What the model says about one class.
#[derive(Debug)]
pub struct ClassInfo {
    pub name: &'static str,
    pub class_id: &'static [u16],
    pub version: u16,
    pub parent: Option<&'static ClassInfo>,
    pub is_abstract: bool,
    pub deprecated: bool,
    pub properties: &'static [PropertyInfo],
    pub methods: &'static [MethodInfo],
    pub events: &'static [EventInfo],
}

/// A property. `alias_of` is set on a deprecated old name that shares its ID
/// with the renamed, current property.
#[derive(Debug)]
pub struct PropertyInfo {
    pub name: &'static str,
    pub id: PropertyId,
    pub type_name: &'static str,
    pub ty: TypeDesc,
    pub deprecated: bool,
    pub alias_of: Option<&'static str>,
    /// The method that reads it; an alias has the links of its current name.
    pub getter: Option<Getter>,
    /// The method that writes it.
    pub setter: Option<Setter>,
}

/// Which method reads a property. Indices count the method's outputs from 0:
/// `value` is the property's value, `min` and `max` its limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Getter {
    pub method: MethodId,
    pub value: u8,
    pub min: Option<u8>,
    pub max: Option<u8>,
}

/// Which method writes a property; it takes exactly one input, the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setter {
    pub method: MethodId,
}

/// A method. `alias_of` is set on a deprecated old name that shares its ID
/// with the renamed, current method.
#[derive(Debug)]
pub struct MethodInfo {
    pub name: &'static str,
    pub id: MethodId,
    pub inputs: &'static [ParamInfo],
    pub outputs: &'static [ParamInfo],
    pub deprecated: bool,
    pub alias_of: Option<&'static str>,
}

/// An event. `alias_of` is set on a deprecated old name that shares its ID
/// with the renamed, current event.
#[derive(Debug)]
pub struct EventInfo {
    pub name: &'static str,
    pub id: EventId,
    pub data_type_name: &'static str,
    pub data: TypeDesc,
    pub deprecated: bool,
    pub alias_of: Option<&'static str>,
}

/// A method parameter; `type_name` is the Rust spelling of its type.
#[derive(Debug)]
pub struct ParamInfo {
    pub name: &'static str,
    pub type_name: &'static str,
    pub ty: TypeDesc,
}

/// The wire shape of a model type: enough to walk a value of it without the
/// Rust type. Typedefs are described by their target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TypeDesc {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    String,
    Blob,
    LongBlob,
    Bitstring,
    ClassId,
    /// Bytes whose type only the context gives (OcaAnyValue).
    AnyValue,
    /// A type the model does not describe; its length is unknown.
    Opaque(&'static str),
    /// A fixed-size array, including fixed-length blobs: Array(&U8, N).
    Array(&'static TypeDesc, u32),
    List(&'static TypeDesc),
    List32(&'static TypeDesc),
    Array1D(&'static TypeDesc),
    List2D(&'static TypeDesc),
    Array2D(&'static TypeDesc),
    Map(&'static TypeDesc, &'static TypeDesc),
    MultiMap(&'static TypeDesc, &'static TypeDesc),
    Variant(&'static TypeDesc, &'static TypeDesc),
    Enum(&'static EnumDesc),
    /// Every bitset is 16 bits on the wire.
    BitSet,
    Struct(&'static StructDesc),
}

/// An enum: its items (current and deprecated names) and, for an open enum,
/// the value from which every value up is legal. `wide` is true for a 16-bit
/// enum.
#[derive(Debug, PartialEq)]
pub struct EnumDesc {
    pub name: &'static str,
    pub wide: bool,
    pub items: &'static [(&'static str, u32)],
    pub open_from: Option<u32>,
}

/// A struct, its fields in wire order. A generic struct has one per argument
/// list it is used with, named as the model writes it (`OcaInterval<OcaTime>`).
#[derive(Debug, PartialEq)]
pub struct StructDesc {
    pub name: &'static str,
    pub fields: &'static [FieldDesc],
}

/// A struct field; `name` is the model's spelling (`ClassID`).
#[derive(Debug, PartialEq)]
pub struct FieldDesc {
    pub name: &'static str,
    pub ty: TypeDesc,
}

/// The description of a named, non-generic model type.
pub fn type_desc(name: &str) -> Option<TypeDesc> {
    TYPES
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| TYPES[i].1)
}

/// Why a class's ID breaks the Lineage Key rules of AES70-1-2024 6.2.2.5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClassIdError {
    /// The key is empty or does not start with the root class's index, 1.
    NotFromRoot,
    /// The key does not extend its parent class's key.
    NotItsParents,
    /// A class index of 0.
    ZeroIndex,
    /// A class index of 0x8000 to 0xFEFF: the deprecated AES70-2015
    /// numbering.
    DeprecatedIndex,
    /// An Authority ID that is malformed (no filler byte of 0, cut short,
    /// or with no class index after it), first in the key, or not the
    /// only one.
    BadAuthority,
    /// The ID differs from the parent's by no class index: two classes
    /// share it.
    SameAsParent,
}

impl core::fmt::Display for ClassIdError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            ClassIdError::NotFromRoot => "the class ID does not start at the root class, 1",
            ClassIdError::NotItsParents => "the class ID does not extend its parent's",
            ClassIdError::ZeroIndex => "a class index of 0",
            ClassIdError::DeprecatedIndex => "a class index of the deprecated AES70-2015 range",
            ClassIdError::BadAuthority => "a malformed or misplaced Authority ID",
            ClassIdError::SameAsParent => "the class ID is its parent's",
        })
    }
}

impl core::error::Error for ClassIdError {}

impl ClassInfo {
    /// Checks this class's ID against the Lineage Key rules of AES70-1-2024
    /// 6.2.2.5.1 to 6.2.2.5.4: it starts at the root (1) and extends its
    /// parent's ID; no class index is 0 or in the deprecated 0x8000 to
    /// 0xFEFF range (the volatile 0xFF00 to 0xFFFE range, for testing, is
    /// allowed); 0xFFFF only opens the one Authority ID, which is not first,
    /// has a filler byte of 0 and is followed by at least one class index.
    /// The organisation in the Authority ID is not checked.
    pub fn check_class_id(&self) -> Result<(), ClassIdError> {
        let id = self.class_id;
        if id.first() != Some(&1) {
            return Err(ClassIdError::NotFromRoot);
        }
        if let Some(parent) = self.parent {
            if !id.starts_with(parent.class_id) {
                return Err(ClassIdError::NotItsParents);
            }
            if id.len() == parent.class_id.len() {
                return Err(ClassIdError::SameAsParent);
            }
        } else if id.len() != 1 {
            return Err(ClassIdError::NotItsParents);
        }
        let mut authorities = 0;
        let mut i = 0;
        while i < id.len() {
            match id[i] {
                0 => return Err(ClassIdError::ZeroIndex),
                0x8000..=0xFEFF => return Err(ClassIdError::DeprecatedIndex),
                0xFFFF => {
                    authorities += 1;
                    // The flag, a filler byte of 0 and the 24-bit
                    // organisation, then at least one class index.
                    let filler_ok = id.get(i + 1).is_some_and(|w| w >> 8 == 0);
                    if i == 0 || authorities > 1 || !filler_ok || id.len() < i + 4 {
                        return Err(ClassIdError::BadAuthority);
                    }
                    i += 3;
                }
                _ => i += 1,
            }
        }
        Ok(())
    }

    /// True when `ancestor` is this class or one of its ancestors.
    pub fn is_a(&self, ancestor: &ClassInfo) -> bool {
        let mut class = Some(self);
        while let Some(c) = class {
            if c.class_id == ancestor.class_id {
                return true;
            }
            class = c.parent;
        }
        false
    }

    /// The method with this ID, searching this class then its ancestors. When
    /// two share the ID, the current one (not an old name) is returned.
    pub fn method(&self, id: MethodId) -> Option<&'static MethodInfo> {
        find(
            self,
            |c| c.methods,
            |m| m.id == id,
            |m| m.alias_of.is_none(),
        )
    }

    /// The property with this ID; see [`ClassInfo::method`].
    pub fn property(&self, id: PropertyId) -> Option<&'static PropertyInfo> {
        find(
            self,
            |c| c.properties,
            |p| p.id == id,
            |p| p.alias_of.is_none(),
        )
    }

    /// The event with this ID; see [`ClassInfo::method`].
    pub fn event(&self, id: EventId) -> Option<&'static EventInfo> {
        find(self, |c| c.events, |e| e.id == id, |e| e.alias_of.is_none())
    }
}

/// Search `class` then its ancestors for an item matching `is_id`, preferring
/// one that is `current` within the same class.
fn find<T>(
    class: &ClassInfo,
    items: fn(&ClassInfo) -> &'static [T],
    is_id: impl Fn(&T) -> bool,
    current: impl Fn(&T) -> bool,
) -> Option<&'static T> {
    let mut class = Some(class);
    while let Some(c) = class {
        let mut first = None;
        for i in items(c).iter().filter(|i| is_id(i)) {
            if current(i) {
                return Some(i);
            }
            first = first.or(Some(i));
        }
        if first.is_some() {
            return first;
        }
        class = c.parent;
    }
    None
}
