// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What the device and controller emitters share about methods: each
//! method's function name (unique along a class chain) and its inputs and
//! outputs as Rust types, and whether `aes70_ocp1::sample` can draw a type.

use super::snake;
use super::types::Emitter;
use crate::ir::{ClassDef, MethodDef, Model, TypeKind, BUILTIN_GENERICS};
use crate::typeref::TypeRef;
use proc_macro2::{Ident, TokenStream};
use std::collections::{BTreeMap, BTreeSet};

/// Parameter names the generated functions keep for themselves: the call
/// context of a device trait function, the object number a controller call
/// is for, and the count and bytes of a trailing opaque input. A model
/// parameter whose Rust name is one of these, or repeats an earlier one, gets
/// `_` appended until it is unique.
const RESERVED: [&str; 4] = ["cx", "ono", "rest_count", "rest"];

/// The trait function of one method: its name, and its parameters and
/// result as Rust types.
pub(crate) struct Signature<'m> {
    pub(crate) method: &'m MethodDef,
    pub(crate) name: Ident,
    /// The inputs passed as typed values, in model order: Rust name and type.
    pub(crate) inputs: Vec<(Ident, TokenStream)>,
    /// The model name of the last input when it is opaque: it is passed as
    /// `rest_count` and `rest` instead.
    pub(crate) rest: Option<&'m str>,
    /// The outputs' Rust types, in model order.
    pub(crate) outputs: Vec<TokenStream>,
    /// Set when an ancestor's function already has the plain name: that
    /// name and the ancestor's method (`OcaRoot.GetLockState`, method 1.7).
    pub(crate) renamed: Option<(String, String)>,
}

/// The signatures of a class's own methods, without old names (`alias_of`).
pub(crate) fn signatures<'m>(
    e: &mut Emitter,
    m: &'m Model,
    c: &'m ClassDef,
    errors: &mut Vec<String>,
) -> Vec<Signature<'m>> {
    let mut out = Vec::new();
    for md in c.methods.iter().filter(|md| md.alias_of.is_none()) {
        let site = format!("{}.{}", c.name, md.name);
        let before = (errors.len(), e.errors.len());
        let name = ident(&snake(&md.name), &site, errors);
        let (typed, rest) = match md.inputs.split_last() {
            Some((last, init)) if is_opaque(m, &last.ty) => (init, Some(last.name.as_str())),
            _ => (md.inputs.as_slice(), None),
        };
        let mut taken: BTreeSet<String> = RESERVED.iter().map(|s| s.to_string()).collect();
        let mut inputs = Vec::new();
        for p in typed {
            let psite = format!("{site}({})", p.name);
            let mut n = snake(&p.name);
            while taken.contains(&n) {
                n.push('_');
            }
            taken.insert(n.clone());
            let (i, t) = (ident(&n, &psite, errors), e.type_tokens(&p.ty, &psite));
            if let (Some(i), Some(t)) = (i, t) {
                inputs.push((i, t));
            }
        }
        let outputs: Vec<TokenStream> = md
            .outputs
            .iter()
            .filter_map(|p| e.type_tokens(&p.ty, &format!("{site}({})", p.name)))
            .collect();
        if (errors.len(), e.errors.len()) != before {
            continue;
        }
        if let Some(name) = name {
            out.push(Signature {
                method: md,
                name,
                inputs,
                rest,
                outputs,
                renamed: None,
            });
        }
    }
    out
}

/// True when `t` names an opaque type, directly or through typedefs.
pub(crate) fn is_opaque(m: &Model, t: &TypeRef) -> bool {
    let mut t = t;
    // Typedef chains are short; the bound only guards against a cycle.
    for _ in 0..16 {
        let TypeRef::Named(n) = t else {
            return false;
        };
        match m.types.iter().find(|d| &d.name == n).map(|d| &d.kind) {
            Some(TypeKind::Opaque) => return true,
            Some(TypeKind::Alias { target }) => t = target,
            _ => return false,
        }
    }
    false
}

