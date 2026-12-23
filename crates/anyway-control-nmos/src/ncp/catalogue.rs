// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the class manager knows: every control class and datatype the
//! device model uses, by class ID and by name (MS-05-02 "Class manager").

use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use super::message::ElementId;
use super::model_files;

/// The primitive datatypes (MS-05-02 "Primitives"). AMWA publishes no
/// model file for them.
const PRIMITIVES: [(&str, &str); 10] = [
    ("NcBoolean", "Boolean primitive type"),
    ("NcInt16", "short"),
    ("NcInt32", "long"),
    ("NcInt64", "longlong"),
    ("NcUint16", "unsignedshort"),
    ("NcUint32", "unsignedlong"),
    ("NcUint64", "unsignedlonglong"),
    ("NcFloat32", "unrestrictedfloat"),
    ("NcFloat64", "unrestricteddouble"),
    ("NcString", "UTF-8 string"),
];

/// A property as its class describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Property {
    pub(crate) id: ElementId,
    pub(crate) name: String,
    pub(crate) read_only: bool,
    pub(crate) sequence: bool,
}

pub(crate) struct Catalogue {
    /// The descriptors as the class manager shows them (no inherited
    /// elements), with the class ID of each.
    classes: Vec<(Vec<i64>, Value)>,
    datatypes: Vec<(String, Value)>,
    /// Each class's properties and methods.
    elements: Vec<(Vec<i64>, Vec<Property>, Vec<ElementId>)>,
}

fn class_id(v: &Value) -> Vec<i64> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

fn element(v: &Value) -> ElementId {
    let part = |k: &str| {
        v[k].as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(0)
    };
    ElementId::new(part("level"), part("index"))
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

impl Catalogue {
    /// The one catalogue: the files are compiled in and never change.
    pub(crate) fn get() -> &'static Catalogue {
        static ONE: OnceLock<Catalogue> = OnceLock::new();
        ONE.get_or_init(Catalogue::read)
    }

    fn read() -> Catalogue {
        let parse = |t: &&str| serde_json::from_str::<Value>(t).unwrap_or(Value::Null);
        let classes: Vec<(Vec<i64>, Value)> = model_files::CLASSES
            .iter()
            .map(parse)
            .map(|v| (class_id(&v["classId"]), v))
            .collect();
        let elements = classes
            .iter()
            .map(|(id, v)| {
                let properties = list(v, "properties")
                    .iter()
                    .map(|p| Property {
                        id: element(&p["id"]),
                        name: p["name"].as_str().unwrap_or_default().into(),
                        read_only: p["isReadOnly"].as_bool().unwrap_or(true),
                        sequence: p["isSequence"].as_bool().unwrap_or(false),
                    })
                    .collect();
                let methods = list(v, "methods")
                    .iter()
                    .map(|m| element(&m["id"]))
                    .collect();
                (id.clone(), properties, methods)
            })
            .collect();
        let mut datatypes: Vec<(String, Value)> = PRIMITIVES
            .iter()
            .map(|(name, description)| {
                let v = json!({
                    "description": description, "name": name, "type": 0, "constraints": null
                });
                (name.to_string(), v)
            })
            .collect();
        datatypes.extend(
            model_files::DATATYPES
                .iter()
                .map(parse)
                .map(|v| (v["name"].as_str().unwrap_or_default().to_string(), v)),
        );
        Catalogue {
            classes,
            datatypes,
            elements,
        }
    }

    /// `controlClasses`.
    pub(crate) fn control_classes(&self) -> Value {
        self.classes.iter().map(|c| c.1.clone()).collect()
    }

    /// `datatypes`.
    pub(crate) fn datatypes(&self) -> Value {
        self.datatypes.iter().map(|d| d.1.clone()).collect()
    }

    /// The classes an object of class `id` is of, its own first, `NcObject`
    /// last. Every class here is a standard one, so its ID is its
    /// parent's and one more index.
    fn lineage<'a, T>(
        id: &'a [i64],
        find: impl Fn(&[i64]) -> Option<T> + 'a,
    ) -> impl Iterator<Item = T> + 'a {
        (1..=id.len()).rev().filter_map(move |n| find(&id[..n]))
    }

    /// The property `at` of an object of class `id`.
    pub(crate) fn property(&self, id: &[i64], at: ElementId) -> Option<&Property> {
        Catalogue::lineage(id, |c| self.elements.iter().find(|e| e.0 == c))
            .flat_map(|e| e.1.iter())
            .find(|p| p.id == at)
    }

    /// Whether an object of class `id` has the method `at`.
    pub(crate) fn has_method(&self, id: &[i64], at: ElementId) -> bool {
        Catalogue::lineage(id, |c| self.elements.iter().find(|e| e.0 == c))
            .any(|e| e.2.contains(&at))
    }

    /// `GetControlClass`.
    pub(crate) fn class(&self, id: &[i64], inherited: bool) -> Option<Value> {
        let find = |c: &[i64]| self.classes.iter().find(|x| x.0 == c).map(|x| &x.1);
        let mut out = find(id)?.clone();
        if inherited {
            for parent in Catalogue::lineage(&id[..id.len() - 1], find) {
                for key in ["properties", "methods", "events"] {
                    if let Some(a) = out[key].as_array_mut() {
                        a.extend(list(parent, key).iter().cloned());
                    }
                }
            }
        }
        Some(out)
    }

    /// `GetDatatype`.
    pub(crate) fn datatype(&self, name: &str, inherited: bool) -> Option<Value> {
        let find = |n: &str| self.datatypes.iter().find(|x| x.0 == n).map(|x| &x.1);
        let mut out = find(name)?.clone();
        // Only a struct has inherited elements: its parents' fields.
        if inherited && out["type"] == 2 {
            let mut parent = out["parentType"].as_str().and_then(find);
            while let Some(p) = parent {
                if let Some(a) = out["fields"].as_array_mut() {
                    a.extend(list(p, "fields").iter().cloned());
                }
                parent = p["parentType"].as_str().and_then(find);
            }
        }
        Some(out)
    }
}

/// An object from pairs.
pub(crate) fn object<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Object(Map::from_iter(
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)),
    ))
}
