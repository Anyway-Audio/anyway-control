//! Generic access: reading, writing and calling on any object through the
//! class tables, with dynamic [`Value`]s instead of Rust types.
//!
//! The lookups take a class from the model; the call builders return
//! [`Call`]s to send on a [`Connection`](crate::Connection) like the typed
//! ones. A value that does not fit its type, or the wrong number of inputs,
//! is `Error::Encode` when the call is sent, and nothing goes on the wire.

use crate::proxy::one;
use crate::Call;
use aes70_model::{
    oca_block, oca_root, ClassInfo, MethodId, MethodInfo, OcaClassIdentification,
    OcaObjectIdentification, ParamInfo, PropertyId, PropertyInfo,
};
use aes70_ocp1::{decode_value, encode_value, DecodeError, EncodeError, Params, Reader, Value};
use alloc::string::String;
use alloc::vec::Vec;

/// A property's value as its getter answered it, with its limits when the
/// getter gives them.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub value: Value,
    pub min: Option<Value>,
    pub max: Option<Value>,
}

/// One member of a block: its object number and class ID.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub ono: u32,
    pub class_id: Vec<u16>,
}

/// `class` and its ancestors, nearest first.
fn lineage(class: &'static ClassInfo) -> impl Iterator<Item = &'static ClassInfo> {
    core::iter::successors(Some(class), |c| c.parent)
}

/// Every property of the class and its ancestors, nearest class last, aliases left out.
pub fn properties(class: &'static ClassInfo) -> Vec<&'static PropertyInfo> {
    let mut levels: Vec<&'static ClassInfo> = lineage(class).collect();
    levels.reverse();
    levels
        .into_iter()
        .flat_map(|c| c.properties.iter().filter(|p| p.alias_of.is_none()))
        .collect()
}

/// The current property of `owner` with ID `id` (not an old name).
fn current_property(owner: &'static ClassInfo, id: PropertyId) -> Option<&'static PropertyInfo> {
    owner
        .properties
        .iter()
        .find(|p| p.id == id && p.alias_of.is_none())
}

/// The current method of `owner` with ID `id` (not an old name).
fn current_method(owner: &'static ClassInfo, id: MethodId) -> Option<&'static MethodInfo> {
    owner
        .methods
        .iter()
        .find(|m| m.id == id && m.alias_of.is_none())
}

/// The property of the class or an ancestor named `name`, in any case; an
/// old name gives the current property. The nearest class is searched first.
pub fn property_by_name(class: &'static ClassInfo, name: &str) -> Option<&'static PropertyInfo> {
    lineage(class).find_map(|c| {
        let p = c
            .properties
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))?;
        current_property(c, p.id)
    })
}

/// The property of the class or an ancestor with ID `id` (the current
/// name, never an alias).
pub fn property_by_id(class: &'static ClassInfo, id: PropertyId) -> Option<&'static PropertyInfo> {
    lineage(class).find_map(|c| current_property(c, id))
}

/// The method named `name` (`"SetGain"`, or `"OcaGain.SetGain"` naming the
/// class or ancestor that defines it), in any case, with that class; an
/// old name gives the current method. The nearest class is searched first.
pub fn method_by_name(
    class: &'static ClassInfo,
    name: &str,
) -> Option<(&'static ClassInfo, &'static MethodInfo)> {
    let (owner, method) = match name.split_once('.') {
        Some((owner, method)) => (Some(owner), method),
        None => (None, name),
    };
    lineage(class)
        .filter(|c| owner.is_none_or(|o| c.name.eq_ignore_ascii_case(o)))
        .find_map(|c| {
            let m = c
                .methods
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(method))?;
            Some((c, current_method(c, m.id)?))
        })
}

/// The class among `class` and its ancestors whose table holds `p`.
fn owner_of(class: &'static ClassInfo, p: &'static PropertyInfo) -> Option<&'static ClassInfo> {
    lineage(class).find(|c| c.properties.iter().any(|q| core::ptr::eq(q, p)))
}

/// Decodes every output of a method, in order, from an answer of
/// `found` parameters. Fewer parameters than outputs is `ParameterCount`;
/// bytes after the last output are `TrailingBytes` when the count is exact
/// and ignored when the answer claims more, as the typed decoders do.
fn decode_outputs(
    outputs: &'static [ParamInfo],
    found: u8,
    bytes: &[u8],
) -> Result<Vec<Value>, DecodeError> {
    let expected = u8::try_from(outputs.len()).unwrap_or(u8::MAX);
    if found < expected || outputs.len() > usize::from(u8::MAX) {
        return Err(DecodeError::ParameterCount { expected, found });
    }
    let mut r = Reader::new(bytes);
    let mut values = Vec::with_capacity(outputs.len());
    for p in outputs {
        values.push(decode_value(&p.ty, &mut r)?);
    }
    if found == expected && r.remaining() != 0 {
        return Err(DecodeError::TrailingBytes);
    }
    Ok(values)
}

/// A call reading `p`, a property of `class` or an ancestor, from object
/// `ono` with the getter of the class that defines it. `None`: `p` has no
/// getter, or is not a property of `class`'s line.
pub fn read(
    ono: u32,
    class: &'static ClassInfo,
    p: &'static PropertyInfo,
) -> Option<Call<Reading>> {
    let getter = p.getter?;
    let method = current_method(owner_of(class, p)?, getter.method)?;
    Some(Call::raw(
        ono,
        method.id,
        0,
        Vec::new(),
        move |found, bytes| {
            let outputs = decode_outputs(method.outputs, found, bytes)?;
            // The indices come from the model; one past the outputs is a model
            // fault, reported rather than trusted.
            let pick = |i: u8| {
                outputs
                    .get(usize::from(i))
                    .cloned()
                    .ok_or(DecodeError::Untyped)
            };
            Ok(Reading {
                value: pick(getter.value)?,
                min: getter.min.map(pick).transpose()?,
                max: getter.max.map(pick).transpose()?,
            })
        },
    ))
}

/// A call writing `v` to `p`, a property of `class` or an ancestor, on
/// object `ono` with the setter of the class that defines it. `None`: `p`
/// has no setter, or is not a property of `class`'s line. A `v` that does
/// not fit `p`'s type is `Error::Encode` at send.
pub fn write(
    ono: u32,
    class: &'static ClassInfo,
    p: &'static PropertyInfo,
    v: &Value,
) -> Option<Call<()>> {
    let setter = p.setter?;
    let method = current_method(owner_of(class, p)?, setter.method)?;
    let mut bytes = Vec::new();
    let params = encode_value(&p.ty, v, &mut bytes).map(|()| bytes);
    Some(Call::encoded(
        ono,
        method.id,
        1,
        params,
        <()>::decode_params,
    ))
}

/// The encoded `inputs` of a method whose inputs are `desc`, with their
/// count; a count other than the method's is `Untyped`.
fn encode_inputs(desc: &[ParamInfo], inputs: &[Value]) -> Result<(u8, Vec<u8>), EncodeError> {
    if desc.len() != inputs.len() {
        return Err(EncodeError::Untyped);
    }
    let count = u8::try_from(inputs.len()).map_err(|_| EncodeError::TooLong {
        what: "parameters",
        len: inputs.len(),
    })?;
    let mut bytes = Vec::new();
    for (p, v) in desc.iter().zip(inputs) {
        encode_value(&p.ty, v, &mut bytes)?;
    }
    Ok((count, bytes))
}

/// A call of method `m` on object `ono` with `inputs`; its result is every
/// output, in order. The wrong number of inputs, or one that does not fit
/// its type, is `Error::Encode` at send.
pub fn invoke(ono: u32, m: &'static MethodInfo, inputs: &[Value]) -> Call<Vec<Value>> {
    let (count, params) = match encode_inputs(m.inputs, inputs) {
        Ok((count, bytes)) => (count, Ok(bytes)),
        Err(e) => (0, Err(e)),
    };
    Call::encoded(ono, m.id, count, params, move |found, bytes| {
        decode_outputs(m.outputs, found, bytes)
    })
}

/// The members of block `block` (OcaBlock's GetActionObjects, 3.5).
pub fn members(block: u32) -> Call<Vec<Member>> {
    Call::new(block, oca_block::GET_ACTION_OBJECTS, &(), |found, bytes| {
        let list: Vec<OcaObjectIdentification> = one(found, bytes)?;
        Ok(list
            .into_iter()
            .map(|m| Member {
                ono: m.o_no,
                class_id: m.class_identification.class_id.0,
            })
            .collect())
    })
}

/// The class ID of object `ono` (OcaRoot's GetClassIdentification, 1.1).
pub fn class_of(ono: u32) -> Call<Vec<u16>> {
    Call::new(
        ono,
        oca_root::GET_CLASS_IDENTIFICATION,
        &(),
        |found, bytes| one::<OcaClassIdentification>(found, bytes).map(|c| c.class_id.0),
    )
}

/// The role of object `ono` (OcaRoot's GetRole, 1.5).
pub fn role_of(ono: u32) -> Call<String> {
    Call::new(ono, oca_root::GET_ROLE, &(), one::<String>)
}
