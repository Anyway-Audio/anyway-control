// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Emit the static description of every type: what a codec needs to walk a
//! value of it (`TypeDesc` and friends in the model crate).

use super::HEADER;
use crate::ir::{ClassDef, Model, TypeDef, TypeKind, BUILTIN_GENERICS};
use crate::typeref::TypeRef;
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::quote;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Primitives and their descriptions.
const PRIMITIVES: [(&str, &str); 16] = [
    ("OcaBoolean", "Bool"),
    ("OcaBit", "Bool"),
    ("OcaInt8", "I8"),
    ("OcaInt16", "I16"),
    ("OcaInt32", "I32"),
    ("OcaInt64", "I64"),
    ("OcaUint8", "U8"),
    ("OcaUint16", "U16"),
    ("OcaUint32", "U32"),
    ("OcaUint64", "U64"),
    ("OcaFloat32", "F32"),
    ("OcaFloat64", "F64"),
    ("OcaString", "String"),
    ("OcaBlob", "Blob"),
    ("OcaLongBlob", "LongBlob"),
    ("OcaBitstring", "Bitstring"),
];

/// Types written by hand in the model crate (`handwritten` overrides) and
/// their descriptions.
const HAND_WRITTEN_DESCS: [(&str, &str); 1] = [("OcaClassID", "ClassId")];

/// The model name a missing generic argument is given in a struct
/// description's name (it is carried as `TypeDesc::AnyValue`).
const ANY_VALUE: &str = "OcaAnyValue";

/// The static describing `void`.
const VOID: &str = "VOID";

