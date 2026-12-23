// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Serde helpers for the two shapes JSON Schema has and Rust's `Option`
//! does not tell apart.

/// A key that may be absent, null, or a value: `Option<Option<T>>`, absent
/// as `None`, null as `Some(None)`. Use with
/// `#[serde(default, skip_serializing_if = "Option::is_none", with = "crate::serde_util::absent_or_null")]`.
pub(crate) mod absent_or_null {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<T: Serialize, S: Serializer>(
        v: &Option<Option<T>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            // Skipped by skip_serializing_if; written as null if not.
            None | Some(None) => s.serialize_none(),
            Some(Some(x)) => x.serialize(s),
        }
    }

    pub(crate) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

/// A key that must be present and may be null: `Option<T>` with no
/// default, so an absent key is an error. Use with
/// `#[serde(deserialize_with = "crate::serde_util::required")]`.
pub(crate) fn required<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    <Option<T> as serde::Deserialize>::deserialize(d)
}

/// `Deserialize` for a type that is one of some texts. Serde's own for such
/// an enum also reads `{"name": null}`, which no NMOS schema has: a program
/// that looks at a body for itself would take it for something else than
/// this crate does.
macro_rules! text_only {
    ($t:ident { $($text:literal => $v:ident),+ }) => {
        impl<'de> serde::Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct Visit;
                impl serde::de::Visitor<'_> for Visit {
                    type Value = $t;
                    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                        f.write_str(concat!("one of", $(" \"", $text, "\""),+))
                    }
                    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<$t, E> {
                        match v {
                            $($text => Ok($t::$v),)+
                            _ => Err(E::unknown_variant(v, &[$($text),+])),
                        }
                    }
                }
                d.deserialize_str(Visit)
            }
        }
    };
}
pub(crate) use text_only;

/// `Deserialize` (and `Serialize`) for a struct that is
/// `#[serde(remote = "Self")]`: from an object only. Serde's own also reads
/// a list of the fields' values in order, which no NMOS schema has.
macro_rules! object_only {
    ($t:ident) => {
        impl serde::Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                $t::serialize(self, s)
            }
        }
        impl<'de> serde::Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct Visit;
                impl<'de> serde::de::Visitor<'de> for Visit {
                    type Value = $t;
                    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                        f.write_str("an object")
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        map: A,
                    ) -> Result<$t, A::Error> {
                        $t::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    }
                }
                d.deserialize_map(Visit)
            }
        }
    };
}
pub(crate) use object_only;

/// The first `N` elements of a list: the others are passed over and
/// never held.
#[cfg(feature = "controller")]
#[derive(Debug)]
pub(crate) struct First<T, const N: usize>(pub(crate) Vec<T>);

#[cfg(feature = "controller")]
impl<T, const N: usize> Default for First<T, N> {
    fn default() -> Self {
        First(Vec::new())
    }
}

#[cfg(feature = "controller")]
impl<'de, T: serde::Deserialize<'de>, const N: usize> serde::Deserialize<'de> for First<T, N> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visit<T, const N: usize>(core::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de>, const N: usize> serde::de::Visitor<'de> for Visit<T, N> {
            type Value = First<T, N>;
            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("a list")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut first = Vec::new();
                while first.len() < N {
                    match seq.next_element()? {
                        Some(v) => first.push(v),
                        None => return Ok(First(first)),
                    }
                }
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(First(first))
            }
        }
        d.deserialize_seq(Visit(core::marker::PhantomData))
    }
}

/// At least the bytes a JSON text takes once read as a tree of
/// `serde_json::Value`, on a 64-bit machine: a map allocates a node of
/// 632 bytes for its first entry and one more for every 5 at worst, an
/// array 4 values of 32 bytes and then doubles.
#[cfg(feature = "controller")]
pub(crate) fn weight(text: &str) -> usize {
    let (mut sum, mut quoted, mut escaped) = (text.len(), false, false);
    for b in text.bytes() {
        if quoted {
            quoted = escaped || b != b'"';
            escaped = !escaped && b == b'\\';
            continue;
        }
        sum += match b {
            b'"' => {
                quoted = true;
                0
            }
            b'{' => 640,
            b'[' => 128,
            b',' => 160,
            _ => 0,
        };
    }
    sum
}
