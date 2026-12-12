//! Second stage of the generator: turn the flat [`RawModel`] into the checked
//! [`Model`]. Flaws in the official model are corrected only through the
//! explicit, documented entries of `overrides.toml`; anything else that does
//! not fit is reported, every problem at once.

use crate::ir::{
    ClassDef, ElementId, EnumItem, EventDef, Field, IntRepr, Marks, MethodDef, Model, Param,
    PropertyDef, TypeDef, TypeKind,
};
use crate::typeref::{parse_type, TypeRef};
use crate::xmi::{Direction, RawAttribute, RawElement, RawModel, RawOperation};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Names accepted as the head of a generic type such as `OcaList<T>`.
pub const GENERIC_HEADS: [&str; 10] = [
    "OcaList",
    "OcaList32",
    "OcaList2D",
    "OcaArray1D",
    "OcaArray2D",
    "OcaMap",
    "OcaMultiMap",
    "OcaInterval",
    "OcaVariant",
    "OcaBlobFixedLen",
];

const CLASS_STEREOTYPES: [&str; 6] = [
    "controlClass",
    "singleton",
    "manager",
    "abstract",
    "root",
    "deprecated",
];
/// Class stereotypes that say the class is instantiable.
const CONCRETE_STEREOTYPES: [&str; 3] = ["controlClass", "singleton", "manager"];
const DEPRECATED_PACKAGE: &str = "Deprecated Components";
const CLASS_ID_ATTR: &str = "ClassID";
const CLASS_VERSION_ATTR: &str = "ClassVersion";

/// Corrections for flaws in the official model, read from `overrides.toml`.
/// Every entry carries a `reason`; an entry that matches nothing is an error.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overrides {
    #[serde(default)]
    pub rename: Vec<Rename>,
    #[serde(default)]
    pub opaque: Vec<Opaque>,
    #[serde(default)]
    pub type_param: Vec<TypeParam>,
    #[serde(default)]
    pub not_abstract: Vec<NotAbstract>,
    #[serde(default)]
    pub class_id: Vec<ClassIdChoice>,
    #[serde(default)]
    pub skip_member: Vec<SkipMember>,
    #[serde(default)]
    pub skip_element: Vec<SkipElement>,
    #[serde(default)]
    pub style: Vec<StyleFix>,
    #[serde(default)]
    pub kind: Vec<KindFix>,
    #[serde(default)]
    pub member_name: Vec<MemberName>,
}

/// Replace a type string (compared after trimming) wherever it occurs.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    pub from: String,
    pub to: String,
    pub reason: String,
}

/// Carry a type as raw bytes. Without `new`, it names a model element, which
/// becomes opaque whatever its stereotype. With `new = true`, it defines a type
/// the model lacks; it must then be referenced somewhere (usually via `rename`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opaque {
    pub name: String,
    #[serde(default)]
    pub new: bool,
    pub reason: String,
}

/// Declare a type parameter of a struct.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeParam {
    #[serde(rename = "struct")]
    pub struct_name: String,
    pub param: String,
    pub reason: String,
}

/// A class whose stereotype says concrete but whose `isAbstract` flag is set.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotAbstract {
    pub class: String,
    pub reason: String,
}

/// The class ID to use when the `ClassID` attribute and tags disagree.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassIdChoice {
    pub class: String,
    pub value: String,
    pub reason: String,
}

/// Drop a property, method or event of a class.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipMember {
    pub class: String,
    pub member: String,
    pub reason: String,
}

/// Drop a whole model element.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipElement {
    pub name: String,
    pub reason: String,
}

/// Replace the style string of a class member.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StyleFix {
    pub class: String,
    pub member: String,
    pub value: String,
    pub reason: String,
}

/// Resolve an element as if it had another stereotype.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindFix {
    pub element: String,
    pub stereotype: String,
    pub reason: String,
}

/// Replace the name of a class member.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberName {
    pub class: String,
    pub member: String,
    pub value: String,
    pub reason: String,
}

/// Override kinds, in the order [`Overrides::entries`] lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum OverrideKind {
    Rename,
    Opaque,
    TypeParam,
    NotAbstract,
    ClassId,
    SkipMember,
    SkipElement,
    Style,
    Kind,
    MemberName,
}