/// Emit the description of every type of `m` as one formatted Rust file: one
/// static per enum, per non-generic struct and per argument list a generic
/// struct is used with (by a type or a class member), and the table `TYPES`
/// of every non-generic named type, sorted by name. Every problem found is
/// reported, naming the site.
pub fn emit_desc(m: &Model) -> Result<String, Vec<String>> {
    let mut d = Describer::new(m, TokenStream::new());
    let mut entries = Vec::new();
    let mut names: Vec<&TypeDef> = m.types.iter().filter(|t| listed(t)).collect();
    names.sort_by(|a, b| a.name.cmp(&b.name));
    for t in names {
        if let Some(desc) = d.desc(&TypeRef::Named(t.name.clone()), &t.name) {
            let name = &t.name;
            entries.push(quote! { (#name, #desc) });
        }
    }
    for c in &m.classes {
        for (t, site) in members(c) {
            d.desc(t, &site);
        }
    }
    let statics = d.statics();
    if !d.errors.is_empty() {
        return Err(d.errors);
    }
    let mut used = vec![Ident::new("TypeDesc", Span::call_site())];
    for (kind, wanted) in [
        ("EnumDesc", d.done.keys().any(|k| k.starts_with("E_"))),
        (
            "FieldDesc",
            d.done
                .keys()
                .any(|k| k.starts_with("S_") || k.starts_with("G_")),
        ),
        ("StructDesc", d.done.keys().any(|k| !k.starts_with("E_"))),
    ] {
        if wanted {
            used.push(Ident::new(kind, Span::call_site()));
        }
    }
    let count = Literal::usize_unsuffixed(entries.len());
    let file = quote! {
        use crate::{#(#used),*};
        #(#statics)*
        /// Every named, non-generic model type and its description, sorted by name.
        pub static TYPES: &[(&str, TypeDesc)] = &[#(#entries),*];
        /// The number of entries in [`TYPES`].
        pub const TYPE_COUNT: usize = #count;
    };
    let file: syn::File = syn::parse2(file).map_err(|err| vec![format!("emitted code: {err}")])?;
    Ok(format!("{HEADER}\n{}", prettyplease::unparse(&file)))
}

/// True for a type that `TYPES` lists: every type the model crate exposes by
/// name (hand-written ones included), except generic ones.
pub(crate) fn listed(t: &TypeDef) -> bool {
    match &t.kind {
        TypeKind::Primitive => !BUILTIN_GENERICS.contains(&t.name.as_str()),
        TypeKind::Struct { type_params, .. } => type_params.is_empty(),
        _ => true,
    }
}

/// Every type a class member uses, with its site as the emitters name it.
fn members(c: &ClassDef) -> Vec<(&TypeRef, String)> {
    let mut out = Vec::new();
    for p in &c.properties {
        out.push((&p.ty, format!("{}.{}", c.name, p.name)));
    }
    for md in &c.methods {
        for p in md.inputs.iter().chain(&md.outputs) {
            out.push((&p.ty, format!("{}.{}({})", c.name, md.name, p.name)));
        }
    }
    for ev in &c.events {
        out.push((&ev.data, format!("{}.{}", c.name, ev.name)));
    }
    out
}

/// A type argument bound to a type parameter: its description and its name
/// as the model writes it.
#[derive(Clone)]
struct Bound {
    desc: TokenStream,
    name: String,
}

/// A static to emit.
enum Wanted<'m> {
    /// The description of `void` (no data): a struct without fields.
    Void,
    Enum(&'m TypeDef),
    /// A struct, with its type arguments when it is generic.
    Struct {
        name: String,
        def: &'m TypeDef,
        args: Vec<Bound>,
    },
}

/// Turns type references into `TypeDesc` expressions, collecting the statics
/// they refer to.
pub(crate) struct Describer<'m> {
    types: HashMap<&'m str, &'m TypeDef>,
    /// Sites where missing generic arguments are carried as bytes.
    fills: HashSet<&'m str>,
    /// Put before the name of each static referred to.
    path: TokenStream,
    /// Every static referred to: identifier → the name it describes.
    seen: BTreeMap<String, String>,
    queue: Vec<(String, Wanted<'m>)>,
    /// Statics built so far, by identifier.
    done: BTreeMap<String, TokenStream>,
    pub(crate) errors: Vec<String>,
}

impl<'m> Describer<'m> {
    /// A describer whose references to statics start with `path` (empty in
    /// the file that holds them).
    pub(crate) fn new(m: &'m Model, path: TokenStream) -> Self {
        Describer {
            types: m.types.iter().map(|t| (t.name.as_str(), t)).collect(),
            fills: m.fills.iter().map(String::as_str).collect(),
            path,
            seen: BTreeMap::new(),
            queue: Vec::new(),
            done: BTreeMap::new(),
            errors: Vec::new(),
        }
    }

    /// The `TypeDesc` expression for a use of `t` at `site`.
    pub(crate) fn desc(&mut self, t: &TypeRef, site: &str) -> Option<TokenStream> {
        self.resolve(t, &[], site).map(|b| b.desc)
    }

    /// Build every static referred to so far, sorted by identifier.
    fn statics(&mut self) -> Vec<TokenStream> {
        while let Some((ident, wanted)) = self.queue.pop() {
            if let Some(tokens) = self.build(&ident, wanted) {
                self.done.insert(ident, tokens);
            }
        }
        self.done.values().cloned().collect()
    }

    fn build(&mut self, ident: &str, wanted: Wanted<'m>) -> Option<TokenStream> {
        let id = Ident::new(ident, Span::call_site());
        match wanted {
            Wanted::Void => Some(quote! {
                pub(crate) static #id: StructDesc = StructDesc { name: "void", fields: &[] };
            }),
            Wanted::Enum(t) => {
                let TypeKind::Enum {
                    repr,
                    items,
                    open_from,
                } = &t.kind
                else {
                    unreachable!("only enums are queued as enums")
                };
                let name = &t.name;
                let wide = *repr == crate::ir::IntRepr::U16;
                let items = items.iter().map(|i| {
                    let (n, v) = (&i.name, Literal::u32_unsuffixed(i.value));
                    quote! { (#n, #v) }
                });
                let open = match open_from {
                    Some(v) => {
                        let v = Literal::u32_unsuffixed(*v);
                        quote! { Some(#v) }
                    }
                    None => quote! { None },
                };
                Some(quote! {
                    pub(crate) static #id: EnumDesc = EnumDesc {
                        name: #name, wide: #wide, items: &[#(#items),*], open_from: #open,
                    };
                })
            }
            Wanted::Struct { name, def, args } => {
                let TypeKind::Struct {
                    type_params,
                    fields,
                } = &def.kind
                else {
                    unreachable!("only structs are queued as structs")
                };
                let env: Vec<(String, Bound)> = type_params.iter().cloned().zip(args).collect();
                let mut out = Vec::new();
                let mut ok = true;
                // An old name sharing its position with a current field is the
                // same wire field: only the current one is described.
                for f in fields.iter().filter(|f| f.alias_of.is_none()) {
                    let site = format!("{}.{}", def.name, f.name);
                    match self.resolve(&f.ty, &env, &site) {
                        Some(b) => {
                            let (fname, ty) = (&f.name, b.desc);
                            out.push(quote! { FieldDesc { name: #fname, ty: #ty } });
                        }
                        None => ok = false,
                    }
                }
                ok.then(|| {
                    quote! {
                        pub(crate) static #id: StructDesc = StructDesc {
                            name: #name, fields: &[#(#out),*],
                        };
                    }
                })
            }
        }
    }

    fn leaf(&self, variant: &str, name: &str) -> Bound {
        let v = Ident::new(variant, Span::call_site());
        Bound {
            desc: quote! { TypeDesc::#v },
            name: name.to_string(),
        }
    }

    fn any_value(&self) -> Bound {
        self.leaf("AnyValue", ANY_VALUE)
    }

    /// A reference to the static `ident`, describing `name`; queued for
    /// building on first sight. Two names may not share an identifier.
    fn refer(
        &mut self,
        ident: String,
        name: &str,
        wanted: impl FnOnce() -> Wanted<'m>,
        site: &str,
    ) -> Option<TokenStream> {
        match self.seen.get(&ident) {
            Some(first) if first != name => {
                self.errors.push(format!(
                    "{site}: the descriptions of {name} and {first} would share the static name {ident}"
                ));
                return None;
            }
            Some(_) => {}
            None => {
                self.seen.insert(ident.clone(), name.to_string());
                self.queue.push((ident.clone(), wanted()));
            }
        }
        let path = &self.path;
        let id = Ident::new(&ident, Span::call_site());
        Some(quote! { #path #id })
    }

    fn resolve(&mut self, t: &TypeRef, env: &[(String, Bound)], site: &str) -> Option<Bound> {
        match t {
            // No data: described as a struct without fields (zero bytes).
            TypeRef::Void => {
                let r = self.refer(VOID.to_string(), "void", || Wanted::Void, site)?;
                Some(Bound {
                    desc: quote! { TypeDesc::Struct(&#r) },
                    name: "void".to_string(),
                })
            }
            TypeRef::Const(n) => {
                self.errors
                    .push(format!("{site}: {n} is a number, not a type"));
                None
            }
            TypeRef::Named(n) => {
                if let Some((_, b)) = env.iter().find(|(p, _)| p == n) {
                    return Some(b.clone());
                }
                self.named(n, env, site)
            }
            TypeRef::Generic { name, args } => self.generic(name, args, env, site),
        }
    }

    fn named(&mut self, n: &str, env: &[(String, Bound)], site: &str) -> Option<Bound> {
        if BUILTIN_GENERICS.contains(&n) {
            if self.fills.contains(site) {
                return Some(self.any_value());
            }
            self.errors.push(format!(
                "{site}: generic {n} is used without type arguments"
            ));
            return None;
        }
        let Some(&t) = self.types.get(n) else {
            self.errors
                .push(format!("{site}: {n} names no type in the model"));
            return None;
        };
        let table =
            |tbl: &[(&str, &'static str)]| tbl.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
        match &t.kind {
            TypeKind::Primitive => match table(&PRIMITIVES) {
                Some(v) => Some(self.leaf(v, n)),
                None => {
                    self.errors
                        .push(format!("{site}: primitive {n} has no description"));
                    None
                }
            },
            TypeKind::HandWritten => match table(&HAND_WRITTEN_DESCS) {
                Some(v) => Some(self.leaf(v, n)),
                None => {
                    self.errors
                        .push(format!("{site}: hand-written {n} has no description"));
                    None
                }
            },
            TypeKind::Alias { target } => {
                let b = self.resolve(target, &[], n)?;
                Some(Bound {
                    desc: b.desc,
                    name: n.to_string(),
                })
            }
            TypeKind::Enum { .. } => {
                let r = self.refer(format!("E_{n}"), n, || Wanted::Enum(t), site)?;
                Some(Bound {
                    desc: quote! { TypeDesc::Enum(&#r) },
                    name: n.to_string(),
                })
            }
            TypeKind::BitSet { .. } => Some(self.leaf("BitSet", n)),
            TypeKind::Struct { type_params, .. } if type_params.is_empty() => {
                let r = self.refer(
                    format!("S_{n}"),
                    n,
                    || Wanted::Struct {
                        name: n.to_string(),
                        def: t,
                        args: Vec::new(),
                    },
                    site,
                )?;
                Some(Bound {
                    desc: quote! { TypeDesc::Struct(&#r) },
                    name: n.to_string(),
                })
            }
            TypeKind::Struct { .. } => self.instance(t, &[], env, site),
            TypeKind::Opaque => Some(Bound {
                desc: quote! { TypeDesc::Opaque(#n) },
                name: n.to_string(),
            }),
        }
    }

    fn generic(
        &mut self,
        name: &str,
        args: &[TypeRef],
        env: &[(String, Bound)],
        site: &str,
    ) -> Option<Bound> {
        let rendered = |args: &[&Bound]| {
            let a: Vec<&str> = args.iter().map(|b| b.name.as_str()).collect();
            format!("{name}<{}>", a.join(","))
        };
        if !BUILTIN_GENERICS.contains(&name) {
            let Some(&t) = self.types.get(name) else {
                self.errors
                    .push(format!("{site}: {name} names no type in the model"));
                return None;
            };
            return self.instance(t, args, env, site);
        }
        let head = |v: &str| Ident::new(v, Span::call_site());
        match (name, args) {
            ("OcaBlobFixedLen", [TypeRef::Const(n)]) => {
                let len = Literal::u32_unsuffixed(*n);
                Some(Bound {
                    desc: quote! { TypeDesc::Array(&TypeDesc::U8, #len) },
                    name: format!("{name}<{n}>"),
                })
            }
            ("OcaArray1D", [a, TypeRef::Const(n)]) => {
                let a = self.resolve(a, env, site)?;
                let len = Literal::u32_unsuffixed(*n);
                let inner = &a.desc;
                Some(Bound {
                    desc: quote! { TypeDesc::Array(&#inner, #len) },
                    name: format!("{name}<{},{n}>", a.name),
                })
            }
            ("OcaList" | "OcaList32" | "OcaArray1D" | "OcaList2D" | "OcaArray2D", [a]) => {
                let v = head(match name {
                    "OcaList" => "List",
                    "OcaList32" => "List32",
                    "OcaArray1D" => "Array1D",
                    "OcaList2D" => "List2D",
                    _ => "Array2D",
                });
                let a = self.resolve(a, env, site)?;
                let inner = &a.desc;
                Some(Bound {
                    desc: quote! { TypeDesc::#v(&#inner) },
                    name: rendered(&[&a]),
                })
            }
            ("OcaMap" | "OcaMultiMap" | "OcaVariant", [a, b]) => {
                let v = head(&name["Oca".len()..]);
                let (a, b) = (self.resolve(a, env, site), self.resolve(b, env, site));
                let (a, b) = (a?, b?);
                let (x, y) = (&a.desc, &b.desc);
                Some(Bound {
                    desc: quote! { TypeDesc::#v(&#x, &#y) },
                    name: rendered(&[&a, &b]),
                })
            }
            _ => {
                self.errors.push(format!(
                    "{site}: {name} cannot take {} argument(s)",
                    args.len()
                ));
                None
            }
        }
    }

    /// A use of the generic struct `t` with `args`; at a `fill` site, each
    /// missing argument is carried as `AnyValue`.
    fn instance(
        &mut self,
        t: &'m TypeDef,
        args: &[TypeRef],
        env: &[(String, Bound)],
        site: &str,
    ) -> Option<Bound> {
        let wanted = match &t.kind {
            TypeKind::Struct { type_params, .. } => type_params.len(),
            _ => 0,
        };
        if wanted == 0 || args.len() > wanted {
            self.errors.push(format!(
                "{site}: {} takes {wanted} type argument(s), not {}",
                t.name,
                args.len()
            ));
            return None;
        }
        let mut bound = Vec::new();
        for a in args {
            bound.push(self.resolve(a, env, site));
        }
        let mut bound: Vec<Bound> = bound.into_iter().collect::<Option<_>>()?;
        if bound.len() < wanted {
            if !self.fills.contains(site) {
                self.errors.push(format!(
                    "{site}: generic {} is used without type arguments ({wanted} needed, {} given)",
                    t.name,
                    bound.len()
                ));
                return None;
            }
            bound.resize(wanted, self.any_value());
        }
        let names: Vec<&str> = bound.iter().map(|b| b.name.as_str()).collect();
        let name = format!("{}<{}>", t.name, names.join(","));
        let ident: String = format!("G_{name}")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let r = self.refer(
            ident,
            &name,
            || Wanted::Struct {
                name: name.clone(),
                def: t,
                args: bound,
            },
            site,
        )?;
        Some(Bound {
            desc: quote! { TypeDesc::Struct(&#r) },
            name,
        })
    }
}