/// The class and its ancestors, from the class up. A parent missing from the
/// model (reported elsewhere) or a cycle ends the chain.
pub(crate) fn chain<'m>(m: &'m Model, c: &'m ClassDef) -> Vec<&'m ClassDef> {
    let mut chain = vec![c];
    while let Some(p) = chain.last().and_then(|k| k.parent.as_ref()) {
        match m.classes.iter().find(|o| &o.name == p) {
            Some(p) if !chain.iter().any(|k| k.name == p.name) => chain.push(p),
            _ => break,
        }
    }
    chain
}

/// A class's trait inherits its ancestors' functions, so a function name may
/// not repeat along a class chain: the call would be ambiguous. A method
/// whose plain name an ancestor's function already has (a different method
/// of the same name, as `OcaMediaClock.GetLockState` beside
/// `OcaRoot.GetLockState`) gets the class name appended, without `Oca`
/// (`get_lock_state_media_clock`). Any repeat left is an error. Classes are
/// named from the root down, so every ancestor's names are final first.
pub(crate) fn name_functions(
    m: &Model,
    sigs: &mut BTreeMap<&str, Vec<Signature>>,
    errors: &mut Vec<String>,
) {
    let mut order: Vec<(&ClassDef, Vec<&ClassDef>)> =
        m.classes.iter().map(|c| (c, chain(m, c))).collect();
    order.sort_by_key(|(_, chain)| chain.len());
    for (c, chain) in order {
        // Function name → its method, with the method ID: the ancestors'.
        let mut inherited: BTreeMap<String, String> = BTreeMap::new();
        for k in &chain[1..] {
            for s in &sigs[k.name.as_str()] {
                let id = s.method.id;
                let what = format!(
                    "`{}.{}` (method {}.{})",
                    k.name, s.method.name, id.level, id.index
                );
                inherited.entry(s.name.to_string()).or_insert(what);
            }
        }
        // The ancestors' and this class's own.
        let mut taken = inherited.clone();
        let suffix = snake(c.name.strip_prefix("Oca").unwrap_or(&c.name));
        let Some(own) = sigs.get_mut(c.name.as_str()) else {
            continue;
        };
        for s in own.iter_mut() {
            let here = format!("{}.{}", c.name, s.method.name);
            let plain = s.name.to_string();
            if let Some(first) = inherited.get(&plain) {
                let Some(name) = ident(&format!("{plain}_{suffix}"), &here, errors) else {
                    continue;
                };
                s.renamed = Some((plain, first.clone()));
                s.name = name;
            }
            let id = s.method.id;
            let what = format!("`{here}` (method {}.{})", id.level, id.index);
            if let Some(first) = taken.insert(s.name.to_string(), what) {
                errors.push(format!(
                    "{here}: trait function `{}` repeats {first}",
                    s.name
                ));
            }
        }
    }
}

/// Whether `aes70_ocp1::sample` can draw a value of a type: `end` when
/// nothing follows it, `mid` when something does.
#[derive(Clone, Copy)]
pub(crate) struct Sampleable {
    pub(crate) end: bool,
    pub(crate) mid: bool,
}

const ALWAYS: Sampleable = Sampleable {
    end: true,
    mid: true,
};
const NEVER: Sampleable = Sampleable {
    end: false,
    mid: false,
};