impl Overrides {
    /// Every entry: kind, index within its kind, a label, and its reason.
    fn entries(&self) -> Vec<(OverrideKind, usize, String, &str)> {
        let mut out = Vec::new();
        for (i, o) in self.rename.iter().enumerate() {
            out.push((
                OverrideKind::Rename,
                i,
                format!("rename {:?}", o.from),
                o.reason.as_str(),
            ));
        }
        for (i, o) in self.opaque.iter().enumerate() {
            out.push((
                OverrideKind::Opaque,
                i,
                format!("opaque {}", o.name),
                &o.reason,
            ));
        }
        for (i, o) in self.type_param.iter().enumerate() {
            let label = format!("type_param {}.{}", o.struct_name, o.param);
            out.push((OverrideKind::TypeParam, i, label, &o.reason));
        }
        for (i, o) in self.not_abstract.iter().enumerate() {
            let label = format!("not_abstract {}", o.class);
            out.push((OverrideKind::NotAbstract, i, label, &o.reason));
        }
        for (i, o) in self.class_id.iter().enumerate() {
            out.push((
                OverrideKind::ClassId,
                i,
                format!("class_id {}", o.class),
                &o.reason,
            ));
        }
        for (i, o) in self.skip_member.iter().enumerate() {
            let label = format!("skip_member {}.{}", o.class, o.member);
            out.push((OverrideKind::SkipMember, i, label, &o.reason));
        }
        for (i, o) in self.skip_element.iter().enumerate() {
            let label = format!("skip_element {}", o.name);
            out.push((OverrideKind::SkipElement, i, label, &o.reason));
        }
        for (i, o) in self.style.iter().enumerate() {
            let label = format!("style {}.{}", o.class, o.member);
            out.push((OverrideKind::Style, i, label, &o.reason));
        }
        for (i, o) in self.kind.iter().enumerate() {
            out.push((
                OverrideKind::Kind,
                i,
                format!("kind {}", o.element),
                &o.reason,
            ));
        }
        for (i, o) in self.member_name.iter().enumerate() {
            let label = format!("member_name {}.{}", o.class, o.member);
            out.push((OverrideKind::MemberName, i, label, &o.reason));
        }
        out
    }
}

pub fn load_overrides(path: &Path) -> Result<Overrides, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{}: cannot read: {e}", path.display()))?;
    parse_overrides(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Parse the text of an `overrides.toml`, checking every entry has a reason.
pub fn parse_overrides(text: &str) -> Result<Overrides, String> {
    let ov: Overrides = toml::from_str(text).map_err(|e| e.to_string())?;
    for (_, _, label, reason) in ov.entries() {
        if reason.trim().is_empty() {
            return Err(format!("{label} has an empty reason"));
        }
    }
    for o in &ov.class_id {
        parse_class_id(&o.value).map_err(|e| format!("class_id {}: {e}", o.class))?;
    }
    Ok(ov)
}

/// Resolve the raw model. Returns every problem found, not just the first.
pub fn resolve(raw: &RawModel, ov: &Overrides) -> Result<Model, Vec<String>> {
    let mut r = Resolver {
        ov,
        used: HashSet::new(),
        referenced: HashSet::new(),
        errors: Vec::new(),
    };
    let mut types = Vec::new();
    let mut classes = Vec::new();
    for e in &raw.elements {
        if r.skip_element(&e.name) {
            continue;
        }
        if r.opaque(&e.name) {
            types.push(TypeDef {
                name: e.name.clone(),
                kind: TypeKind::Opaque,
                deprecated: element_deprecated(e),
                doc: e.doc.clone(),
            });
            continue;
        }
        let stereotype = r.stereotype(e);
        match stereotype.as_deref() {
            Some("datatype") => {}
            Some(s) if CLASS_STEREOTYPES.contains(&s) => {
                if let Some(c) = r.class(e, s) {
                    classes.push(c);
                }
            }
            s => {
                if let Some(t) = r.type_def(e, s) {
                    types.push(t);
                }
            }
        }
    }
    for o in ov.opaque.iter().filter(|o| o.new) {
        if raw.elements.iter().any(|e| e.name == o.name) {
            r.errors.push(format!(
                "opaque {} has new = true but the model defines that name",
                o.name
            ));
        } else {
            types.push(TypeDef {
                name: o.name.clone(),
                kind: TypeKind::Opaque,
                deprecated: false,
                doc: None,
            });
        }
    }
    types.sort_by(|a, b| a.name.cmp(&b.name));
    classes.sort_by(|a, b| a.name.cmp(&b.name));
    let model = Model { types, classes };
    r.check_model(&model);
    r.check_unused();
    if r.errors.is_empty() {
        Ok(model)
    } else {
        Err(r.errors)
    }
}

struct Resolver<'o> {
    ov: &'o Overrides,
    used: HashSet<(OverrideKind, usize)>,
    /// Every type name referenced from a checked site.
    referenced: HashSet<String>,
    errors: Vec<String>,
}

