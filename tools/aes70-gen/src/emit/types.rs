//! Emit every AES70 data type as Rust source.

use super::{rust_ident, snake, HEADER};
use crate::ir::{EnumItem, Field, IntRepr, Model, TypeDef, TypeKind};
use crate::typeref::TypeRef;
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::quote;
use std::collections::{BTreeMap, HashMap};

/// Primitives emitted as `pub type Name = Target;`.
const PRIMITIVES: [(&str, &str); 16] = [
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
    ("OcaLongBlob", "Vec<u8>"),
    ("OcaBitstring", "Vec<u8>"),
];

/// Generic heads mapped at each use site; they get no alias of their own.
const GENERIC_HEADS: [&str; 9] = [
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

/// Generic heads that stand for raw bytes when used without arguments.
const BARE_AS_BYTES: [&str; 2] = ["OcaVariant", "OcaBlobFixedLen"];

const DEPRECATED_NOTE: &str = "deprecated in AES70-2024";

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
            errors: Vec::new(),
        }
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
        if t.kind == TypeKind::Primitive && GENERIC_HEADS.contains(&t.name.as_str()) {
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
            TypeKind::Enum { repr, items } => self.enumeration(t, &name, *repr, items)?,
            TypeKind::BitSet { repr, flags } => self.bitset(t, &name, *repr, flags)?,
            TypeKind::Struct {
                type_params,
                fields,
            } => self.structure(t, &name, type_params, fields)?,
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
        let variants: Vec<&EnumItem> = items.iter().filter(|i| current_of(i).is_none()).collect();
        let mut seen: BTreeMap<u32, &str> = BTreeMap::new();
        for i in &variants {
            if let Some(first) = seen.insert(i.value, &i.name) {
                ok = false;
                self.errors.push(format!(
                    "{}.{}: value {} repeats {}.{first} (Rust forbids duplicate discriminants)",
                    t.name, i.name, i.value, t.name
                ));
            }
        }
        if !ok {
            return None;
        }
        let mut variant_tokens = Vec::new();
        let mut arms = Vec::new();
        for i in &variants {
            let id = self.ident(&rust_ident(&i.name), &format!("{}.{}", t.name, i.name))?;
            let v = Literal::u32_unsuffixed(i.value);
            let attrs = if i.deprecated {
                deprecated()
            } else {
                TokenStream::new()
            };
            variant_tokens.push(quote! { #attrs #id = #v });
            arms.push(quote! { #v => Ok(Self::#id), });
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
        let consts = if consts.is_empty() {
            TokenStream::new()
        } else {
            quote! { impl #name { #(#consts)* } }
        };
        let repr = repr_ident(repr);
        Some(quote! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            #[repr(#repr)]
            pub enum #name { #(#variant_tokens,)* }
            #consts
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
        for f in fields {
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
            TypeRef::Named(n) if BARE_AS_BYTES.contains(&n.as_str()) => Some(quote! { Vec<u8> }),
            TypeRef::Named(n) if GENERIC_HEADS.contains(&n.as_str()) => {
                self.errors.push(format!(
                    "{site}: generic {n} is used without type arguments"
                ));
                None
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
        if !GENERIC_HEADS.contains(&name) {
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
            ("OcaList" | "OcaList32" | "OcaArray1D", [a]) => {
                let a = self.ty(a, params, site, true)?;
                Some(quote! { Vec<#a> })
            }
            ("OcaList2D" | "OcaArray2D", [a]) => {
                let a = self.ty(a, params, site, true)?;
                Some(quote! { Vec<Vec<#a>> })
            }
            ("OcaMap" | "OcaMultiMap" | "OcaVariant", [a, b]) => {
                let head = Ident::new(name, Span::call_site());
                let (a, b) = (
                    self.ty(a, params, site, true),
                    self.ty(b, params, site, true),
                );
                let (a, b) = (a?, b?);
                Some(quote! { crate::#head<#a, #b> })
            }
            _ => arity_error(self),
        }
    }

    /// A use of a model type, with any arguments given. A struct that has type
    /// parameters but is used with fewer arguments gets `Vec<u8>` for each
    /// missing one.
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
        if wanted == 0 {
            return Some(quote! { #ident });
        }
        let mut out = Vec::new();
        for a in args {
            out.push(self.ty(a, params, site, true));
        }
        let mut out: Vec<TokenStream> = out.into_iter().collect::<Option<_>>()?;
        // provisional: value type is known only at run time
        out.resize(wanted, quote! { Vec<u8> });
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
