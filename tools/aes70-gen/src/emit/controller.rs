// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Emit the controller side of every class (written into the
//! `aes70-controller` crate): a call builder per method, a typed proxy per
//! class, typed readers of the class's notifications, and, for tests, every
//! method as data.
//!
//! Function names, inputs and outputs are the device traits': see
//! [`super::methods`].

use super::classes::{id_tokens, screaming};
use super::methods::{chain, ident, name_functions, sampleable, signatures, Signature};
use super::types::{deprecated, doc_attrs, Emitter};
use super::{snake, HEADER};
use crate::ir::{ClassDef, Model};
use proc_macro2::{Ident, TokenStream};
use quote::quote;
use std::collections::BTreeMap;

/// Names a proxy has besides its methods (`new` and `ono` from `Proxy`,
/// `caller` on the root proxy): no method may take one.
const PROXY_NAMES: [&str; 3] = ["new", "ono", "caller"];

/// The most values `aes70_ocp1::Params` takes in one tuple.
const MAX_PARAMS: usize = 12;

/// Emit the controller side of every class of `m` as one formatted Rust
/// file. `docs` adds the class descriptions as doc comments. Every problem
/// found is reported, naming the class and member.
pub fn emit_controller(m: &Model, docs: bool) -> Result<String, Vec<String>> {
    let mut e = Emitter::with_root(m, quote! { aes70_model });
    let mut errors = Vec::new();
    let mut sigs: BTreeMap<&str, Vec<Signature>> = BTreeMap::new();
    for c in &m.classes {
        sigs.insert(&c.name, signatures(&mut e, m, c, &mut errors));
    }
    name_functions(m, &mut sigs, &mut errors);
    for (class, list) in &sigs {
        for s in list {
            let site = format!("{class}.{}", s.method.name);
            if PROXY_NAMES.contains(&s.name.to_string().as_str()) {
                errors.push(format!(
                    "{site}: proxy method `{}` clashes with the proxy's own",
                    s.name
                ));
            }
            if s.inputs.len() > MAX_PARAMS || s.method.outputs.len() > MAX_PARAMS {
                errors.push(format!("{site}: more than {MAX_PARAMS} inputs or outputs"));
            }
        }
    }
    let (mut calls, mut proxies, mut events, mut cases, mut classes) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for c in &m.classes {
        let own = &sigs[c.name.as_str()];
        let (Some(module), Some(class)) = (
            ident(&snake(&c.name), &c.name, &mut errors),
            ident(&screaming(&c.name), &c.name, &mut errors),
        ) else {
            continue;
        };
        calls.push(class_calls(&module, own));
        if let Some(p) = class_proxy(m, c, &module, &class, own, docs, &mut errors) {
            proxies.push(p);
        }
        // The proxy method names along the chain, which a subscribe
        // method may not take.
        let methods: Vec<String> = chain(m, c)
            .iter()
            .filter_map(|k| sigs.get(k.name.as_str()))
            .flatten()
            .map(|s| s.name.to_string())
            .collect();
        if let Some(ev) = class_events(&mut e, m, c, &module, &class, &methods, &mut errors) {
            events.push(ev);
        }
        cases.extend(own.iter().map(|s| call_case(c, &module, &class, s)));
        classes.push(class);
    }
    errors.append(&mut e.errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let file = quote! {
        use crate::proxy::support::*;

        /// One function per method of every class, in a module per class:
        /// the call of that method on object `ono`, ready for
        /// [`Connection::send`](crate::Connection::send).
        pub mod calls {
            #(#calls)*
        }

        #(#proxies)*

        /// Typed readers of notifications, in a module per class: one
        /// `<property>_changed` per property the class defines, and a
        /// constant and a reader per event it defines.
        pub mod events {
            #(#events)*
        }

        /// The class of every generated proxy, in model order (by name).
        pub static ALL_PROXIES: &[&ClassInfo] = &[#(&aes70_model::#classes),*];

        /// Every method of every class as data, for tests, in model order.
        #[cfg(feature = "test-support")]
        pub static ALL_CALLS: &[crate::proxy::CallCase] = &[#(#cases),*];
    };
    let file: syn::File = syn::parse2(file).map_err(|err| vec![format!("emitted code: {err}")])?;
    Ok(format!(
        "{HEADER}
{}",
        prettyplease::unparse(&file)
    ))
}

/// The doc lines of a method's function: its ID and model name, and why
/// its name is not the plain one.
fn method_doc(s: &Signature) -> Vec<String> {
    let md = s.method;
    let mut doc = vec![format!(
        " Method {}.{} (`{}`).",
        md.id.level, md.id.index, md.name
    )];
    if let Some((plain, first)) = &s.renamed {
        doc.push(String::new());
        doc.push(format!(" Not `{plain}`: that is {first}, inherited."));
    }
    if let Some(last) = s.rest {
        doc.push(String::new());
        doc.push(format!(
            " The last input, `{last}`, has no fixed layout: `rest_count` is the"
        ));
        doc.push(" number of parameters from it on and `rest` their bytes.".to_string());
    }
    doc
}

fn mark(on: bool) -> TokenStream {
    if on {
        deprecated()
    } else {
        TokenStream::new()
    }
}

/// The result type of a method: `()` for no output, the type for one, a
/// tuple in model order for more.
fn result(s: &Signature) -> TokenStream {
    let outputs = &s.outputs;
    match outputs.as_slice() {
        [one] => quote! { #one },
        _ => quote! { (#(#outputs),*) },
    }
}

/// The parameters a call builder and a proxy method take after the object
/// number (or `&self`).
fn params(s: &Signature) -> TokenStream {
    let (names, types): (Vec<&Ident>, Vec<&TokenStream>) =
        s.inputs.iter().map(|(n, t)| (n, t)).unzip();
    let rest = if s.rest.is_some() {
        quote! { rest_count: u8, rest: &[u8], }
    } else {
        TokenStream::new()
    };
    quote! { #(#names: #types,)* #rest }
}

/// The arguments matching [`params`].
fn args(s: &Signature) -> TokenStream {
    let names = s.inputs.iter().map(|(n, _)| n);
    let rest = if s.rest.is_some() {
        quote! { rest_count, rest, }
    } else {
        TokenStream::new()
    };
    quote! { #(#names,)* #rest }
}

/// The module `calls::<class>`: one call builder per method.
fn class_calls(module: &Ident, own: &[Signature]) -> TokenStream {
    let fns = own.iter().map(|s| {
        let (doc, dep, name) = (method_doc(s), mark(s.method.deprecated), &s.name);
        let (params, result) = (params(s), result(s));
        let id = id_tokens(s.method.id, "MethodId");
        let names = s.inputs.iter().map(|(n, _)| n);
        let decode = if s.outputs.len() == 1 {
            quote! { one }
        } else {
            quote! { Params::decode_params }
        };
        let body = if s.rest.is_some() {
            quote! { Call::with_rest(ono, #id, &(#(#names,)*), rest_count, rest, #decode) }
        } else {
            quote! { Call::new(ono, #id, &(#(#names,)*), #decode) }
        };
        quote! {
            #(#[doc = #doc])*
            #dep
            pub fn #name(ono: u32, #params) -> Call<#result> {
                #body
            }
        }
    });
    let import = if own.is_empty() {
        TokenStream::new()
    } else {
        quote! { use crate::proxy::support::*; }
    };
    quote! {
        pub mod #module {
            #import
            #(#fns)*
        }
    }
}

/// The proxy of class `c`: its struct, its `Proxy` impl, `Deref` to the
/// parent's proxy, and one async function per method of its own.
fn class_proxy(
    m: &Model,
    c: &ClassDef,
    module: &Ident,
    class: &Ident,
    own: &[Signature],
    docs: bool,
    errors: &mut Vec<String>,
) -> Option<TokenStream> {
    let name = ident(&format!("{}Proxy", c.name), &c.name, errors)?;
    let parent = match &c.parent {
        None => None,
        Some(p) if m.classes.iter().any(|o| &o.name == p) => {
            Some(ident(&format!("{p}Proxy"), &c.name, errors)?)
        }
        Some(p) => {
            errors.push(format!("{}: parent class {p} is not in the model", c.name));
            return None;
        }
    };
    let ancestors: Vec<&str> = chain(m, c)[1..].iter().map(|k| k.name.as_str()).collect();
    let mut doc = vec![format!(
        " A proxy for an object of class `{}` ({}): one async function per",
        c.name,
        c.class_id
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(".")
    )];
    doc.push(match ancestors.as_slice() {
        [] => " method of the class.".to_string(),
        [p, ..] => {
            format!(" method of the class, and those of `{p}` and its ancestors through `Deref`.")
        }
    });
    let class_doc = if docs {
        doc_attrs(c.doc.as_deref())
    } else {
        TokenStream::new()
    };
    let dep = mark(c.deprecated);
    let (body, new, ono, extra) = match &parent {
        None => (
            quote! { { caller: C, ono: u32 } },
            quote! { #name { caller, ono } },
            quote! { self.ono },
            quote! {
                impl<C> #name<C> {
                    /// What this proxy's calls go through.
                    pub fn caller(&self) -> &C {
                        &self.caller
                    }
                }
            },
        ),
        Some(p) => (
            quote! { { parent: #p<C> } },
            quote! { #name { parent: Proxy::new(caller, ono) } },
            quote! { self.parent.ono() },
            quote! {
                impl<C> core::ops::Deref for #name<C> {
                    type Target = #p<C>;
                    fn deref(&self) -> &#p<C> {
                        &self.parent
                    }
                }
            },
        ),
    };
    let fns = own.iter().map(|s| {
        let (doc, dep, fname) = (method_doc(s), mark(s.method.deprecated), &s.name);
        let (params, args, result) = (params(s), args(s), result(s));
        quote! {
            #(#[doc = #doc])*
            #dep
            pub async fn #fname(&self, #params) -> Result<#result, Error> {
                self.caller().call(calls::#module::#fname(self.ono(), #args)).await
            }
        }
    });
    let methods = if own.is_empty() {
        TokenStream::new()
    } else {
        quote! {
            impl<C: Caller> #name<C> {
                #(#fns)*
            }
        }
    };
    Some(quote! {
        #(#[doc = #doc])*
        #class_doc
        #dep
        #[derive(Clone, Debug)]
        pub struct #name<C> #body
        impl<C> Proxy<C> for #name<C> {
            const CLASS: &'static ClassInfo = &aes70_model::#class;
            fn new(caller: C, ono: u32) -> Self {
                #new
            }
            fn ono(&self) -> u32 {
                #ono
            }
        }
        #extra
        #methods
    })
}

/// The module `events::<class>`: a reader of each property's change and
/// of each event the class defines. A property or event whose type
/// `aes70_ocp1::sample` cannot draw (an `OcaAnyValue` in it, or an opaque
/// part before its end) cannot be decoded standalone and gets no reader,
/// except the root's property-changed event (1.1), whose reader gives the
/// change with its value as bytes. Each other event with a reader also
/// gets `<EVENT>_EVENT`, a `TypedEvent` pairing its class, ID and reader,
/// and the class's proxy over `tcp::Client` a `subscribe_<event>` method
/// (feature `tokio`).
fn class_events(
    e: &mut Emitter,
    m: &Model,
    c: &ClassDef,
    module: &Ident,
    class: &Ident,
    methods: &[String],
    errors: &mut Vec<String>,
) -> Option<TokenStream> {
    let before = errors.len();
    let mut items = Vec::new();
    // The proxy's `subscribe_<event>` methods (feature `tokio`).
    let mut subscribes = Vec::new();
    // Reader name → its member, to catch two members with one reader name.
    let mut taken: BTreeMap<String, String> = BTreeMap::new();
    let mut take = |name: &Ident, what: String, errors: &mut Vec<String>| {
        if let Some(first) = taken.insert(name.to_string(), what.clone()) {
            errors.push(format!("{what}: reader `{name}` repeats {first}'s"));
        }
    };
    for p in c.properties.iter().filter(|p| p.alias_of.is_none()) {
        let site = format!("{}.{}", c.name, p.name);
        if !sampleable(m, &p.ty, &[], 0).end {
            continue;
        }
        let (Some(name), Some(ty)) = (
            ident(
                &format!("{}_changed", snake(&p.name).trim_end_matches('_')),
                &site,
                errors,
            ),
            e.type_tokens(&p.ty, &site),
        ) else {
            continue;
        };
        take(&name, site, errors);
        let id = id_tokens(p.id, "PropertyId");
        let doc = format!(
            " The new value of property {}.{} (`{}`) when `n` is a property-changed event (1.1) for that property ID, else `None` (also when its data names no property).",
            p.id.level, p.id.index, p.name
        );
        let dep = mark(p.deprecated);
        items.push(quote! {
            #[doc = #doc]
            #dep
            pub fn #name(n: &Notification) -> Option<Result<#ty, DecodeError>> {
                changed(n, #id)
            }
        });
    }
    for ev in c.events.iter().filter(|ev| ev.alias_of.is_none()) {
        let site = format!("{}.{}", c.name, ev.name);
        let (Some(name), Some(konst)) = (
            ident(&snake(&ev.name), &site, errors),
            ident(&screaming(&ev.name), &site, errors),
        ) else {
            continue;
        };
        let id = id_tokens(ev.id, "EventId");
        let dep = mark(ev.deprecated);
        let what = format!(" Event {}.{} (`{}`).", ev.id.level, ev.id.index, ev.name);
        items.push(quote! {
            #[doc = #what]
            #dep
            pub const #konst: EventId = #id;
        });
        let root_change = c.parent.is_none() && (ev.id.level, ev.id.index) == (1, 1);
        let mut doc = format!(
            " The data of `n` when it is event {}.{} (`{}`), else `None` (also for an exception notification, whose data is exception data).",
            ev.id.level, ev.id.index, ev.name
        );
        let reader = if root_change {
            doc = format!(
                " The change `n` carries, its value as bytes, when it is event {}.{} (`{}`), else `None` (also for an exception notification).",
                ev.id.level, ev.id.index, ev.name
            );
            quote! {
                pub fn #name(n: &Notification) -> Option<Result<PropertyChangedRaw<'_>, DecodeError>> {
                    raw_change(n)
                }
            }
        } else if sampleable(m, &ev.data, &[], 0).end {
            let Some(ty) = e.type_tokens(&ev.data, &site) else {
                continue;
            };
            let Some(typed) = ident(&format!("{konst}_EVENT"), &site, errors) else {
                continue;
            };
            take(&typed, site.clone(), errors);
            let typed_doc = format!(
                " Event {}.{} (`{}`) of `{}` with its reader, for code generic over events; only for objects of `{}` or a subclass.",
                ev.id.level, ev.id.index, ev.name, c.name, c.name
            );
            items.push(quote! {
                #[doc = #typed_doc]
                #dep
                pub const #typed: TypedEvent<#ty> = TypedEvent::new(&aes70_model::#class, #konst, #name);
            });
            let sub = format!("subscribe_{name}");
            if methods.contains(&sub) {
                errors.push(format!(
                    "{site}: subscribe method `{sub}` clashes with a proxy method"
                ));
            }
            let Some(sub) = ident(&sub, &site, errors) else {
                continue;
            };
            let sub_doc = format!(
                " Subscribes to event {}.{} (`{}`) of this object, typed: `tcp::Client::subscribe_event` with `events::{}::{}`. Dropping the subscription unsubscribes.",
                ev.id.level, ev.id.index, ev.name, module, typed
            );
            subscribes.push(quote! {
                #[doc = #sub_doc]
                #dep
                pub async fn #sub(&self) -> Result<crate::tcp::TypedSubscription<#ty>, Error> {
                    self.caller().subscribe_event(self.ono(), #typed).await
                }
            });
            quote! {
                pub fn #name(n: &Notification) -> Option<Result<#ty, DecodeError>> {
                    event(n, #konst)
                }
            }
        } else {
            continue;
        };
        take(&name, site, errors);
        items.push(quote! {
            #[doc = #doc]
            #dep
            #reader
        });
    }
    if errors.len() != before {
        return None;
    }
    let import = if items.is_empty() {
        TokenStream::new()
    } else {
        quote! { use crate::proxy::support::*; }
    };
    // Methods of the class's own proxy, reached by its subclasses' proxies
    // through `Deref`, so a proxy only offers its class's events.
    let subscribe_impl = if subscribes.is_empty() {
        TokenStream::new()
    } else {
        let proxy = ident(&format!("{}Proxy", c.name), &c.name, errors)?;
        quote! {
            #[cfg(feature = "tokio")]
            impl crate::generated::#proxy<crate::tcp::Client> {
                #(#subscribes)*
            }
        }
    };
    Some(quote! {
        pub mod #module {
            #import
            #(#items)*
            #subscribe_impl
        }
    })
}

/// One method as data: its class and ID, and a function that builds its
/// call from encoded inputs and re-encodes the typed answer.
fn call_case(c: &ClassDef, module: &Ident, class: &Ident, s: &Signature) -> TokenStream {
    let id = id_tokens(s.method.id, "MethodId");
    let site = format!("{}.{}", c.name, s.method.name);
    let fname = &s.name;
    let inputs = s
        .inputs
        .iter()
        .map(|_| quote! { aes70_ocp1::Decode::decode(r)? });
    let rest = if s.rest.is_some() {
        quote! { 1, r.rest(), }
    } else {
        TokenStream::new()
    };
    let encode = if s.outputs.len() == 1 {
        quote! { aes70_ocp1::Encode::encode }
    } else {
        quote! { aes70_ocp1::Params::encode_params }
    };
    let r = if s.inputs.is_empty() && s.rest.is_none() {
        quote! { _ }
    } else {
        quote! { r }
    };
    quote! {
        crate::proxy::CallCase {
            class: &aes70_model::#class,
            method: #id,
            name: #site,
            build: |ono, #r| Ok(crate::proxy::answer_bytes(
                calls::#module::#fname(ono, #(#inputs,)* #rest),
                #encode,
            )),
        }
    }
}