/// Common view of properties, methods and events for the shared-ID check.
trait Member {
    fn name(&self) -> &str;
    fn id(&self) -> ElementId;
    fn deprecated(&self) -> bool;
    fn set_alias_of(&mut self, current: String);
}

macro_rules! member {
    ($t:ty) => {
        impl Member for $t {
            fn name(&self) -> &str {
                &self.name
            }
            fn id(&self) -> ElementId {
                self.id
            }
            fn deprecated(&self) -> bool {
                self.deprecated
            }
            fn set_alias_of(&mut self, current: String) {
                self.alias_of = Some(current);
            }
        }
    };
}
member!(PropertyDef);
member!(MethodDef);
member!(EventDef);

impl<'o> Resolver<'o> {
    /// Index of the first entry of `list` matching `pred`, marked used.
    fn find<T>(&mut self, k: OverrideKind, list: &[T], pred: impl Fn(&T) -> bool) -> Option<usize> {
        let i = list.iter().position(pred)?;
        self.used.insert((k, i));
        Some(i)
    }

    fn skip_element(&mut self, name: &str) -> bool {
        let ov = self.ov;
        let list = &ov.skip_element;
        self.find(OverrideKind::SkipElement, list, |o| o.name == name)
            .is_some()
    }

    fn opaque(&mut self, name: &str) -> bool {
        let ov = self.ov;
        let list = &ov.opaque;
        self.find(OverrideKind::Opaque, list, |o| !o.new && o.name == name)
            .is_some()
    }

    /// A member's name, or the one a `member_name` override substitutes.
    fn member_name(&mut self, class: &str, member: &str) -> String {
        let ov = self.ov;
        let list = &ov.member_name;
        match self.find(OverrideKind::MemberName, list, |o| {
            o.class == class && o.member == member
        }) {
            Some(i) => list[i].value.clone(),
            None => member.to_string(),
        }
    }

    fn skip_member(&mut self, class: &str, member: &str) -> bool {
        let ov = self.ov;
        let list = &ov.skip_member;
        self.find(OverrideKind::SkipMember, list, |o| {
            o.class == class && o.member == member
        })
        .is_some()
    }

    /// The element's stereotype, or the one a `kind` override substitutes.
    fn stereotype(&mut self, e: &RawElement) -> Option<String> {
        let ov = self.ov;
        let list = &ov.kind;
        match self.find(OverrideKind::Kind, list, |o| o.element == e.name) {
            Some(i) => Some(list[i].stereotype.clone()),
            None => e.stereotype.clone(),
        }
    }

