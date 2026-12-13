// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Emit every AES70 data type as Rust source.

use super::{rust_ident, snake, HEADER};
use crate::ir::{EnumItem, Field, IntRepr, Model, TypeDef, TypeKind, BUILTIN_GENERICS};
use crate::typeref::TypeRef;
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::quote;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Primitives emitted as `pub type Name = Target;`.
const PRIMITIVES: [(&str, &str); 14] = [
    ("OcaBoolean", "bool"),
    ("OcaBit", "bool"),
    ("OcaInt8", "i8"),
    ("OcaInt16", "i16"),
    ("OcaInt32", "i32"),
    ("OcaInt64", "i64"),
    ("OcaUint8", "u8"),
    ("OcaUint16", "u16"),
    ("OcaUint32", "u32"),
    ("OcaUint64", "u64"),
    ("OcaFloat32", "f32"),
    ("OcaFloat64", "f64"),
    ("OcaString", "alloc::string::String"),
    ("OcaBlob", "Vec<u8>"),
];

/// Primitives whose wire form differs from every type above: hand-written
/// newtypes in the model crate, named `crate::<Name>` at each use and given
/// no alias. (Generic heads, [`BUILTIN_GENERICS`], are likewise mapped at
/// each use.)
pub(crate) const HAND_WRITTEN: [&str; 2] = ["OcaLongBlob", "OcaBitstring"];

const DEPRECATED_NOTE: &str = "deprecated in AES70-2024";

/// The variant of an open enum that holds a value at or above its base item.
const PROPRIETARY: &str = "Proprietary";

/// Emit every type of `m` as one formatted Rust file. `docs` adds the model's
/// descriptions as doc comments. Every problem found is reported, naming the
/// type and member.
pub fn emit_types(m: &Model, docs: bool) -> Result<String, Vec<String>> {
    let mut e = Emitter::new(m);
    let items: Vec<TokenStream> = m.types.iter().filter_map(|t| e.type_def(t, docs)).collect();
    if !e.errors.is_empty() {
        return Err(e.errors);
    }
    let file = quote! {
        use alloc::vec::Vec;
        #(#items)*
    };
    let file: syn::File = syn::parse2(file).map_err(|err| vec![format!("emitted code: {err}")])?;
    Ok(format!("{HEADER}\n{}", prettyplease::unparse(&file)))
}

pub(crate) struct Emitter<'m> {
    /// Structs with type parameters: name → parameter count.
    type_params: HashMap<&'m str, usize>,
    /// Sites where missing generic arguments are carried as bytes.
    fills: HashSet<&'m str>,
    /// Types written by hand in the model crate.
    handwritten: HashSet<&'m str>,
    /// The path of the model crate as seen from the emitted code: `None`
    /// inside the model crate itself (`crate`, and model types by bare name),
    /// `Some(path)` from another crate (every model type spelled `path::Name`).
    root: Option<TokenStream>,
    pub(crate) errors: Vec<String>,
}

impl<'m> Emitter<'m> {
    pub(crate) fn new(m: &'m Model) -> Self {
        Emitter {
            type_params: m
                .types
                .iter()
                .filter_map(|t| match &t.kind {
                    TypeKind::Struct { type_params, .. } if !type_params.is_empty() => {
                        Some((t.name.as_str(), type_params.len()))
                    }
                    _ => None,
                })
                .collect(),
            fills: m.fills.iter().map(String::as_str).collect(),
            handwritten: m
                .types
                .iter()
                .filter(|t| t.kind == TypeKind::HandWritten)
                .map(|t| t.name.as_str())
                .collect(),
            root: None,
            errors: Vec::new(),
        }
    }

    /// An emitter for code outside the model crate, which reaches the model
    /// types through `root` (`aes70_model`).
    pub(crate) fn with_root(m: &'m Model, root: TokenStream) -> Self {
        Emitter {
            root: Some(root),
            ..Emitter::new(m)
        }
    }

    /// The model crate's path: `crate` inside it, else the root given.
    fn krate(&self) -> TokenStream {
        self.root.clone().unwrap_or_else(|| quote! { crate })
    }

    /// The Rust type of a type reference used at `site`, as tokens.
    pub(crate) fn type_tokens(&mut self, t: &TypeRef, site: &str) -> Option<TokenStream> {
        self.ty(t, &[], site, false)
    }

