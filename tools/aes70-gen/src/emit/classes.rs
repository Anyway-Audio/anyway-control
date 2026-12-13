// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Emit one static ID table per AES70 class, the registry and its lookup.

use super::desc::Describer;
use super::types::{deprecated, doc_attrs, Emitter};
use super::{snake, HEADER};
use crate::ir::{ClassDef, ElementId, Getter, Model, Param, Setter};
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::quote;
use std::collections::BTreeMap;

/// Emit the tables of every class of `m` as one formatted Rust file. `docs`
/// adds the class descriptions as doc comments. Every problem found is
/// reported, naming the class and member.
pub fn emit_classes(m: &Model, docs: bool) -> Result<String, Vec<String>> {
    let mut e = Emitter::new(m);
    let mut d = Describer::new(m, quote! { super::desc:: });
    let mut errors = Vec::new();
    check_names(m, &mut errors);
    let mut items = Vec::new();
    for c in &m.classes {
        if let Some(item) = class(&mut e, &mut d, m, c, docs, &mut errors) {
            items.push(item);
        }
    }
    errors.append(&mut e.errors);
    errors.append(&mut d.errors);
    let mut order: Vec<&ClassDef> = m.classes.iter().collect();
    order.sort_by(|a, b| a.class_id.cmp(&b.class_id));
    for w in order.windows(2) {
        if w[0].class_id == w[1].class_id {
            errors.push(format!(
                "{}: same class ID {:?} as {}",
                w[1].name, w[1].class_id, w[0].name
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let numbers = object_numbers(m, docs);
    let registry: Vec<Ident> = order.iter().map(|c| static_ident(&c.name)).collect();
    let file = quote! {
        use crate::{ClassInfo, EventInfo, EventId, Getter, MethodId, MethodInfo, ParamInfo, PropertyId, PropertyInfo, Setter, TypeDesc};
        #(#items)*
        #numbers
        /// Every class, sorted by class ID.
        pub static CLASSES: &[&ClassInfo] = &[#(&#registry),*];
        /// The class with this class ID, if the model has one.
        pub fn class_by_id(id: &[u16]) -> Option<&'static ClassInfo> {
            CLASSES
                .binary_search_by(|c| c.class_id.cmp(id))
                .ok()
                .map(|i| CLASSES[i])
        }
    };
    let file: syn::File = syn::parse2(file).map_err(|err| vec![format!("emitted code: {err}")])?;
    Ok(format!("{HEADER}\n{}", prettyplease::unparse(&file)))
}

/// The `object_numbers` module: one constant per fixed object number.
fn object_numbers(m: &Model, docs: bool) -> TokenStream {
    let items = m.object_numbers.iter().map(|n| {
        let doc = if docs {
            doc_attrs(n.doc.as_deref())
        } else {
            TokenStream::new()
        };
        let dep = if n.deprecated {
            deprecated()
        } else {
            TokenStream::new()
        };
        let name = static_ident(&n.name);
        let value = Literal::u32_unsuffixed(n.value);
        quote! { #doc #dep pub const #name: u32 = #value; }
    });
    quote! {
        /// The fixed object numbers of the standard managers.
        pub mod object_numbers {
            #(#items)*
        }
    }
}

pub(crate) fn screaming(name: &str) -> String {
    snake(name).to_ascii_uppercase()
}

fn static_ident(name: &str) -> Ident {
    Ident::new(&screaming(name), Span::call_site())
}

/// Two classes may not share a static or module name.
fn check_names(m: &Model, errors: &mut Vec<String>) {
    let mut statics: BTreeMap<String, &str> = BTreeMap::new();
    let mut modules: BTreeMap<String, &str> = BTreeMap::new();
    for c in &m.classes {
        if let Some(first) = statics.insert(screaming(&c.name), &c.name) {
            errors.push(format!(
                "{}: same static name {} as {first}",
                c.name,
                screaming(&c.name)
            ));
        }
        if let Some(first) = modules.insert(snake(&c.name), &c.name) {
            errors.push(format!(
                "{}: same module name {} as {first}",
                c.name,
                snake(&c.name)
            ));
        }
    }
}

pub(crate) fn id_tokens(id: ElementId, kind: &str) -> TokenStream {
    let (level, index) = (
        Literal::u16_unsuffixed(id.level),
        Literal::u16_unsuffixed(id.index),
    );
    let kind = Ident::new(kind, Span::call_site());
    quote! { #kind { level: #level, index: #index } }
}

fn class(
    e: &mut Emitter,
    d: &mut Describer,
    m: &Model,
    c: &ClassDef,
    docs: bool,
    errors: &mut Vec<String>,
) -> Option<TokenStream> {
    let before = (errors.len(), e.errors.len(), d.errors.len());
    let parent = match &c.parent {
        None => quote! { None },
        Some(p) if m.classes.iter().any(|o| &o.name == p) => {
            let p = static_ident(p);
            quote! { Some(&#p) }
        }
        Some(p) => {
            errors.push(format!("{}: parent class {p} is not in the model", c.name));
            quote! { None }
        }
    };
    let mut consts: Vec<TokenStream> = Vec::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    let mut constant = |errors: &mut Vec<String>,
                        const_name: String,
                        member: String,
                        id: ElementId,
                        kind: &str,
                        dep: bool| {
        if let Some(first) = names.insert(const_name.clone(), member.clone()) {
            errors.push(format!(
                "{}.{member}: same constant name {const_name} as {}.{first}",
                c.name, c.name
            ));
            return;
        }
        let Ok(ident) = syn::parse_str::<Ident>(&const_name) else {
            errors.push(format!(
                "{}.{member}: {const_name:?} is not a valid Rust identifier",
                c.name
            ));
            return;
        };
        let attrs = if dep {
            deprecated()
        } else {
            TokenStream::new()
        };
        let id = id_tokens(id, kind);
        let kind = Ident::new(kind, Span::call_site());
        consts.push(quote! { #attrs pub const #ident: #kind = #id; });
    };

    let mut props = Vec::new();
    for p in &c.properties {
        let site = format!("{}.{}", c.name, p.name);
        constant(
            errors,
            format!("PROP_{}", screaming(&p.name)),
            p.name.clone(),
            p.id,
            "PropertyId",
            p.deprecated,
        );
        let Some(ty) = e.type_string(&p.ty, &site) else {
            continue;
        };
        let Some(desc) = d.desc(&p.ty, &site) else {
            continue;
        };
        let (name, id) = (&p.name, id_tokens(p.id, "PropertyId"));
        let (dep, alias) = (p.deprecated, alias(&p.alias_of));
        let (getter, setter) = (getter(p.getter), setter(p.setter));
        props.push(quote! {
            PropertyInfo {
                name: #name, id: #id, type_name: #ty, ty: #desc, deprecated: #dep, alias_of: #alias,
                getter: #getter, setter: #setter,
            }
        });
    }
    let mut methods = Vec::new();
    for md in &c.methods {
        let site = format!("{}.{}", c.name, md.name);
        constant(
            errors,
            screaming(&md.name),
            md.name.clone(),
            md.id,
            "MethodId",
            md.deprecated,
        );
        let inputs = params(e, d, &md.inputs, &site);
        let outputs = params(e, d, &md.outputs, &site);
        let (Some(inputs), Some(outputs)) = (inputs, outputs) else {
            continue;
        };
        let (name, id) = (&md.name, id_tokens(md.id, "MethodId"));
        let (dep, alias) = (md.deprecated, alias(&md.alias_of));
        methods.push(quote! {
            MethodInfo {
                name: #name, id: #id, inputs: &[#(#inputs),*], outputs: &[#(#outputs),*],
                deprecated: #dep, alias_of: #alias,
            }
        });
    }
    let mut events = Vec::new();
    for ev in &c.events {
        let site = format!("{}.{}", c.name, ev.name);
        constant(
            errors,
            format!("EVENT_{}", screaming(&ev.name)),
            ev.name.clone(),
            ev.id,
            "EventId",
            ev.deprecated,
        );
        let Some(ty) = e.type_string(&ev.data, &site) else {
            continue;
        };
        let Some(desc) = d.desc(&ev.data, &site) else {
            continue;
        };
        let (name, id) = (&ev.name, id_tokens(ev.id, "EventId"));
        let (dep, alias) = (ev.deprecated, alias(&ev.alias_of));
        events.push(quote! {
            EventInfo {
                name: #name, id: #id, data_type_name: #ty, data: #desc, deprecated: #dep, alias_of: #alias,
            }
        });
    }
    if (errors.len(), e.errors.len(), d.errors.len()) != before {
        return None;
    }

    let mut kinds = Vec::new();
    if !c.properties.is_empty() {
        kinds.push(Ident::new("PropertyId", Span::call_site()));
    }
    if !c.methods.is_empty() {
        kinds.push(Ident::new("MethodId", Span::call_site()));
    }
    if !c.events.is_empty() {
        kinds.push(Ident::new("EventId", Span::call_site()));
    }
    let import = if consts.is_empty() {
        TokenStream::new()
    } else {
        quote! { use crate::{#(#kinds),*}; }
    };
    let id = static_ident(&c.name);
    let module = Ident::new(&snake(&c.name), Span::call_site());
    let name = &c.name;
    let class_id: Vec<Literal> = c
        .class_id
        .iter()
        .map(|&n| Literal::u16_unsuffixed(n))
        .collect();
    let version = Literal::u16_unsuffixed(c.version);
    let (is_abstract, dep) = (c.is_abstract, c.deprecated);
    let doc = if docs {
        doc_attrs(c.doc.as_deref())
    } else {
        TokenStream::new()
    };
    let mark = if c.deprecated {
        deprecated()
    } else {
        TokenStream::new()
    };
    Some(quote! {
        #doc
        #mark
        pub static #id: ClassInfo = ClassInfo {
            name: #name,
            class_id: &[#(#class_id),*],
            version: #version,
            parent: #parent,
            is_abstract: #is_abstract,
            deprecated: #dep,
            properties: &[#(#props),*],
            methods: &[#(#methods),*],
            events: &[#(#events),*],
        };
        #mark
        pub mod #module {
            #import
            #(#consts)*
        }
    })
}

fn alias(a: &Option<String>) -> TokenStream {
    match a {
        Some(n) => quote! { Some(#n) },
        None => quote! { None },
    }
}

fn getter(g: Option<Getter>) -> TokenStream {
    let Some(g) = g else {
        return quote! { None };
    };
    let index = |i: Option<u8>| match i {
        Some(i) => {
            let i = Literal::u8_unsuffixed(i);
            quote! { Some(#i) }
        }
        None => quote! { None },
    };
    let method = id_tokens(g.method, "MethodId");
    let value = Literal::u8_unsuffixed(g.value);
    let (min, max) = (index(g.min), index(g.max));
    quote! { Some(Getter { method: #method, value: #value, min: #min, max: #max }) }
}

fn setter(s: Option<Setter>) -> TokenStream {
    match s {
        Some(s) => {
            let method = id_tokens(s.method, "MethodId");
            quote! { Some(Setter { method: #method }) }
        }
        None => quote! { None },
    }
}

fn params(
    e: &mut Emitter,
    d: &mut Describer,
    ps: &[Param],
    site: &str,
) -> Option<Vec<TokenStream>> {
    let mut out = Vec::new();
    let mut ok = true;
    for p in ps {
        let site = format!("{site}({})", p.name);
        let Some(ty) = e.type_string(&p.ty, &site) else {
            ok = false;
            continue;
        };
        match d.desc(&p.ty, &site) {
            Some(desc) => {
                let name = &p.name;
                out.push(quote! { ParamInfo { name: #name, type_name: #ty, ty: #desc } });
            }
            None => ok = false,
        }
    }
    ok.then_some(out)
}