/// Whether `aes70_ocp1::sample` can draw the type `t`,
/// following the type's description as the model emitter builds it: an
/// `OcaAnyValue` (a generic argument a `fill` leaves out) anywhere, an
/// opaque type anywhere but at the end, or an enum with no values cannot be
/// drawn. `env` binds a generic struct's type parameters. Must agree with
/// `sample`; the device crate's Echo tests check that it does.
pub(crate) fn sampleable(
    m: &Model,
    t: &TypeRef,
    env: &[(String, Sampleable)],
    depth: usize,
) -> Sampleable {
    // Types do not nest this deep; the bound only guards against a cycle.
    if depth > 32 {
        return NEVER;
    }
    let all = |parts: &[Sampleable]| {
        let mid = parts.iter().all(|p| p.mid);
        let end = match parts.split_last() {
            Some((last, init)) => last.end && init.iter().all(|p| p.mid),
            None => true,
        };
        Sampleable { end, mid }
    };
    let fields = |def: &crate::ir::TypeDef, env: &[(String, Sampleable)]| -> Sampleable {
        let TypeKind::Struct { fields, .. } = &def.kind else {
            return NEVER;
        };
        let parts: Vec<Sampleable> = fields
            .iter()
            .filter(|f| f.alias_of.is_none())
            .map(|f| sampleable(m, &f.ty, env, depth + 1))
            .collect();
        all(&parts)
    };
    let instance = |def: &crate::ir::TypeDef, args: &[TypeRef]| -> Sampleable {
        let TypeKind::Struct { type_params, .. } = &def.kind else {
            return NEVER;
        };
        // A missing argument is carried as OcaAnyValue.
        let bound: Vec<(String, Sampleable)> = type_params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let b = args
                    .get(i)
                    .map_or(NEVER, |a| sampleable(m, a, env, depth + 1));
                (p.clone(), b)
            })
            .collect();
        fields(def, &bound)
    };
    let find = |n: &str| m.types.iter().find(|d| d.name == n);
    match t {
        TypeRef::Void => ALWAYS,
        TypeRef::Const(_) => NEVER,
        TypeRef::Named(n) => {
            if let Some((_, b)) = env.iter().find(|(p, _)| p == n) {
                return *b;
            }
            // A generic used without arguments (a fill): OcaAnyValue.
            if BUILTIN_GENERICS.contains(&n.as_str()) {
                return NEVER;
            }
            let Some(def) = find(n) else {
                return NEVER;
            };
            match &def.kind {
                TypeKind::Primitive | TypeKind::HandWritten | TypeKind::BitSet { .. } => ALWAYS,
                TypeKind::Alias { target } => sampleable(m, target, &[], depth + 1),
                TypeKind::Enum {
                    items, open_from, ..
                } => {
                    let v = !items.is_empty() || open_from.is_some();
                    Sampleable { end: v, mid: v }
                }
                TypeKind::Struct { type_params, .. } if type_params.is_empty() => fields(def, &[]),
                TypeKind::Struct { .. } => instance(def, &[]),
                TypeKind::Opaque => Sampleable {
                    end: true,
                    mid: false,
                },
            }
        }
        TypeRef::Generic { name, args } => {
            let arg = |i: usize| {
                args.get(i)
                    .map_or(NEVER, |a| sampleable(m, a, env, depth + 1))
            };
            match name.as_str() {
                "OcaBlobFixedLen" => ALWAYS,
                "OcaList" | "OcaList32" | "OcaArray1D" | "OcaList2D" | "OcaArray2D" => {
                    let v = arg(0).mid;
                    Sampleable { end: v, mid: v }
                }
                "OcaMap" | "OcaMultiMap" => {
                    let v = arg(0).mid && arg(1).mid;
                    Sampleable { end: v, mid: v }
                }
                "OcaVariant" => {
                    let (a, b) = (arg(0), arg(1));
                    Sampleable {
                        end: a.end && b.end,
                        mid: a.mid && b.mid,
                    }
                }
                _ => find(name).map_or(NEVER, |def| instance(def, args)),
            }
        }
    }
}

/// `name` as an identifier, or an error naming `site`.
pub(crate) fn ident(name: &str, site: &str, errors: &mut Vec<String>) -> Option<Ident> {
    match syn::parse_str::<Ident>(name) {
        Ok(i) => Some(i),
        Err(_) => {
            errors.push(format!("{site}: {name:?} is not a valid Rust identifier"));
            None
        }
    }
}
