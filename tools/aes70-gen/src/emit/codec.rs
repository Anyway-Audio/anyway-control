//! Emit the OCP.1 codecs of the model types: `Encode` and `Decode` impls
//! for every generated enum, bitset, struct and opaque type, and the
//! test-support table `ALL_TYPES` (written into the `aes70-ocp1` crate).

use super::desc::listed;
use super::{rust_ident, snake, HEADER};
use crate::ir::{Field, IntRepr, Model, TypeDef, TypeKind};
use proc_macro2::{Ident, TokenStream};
use quote::quote;

/// Emit the codecs of every type of `m` as one formatted Rust file. Typedefs
/// need no impl of their own; primitives and hand-written types have
/// hand-written codecs. Every problem found is reported, naming the site.
pub fn emit_codecs(m: &Model) -> Result<String, Vec<String>> {
    let mut e = Codecs { errors: Vec::new() };
    let impls: Vec<TokenStream> = m.types.iter().filter_map(|t| e.type_codec(t)).collect();
    let mut names: Vec<&TypeDef> = m.types.iter().filter(|t| listed(t)).collect();
    names.sort_by(|a, b| a.name.cmp(&b.name));
    let entries: Vec<TokenStream> = names
        .iter()
        .filter_map(|t| {
            let id = e.ident(&t.name, &t.name)?;
            let name = &t.name;
            Some(quote! { (#name, crate::sample::round_trip::<aes70_model::#id>) })
        })
        .collect();
    if !e.errors.is_empty() {
        return Err(e.errors);
    }
    let file = quote! {
        #(#impls)*
        /// Every named, non-generic model type, in the order of
        /// `aes70_model::TYPES`, with a function that decodes bytes fully as
        /// its Rust type and encodes the result.
        #[cfg(feature = "test-support")]
        pub static ALL_TYPES: &[(
            &str,
            fn(&[u8]) -> Result<alloc::vec::Vec<u8>, crate::RoundTripError>,
        )] = &[#(#entries),*];
    };
    let file: syn::File = syn::parse2(file).map_err(|err| vec![format!("emitted code: {err}")])?;
    Ok(format!("{HEADER}\n{}", prettyplease::unparse(&file)))
}

struct Codecs {
    errors: Vec<String>,
}

impl Codecs {
    fn type_codec(&mut self, t: &TypeDef) -> Option<TokenStream> {
        match &t.kind {
            TypeKind::Enum { repr, .. } => self.enumeration(t, *repr),
            TypeKind::BitSet { repr, .. } => self.bitset(t, *repr),
            TypeKind::Struct {
                type_params,
                fields,
            } => self.structure(t, type_params, fields),
            TypeKind::Opaque => self.opaque(t),
            TypeKind::Primitive | TypeKind::Alias { .. } | TypeKind::HandWritten => None,
        }
    }

    /// Written as its number (`value()`); read through its `TryFrom`, a
    /// number it does not list being `UnknownEnumValue`.
    fn enumeration(&mut self, t: &TypeDef, repr: IntRepr) -> Option<TokenStream> {
        let id = self.ident(&t.name, &t.name)?;
        let repr = repr_ident(repr);
        let name = &t.name;
        Some(quote! {
            impl crate::Encode for aes70_model::#id {
                fn encode(&self, out: &mut alloc::vec::Vec<u8>) -> Result<(), crate::EncodeError> {
                    crate::Encode::encode(&self.value(), out)
                }
            }
            impl crate::Decode for aes70_model::#id {
                fn decode(r: &mut crate::Reader<'_>) -> Result<Self, crate::DecodeError> {
                    let v = <#repr as crate::Decode>::decode(r)?;
                    Self::try_from(v).map_err(|_| crate::DecodeError::UnknownEnumValue {
                        type_name: #name,
                        value: u32::from(v),
                    })
                }
            }
        })
    }

    /// Always 16 bits on the wire; every bit is kept, listed or not. An
    /// 8-bit bitset is widened on encode, and a value over 8 bits is
    /// `UnknownEnumValue` on decode.
    fn bitset(&mut self, t: &TypeDef, repr: IntRepr) -> Option<TokenStream> {
        let id = self.ident(&t.name, &t.name)?;
        let name = &t.name;
        let (encode, decode) = match repr {
            IntRepr::U16 => (
                quote! { crate::Encode::encode(&self.0, out) },
                quote! { Ok(Self(<u16 as crate::Decode>::decode(r)?)) },
            ),
            IntRepr::U8 => (
                quote! { crate::Encode::encode(&u16::from(self.0), out) },
                quote! {
                    let v = <u16 as crate::Decode>::decode(r)?;
                    u8::try_from(v).map(Self).map_err(|_| crate::DecodeError::UnknownEnumValue {
                        type_name: #name,
                        value: u32::from(v),
                    })
                },
            ),
        };
        Some(quote! {
            impl crate::Encode for aes70_model::#id {
                fn encode(&self, out: &mut alloc::vec::Vec<u8>) -> Result<(), crate::EncodeError> {
                    #encode
                }
            }
            impl crate::Decode for aes70_model::#id {
                fn decode(r: &mut crate::Reader<'_>) -> Result<Self, crate::DecodeError> {
                    #decode
                }
            }
        })
    }

    /// The fields in wire order. A deprecated old name sharing its position
    /// with a current field is not a field of the Rust struct.
    fn structure(
        &mut self,
        t: &TypeDef,
        type_params: &[String],
        fields: &[Field],
    ) -> Option<TokenStream> {
        let before = self.errors.len();
        let id = self.ident(&t.name, &t.name);
        let params: Vec<Ident> = type_params
            .iter()
            .filter_map(|p| self.ident(&rust_ident(p), &format!("{}<{p}>", t.name)))
            .collect();
        let names: Vec<Ident> = fields
            .iter()
            .filter(|f| f.alias_of.is_none())
            .filter_map(|f| self.ident(&snake(&f.name), &format!("{}.{}", t.name, f.name)))
            .collect();
        let id = id?;
        if self.errors.len() != before {
            return None;
        }
        let (enc_generics, dec_generics, args) = if params.is_empty() {
            (TokenStream::new(), TokenStream::new(), TokenStream::new())
        } else {
            (
                quote! { <#(#params: crate::Encode),*> },
                quote! { <#(#params: crate::Decode),*> },
                quote! { <#(#params),*> },
            )
        };
        // A struct without fields reads and writes nothing.
        let (out, r) = if names.is_empty() {
            (quote! { _out }, quote! { _r })
        } else {
            (quote! { out }, quote! { r })
        };
        Some(quote! {
            impl #enc_generics crate::Encode for aes70_model::#id #args {
                fn encode(&self, #out: &mut alloc::vec::Vec<u8>) -> Result<(), crate::EncodeError> {
                    #(crate::Encode::encode(&self.#names, #out)?;)*
                    Ok(())
                }
            }
            impl #dec_generics crate::Decode for aes70_model::#id #args {
                fn decode(#r: &mut crate::Reader<'_>) -> Result<Self, crate::DecodeError> {
                    Ok(Self { #(#names: crate::Decode::decode(#r)?,)* })
                }
            }
        })
    }

    /// Its bytes as they are; read as everything left in the reader, which
    /// must not be empty.
    fn opaque(&mut self, t: &TypeDef) -> Option<TokenStream> {
        let id = self.ident(&t.name, &t.name)?;
        Some(quote! {
            impl crate::Encode for aes70_model::#id {
                fn encode(&self, out: &mut alloc::vec::Vec<u8>) -> Result<(), crate::EncodeError> {
                    out.extend_from_slice(&self.0);
                    Ok(())
                }
            }
            impl crate::Decode for aes70_model::#id {
                fn decode(r: &mut crate::Reader<'_>) -> Result<Self, crate::DecodeError> {
                    let rest = r.rest();
                    if rest.is_empty() {
                        return Err(crate::DecodeError::UnexpectedEnd);
                    }
                    Ok(Self(rest.to_vec()))
                }
            }
        })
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

fn repr_ident(repr: IntRepr) -> TokenStream {
    match repr {
        IntRepr::U8 => quote! { u8 },
        IntRepr::U16 => quote! { u16 },
    }
}