    /// A member's style string, or the one a `style` override substitutes.
    fn style_of<'a>(&mut self, class: &str, member: &str, raw: Option<&'a str>) -> Option<&'a str>
    where
        'o: 'a,
    {
        let ov = self.ov;
        let list = &ov.style;
        match self.find(OverrideKind::Style, list, |o| {
            o.class == class && o.member == member
        }) {
            Some(i) => Some(list[i].value.as_str()),
            None => raw,
        }
    }

    /// Parse a type string at `site`, applying any `rename` first.
    fn type_at(&mut self, site: &str, s: Option<&str>) -> Option<TypeRef> {
        let Some(s) = s else {
            self.errors.push(format!("{site}: no type"));
            return None;
        };
        let s = s.trim();
        let ov = self.ov;
        let list = &ov.rename;
        let s = match self.find(OverrideKind::Rename, list, |o| o.from.trim() == s) {
            Some(i) => list[i].to.as_str(),
            None => s,
        };
        match parse_type(s) {
            Ok(t) => Some(t),
            Err(e) => {
                self.errors.push(format!("{site}: {e}"));
                None
            }
        }
    }

    fn type_def(&mut self, e: &RawElement, stereotype: Option<&str>) -> Option<TypeDef> {
        let kind = match stereotype {
            Some("primitive") => TypeKind::Primitive,
            Some("typedef") => match &e.parent {
                Some(p) => TypeKind::Alias {
                    target: self.typedef_target(e, p)?,
                },
                None => {
                    self.errors
                        .push(format!("typedef {}: no parent type to alias", e.name));
                    return None;
                }
            },
            Some("enum") => TypeKind::Enum {
                repr: IntRepr::U8,
                items: self.enum_items(e)?,
            },
            Some("enumlong") => TypeKind::Enum {
                repr: IntRepr::U16,
                items: self.enum_items(e)?,
            },
            Some("bitset") => TypeKind::BitSet {
                repr: IntRepr::U16,
                flags: self.values(e).map(|mut f| {
                    f.sort_by_key(|(_, v)| *v);
                    f
                })?,
            },
            Some("struct") | Some("JSON") => self.struct_kind(e)?,
            other => {
                self.errors.push(format!(
                    "element {}: unknown stereotype {}",
                    e.name,
                    other.unwrap_or("(none)")
                ));
                return None;
            }
        };
        Some(TypeDef {
            name: e.name.clone(),
            kind,
            deprecated: element_deprecated(e),
            doc: e.doc.clone(),
        })
    }

    /// A typedef's target: its parent, with the template arguments its
    /// Generalization binds. A generic head needs arguments.
    fn typedef_target(&mut self, e: &RawElement, parent: &str) -> Option<TypeRef> {
        if e.parent_args.is_empty() {
            if GENERIC_HEADS.contains(&parent) {
                self.errors.push(format!(
                    "typedef {}: generic {parent} without type arguments",
                    e.name
                ));
                return None;
            }
            return Some(TypeRef::Named(parent.to_string()));
        }
        // One actual may hold several arguments ("A, B"), so the whole list is
        // parsed as one generic type string.
        let actuals: Vec<&str> = e.parent_args.iter().map(|(_, a)| a.as_str()).collect();
        let s = format!("{parent}<{}>", actuals.join(","));
        match parse_type(&s) {
            Ok(t) => Some(t),
            Err(err) => {
                self.errors
                    .push(format!("typedef {}: arguments of {parent}: {err}", e.name));
                None
            }
        }
    }

    /// Enum items, ascending by value. An item is deprecated by its stereotype
    /// or a `d:` mark in its style. Items may share a value only when exactly
    /// one of them is not deprecated.
    fn enum_items(&mut self, e: &RawElement) -> Option<Vec<EnumItem>> {
        let values = self.values(e)?;
        let mut items = Vec::new();
        let mut ok = true;
        for ((name, value), a) in values.into_iter().zip(&e.attributes) {
            let marks = match a.style.as_deref().map(str::trim) {
                None | Some("") => Marks::default(),
                Some(s) => match parse_field_style(s)
                    .map(|(_, m)| m)
                    .or_else(|_| parse_marks(s))
                {
                    Ok(m) => m,
                    Err(err) => {
                        ok = false;
                        self.errors
                            .push(format!("{}.{name}: style {s:?}: {err}", e.name));
                        continue;
                    }
                },
            };
            items.push(EnumItem {
                name,
                value,
                deprecated: member_deprecated(a.stereotype.as_deref(), &marks),
            });
        }
        items.sort_by_key(|i| i.value);
        for group in items.chunk_by(|a, b| a.value == b.value) {
            if group.len() > 1 && group.iter().filter(|i| !i.deprecated).count() != 1 {
                ok = false;
                let names: Vec<&str> = group.iter().map(|i| i.name.as_str()).collect();
                self.errors.push(format!(
                    "enum {}: items {} share value {}; only deprecated old names may repeat the value of exactly one current item",
                    e.name,
                    names.join(" and "),
                    group[0].value
                ));
            }
        }
        ok.then_some(items)
    }

    /// Enum items or bitset flags: name and `initial` value, in file order.
    fn values(&mut self, e: &RawElement) -> Option<Vec<(String, u32)>> {
        let mut out = Vec::new();
        let mut ok = true;
        for a in &e.attributes {
            match a.initial.as_deref().map(str::trim).map(str::parse::<u32>) {
                Some(Ok(v)) => out.push((a.name.clone(), v)),
                _ => {
                    ok = false;
                    self.errors.push(format!(
                        "{}.{}: value {:?} is not a number",
                        e.name, a.name, a.initial
                    ));
                }
            }
        }
        ok.then_some(out)
    }

    fn struct_kind(&mut self, e: &RawElement) -> Option<TypeKind> {
        // An entry counts as used only once a field refers to it (check_model).
        let type_params: Vec<String> = self
            .ov
            .type_param
            .iter()
            .filter(|o| o.struct_name == e.name)
            .map(|o| o.param.clone())
            .collect();
        let single = e.attributes.len() == 1;
        let mut fields = Vec::new();
        let mut ok = true;
        for a in &e.attributes {
            let site = format!("{}.{}", e.name, a.name);
            // A lone field has nothing to be ordered against, so needs no style.
            let parsed = match a.style.as_deref() {
                None if single => Ok((0, Marks::default())),
                style => parse_field_style(style.unwrap_or("")),
            };
            let (order, marks) = match parsed {
                Ok(x) => x,
                Err(err) => {
                    let style = a.style.as_deref().unwrap_or("");
                    self.errors.push(format!("{site}: style {style:?}: {err}"));
                    ok = false;
                    continue;
                }
            };
            let Some(ty) = self.type_at(&site, a.type_str.as_deref()) else {
                ok = false;
                continue;
            };
            fields.push((
                order,
                Field {
                    name: a.name.clone(),
                    ty,
                    deprecated: member_deprecated(a.stereotype.as_deref(), &marks),
                },
            ));
        }
        fields.sort_by_key(|(order, _)| *order);
        ok.then(|| TypeKind::Struct {
            type_params,
            fields: fields.into_iter().map(|(_, f)| f).collect(),
        })
    }

    fn class(&mut self, e: &RawElement, stereotype: &str) -> Option<ClassDef> {
        let attr = |n: &str| e.attributes.iter().find(|a| a.name == n);
        let Some(id_attr) = attr(CLASS_ID_ATTR) else {
            self.errors.push(format!(
                "class {} (stereotype {stereotype}) has no ClassID attribute",
                e.name
            ));
            return None;
        };
        let class_id = self.class_id(e, id_attr)?;
        let version = match attr(CLASS_VERSION_ATTR)
            .and_then(|a| a.initial.as_deref())
            .map(|v| v.trim().parse::<u16>())
        {
            Some(Ok(v)) => v,
            other => {
                self.errors.push(format!(
                    "class {}: ClassVersion missing or not a number ({other:?})",
                    e.name
                ));
                return None;
            }
        };
        let parent = e.parent.clone();
        if parent.is_none() && class_id != [1] {
            self.errors
                .push(format!("class {}: no parent class", e.name));
        }
        let is_abstract = self.is_abstract(e, stereotype);

        let mut properties = Vec::new();
        for a in &e.attributes {
            if a.name == CLASS_ID_ATTR || a.name == CLASS_VERSION_ATTR {
                continue;
            }
            if self.skip_member(&e.name, &a.name) {
                continue;
            }
            if let Some(p) = self.property(e, a) {
                properties.push(p);
            }
        }
        let mut methods = Vec::new();
        let mut events = Vec::new();
        for o in &e.operations {
            if self.skip_member(&e.name, &o.name) {
                continue;
            }
            self.operation(e, o, &mut methods, &mut events);
        }
        self.shared_ids(&e.name, "property", 'p', &mut properties);
        self.shared_ids(&e.name, "method", 'm', &mut methods);
        self.shared_ids(&e.name, "event", 'e', &mut events);

        Some(ClassDef {
            name: e.name.clone(),
            class_id,
            version,
            parent,
            is_abstract,
            deprecated: element_deprecated(e),
            doc: e.doc.clone(),
            properties,
            methods,
            events,
        })
    }

    /// The `ClassID` attribute's value, checked against the element's tags.
    fn class_id(&mut self, e: &RawElement, id_attr: &RawAttribute) -> Option<Vec<u16>> {
        let value = id_attr.initial.as_deref().unwrap_or("").trim();
        let tags_agree = e.class_id_tags.iter().all(|t| t.trim() == value);
        let ov = self.ov;
        let list = &ov.class_id;
        let choice = self.find(OverrideKind::ClassId, list, |o| o.class == e.name);
        let chosen = match (tags_agree, choice) {
            (true, None) => value.to_string(),
            (false, Some(i)) => list[i].value.trim().to_string(),
            (true, Some(_)) => {
                self.errors.push(format!(
                    "class_id override for {}: ClassID attribute and tags already agree ({value})",
                    e.name
                ));
                return None;
            }
            (false, None) => {
                self.errors.push(format!(
                    "class {}: ClassID attribute {value:?} disagrees with ClassID tags {:?}",
                    e.name, e.class_id_tags
                ));
                return None;
            }
        };
        match parse_class_id(&chosen) {
            Ok(id) => Some(id),
            Err(err) => {
                self.errors.push(format!("class {}: {err}", e.name));
                None
            }
        }
    }

    fn is_abstract(&mut self, e: &RawElement, stereotype: &str) -> bool {
        let concrete = CONCRETE_STEREOTYPES.contains(&stereotype);
        let ov = self.ov;
        let list = &ov.not_abstract;
        let choice = self.find(OverrideKind::NotAbstract, list, |o| o.class == e.name);
        match (concrete && e.is_abstract, choice) {
            (true, Some(_)) => false,
            (true, None) => {
                self.errors.push(format!(
                    "class {}: stereotype {stereotype} says concrete but isAbstract is set",
                    e.name
                ));
                true
            }
            (false, Some(_)) => {
                self.errors.push(format!(
                    "not_abstract override for {}: no conflict to resolve",
                    e.name
                ));
                e.is_abstract
            }
            (false, None) => e.is_abstract || stereotype == "abstract",
        }
    }

    fn property(&mut self, e: &RawElement, a: &RawAttribute) -> Option<PropertyDef> {
        let site = format!("{}.{}", e.name, a.name);
        let style = self.style_of(&e.name, &a.name, a.style.as_deref());
        let (id, letter, marks) = self.member_style(&site, style)?;
        if letter != 'p' {
            self.errors.push(format!(
                "{site}: attribute style has kind {letter:?}, expected 'p'"
            ));
            return None;
        }
        let ty = self.type_at(&site, a.type_str.as_deref())?;
        Some(PropertyDef {
            name: self.member_name(&e.name, &a.name),
            id,
            ty,
            deprecated: member_deprecated(a.stereotype.as_deref(), &marks),
            alias_of: None,
        })
    }

    fn operation(
        &mut self,
        e: &RawElement,
        o: &RawOperation,
        methods: &mut Vec<MethodDef>,
        events: &mut Vec<EventDef>,
    ) {
        let site = format!("{}.{}", e.name, o.name);
        let style = self.style_of(&e.name, &o.name, o.style.as_deref());
        let Some((id, letter, marks)) = self.member_style(&site, style) else {
            return;
        };
        let deprecated = member_deprecated(o.stereotype.as_deref(), &marks);
        let is_event = o.stereotype.as_deref() == Some("event") || letter == 'e';
        if !is_event && letter != 'm' {
            self.errors.push(format!(
                "{site}: operation style has kind {letter:?}, expected 'm' or 'e'"
            ));
            return;
        }
        let args: Vec<_> = o
            .params
            .iter()
            .filter(|p| p.direction != Direction::Return)
            .collect();
        if is_event {
            let data = match args.as_slice() {
                [] => Some(TypeRef::Void),
                [p] => self.type_at(&format!("{site}({})", p.name), p.type_str.as_deref()),
                _ => {
                    self.errors.push(format!(
                        "{site}: event has {} parameters, expected at most one",
                        args.len()
                    ));
                    None
                }
            };
            if let Some(data) = data {
                events.push(EventDef {
                    name: self.member_name(&e.name, &o.name),
                    id,
                    data,
                    deprecated,
                    alias_of: None,
                });
            }
            return;
        }
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        let mut ok = true;
        for p in args {
            let Some(ty) = self.type_at(&format!("{site}({})", p.name), p.type_str.as_deref())
            else {
                ok = false;
                continue;
            };
            let param = Param {
                name: p.name.clone(),
                ty,
            };
            if matches!(p.direction, Direction::Out | Direction::InOut) {
                outputs.push(param.clone());
            }
            if matches!(p.direction, Direction::In | Direction::InOut) {
                inputs.push(param);
            }
        }
        if ok {
            methods.push(MethodDef {
                name: self.member_name(&e.name, &o.name),
                id,
                inputs,
                outputs,
                deprecated,
                alias_of: None,
            });
        }
    }

    fn member_style(
        &mut self,
        site: &str,
        style: Option<&str>,
    ) -> Option<(ElementId, char, Marks)> {
        let style = style.unwrap_or("");
        match parse_member_style(style) {
            Ok(x) => Some(x),
            Err(err) => {
                self.errors.push(format!("{site}: style {style:?}: {err}"));
                None
            }
        }
    }

    /// Sort members by ID and check that IDs are unique. Two members may share
    /// an ID when exactly one is deprecated: an old name kept beside its renamed
    /// successor. The deprecated one gets `alias_of` = the current name.
    fn shared_ids<M: Member>(&mut self, class: &str, what: &str, letter: char, ms: &mut [M]) {
        ms.sort_by_key(|m| m.id());
        let mut start = 0;
        while start < ms.len() {
            let id = ms[start].id();
            let end = start + ms[start..].iter().take_while(|m| m.id() == id).count();
            let group = &mut ms[start..end];
            if group.len() > 1 {
                let deprecated: Vec<usize> = (0..group.len())
                    .filter(|&i| group[i].deprecated())
                    .collect();
                if let ([d], [_, _]) = (deprecated.as_slice(), &*group) {
                    let current = group[1 - d].name().to_string();
                    group[*d].set_alias_of(current);
                } else {
                    let names: Vec<&str> = group.iter().map(|m| m.name()).collect();
                    self.errors.push(format!(
                        "class {class}: {what} {} share ID {:02}{letter}{:02}",
                        names.join(" and "),
                        id.level,
                        id.index
                    ));
                }
            }
            start = end;
        }
    }

    /// Whole-model checks: unique names, unique class IDs, parents, type references.
    fn check_model(&mut self, m: &Model) {
        let mut names: HashSet<&str> = HashSet::new();
        for n in m
            .types
            .iter()
            .map(|t| t.name.as_str())
            .chain(m.classes.iter().map(|c| c.name.as_str()))
        {
            if !names.insert(n) {
                self.errors
                    .push(format!("name {n} is defined more than once"));
            }
        }
        let class_names: HashSet<&str> = m.classes.iter().map(|c| c.name.as_str()).collect();

        let mut ids: BTreeMap<&[u16], &str> = BTreeMap::new();
        for c in &m.classes {
            if let Some(first) = ids.insert(&c.class_id, &c.name) {
                self.errors.push(format!(
                    "classes {first} and {} share ClassID {}",
                    c.name,
                    dotted(&c.class_id)
                ));
            }
            if let Some(p) = &c.parent {
                if !class_names.contains(p.as_str()) {
                    self.errors
                        .push(format!("class {}: parent {p} is not a class", c.name));
                }
            }
        }

        for t in &m.types {
            match &t.kind {
                TypeKind::Alias { target } => {
                    self.check_ref(&names, &[], target, &format!("typedef {}", t.name), false)
                }
                TypeKind::Struct {
                    type_params,
                    fields,
                } => {
                    for f in fields {
                        let site = format!("{}.{}", t.name, f.name);
                        self.check_ref(&names, type_params, &f.ty, &site, false);
                    }
                    for p in type_params {
                        let i = self
                            .ov
                            .type_param
                            .iter()
                            .position(|o| o.struct_name == t.name && &o.param == p);
                        if let Some(i) = i {
                            if fields.iter().any(|f| mentions(&f.ty, p)) {
                                self.used.insert((OverrideKind::TypeParam, i));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for c in &m.classes {
            for p in &c.properties {
                let site = format!("{}.{}", c.name, p.name);
                self.check_ref(&names, &[], &p.ty, &site, false);
            }
            for me in &c.methods {
                for p in me.inputs.iter().chain(&me.outputs) {
                    let site = format!("{}.{}({})", c.name, me.name, p.name);
                    self.check_ref(&names, &[], &p.ty, &site, false);
                }
            }
            for v in &c.events {
                let site = format!("{}.{}", c.name, v.name);
                if v.data != TypeRef::Void {
                    self.check_ref(&names, &[], &v.data, &site, false);
                }
            }
        }
        for (i, o) in self.ov.opaque.iter().enumerate() {
            if o.new && self.referenced.contains(&o.name) {
                self.used.insert((OverrideKind::Opaque, i));
            }
        }
    }

    fn check_ref(
        &mut self,
        known: &HashSet<&str>,
        params: &[String],
        t: &TypeRef,
        site: &str,
        is_arg: bool,
    ) {
        match t {
            TypeRef::Void => self.errors.push(format!("{site}: void is not a data type")),
            TypeRef::Const(n) => {
                if !is_arg {
                    self.errors
                        .push(format!("{site}: {n} is a number, not a type"));
                }
            }
            TypeRef::Named(n) => {
                self.referenced.insert(n.clone());
                if !known.contains(n.as_str()) && !params.contains(n) {
                    self.errors.push(format!("{site}: unknown type {n}"));
                }
            }
            TypeRef::Generic { name, args } => {
                if !GENERIC_HEADS.contains(&name.as_str()) {
                    self.errors
                        .push(format!("{site}: {name} is not a known generic type"));
                }
                for a in args {
                    self.check_ref(known, params, a, site, true);
                }
            }
        }
    }

    fn check_unused(&mut self) {
        for (k, i, label, _) in self.ov.entries() {
            if !self.used.contains(&(k, i)) {
                self.errors
                    .push(format!("unused override: {label} matches nothing"));
            }
        }
    }
}

fn mentions(t: &TypeRef, name: &str) -> bool {
    match t {
        TypeRef::Named(n) => n == name,
        TypeRef::Generic { name: g, args } => g == name || args.iter().any(|a| mentions(a, name)),
        TypeRef::Void | TypeRef::Const(_) => false,
    }
}

fn dotted(id: &[u16]) -> String {
    id.iter().map(u16::to_string).collect::<Vec<_>>().join(".")
}

fn element_deprecated(e: &RawElement) -> bool {
    e.stereotype.as_deref() == Some("deprecated")
        || e.package_path.iter().any(|p| p == DEPRECATED_PACKAGE)
}

fn member_deprecated(stereotype: Option<&str>, marks: &Marks) -> bool {
    stereotype == Some("deprecated") || marks.deprecated_in.is_some()
}

fn parse_class_id(s: &str) -> Result<Vec<u16>, String> {
    s.trim()
        .split('.')
        .map(|p| p.trim().parse::<u16>())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("bad class ID {s:?}"))
}

/// Split leading ASCII digits off `s`.
fn digits(s: &str) -> (&str, &str) {
    let n = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s.split_at(n)
}

/// A member style: `NNxNN` (level, kind letter, index) then version marks.
fn parse_member_style(s: &str) -> Result<(ElementId, char, Marks), String> {
    let t = s.trim_start();
    let (level, rest) = digits(t);
    let mut chars = rest.chars();
    let letter = chars.next().map(|c| c.to_ascii_lowercase());
    let (index, rest) = digits(chars.as_str());
    let (Ok(level), Some(letter), Ok(index)) = (level.parse::<u16>(), letter, index.parse::<u16>())
    else {
        return Err("expected a leading ID of the form NNxNN".to_string());
    };
    Ok((ElementId { level, index }, letter, parse_marks(rest)?))
}

/// A struct field style: a field number then version marks.
fn parse_field_style(s: &str) -> Result<(u32, Marks), String> {
    let (n, rest) = digits(s.trim_start());
    let n = n
        .parse::<u32>()
        .map_err(|_| "expected a leading field number".to_string())?;
    Ok((n, parse_marks(rest)?))
}

/// Version marks `([dacn]):?(\d+)`, case-insensitive, separated by blanks.
fn parse_marks(s: &str) -> Result<Marks, String> {
    let mut marks = Marks::default();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        let mut chars = rest.chars();
        let letter = chars.next().map(|c| c.to_ascii_lowercase());
        let after = chars.as_str();
        let after = after.strip_prefix(':').unwrap_or(after);
        let (num, tail) = digits(after);
        match (letter, num.parse::<u16>()) {
            (Some(l @ ('d' | 'a' | 'c' | 'n')), Ok(v)) => {
                if l == 'd' {
                    marks.deprecated_in = Some(v);
                }
                marks.raw.push((l, v));
                rest = tail.trim_start();
            }
            _ => return Err(format!("unexpected text {rest:?}")),
        }
    }
    Ok(marks)
}
