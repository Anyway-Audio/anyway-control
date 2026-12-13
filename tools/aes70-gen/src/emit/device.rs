//! Emit the device side of every class (written into the `aes70-device`
//! crate): one trait per class, holding one function per method, for a device
//! author to implement, and one dispatch function per class, which decodes a
//! command's parameters, calls the trait function and encodes its outputs.

use super::types::{deprecated, doc_attrs, Emitter};
use super::{snake, HEADER};
use crate::ir::{ClassDef, MethodDef, Model, TypeKind, BUILTIN_GENERICS};
use crate::typeref::TypeRef;
use proc_macro2::{Ident, Literal, TokenStream};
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
    let dispatch: Vec<TokenStream> = m
        .classes
        .iter()
        .filter_map(|c| class_dispatch(m, c, &sigs[c.name.as_str()], &mut errors))
        .collect();
    let lists = class_lists(m, &sigs, &mut errors);
    errors.append(&mut e.errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let file = quote! {
        use crate::object::{inputs, inputs_end, input, outputs};
        use crate::{ClassDispatch, Context};
        use aes70_model::{MethodId, OcaStatus};
        use alloc::vec::Vec;
        #(#traits)*
        #(#dispatch)*
        #lists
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

/// The name of the dispatch function of class `class`: `dispatch_oca_gain`.
fn dispatch_name(class: &str, errors: &mut Vec<String>) -> Option<Ident> {
    ident(&format!("dispatch_{}", snake(class)), class, errors)
}

/// The dispatch function of class `c`, and its `ClassDispatch` impl. A
/// method of the class's own level (its depth in the class tree) is decoded
/// and called; a lower level goes to the parent's dispatch function; any
/// other method is `BadMethod`. Every method of the class must be at its
/// level.
fn class_dispatch(
    m: &Model,
    c: &ClassDef,
    sigs: &[Signature],
    errors: &mut Vec<String>,
) -> Option<TokenStream> {
    let depth = chain(m, c).len();
    let Ok(level) = u16::try_from(depth) else {
        errors.push(format!("{}: class level {depth} is not a u16", c.name));
        return None;
    };
    let before = errors.len();
    for md in &c.methods {
        if md.id.level != level {
            errors.push(format!(
                "{}.{}: method {}.{} is at level {}, but the class is at level {level}",
                c.name, md.name, md.id.level, md.id.index, md.id.level
            ));
        }
    }
    let trait_name = ident(&c.name, &c.name, errors)?;
    let name = dispatch_name(&c.name, errors)?;
    let arms: Vec<TokenStream> = sigs
        .iter()
        .filter_map(|s| method_arm(c, &trait_name, s, errors))
        .collect();
    if errors.len() != before {
        return None;
    }
    let own = if arms.is_empty() {
        TokenStream::new()
    } else {
        let l = Literal::u16_unsuffixed(level);
        quote! {
            #l => match method.index {
                #(#arms)*
                _ => Err(OcaStatus::BadMethod),
            },
        }
    };
    let parent = match (&c.parent, level) {
        (Some(p), 2..) => {
            let p = dispatch_name(p, errors)?;
            let below = if level == 2 {
                quote! { 1 }
            } else {
                let top = Literal::u16_unsuffixed(level - 1);
                quote! { 1..=#top }
            };
            quote! { #below => #p(obj, cx, method, param_count, params, out), }
        }
        _ => TokenStream::new(),
    };
    let doc = format!(
        " Calls method `method` of `obj` as an `{}`, with `param_count` parameters encoded in `params`; see [`crate::Object::dispatch`].",
        c.name
    );
    Some(quote! {
        #[doc = #doc]
        pub fn #name<T: #trait_name + ?Sized>(
            obj: &mut T,
            cx: &mut Context<'_>,
            method: MethodId,
            param_count: u8,
            params: &[u8],
            out: &mut Vec<u8>,
        ) -> Result<u8, OcaStatus> {
            match method.level {
                #own
                #parent
                _ => Err(OcaStatus::BadMethod),
            }
        }
        impl<T: #trait_name + ?Sized> ClassDispatch<dyn #trait_name> for T {
            fn dispatch_class(
                &mut self,
                cx: &mut Context<'_>,
                method: MethodId,
                param_count: u8,
                params: &[u8],
                out: &mut Vec<u8>,
            ) -> Result<u8, OcaStatus> {
                #name(self, cx, method, param_count, params, out)
            }
        }
    })
}

/// The match arm of one method in its class's dispatch function: decode the
/// inputs, call the trait function, encode its outputs.
fn method_arm(
    c: &ClassDef,
    trait_name: &Ident,
    s: &Signature,
    errors: &mut Vec<String>,
) -> Option<TokenStream> {
    let site = format!("{}.{}", c.name, s.method.name);
    let typed = s.inputs.len();
    // The opaque last input counts as one parameter, which must be there.
    let needed = typed + usize::from(s.rest.is_some());
    let (Ok(typed_n), Ok(needed_n), Ok(out_n)) = (
        u8::try_from(typed),
        u8::try_from(needed),
        u8::try_from(s.outputs.len()),
    ) else {
        errors.push(format!("{site}: more than 255 inputs or outputs"));
        return None;
    };
    let index = Literal::u16_unsuffixed(s.method.id.index);
    let needed_lit = Literal::u8_unsuffixed(needed_n);
    // Bound as `arg_<name>`, so no input shadows a local of the function.
    let names: Vec<Ident> = s
        .inputs
        .iter()
        .map(|(n, _)| quote::format_ident!("arg_{}", n))
        .collect();
    let types: Vec<&TokenStream> = s.inputs.iter().map(|(_, t)| t).collect();
    let reader = if needed == 0 {
        quote! { let r = inputs(param_count, params, 0)?; }
    } else {
        quote! { let mut r = inputs(param_count, params, #needed_lit)?; }
    };
    let typed_lit = Literal::u8_unsuffixed(typed_n);
    let (end, rest_args) = if s.rest.is_some() {
        (
            quote! {
                inputs_end(&r, param_count, #typed_lit)?;
                let rest_count = param_count.saturating_sub(#typed_lit);
                let rest = r.rest();
            },
            quote! { rest_count, rest, },
        )
    } else {
        (
            quote! { inputs_end(&r, param_count, #typed_lit)?; },
            TokenStream::new(),
        )
    };
    let fname = &s.name;
    let call = quote! { <T as #trait_name>::#fname(obj, cx, #(#names,)* #rest_args) };
    let finish = match out_n {
        0 => quote! {
            #call?;
            Ok(0)
        },
        1 => quote! {
            let value = #call?;
            outputs(out, 1, |out| aes70_ocp1::Encode::encode(&value, out))
        },
        n => {
            let fields = (0..s.outputs.len()).map(syn::Index::from);
            let n = Literal::u8_unsuffixed(n);
            quote! {
                let value = #call?;
                outputs(out, #n, |out| {
                    #(aes70_ocp1::Encode::encode(&value.#fields, out)?;)*
                    Ok(())
                })
            }
        }
    };
    Some(quote! {
        #index => {
            #reader
            #(let #names: #types = input(&mut r)?;)*
            #end
            #finish
        }
    })
}

/// The lists over every class: their names in class-ID order; and, for
/// tests, a dispatch by class name, an object implementing no function of any
/// class, and [`Echo`](crate::testing::Echo), which implements every one.
fn class_lists(
    m: &Model,
    sigs: &BTreeMap<&str, Vec<Signature>>,
    errors: &mut Vec<String>,
) -> TokenStream {
    let mut order: Vec<&ClassDef> = m.classes.iter().collect();
    order.sort_by(|a, b| a.class_id.cmp(&b.class_id));
    let names: Vec<&str> = order.iter().map(|c| c.name.as_str()).collect();
    let mut traits = Vec::new();
    let mut impls = Vec::new();
    let mut arms = Vec::new();
    let mut unsampled = Vec::new();
    for c in &order {
        let (Some(t), Some(d)) = (
            ident(&c.name, &c.name, errors),
            dispatch_name(&c.name, errors),
        ) else {
            continue;
        };
        let own = &sigs[c.name.as_str()];
        let echo_fns = own.iter().map(echo_function);
        for s in own {
            if !s
                .method
                .outputs
                .iter()
                .all(|p| sampleable(m, &p.ty, &[], 0).end)
            {
                unsampled.push(format!("{}.{}", c.name, s.method.name));
            }
        }
        let name = &c.name;
        impls.push(quote! {
            #[cfg(feature = "test-support")]
            impl #t for NothingImplemented {}
            #[cfg(feature = "test-support")]
            impl #t for crate::testing::Echo {
                #(#echo_fns)*
            }
        });
        arms.push(quote! { #name => #d(obj, cx, method, param_count, params, out), });
        traits.push(t);
    }
    quote! {
        /// The name of every class that has a trait and a dispatch function,
        /// in class-ID order.
        pub fn class_traits_generated() -> &'static [&'static str] {
            &[#(#names),*]
        }

        /// Dispatches to `obj` as an object of class `class`; `None` when
        /// the model has no such class.
        #[cfg(feature = "test-support")]
        pub(crate) fn dispatch_by_class<T: #(#traits)+* + ?Sized>(
            obj: &mut T,
            class: &str,
            cx: &mut Context<'_>,
            method: MethodId,
            param_count: u8,
            params: &[u8],
            out: &mut Vec<u8>,
        ) -> Option<Result<u8, OcaStatus>> {
            Some(match class {
                #(#arms)*
                _ => return None,
            })
        }

        /// An object of every class that implements no trait function.
        #[cfg(feature = "test-support")]
        #[doc(hidden)]
        pub struct NothingImplemented;
        #(#impls)*

        /// Dispatches to a [`NothingImplemented`] as an object of class
        /// `class`; `None` when the model has no such class. For tests.
        #[cfg(feature = "test-support")]
        #[doc(hidden)]
        pub fn dispatch_default_by_class(
            class: &str,
            cx: &mut Context<'_>,
            method: MethodId,
            param_count: u8,
            params: &[u8],
            out: &mut Vec<u8>,
        ) -> Option<Result<u8, OcaStatus>> {
            dispatch_by_class(&mut NothingImplemented, class, cx, method, param_count, params, out)
        }

        #[cfg(feature = "test-support")]
        impl crate::testing::Echo {
            /// The methods an `Echo` answers `NotImplemented`, as
            /// `"Class.Method"` in class-ID and method-ID order: those with
            /// an output `aes70_ocp1::sample` cannot draw.
            pub fn unsampled() -> &'static [&'static str] {
                &[#(#unsampled),*]
            }
        }
    }
}

/// The function of one method in `Echo`'s impl of its class trait: record
/// the call, then answer the sampled outputs.
fn echo_function(s: &Signature) -> TokenStream {
    let (name, outputs) = (&s.name, &s.outputs);
    let id = s.method.id;
    let (level, index) = (
        Literal::u16_unsuffixed(id.level),
        Literal::u16_unsuffixed(id.index),
    );
    // Bound as `arg_<name>`, so no input shadows a local.
    let names: Vec<Ident> = s
        .inputs
        .iter()
        .map(|(n, _)| quote::format_ident!("arg_{}", n))
        .collect();
    let types = s.inputs.iter().map(|(_, t)| t);
    let (rest_params, rest) = match s.rest {
        Some(_) => (
            quote! { rest_count: u8, rest: &[u8], },
            quote! { Some(rest) },
        ),
        None => (TokenStream::new(), quote! { None }),
    };
    let result = match outputs.as_slice() {
        [one] => quote! { #one },
        _ => quote! { (#(#outputs),*) },
    };
    let answer = quote! {
        self.answer(MethodId { level: #level, index: #index }, &[#(&#names),*], #rest)?
    };
    let body = match outputs.len() {
        0 => quote! {
            #answer.done();
            Ok(())
        },
        n => {
            let takes = (0..n).map(|_| quote! { a.output()? });
            let value = if n == 1 {
                quote! { a.output()? }
            } else {
                quote! { (#(#takes),*) }
            };
            quote! {
                let mut a = #answer;
                let value: #result = #value;
                a.done();
                Ok(value)
            }
        }
    };
    quote! {
        fn #name(&mut self, cx: &mut Context<'_>, #(#names: #types,)* #rest_params)
            -> Result<#result, OcaStatus>
        {
            #body
        }
    }
}

/// Whether `aes70_ocp1::sample` can draw a value of a type: `end` when
/// nothing follows it, `mid` when something does.
#[derive(Clone, Copy)]
struct Sampleable {
    end: bool,
    mid: bool,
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
fn sampleable(m: &Model, t: &TypeRef, env: &[(String, Sampleable)], depth: usize) -> Sampleable {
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
fn ident(name: &str, site: &str, errors: &mut Vec<String>) -> Option<Ident> {
    match syn::parse_str::<Ident>(name) {
        Ok(i) => Some(i),
        Err(_) => {
            errors.push(format!("{site}: {name:?} is not a valid Rust identifier"));
            None
        }
    }
}