    /// The Rust spelling of a type reference used at `site`, as written in
    /// the generated data types (`Vec<OcaONo>`).
    pub(crate) fn type_string(&mut self, t: &TypeRef, site: &str) -> Option<String> {
        let ty = self.ty(t, &[], site, false)?;
        let fail = |e: &mut Self, why: String| -> Option<String> {
            e.errors
                .push(format!("{site}: cannot spell the type as Rust: {why}"));
            None
        };
        let file: syn::File = match syn::parse2(quote! { type T = #ty; }) {
            Ok(f) => f,
            Err(err) => return fail(self, err.to_string()),
        };
        let text = prettyplease::unparse(&file);
        let Some(body) = text
            .trim()
            .strip_prefix("type T =")
            .and_then(|b| b.strip_suffix(';'))
        else {
            return fail(self, format!("unexpected formatted form {text:?}"));
        };
        Some(body.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    fn type_def(&mut self, t: &TypeDef, docs: bool) -> Option<TokenStream> {
        if t.kind == TypeKind::HandWritten {
            return None;
        }
        if t.kind == TypeKind::Primitive
            && (BUILTIN_GENERICS.contains(&t.name.as_str())
                || HAND_WRITTEN.contains(&t.name.as_str()))
        {
            return None;
        }
        let name = self.ident(&t.name, &t.name)?;
        let mut attrs = TokenStream::new();
        if docs {
            attrs.extend(doc_attrs(t.doc.as_deref()));
        }
        if t.deprecated {
            attrs.extend(deprecated());
        }
        let body = match &t.kind {
            TypeKind::Primitive => self.primitive(t, &name)?,
            TypeKind::Alias { target } => {
                let target = self.ty(target, &[], &t.name, false)?;
                quote! { pub type #name = #target; }
            }
            TypeKind::Enum {
                repr,
                items,
                open_from,
            } => self.enumeration(t, &name, *repr, items, *open_from)?,
            TypeKind::BitSet { repr, flags } => self.bitset(t, &name, *repr, flags)?,
            TypeKind::Struct {
                type_params,
                fields,
            } => self.structure(t, &name, type_params, fields)?,
            TypeKind::HandWritten => return None,
            TypeKind::Opaque => quote! {
                #[derive(Clone, Debug, PartialEq)]
                pub struct #name(pub Vec<u8>);
            },
        };
        Some(quote! { #attrs #body })
    }

    fn primitive(&mut self, t: &TypeDef, name: &Ident) -> Option<TokenStream> {
        match PRIMITIVES.iter().find(|(n, _)| *n == t.name) {
            Some((_, target)) => {
                let target: TokenStream = target.parse().expect("valid Rust type");
                Some(quote! { pub type #name = #target; })
            }
            None => {
                self.errors
                    .push(format!("{}: unknown primitive type", t.name));
                None
            }
        }
    }

    fn enumeration(
        &mut self,
        t: &TypeDef,
        name: &Ident,
        repr: IntRepr,
        items: &[EnumItem],
        open_from: Option<u32>,
    ) -> Option<TokenStream> {
        if items.is_empty() {
            self.errors.push(format!("{}: enum has no items", t.name));
            return None;
        }
        let entries: Vec<(&str, u32)> = items.iter().map(|i| (i.name.as_str(), i.value)).collect();
        let mut ok = self.check_values(t, repr, &entries);
        // A deprecated item that shares its value with exactly one current
        // item is an old name for it: emitted as a constant, not a variant.
        let current_of = |i: &EnumItem| -> Option<&EnumItem> {
            if !i.deprecated {
                return None;
            }
            let mut current = items.iter().filter(|o| o.value == i.value && !o.deprecated);
            match (current.next(), current.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        // In an open enum, the base item marks where the open values start:
        // emitted as a constant, not a variant. An enum opened by an
        // `open_enum` override has no base item, so no constant.
        let is_base = |i: &EnumItem| open_from == Some(i.value) && i.name.ends_with("Base");
        let base = items.iter().find(|i| is_base(i));
        let variants: Vec<&EnumItem> = items
            .iter()
            .filter(|i| current_of(i).is_none() && !is_base(i))
            .collect();
        let mut seen: BTreeMap<u32, &str> = BTreeMap::new();
        for i in &variants {
            if let Some(first) = seen.insert(i.value, &i.name) {
                ok = false;
                self.errors.push(format!(
                    "{}.{}: value {} repeats {}.{first} (Rust forbids duplicate discriminants)",
                    t.name, i.name, i.value, t.name
                ));
            }
            if open_from.is_some() && rust_ident(&i.name) == PROPRIETARY {
                ok = false;
                self.errors.push(format!(
                    "{}.{}: same Rust name as the {PROPRIETARY} variant of an open enum",
                    t.name, i.name
                ));
            }
        }
        if !ok {
            return None;
        }
        let mut variant_tokens = Vec::new();
        let mut arms = Vec::new();
        let mut values = Vec::new();
        for i in &variants {
            let id = self.ident(&rust_ident(&i.name), &format!("{}.{}", t.name, i.name))?;
            let v = Literal::u32_unsuffixed(i.value);
            let attrs = if i.deprecated {
                deprecated()
            } else {
                TokenStream::new()
            };
            // A discriminant needs a #[repr], which an enum with a data-carrying
            // variant does not get.
            variant_tokens.push(match open_from {
                None => quote! { #attrs #id = #v },
                Some(_) => quote! { #attrs #id },
            });
            arms.push(quote! { #v => Ok(Self::#id), });
            values.push(quote! { Self::#id => #v, });
        }
        let mut consts = Vec::new();
        for i in items {
            if let Some(c) = current_of(i) {
                let id = self.ident(&rust_ident(&i.name), &format!("{}.{}", t.name, i.name))?;
                let cur = self.ident(&rust_ident(&c.name), &format!("{}.{}", t.name, c.name))?;
                let attrs = deprecated();
                consts.push(quote! { #attrs pub const #id: Self = Self::#cur; });
            }
        }
        let repr = repr_ident(repr);
        let proprietary = Ident::new(PROPRIETARY, Span::call_site());
        let (repr_attr, value_body) = match open_from {
            Some(b) => {
                if let Some(base) = base {
                    let id = self.ident(
                        &rust_ident(&base.name),
                        &format!("{}.{}", t.name, base.name),
                    )?;
                    let b = Literal::u32_unsuffixed(b);
                    consts.push(quote! { pub const #id: #repr = #b; });
                }
                let b = Literal::u32_unsuffixed(b);
                variant_tokens.push(quote! { #proprietary(crate::ProprietaryValue<#repr>) });
                arms.push(quote! {
                    v if v >= #b => Ok(Self::#proprietary(crate::ProprietaryValue::new(v))),
                });
                values.push(quote! { Self::#proprietary(v) => v.get(), });
                (TokenStream::new(), quote! { match self { #(#values)* } })
            }
            None => (quote! { #[repr(#repr)] }, quote! { self as #repr }),
        };
        Some(quote! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            #repr_attr
            pub enum #name { #(#variant_tokens,)* }
            impl #name {
                #(#consts)*
                pub const fn value(self) -> #repr { #value_body }
            }
            impl TryFrom<#repr> for #name {
                type Error = crate::UnknownValue;
                fn try_from(v: #repr) -> Result<Self, crate::UnknownValue> {
                    match v {
                        #(#arms)*
                        _ => Err(crate::UnknownValue(u32::from(v))),
                    }
                }
            }
        })
    }

    fn bitset(
        &mut self,
        t: &TypeDef,
        name: &Ident,
        repr: IntRepr,
        flags: &[(String, u32)],
    ) -> Option<TokenStream> {
        let entries: Vec<(&str, u32)> = flags.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let ok = self.check_values(t, repr, &entries);
        let consts: Vec<TokenStream> = flags
            .iter()
            .filter_map(|(n, v)| {
                let i = self.ident(&rust_ident(n), &format!("{}.{n}", t.name))?;
                let v = Literal::u32_unsuffixed(*v);
                Some(quote! { pub const #i: Self = Self(#v); })
            })
            .collect();
        if !ok || consts.len() != flags.len() {
            return None;
        }
        let repr = repr_ident(repr);
        Some(quote! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct #name(pub #repr);
            impl #name {
                #(#consts)*
                pub const fn contains(self, other: Self) -> bool {
                    self.0 & other.0 == other.0
                }
                pub const fn union(self, other: Self) -> Self {
                    Self(self.0 | other.0)
                }
            }
        })
    }

    /// Check that values fit `repr` and that names are distinct as Rust
    /// identifiers.
    fn check_values(&mut self, t: &TypeDef, repr: IntRepr, items: &[(&str, u32)]) -> bool {
        let before = self.errors.len();
        let max = match repr {
            IntRepr::U8 => u32::from(u8::MAX),
            IntRepr::U16 => u32::from(u16::MAX),
        };
        let mut names: BTreeMap<String, &str> = BTreeMap::new();
        for &(n, v) in items {
            if v > max {
                self.errors.push(format!(
                    "{}.{n}: value {v} does not fit {}",
                    t.name,
                    repr_ident(repr)
                ));
            }
            if let Some(first) = names.insert(rust_ident(n), n) {
                self.errors.push(format!(
                    "{}.{n}: same Rust name as {}.{first}",
                    t.name, t.name
                ));
            }
        }
        self.errors.len() == before
    }

    fn structure(
        &mut self,
        t: &TypeDef,
        name: &Ident,
        type_params: &[String],
        fields: &[Field],
    ) -> Option<TokenStream> {
        let before = self.errors.len();
        let params: Vec<Ident> = type_params
            .iter()
            .filter_map(|p| self.ident(&rust_ident(p), &format!("{}<{p}>", t.name)))
            .collect();
        let mut seen: BTreeMap<String, &str> = BTreeMap::new();
        let mut out = Vec::new();
        // A deprecated old name sharing its position with a current field is
        // the same wire field: only the current one is emitted.
        for f in fields.iter().filter(|f| f.alias_of.is_none()) {
            let site = format!("{}.{}", t.name, f.name);
            let fname = snake(&f.name);
            if let Some(first) = seen.insert(fname.clone(), &f.name) {
                self.errors.push(format!(
                    "{site}: same Rust name `{fname}` as {}.{first}",
                    t.name
                ));
                continue;
            }
            let (Some(ident), Some(ty)) = (
                self.ident(&fname, &site),
                self.ty(&f.ty, type_params, &site, false),
            ) else {
                continue;
            };
            let attrs = if f.deprecated {
                deprecated()
            } else {
                TokenStream::new()
            };
            out.push(quote! { #attrs pub #ident: #ty });
        }
        if self.errors.len() != before {
            return None;
        }
        let generics = if params.is_empty() {
            TokenStream::new()
        } else {
            quote! { <#(#params),*> }
        };
        Some(quote! {
            #[derive(Clone, Debug, PartialEq)]
            pub struct #name #generics { #(#out,)* }
        })
    }

    /// The Rust type for a use of `t` at `site`. `params` are the type
    /// parameters in scope; `is_arg` is true for a generic argument.
    fn ty(
        &mut self,
        t: &TypeRef,
        params: &[String],
        site: &str,
        is_arg: bool,
    ) -> Option<TokenStream> {
        match t {
            TypeRef::Void => Some(quote! { () }),
            TypeRef::Const(n) => {
                let what = if is_arg { "type argument" } else { "type" };
                self.errors.push(format!(
                    "{site}: {n} is a number, not a type (a {what} is required)"
                ));
                None
            }
            TypeRef::Named(n) if params.contains(n) => {
                self.ident(&rust_ident(n), site).map(|i| quote! { #i })
            }
            TypeRef::Named(n) if BUILTIN_GENERICS.contains(&n.as_str()) => {
                if self.fills.contains(site) {
                    let k = self.krate();
                    return Some(quote! { #k::OcaAnyValue });
                }
                self.errors.push(format!(
                    "{site}: generic {n} is used without type arguments"
                ));
                None
            }
            TypeRef::Named(n)
                if HAND_WRITTEN.contains(&n.as_str()) || self.handwritten.contains(n.as_str()) =>
            {
                let (k, head) = (self.krate(), Ident::new(n, Span::call_site()));
                Some(quote! { #k::#head })
            }
            TypeRef::Named(n) => self.struct_use(n, &[], params, site),
            TypeRef::Generic { name, args } => self.generic(name, args, params, site),
        }
    }

    fn generic(
        &mut self,
        name: &str,
        args: &[TypeRef],
        params: &[String],
        site: &str,
    ) -> Option<TokenStream> {
        if !BUILTIN_GENERICS.contains(&name) {
            return self.struct_use(name, args, params, site);
        }
        let arity_error = |e: &mut Self| {
            e.errors.push(format!(
                "{site}: {name} cannot take {} argument(s)",
                args.len()
            ));
            None
        };
        match (name, args) {
            ("OcaBlobFixedLen", [TypeRef::Const(n)]) => {
                let n = Literal::usize_unsuffixed(*n as usize);
                Some(quote! { [u8; #n] })
            }
            ("OcaArray1D", [a, TypeRef::Const(n)]) => {
                let a = self.ty(a, params, site, true)?;
                let n = Literal::usize_unsuffixed(*n as usize);
                Some(quote! { [#a; #n] })
            }
            ("OcaList", [a]) => {
                let a = self.ty(a, params, site, true)?;
                Some(quote! { Vec<#a> })
            }
            // Each has its own wire form, so its own hand-written newtype.
            ("OcaList32" | "OcaArray1D" | "OcaList2D" | "OcaArray2D", [a]) => {
                let head = Ident::new(name, Span::call_site());
                let a = self.ty(a, params, site, true)?;
                let k = self.krate();
                Some(quote! { #k::#head<#a> })
            }
            ("OcaMap" | "OcaMultiMap" | "OcaVariant", [a, b]) => {
                let head = Ident::new(name, Span::call_site());
                let (a, b) = (
                    self.ty(a, params, site, true),
                    self.ty(b, params, site, true),
                );
                let (a, b) = (a?, b?);
                let k = self.krate();
                Some(quote! { #k::#head<#a, #b> })
            }
            _ => arity_error(self),
        }
    }

    /// A use of a model type, with any arguments given. A struct that has type
    /// parameters but is used with fewer arguments gets `crate::OcaAnyValue` for each
    /// missing one, at a `fill` site only (`crate::OcaAnyValue`).
    fn struct_use(
        &mut self,
        name: &str,
        args: &[TypeRef],
        params: &[String],
        site: &str,
    ) -> Option<TokenStream> {
        let ident = self.ident(name, site)?;
        let wanted = self.type_params.get(name).copied().unwrap_or(0);
        if args.len() > wanted {
            self.errors.push(format!(
                "{site}: {name} takes {wanted} type argument(s), not {}",
                args.len()
            ));
            return None;
        }
        let ident = match &self.root {
            Some(root) => quote! { #root::#ident },
            None => quote! { #ident },
        };
        if wanted == 0 {
            return Some(ident);
        }
        let mut out = Vec::new();
        for a in args {
            out.push(self.ty(a, params, site, true));
        }
        let mut out: Vec<TokenStream> = out.into_iter().collect::<Option<_>>()?;
        if out.len() < wanted {
            if !self.fills.contains(site) {
                self.errors.push(format!(
                    "{site}: generic {name} is used without type arguments ({wanted} needed, {} given)",
                    out.len()
                ));
                return None;
            }
            let k = self.krate();
            out.resize(wanted, quote! { #k::OcaAnyValue });
        }
        Some(quote! { #ident<#(#out),*> })
    }

    /// `name` as an identifier, or an error naming `site`.
    fn ident(&mut self, name: &str, site: &str) -> Option<Ident> {
        match syn::parse_str::<Ident>(name) {
            Ok(i) => Some(i),
            Err(_) => {
                self.errors
                    .push(format!("{site}: {name:?} is not a valid Rust identifier"));
                None
            }
        }
    }
}

fn repr_ident(repr: IntRepr) -> Ident {
    let s = match repr {
        IntRepr::U8 => "u8",
        IntRepr::U16 => "u16",
    };
    Ident::new(s, Span::call_site())
}

pub(crate) fn deprecated() -> TokenStream {
    quote! { #[deprecated(note = #DEPRECATED_NOTE)] }
}

pub(crate) fn doc_attrs(doc: Option<&str>) -> TokenStream {
    let Some(doc) = doc.map(str::trim).filter(|d| !d.is_empty()) else {
        return TokenStream::new();
    };
    let lines = doc.lines().map(|l| {
        let l = l.trim_end();
        if l.is_empty() {
            String::new()
        } else {
            format!(" {l}")
        }
    });
    quote! { #(#[doc = #lines])* }
}
