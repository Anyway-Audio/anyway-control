//! Emit the device side of every class (written into the `aes70-device`
//! crate): one trait per class, holding one function per method, for a device
//! author to implement.

use super::types::{deprecated, doc_attrs, Emitter};
use super::{snake, HEADER};
use crate::ir::{ClassDef, MethodDef, Model, TypeKind};
use crate::typeref::TypeRef;
use proc_macro2::{Ident, TokenStream};
use quote::quote;
use std::collections::{BTreeMap, BTreeSet};

/// Parameter names every trait function keeps for itself: the call context,
/// and the count and bytes of a trailing opaque input. A model parameter
/// whose Rust name is one of these, or repeats an earlier one, gets `_`
/// appended until it is unique.
const RESERVED: [&str; 3] = ["cx", "rest_count", "rest"];

/// Emit the class traits of every class of `m` as one formatted Rust file.
/// `docs` adds the class descriptions as doc comments. Every problem found
/// is reported, naming the class and member.
pub fn emit_device(m: &Model, docs: bool) -> Result<String, Vec<String>> {
    let mut e = Emitter::with_root(m, quote! { aes70_model });
    let mut errors = Vec::new();
    let mut sigs: BTreeMap<&str, Vec<Signature>> = BTreeMap::new();
    for c in &m.classes {
        sigs.insert(&c.name, signatures(&mut e, m, c, &mut errors));
    }
    name_functions(m, &mut sigs, &mut errors);
    let traits: Vec<TokenStream> = m
        .classes
        .iter()
        .filter_map(|c| class_trait(m, c, &sigs[c.name.as_str()], docs, &mut errors))
        .collect();
    errors.append(&mut e.errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let file = quote! {
        use crate::Context;
        use alloc::vec::Vec;
        #(#traits)*
    };
    let file: syn::File = syn::parse2(file).map_err(|err| vec![format!("emitted code: {err}")])?;
    Ok(format!("{HEADER}\n{}", prettyplease::unparse(&file)))
}

/// The trait function of one method: its name, and its parameters and
/// result as Rust types.
struct Signature<'m> {
    method: &'m MethodDef,
    name: Ident,
    /// The inputs passed as typed values, in model order: Rust name and type.
    inputs: Vec<(Ident, TokenStream)>,
    /// The model name of the last input when it is opaque: it is passed as
    /// `rest_count` and `rest` instead.
    rest: Option<&'m str>,
    /// The outputs' Rust types, in model order.
    outputs: Vec<TokenStream>,
    /// Set when an ancestor's function already has the plain name: that
    /// name and the ancestor's method (`OcaRoot.GetLockState`, method 1.7).
    renamed: Option<(String, String)>,
}

/// The signatures of a class's own methods, without old names (`alias_of`).
fn signatures<'m>(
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
fn is_opaque(m: &Model, t: &TypeRef) -> bool {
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
fn chain<'m>(m: &'m Model, c: &'m ClassDef) -> Vec<&'m ClassDef> {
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
fn name_functions(m: &Model, sigs: &mut BTreeMap<&str, Vec<Signature>>, errors: &mut Vec<String>) {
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

fn class_trait(
    m: &Model,
    c: &ClassDef,
    sigs: &[Signature],
    docs: bool,
    errors: &mut Vec<String>,
) -> Option<TokenStream> {
    let name = ident(&c.name, &c.name, errors)?;
    let supertrait = match &c.parent {
        None => TokenStream::new(),
        Some(p) if m.classes.iter().any(|o| &o.name == p) => {
            let p = ident(p, &c.name, errors)?;
            quote! { : #p }
        }
        Some(p) => {
            errors.push(format!("{}: parent class {p} is not in the model", c.name));
            return None;
        }
    };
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
    let fns = sigs.iter().map(function);
    Some(quote! {
        #doc
        #mark
        pub trait #name #supertrait {
            #(#fns)*
        }
    })
}

fn function(s: &Signature) -> TokenStream {
    let md = s.method;
    let mut doc = vec![format!(
        " Method {}.{} (`{}`).",
        md.id.level, md.id.index, md.name
    )];
    if let Some((plain, first)) = &s.renamed {
        doc.push(String::new());
        doc.push(format!(" Not `{plain}`: that is {first}, inherited."));
    }
    let rest = match s.rest {
        Some(last) => {
            doc.push(String::new());
            doc.push(format!(
                " The last input, `{last}`, has no fixed layout: `rest_count` is the"
            ));
            doc.push(" number of parameters from it on and `rest` their bytes.".to_string());
            quote! { rest_count: u8, rest: &[u8], }
        }
        None => TokenStream::new(),
    };
    let mark = if md.deprecated {
        deprecated()
    } else {
        TokenStream::new()
    };
    let (name, outputs) = (&s.name, &s.outputs);
    let (in_names, in_types): (Vec<&Ident>, Vec<&TokenStream>) =
        s.inputs.iter().map(|(n, t)| (n, t)).unzip();
    let result = match outputs.as_slice() {
        [one] => quote! { #one },
        _ => quote! { (#(#outputs),*) },
    };
    quote! {
        #(#[doc = #doc])*
        #mark
        fn #name(&mut self, cx: &mut Context<'_>, #(#in_names: #in_types,)* #rest)
            -> Result<#result, aes70_model::OcaStatus>
        {
            Err(aes70_model::OcaStatus::NotImplemented)
        }
    }
}

/// `name` as an identifier, or an error naming `site`.
fn ident(name: &str, site: &str, errors: &mut Vec<String>) -> Option<Ident> {
    match syn::parse_str::<Ident>(name) {
        Ok(i) => Some(i),
        Err(_) => {
            errors.push(format!("{site}: {name:?} is not a valid Rust identifier"));
            None
        }
    }
}
