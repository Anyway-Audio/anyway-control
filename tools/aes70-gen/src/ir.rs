// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The checked intermediate representation that the emitters consume. Every
//! type reference in a [`Model`] names something that exists in it.

use crate::typeref::TypeRef;

/// The generic types AES70 defines outside the model's structs, such as
/// `OcaList<T>`: the only names, besides structs with type parameters, that
/// may head a generic type. Each has a fixed mapping in the emitter.
pub const BUILTIN_GENERICS: [&str; 9] = [
    "OcaList",
    "OcaList32",
    "OcaList2D",
    "OcaArray1D",
    "OcaArray2D",
    "OcaMap",
    "OcaMultiMap",
    "OcaVariant",
    "OcaBlobFixedLen",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// Sorted by name.
    pub types: Vec<TypeDef>,
    /// Sorted by name.
    pub classes: Vec<ClassDef>,
    /// Use sites, sorted, where a generic type used without (all of) its type
    /// arguments is carried as `crate::OcaAnyValue` (the wire bytes of a value whose
    /// type only the context gives), each approved by a `fill` override. A
    /// site is `Type.Field`, `Type` (a typedef), `Class.Member`, or
    /// `Class.Method(Param)`.
    pub fills: Vec<String>,
    /// The constants of a table-of-constants element (an `object_numbers`
    /// override): the managers' fixed object numbers, in the model's order.
    pub object_numbers: Vec<ObjectNumber>,
}

/// One fixed object number: a field of the model's
/// `OcaManagerDefaultObjectNumbers`, its initial value being the number.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectNumber {
    pub name: String,
    pub value: u32,
    pub deprecated: bool,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeDef {
    pub name: String,
    pub kind: TypeKind,
    pub deprecated: bool,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    /// Handled by a fixed table in the emitter.
    Primitive,
    Alias {
        target: TypeRef,
    },
    /// `enum` → U8, `enumlong` → U16. Items in ascending value order. Items
    /// share a value only when all but one are deprecated (old names kept
    /// beside the current one).
    Enum {
        repr: IntRepr,
        items: Vec<EnumItem>,
        /// Set when the model lists a base item (`ExpansionBase`,
        /// `ProprietaryBase` or `ProprietaryValueBase`; it stays in `items`):
        /// its value, from which every value up is legal. Also set, with no
        /// base item, by an `open_enum` override.
        open_from: Option<u32>,
    },
    /// Width from the bitset's parent (`OcaBitSet16`) or a `bitset_width`
    /// override. Flags in ascending value order.
    BitSet {
        repr: IntRepr,
        flags: Vec<(String, u32)>,
    },
    /// Fields in wire order: ascending order of their numeric style, or the
    /// order a `field_order` override gives.
    Struct {
        type_params: Vec<String>,
        fields: Vec<Field>,
    },
    /// Carried as raw bytes; set only by an override.
    Opaque,
    /// Written by hand in the model crate (a `handwritten` override); not
    /// emitted, and references to it spell `crate::<name>`.
    HandWritten,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumItem {
    pub name: String,
    pub value: u32,
    pub deprecated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntRepr {
    U8,
    U16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: TypeRef,
    pub deprecated: bool,
    /// On the deprecated field of a pair sharing one position (an old name
    /// kept beside its renamed successor): the current field's name. Such a
    /// field is not emitted.
    pub alias_of: Option<String>,
}

/// A property, method or event ID: definition level and index within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ElementId {
    pub level: u16,
    pub index: u16,
}

/// Version marks from a style string's `d:`/`a:`/`n:`/`c:` suffixes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Marks {
    /// The `d:N` mark: deprecated in class version N.
    pub deprecated_in: Option<u16>,
    /// Every mark in order, letter lower-cased.
    pub raw: Vec<(char, u16)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClassDef {
    pub name: String,
    pub class_id: Vec<u16>,
    pub version: u16,
    pub parent: Option<String>,
    pub is_abstract: bool,
    pub deprecated: bool,
    pub doc: Option<String>,
    /// Sorted by ID.
    pub properties: Vec<PropertyDef>,
    /// Sorted by ID.
    pub methods: Vec<MethodDef>,
    /// Sorted by ID.
    pub events: Vec<EventDef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PropertyDef {
    pub name: String,
    pub id: ElementId,
    pub ty: TypeRef,
    pub deprecated: bool,
    /// On the deprecated member of a pair sharing one ID (an old name kept
    /// beside its renamed successor): the current member's name.
    pub alias_of: Option<String>,
    /// The method of the class that reads the property; an alias takes the
    /// links of the property it aliases.
    pub getter: Option<Getter>,
    /// The method of the class that writes the property.
    pub setter: Option<Setter>,
}

/// Which method reads a property. Indices count the method's outputs from 0:
/// `value` is the property's value, `min` and `max` its limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Getter {
    pub method: ElementId,
    pub value: u8,
    pub min: Option<u8>,
    pub max: Option<u8>,
}

/// Which method writes a property; it takes exactly one input, the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setter {
    pub method: ElementId,
}

impl Model {
    /// How many properties the model has, how many have a getter, and how
    /// many have a setter.
    pub fn accessor_counts(&self) -> (usize, usize, usize) {
        let props = self.classes.iter().flat_map(|c| &c.properties);
        let (mut all, mut get, mut set) = (0, 0, 0);
        for p in props {
            all += 1;
            get += usize::from(p.getter.is_some());
            set += usize::from(p.setter.is_some());
        }
        (all, get, set)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MethodDef {
    pub name: String,
    pub id: ElementId,
    pub inputs: Vec<Param>,
    pub outputs: Vec<Param>,
    pub deprecated: bool,
    /// On the deprecated member of a pair sharing one ID (an old name kept
    /// beside its renamed successor): the current member's name.
    pub alias_of: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventDef {
    pub name: String,
    pub id: ElementId,
    pub data: TypeRef,
    pub deprecated: bool,
    /// On the deprecated member of a pair sharing one ID (an old name kept
    /// beside its renamed successor): the current member's name.
    pub alias_of: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: TypeRef,
}
