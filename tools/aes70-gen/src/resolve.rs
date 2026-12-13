// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Second stage of the generator: turn the flat [`RawModel`] into the checked
//! [`Model`]. Flaws in the official model are corrected only through the
//! explicit, documented entries of `overrides.toml`; anything else that does
//! not fit is reported, every problem at once.

use crate::ir::{
    ClassDef, ElementId, EnumItem, EventDef, Field, Getter, IntRepr, Marks, MethodDef, Model,
    ObjectNumber, Param, PropertyDef, Setter, TypeDef, TypeKind, BUILTIN_GENERICS,
};
use crate::typeref::{parse_type, TypeRef};
use crate::xmi::{Direction, RawAttribute, RawElement, RawModel, RawOperation};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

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
/// Above this many elements, a model must have a [`DEPRECATED_PACKAGE`].
const LARGE_MODEL: usize = 100;
/// Parents that give a bitset its width.
const BITSET_PARENTS: [(&str, IntRepr); 1] = [("OcaBitSet16", IntRepr::U16)];
/// Enum items that mark the first of the values left open to extensions.
const OPEN_BASE_ITEMS: [&str; 3] = ["ExpansionBase", "ProprietaryBase", "ProprietaryValueBase"];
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
    pub handwritten: Vec<HandWritten>,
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
    #[serde(default)]
    pub field_order: Vec<FieldOrder>,
    #[serde(default)]
    pub fill: Vec<Fill>,
    #[serde(default)]
    pub bitset_width: Vec<BitsetWidth>,
    #[serde(default)]
    pub open_enum: Vec<OpenEnum>,
    #[serde(default)]
    pub object_numbers: Vec<ObjectNumbers>,
    #[serde(default)]
    pub param_direction: Vec<ParamDirection>,
    #[serde(default)]
    pub accessor: Vec<Accessor>,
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
/// becomes opaque; `was` is the element's stereotype, checked against the
/// model. With `new = true`, it defines a type the model lacks (and takes no
/// `was`); it must then be referenced somewhere (usually via `rename`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opaque {
    pub name: String,
    #[serde(default)]
    pub new: bool,
    pub was: Option<String>,
    pub reason: String,
}

/// A type written by hand in the model crate: the element is not emitted, and
/// references to it resolve to `crate::<name>`. `was` is the element's
/// stereotype, checked against the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandWritten {
    pub name: String,
    pub was: String,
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

/// Drop a property, method or event of a class. `was` is the member's raw
/// style string, or [`NONE`] when it has none, checked against the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipMember {
    pub class: String,
    pub member: String,
    pub was: String,
    pub reason: String,
}

/// Drop a whole model element. `was` is the element's stereotype, checked
/// against the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipElement {
    pub name: String,
    pub was: String,
    pub reason: String,
}

/// Replace the style string of a class member. `was` is the original style
/// string, checked against the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StyleFix {
    pub class: String,
    pub member: String,
    pub was: String,
    pub value: String,
    pub reason: String,
}

/// Resolve an element as if it had another stereotype. `was` is the original
/// stereotype, checked against the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindFix {
    pub element: String,
    pub was: String,
    pub stereotype: String,
    pub reason: String,
}

/// The `was` of an override for something the model leaves out (no style, no
/// stereotype).
pub const NONE: &str = "<none>";

/// Replace the name of a class member.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberName {
    pub class: String,
    pub member: String,
    pub value: String,
    pub reason: String,
}

/// The wire order of a struct's fields, replacing the order of their styles.
/// `fields` lists every field of the struct, by its model name.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldOrder {
    #[serde(rename = "struct")]
    pub struct_name: String,
    pub fields: Vec<String>,
    pub reason: String,
}

/// Carry the missing type arguments of a generic type used at `site` as bytes
/// (`Vec<u8>`). `site` is `Type.Field`, `Type` (a typedef), `Class.Member` or
/// `Class.Method(Param)`, as in the generator's error messages; `was` is the
/// type string the model has there, checked against the model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub site: String,
    pub was: String,
    pub reason: String,
}

/// The width of a bitset that has no bitset parent to give it one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitsetWidth {
    pub element: String,
    pub bits: u32,
    pub reason: String,
}

/// Open an enum the model leaves closed: every value from `from` up is legal
/// (held as `Proprietary`). For an enum whose model has no base item to say
/// so; `from` must lie above every item.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenEnum {
    pub element: String,
    pub from: u32,
    pub reason: String,
}

/// Read a struct-stereotyped element that is really a table of constants (each
/// field's initial value is the constant) as the fixed object numbers, instead
/// of a wire struct. `was` is the element's stereotype, checked against the
/// model.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectNumbers {
    pub element: String,
    pub was: String,
    pub reason: String,
}

/// Change the direction of one parameter of a method: `method` and `param`
/// by their model names, `was` the model's direction (`in`, `out` or
/// `inout`), checked against the model, `value` the one to use.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamDirection {
    pub class: String,
    pub method: String,
    pub param: String,
    pub was: String,
    pub value: String,
    pub reason: String,
}

/// The methods that read and write a property, where the naming rule (`Get`
/// or `Set` + the property's name) does not find them. `property` is a
/// current property (an alias takes the links of its current name). `getter`
/// and `setter` name a current method of the class; `""` forces none. The
/// getter takes no inputs; `value_output` picks its value output (from 0) and
/// skips the type check, which otherwise wants an output of the property's
/// type. The setter takes exactly one input, of the property's type. An entry
/// whose links the rule gives already is an error.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accessor {
    pub class: String,
    pub property: String,
    pub getter: Option<String>,
    pub setter: Option<String>,
    pub value_output: Option<u8>,
    pub reason: String,
}

/// A parameter direction as overrides write it.
fn parse_direction(s: &str) -> Option<Direction> {
    match s.trim() {
        "in" => Some(Direction::In),
        "out" => Some(Direction::Out),
        "inout" => Some(Direction::InOut),
        _ => None,
    }
}

fn direction_name(d: Direction) -> &'static str {
    match d {
        Direction::In => "in",
        Direction::Out => "out",
        Direction::InOut => "inout",
        Direction::Return => "return",
    }
}

/// Override kinds, in the order [`Overrides::entries`] lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum OverrideKind {
    Rename,
    Opaque,
    HandWritten,
    TypeParam,
    NotAbstract,
    ClassId,
    SkipMember,
    SkipElement,
    Style,
    Kind,
    MemberName,
    FieldOrder,
    Fill,
    BitsetWidth,
    OpenEnum,
    ObjectNumbers,
    ParamDirection,
    Accessor,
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
        for (i, o) in self.handwritten.iter().enumerate() {
            let label = format!("handwritten {}", o.name);
            out.push((OverrideKind::HandWritten, i, label, &o.reason));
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
        for (i, o) in self.field_order.iter().enumerate() {
            let label = format!("field_order {}", o.struct_name);
            out.push((OverrideKind::FieldOrder, i, label, &o.reason));
        }
        for (i, o) in self.fill.iter().enumerate() {
            out.push((OverrideKind::Fill, i, format!("fill {}", o.site), &o.reason));
        }
        for (i, o) in self.bitset_width.iter().enumerate() {
            let label = format!("bitset_width {}", o.element);
            out.push((OverrideKind::BitsetWidth, i, label, &o.reason));
        }
        for (i, o) in self.open_enum.iter().enumerate() {
            let label = format!("open_enum {}", o.element);
            out.push((OverrideKind::OpenEnum, i, label, &o.reason));
        }
        for (i, o) in self.object_numbers.iter().enumerate() {
            let label = format!("object_numbers {}", o.element);
            out.push((OverrideKind::ObjectNumbers, i, label, &o.reason));
        }
        for (i, o) in self.param_direction.iter().enumerate() {
            let label = format!("param_direction {}.{}({})", o.class, o.method, o.param);
            out.push((OverrideKind::ParamDirection, i, label, &o.reason));
        }
        for (i, o) in self.accessor.iter().enumerate() {
            let label = format!("accessor {}.{}", o.class, o.property);
            out.push((OverrideKind::Accessor, i, label, &o.reason));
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
    for o in &ov.param_direction {
        let label = format!("param_direction {}.{}({})", o.class, o.method, o.param);
        let (Some(was), Some(value)) = (parse_direction(&o.was), parse_direction(&o.value)) else {
            return Err(format!(
                "{label}: directions are \"in\", \"out\" or \"inout\", not {:?} and {:?}",
                o.was, o.value
            ));
        };
        if was == value {
            return Err(format!("{label}: `was` and `value` are the same"));
        }
    }
    for o in &ov.accessor {
        let label = format!("accessor {}.{}", o.class, o.property);
        if o.getter.is_none() && o.setter.is_none() && o.value_output.is_none() {
            return Err(format!(
                "{label}: give a getter, a setter or a value_output"
            ));
        }
        if o.getter.as_deref() == Some("") && o.value_output.is_some() {
            return Err(format!(
                "{label}: value_output needs a getter, but getter = \"\" forces none"
            ));
        }
    }
    for o in &ov.opaque {
        match (o.new, &o.was) {
            (true, Some(_)) => {
                return Err(format!(
                    "opaque {}: a new type takes no `was` (the model has no such element)",
                    o.name
                ))
            }
            (false, None) => {
                return Err(format!(
                    "opaque {}: `was` (the element's stereotype) is required",
                    o.name
                ))
            }
            _ => {}
        }
    }
    Ok(ov)
}

/// Resolve the raw model. Returns every problem found, not just the first.
pub fn resolve(raw: &RawModel, ov: &Overrides) -> Result<Model, Vec<String>> {
    let mut r = Resolver {
        ov,
        used: HashSet::new(),
        referenced: HashSet::new(),
        raw_types: HashMap::new(),
        fills: BTreeSet::new(),
        errors: Vec::new(),
    };
    // Deprecation is read from the package path, so a renamed package would
    // silently un-deprecate everything in it. (A small model, such as a test
    // fixture, may have no deprecated elements.)
    if raw.elements.len() > LARGE_MODEL
        && !raw
            .elements
            .iter()
            .any(|e| e.package_path.iter().any(|p| p == DEPRECATED_PACKAGE))
    {
        r.errors.push(format!(
            "deprecation package not found: no element of this {}-element model is in a package named {DEPRECATED_PACKAGE:?}",
            raw.elements.len()
        ));
    }
    let mut types = Vec::new();
    let mut classes = Vec::new();
    let mut object_numbers = Vec::new();
    for e in &raw.elements {
        if let Some(numbers) = r.object_numbers(e) {
            object_numbers = numbers;
            continue;
        }
        if r.skip_element(e) {
            continue;
        }
        if r.handwritten(e) {
            types.push(TypeDef {
                name: e.name.clone(),
                kind: TypeKind::HandWritten,
                deprecated: element_deprecated(e),
                doc: e.doc.clone(),
            });
            continue;
        }
        if r.opaque(e) {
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
    let mut model = Model {
        types,
        classes,
        fills: Vec::new(),
        object_numbers,
    };
    r.check_model(&model);
    let typedefs = Typedefs::of(&model.types);
    for c in &mut model.classes {
        r.accessors(&c.name, &mut c.properties, &c.methods, &typedefs);
    }
    model.fills = r.fills.iter().cloned().collect();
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
    /// The type string the model has at each use site, keyed as `fill`
    /// sites are.
    raw_types: HashMap<String, String>,
    /// Sites whose missing generic arguments a `fill` override approved.
    fills: BTreeSet<String>,
    errors: Vec<String>,
}

/// What a type reference may name, for the whole-model checks.
struct Scope<'m> {
    known: HashSet<&'m str>,
    /// Structs with type parameters: name → parameter count.
    generic_structs: HashMap<&'m str, usize>,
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

    /// Record an error when an override's `was` no longer matches what the
    /// model has (compared after trimming; absent is [`NONE`]): the model may
    /// have been corrected, so the override must be reviewed.
    fn check_was(&mut self, label: &str, what: &str, was: &str, actual: Option<&str>) {
        let actual = actual.map(str::trim).unwrap_or(NONE);
        if was.trim() != actual {
            self.errors.push(format!(
                "{label}: expects {what} {:?} but the model has {actual:?}; the model may have been corrected, so review the override",
                was.trim()
            ));
        }
    }

    fn skip_element(&mut self, e: &RawElement) -> bool {
        let ov = self.ov;
        let list = &ov.skip_element;
        let Some(i) = self.find(OverrideKind::SkipElement, list, |o| o.name == e.name) else {
            return false;
        };
        let label = format!("skip_element {}", e.name);
        self.check_was(&label, "stereotype", &list[i].was, e.stereotype.as_deref());
        true
    }

    /// The constants of an element an `object_numbers` override names: each
    /// field's name and initial value. `None` when no override names it.
    fn object_numbers(&mut self, e: &RawElement) -> Option<Vec<ObjectNumber>> {
        let ov = self.ov;
        let list = &ov.object_numbers;
        let i = self.find(OverrideKind::ObjectNumbers, list, |o| o.element == e.name)?;
        let label = format!("object_numbers {}", e.name);
        self.check_was(&label, "stereotype", &list[i].was, e.stereotype.as_deref());
        let mut out: Vec<ObjectNumber> = Vec::new();
        for a in &e.attributes {
            let Some(Ok(value)) = a.initial.as_deref().map(str::trim).map(str::parse::<u32>) else {
                self.errors.push(format!(
                    "{label}: {}.{}: value {:?} is not a number",
                    e.name, a.name, a.initial
                ));
                continue;
            };
            if let Some(first) = out.iter().find(|n| n.value == value) {
                self.errors.push(format!(
                    "{label}: {} has the same value ({value}) as {}",
                    a.name, first.name
                ));
                continue;
            }
            out.push(ObjectNumber {
                name: a.name.clone(),
                value,
                deprecated: member_deprecated(a.stereotype.as_deref(), &Marks::default()),
                doc: a.doc.clone(),
            });
        }
        Some(out)
    }

    fn handwritten(&mut self, e: &RawElement) -> bool {
        let ov = self.ov;
        let list = &ov.handwritten;
        let Some(i) = self.find(OverrideKind::HandWritten, list, |o| o.name == e.name) else {
            return false;
        };
        let label = format!("handwritten {}", e.name);
        self.check_was(&label, "stereotype", &list[i].was, e.stereotype.as_deref());
        true
    }

    fn opaque(&mut self, e: &RawElement) -> bool {
        let ov = self.ov;
        let list = &ov.opaque;
        let Some(i) = self.find(OverrideKind::Opaque, list, |o| !o.new && o.name == e.name) else {
            return false;
        };
        let label = format!("opaque {}", e.name);
        let was = list[i].was.as_deref().unwrap_or(NONE);
        self.check_was(&label, "stereotype", was, e.stereotype.as_deref());
        true
    }

    /// A parameter's direction, or the one a `param_direction` override
    /// substitutes.
    fn param_direction(
        &mut self,
        class: &str,
        method: &str,
        param: &str,
        raw: Direction,
    ) -> Direction {
        let ov = self.ov;
        let list = &ov.param_direction;
        let Some(i) = self.find(OverrideKind::ParamDirection, list, |o| {
            o.class == class && o.method == method && o.param == param
        }) else {
            return raw;
        };
        let o = &list[i];
        let label = format!("param_direction {class}.{method}({param})");
        self.check_was(&label, "direction", &o.was, Some(direction_name(raw)));
        // Checked when the overrides were parsed.
        parse_direction(&o.value).unwrap_or(raw)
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

    fn skip_member(&mut self, class: &str, member: &str, style: Option<&str>) -> bool {
        let ov = self.ov;
        let list = &ov.skip_member;
        let Some(i) = self.find(OverrideKind::SkipMember, list, |o| {
            o.class == class && o.member == member
        }) else {
            return false;
        };
        let label = format!("skip_member {class}.{member}");
        self.check_was(&label, "style", &list[i].was, style);
        true
    }

    /// The element's stereotype, or the one a `kind` override substitutes.
    fn stereotype(&mut self, e: &RawElement) -> Option<String> {
        let ov = self.ov;
        let list = &ov.kind;
        match self.find(OverrideKind::Kind, list, |o| o.element == e.name) {
            Some(i) => {
                let label = format!("kind {}", e.name);
                self.check_was(&label, "stereotype", &list[i].was, e.stereotype.as_deref());
                Some(list[i].stereotype.clone())
            }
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
            Some(i) => {
                let label = format!("style {class}.{member}");
                self.check_was(&label, "style", &list[i].was, raw);
                Some(list[i].value.as_str())
            }
            None => raw,
        }
    }

    /// Remember the type string the model has at a `fill` site.
    fn note_raw(&mut self, fill_site: String, s: Option<&str>) {
        if let Some(s) = s {
            self.raw_types.insert(fill_site, s.to_string());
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
            Some("enum") => self.enumeration(e, IntRepr::U8)?,
            Some("enumlong") => self.enumeration(e, IntRepr::U16)?,
            Some("bitset") => {
                let repr = self.bitset_repr(e);
                let flags = self.values(e).map(|mut f| {
                    f.sort_by_key(|(_, v)| *v);
                    f
                });
                TypeKind::BitSet {
                    repr: repr?,
                    flags: flags?,
                }
            }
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

    /// A bitset's width: given by its parent, one of [`BITSET_PARENTS`], or,
    /// for a bitset without a parent, by a `bitset_width` override.
    fn bitset_repr(&mut self, e: &RawElement) -> Option<IntRepr> {
        let ov = self.ov;
        let list = &ov.bitset_width;
        let choice = self.find(OverrideKind::BitsetWidth, list, |o| o.element == e.name);
        let from_parent = e.parent.as_deref().map(|p| {
            BITSET_PARENTS
                .iter()
                .find(|(n, _)| *n == p)
                .map(|(_, r)| *r)
        });
        match (from_parent, choice) {
            (Some(Some(repr)), None) => Some(repr),
            (Some(Some(_)), Some(_)) => {
                self.errors.push(format!(
                    "bitset_width {}: the model gives the width (parent {})",
                    e.name,
                    e.parent.as_deref().unwrap_or("")
                ));
                None
            }
            (Some(None), _) => {
                self.errors.push(format!(
                    "bitset {}: parent {} is not a bitset width ({})",
                    e.name,
                    e.parent.as_deref().unwrap_or(""),
                    BITSET_PARENTS.map(|(n, _)| n).join(", ")
                ));
                None
            }
            (None, Some(i)) => match list[i].bits {
                8 => Some(IntRepr::U8),
                16 => Some(IntRepr::U16),
                bits => {
                    self.errors.push(format!(
                        "bitset_width {}: bits = {bits}, expected 8 or 16",
                        e.name
                    ));
                    None
                }
            },
            (None, None) => {
                self.errors.push(format!(
                    "bitset {}: no bitset parent gives its width; add a bitset_width override",
                    e.name
                ));
                None
            }
        }
    }

    /// A typedef's target: its parent, with the template arguments its
    /// Generalization binds. (A generic parent without arguments is caught by
    /// the whole-model checks.)
    fn typedef_target(&mut self, e: &RawElement, parent: &str) -> Option<TypeRef> {
        if e.parent_args.is_empty() {
            self.note_raw(e.name.clone(), Some(parent));
            return Some(TypeRef::Named(parent.to_string()));
        }
        // Arguments are bound in file order, not by `formalName`; that is
        // sound only while there is one formal parameter.
        if e.parent_args.len() > 1 {
            self.errors.push(format!(
                "typedef {}: its Generalization binds {} formal parameters; only one is supported",
                e.name,
                e.parent_args.len()
            ));
            return None;
        }
        // One actual may hold several arguments ("A, B"), so the whole list is
        // parsed as one generic type string.
        let actuals: Vec<&str> = e.parent_args.iter().map(|(_, a)| a.as_str()).collect();
        let s = format!("{parent}<{}>", actuals.join(","));
        self.note_raw(e.name.clone(), Some(&s));
        match parse_type(&s) {
            Ok(t) => Some(t),
            Err(err) => {
                self.errors
                    .push(format!("typedef {}: arguments of {parent}: {err}", e.name));
                None
            }
        }
    }

    /// An enum. A base item (one of [`OPEN_BASE_ITEMS`]) opens it: every value
    /// from the base item's up is legal. Any other item whose name ends in
    /// `Base` is an error, so that a new spelling is noticed. An `open_enum`
    /// override opens an enum that has no base item, from a value above every
    /// item; on an enum with a base item it is an error (the model was
    /// corrected).
    fn enumeration(&mut self, e: &RawElement, repr: IntRepr) -> Option<TypeKind> {
        let items = self.enum_items(e)?;
        let bases: Vec<&EnumItem> = items.iter().filter(|i| i.name.ends_with("Base")).collect();
        let mut ok = true;
        for b in &bases {
            if !OPEN_BASE_ITEMS.contains(&b.name.as_str()) {
                ok = false;
                self.errors.push(format!(
                    "enum {}: item {} ends in Base but is none of the known base items {}",
                    e.name,
                    b.name,
                    OPEN_BASE_ITEMS.join(", ")
                ));
            }
        }
        if bases.len() > 1 {
            ok = false;
            let names: Vec<&str> = bases.iter().map(|b| b.name.as_str()).collect();
            self.errors.push(format!(
                "enum {}: more than one base item ({})",
                e.name,
                names.join(", ")
            ));
        }
        let mut open_from = bases.first().map(|b| b.value);
        let ov = self.ov;
        let list = &ov.open_enum;
        if let Some(i) = self.find(OverrideKind::OpenEnum, list, |o| o.element == e.name) {
            let from = list[i].from;
            let max = match repr {
                IntRepr::U8 => u32::from(u8::MAX),
                IntRepr::U16 => u32::from(u16::MAX),
            };
            let largest = items.iter().map(|i| i.value).max();
            if let Some(b) = bases.first() {
                ok = false;
                self.errors.push(format!(
                    "open_enum {}: the model opens it already (base item {}); review the override",
                    e.name, b.name
                ));
            } else if largest.is_some_and(|l| from <= l) || from > max {
                ok = false;
                self.errors.push(format!(
                    "open_enum {}: from = {from} must lie above every item (largest {}) and fit the enum (at most {max})",
                    e.name,
                    largest.unwrap_or(0)
                ));
            } else {
                open_from = Some(from);
            }
        }
        ok.then_some(TypeKind::Enum {
            repr,
            items,
            open_from,
        })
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
            self.note_raw(site.clone(), a.type_str.as_deref());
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
                    alias_of: None,
                },
            ));
        }
        if !ok {
            return None;
        }
        let ov = self.ov;
        let list = &ov.field_order;
        let fields = match self.find(OverrideKind::FieldOrder, list, |o| o.struct_name == e.name) {
            Some(i) => self.listed_order(&list[i], fields)?,
            None => self.style_order(&e.name, fields)?,
        };
        Some(TypeKind::Struct {
            type_params,
            fields,
        })
    }

    /// Fields in the order a `field_order` override lists, which must name
    /// every field exactly once.
    fn listed_order(&mut self, o: &FieldOrder, fields: Vec<(u32, Field)>) -> Option<Vec<Field>> {
        let mut have: Vec<&str> = fields.iter().map(|(_, f)| f.name.as_str()).collect();
        let mut listed: Vec<&str> = o.fields.iter().map(String::as_str).collect();
        have.sort_unstable();
        listed.sort_unstable();
        if have != listed {
            self.errors.push(format!(
                "field_order {}: lists fields [{}] but the struct has fields [{}]",
                o.struct_name,
                o.fields.join(", "),
                have.join(", ")
            ));
            return None;
        }
        let mut fields: Vec<Field> = fields.into_iter().map(|(_, f)| f).collect();
        fields.sort_by_key(|f| o.fields.iter().position(|n| *n == f.name));
        Some(fields)
    }

    /// Fields in ascending order of their style numbers. Two fields may share
    /// a position only when exactly one is deprecated: an old name kept beside
    /// its renamed successor. The deprecated one gets `alias_of` = the current
    /// name.
    fn style_order(&mut self, name: &str, mut fields: Vec<(u32, Field)>) -> Option<Vec<Field>> {
        fields.sort_by_key(|(order, _)| *order);
        let mut ok = true;
        for group in fields.chunk_by_mut(|a, b| a.0 == b.0) {
            if group.len() == 1 {
                continue;
            }
            let deprecated: Vec<usize> = (0..group.len())
                .filter(|&i| group[i].1.deprecated)
                .collect();
            if let ([d], 2) = (deprecated.as_slice(), group.len()) {
                let current = group[1 - d].1.name.clone();
                group[*d].1.alias_of = Some(current);
            } else {
                ok = false;
                let names: Vec<&str> = group.iter().map(|(_, f)| f.name.as_str()).collect();
                self.errors.push(format!(
                    "struct {name}: fields {} share position {}; only a deprecated old name may repeat the position of exactly one current field (or add a field_order override)",
                    names.join(" and "),
                    group[0].0
                ));
            }
        }
        ok.then(|| fields.into_iter().map(|(_, f)| f).collect())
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
            if self.skip_member(&e.name, &a.name, a.style.as_deref()) {
                continue;
            }
            if let Some(p) = self.property(e, a) {
                properties.push(p);
            }
        }
        let mut methods = Vec::new();
        let mut events = Vec::new();
        for o in &e.operations {
            if self.skip_member(&e.name, &o.name, o.style.as_deref()) {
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
        let name = self.member_name(&e.name, &a.name);
        self.note_raw(format!("{}.{name}", e.name), a.type_str.as_deref());
        let ty = self.type_at(&site, a.type_str.as_deref())?;
        Some(PropertyDef {
            name,
            id,
            ty,
            deprecated: member_deprecated(a.stereotype.as_deref(), &marks),
            alias_of: None,
            getter: None,
            setter: None,
        })
    }

    /// Link each property of a class to its getter and setter: by the naming
    /// rule ([`rule_getter`], [`rule_setter`]) or an `accessor` override. An
    /// alias takes the links of the property it aliases.
    fn accessors(
        &mut self,
        class: &str,
        properties: &mut [PropertyDef],
        methods: &[MethodDef],
        typedefs: &Typedefs,
    ) {
        let current = |name: &str| {
            methods
                .iter()
                .find(|m| m.alias_of.is_none() && m.name == name)
        };
        let ov = self.ov;
        let list = &ov.accessor;
        for p in properties.iter_mut().filter(|p| p.alias_of.is_none()) {
            let get_name = format!("Get{}", p.name);
            let rule = (
                current(&get_name).and_then(|m| rule_getter(typedefs, p, m, None)),
                current(&format!("Set{}", p.name)).and_then(|m| rule_setter(typedefs, p, m)),
            );
            let (mut getter, mut setter) = rule;
            let found = self.find(OverrideKind::Accessor, list, |o| {
                o.class == class && o.property == p.name
            });
            if let Some(i) = found {
                let o = &list[i];
                let label = format!("accessor {class}.{}", p.name);
                if o.getter.is_some() || o.value_output.is_some() {
                    getter = match o.getter.as_deref() {
                        Some("") => None,
                        name => {
                            let name = name.unwrap_or(&get_name);
                            match current(name) {
                                None => {
                                    self.errors.push(format!(
                                        "{label}: class {class} has no current method {name}"
                                    ));
                                    None
                                }
                                Some(m) => {
                                    let g = rule_getter(typedefs, p, m, o.value_output);
                                    if g.is_none() {
                                        self.errors.push(match o.value_output {
                                            Some(n) => format!(
                                                "{label}: {name} cannot read it: it must take no inputs and have an output at value_output = {n}"
                                            ),
                                            None => format!(
                                                "{label}: {name} cannot read it: it must take no inputs and have an output of type {:?}",
                                                p.ty
                                            ),
                                        });
                                    }
                                    g
                                }
                            }
                        }
                    };
                }
                if let Some(name) = o.setter.as_deref() {
                    setter = if name.is_empty() {
                        None
                    } else {
                        match current(name) {
                            None => {
                                self.errors.push(format!(
                                    "{label}: class {class} has no current method {name}"
                                ));
                                None
                            }
                            Some(m) => {
                                let s = rule_setter(typedefs, p, m);
                                if s.is_none() {
                                    self.errors.push(format!(
                                        "{label}: {name} cannot write it: it must take exactly one input, of type {:?}",
                                        p.ty
                                    ));
                                }
                                s
                            }
                        }
                    };
                }
                if (getter, setter) == rule {
                    self.errors.push(format!(
                        "{label}: the naming rule gives these links already; the model may have been corrected, so review the override"
                    ));
                }
            }
            p.getter = getter;
            p.setter = setter;
        }
        let links: HashMap<String, (Option<Getter>, Option<Setter>)> = properties
            .iter()
            .filter(|p| p.alias_of.is_none())
            .map(|p| (p.name.clone(), (p.getter, p.setter)))
            .collect();
        for p in properties.iter_mut() {
            if let Some((g, s)) = p.alias_of.as_ref().and_then(|a| links.get(a)) {
                p.getter = *g;
                p.setter = *s;
            }
        }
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
        let name = self.member_name(&e.name, &o.name);
        if is_event {
            let data = match args.as_slice() {
                [] => Some(TypeRef::Void),
                [p] => {
                    self.note_raw(format!("{}.{name}", e.name), p.type_str.as_deref());
                    self.type_at(&format!("{site}({})", p.name), p.type_str.as_deref())
                }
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
                    name,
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
            let fill_site = format!("{}.{name}({})", e.name, p.name);
            self.note_raw(fill_site, p.type_str.as_deref());
            let Some(ty) = self.type_at(&format!("{site}({})", p.name), p.type_str.as_deref())
            else {
                ok = false;
                continue;
            };
            let param = Param {
                name: p.name.clone(),
                ty,
            };
            let direction = self.param_direction(&e.name, &o.name, &p.name, p.direction);
            if matches!(direction, Direction::Out | Direction::InOut) {
                outputs.push(param.clone());
            }
            if matches!(direction, Direction::In | Direction::InOut) {
                inputs.push(param);
            }
        }
        if ok {
            methods.push(MethodDef {
                name,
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

        let scope = Scope {
            known: names,
            generic_structs: m
                .types
                .iter()
                .filter_map(|t| match &t.kind {
                    TypeKind::Struct { type_params, .. } if !type_params.is_empty() => {
                        Some((t.name.as_str(), type_params.len()))
                    }
                    _ => None,
                })
                .collect(),
        };
        for t in &m.types {
            match &t.kind {
                TypeKind::Alias { target } => {
                    let site = format!("typedef {}", t.name);
                    self.check_ref(&scope, &[], target, &site, &t.name, false)
                }
                TypeKind::Struct {
                    type_params,
                    fields,
                } => {
                    for f in fields {
                        let site = format!("{}.{}", t.name, f.name);
                        self.check_ref(&scope, type_params, &f.ty, &site, &site, false);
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
                self.check_ref(&scope, &[], &p.ty, &site, &site, false);
            }
            for me in &c.methods {
                for p in me.inputs.iter().chain(&me.outputs) {
                    let site = format!("{}.{}({})", c.name, me.name, p.name);
                    self.check_ref(&scope, &[], &p.ty, &site, &site, false);
                }
            }
            for v in &c.events {
                let site = format!("{}.{}", c.name, v.name);
                if v.data != TypeRef::Void {
                    self.check_ref(&scope, &[], &v.data, &site, &site, false);
                }
            }
        }
        for (i, o) in self.ov.opaque.iter().enumerate() {
            if o.new && self.referenced.contains(&o.name) {
                self.used.insert((OverrideKind::Opaque, i));
            }
        }
    }

    /// Check a type reference used at `site` (an error location) whose `fill`
    /// site is `fill_site`. `params` are the type parameters in scope.
    fn check_ref(
        &mut self,
        scope: &Scope,
        params: &[String],
        t: &TypeRef,
        site: &str,
        fill_site: &str,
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
                if params.contains(n) {
                    return;
                }
                if !scope.known.contains(n.as_str()) {
                    self.errors.push(format!("{site}: unknown type {n}"));
                } else if BUILTIN_GENERICS.contains(&n.as_str())
                    || scope.generic_structs.contains_key(n.as_str())
                {
                    self.bare(site, fill_site, n);
                }
            }
            TypeRef::Generic { name, args } => {
                match scope.generic_structs.get(name.as_str()) {
                    Some(&wanted) => {
                        self.referenced.insert(name.clone());
                        if args.len() < wanted {
                            self.bare(site, fill_site, name);
                        }
                    }
                    None if BUILTIN_GENERICS.contains(&name.as_str()) => {}
                    None => self
                        .errors
                        .push(format!("{site}: {name} is not a known generic type")),
                }
                for a in args {
                    self.check_ref(scope, params, a, site, fill_site, true);
                }
            }
        }
    }

    /// A generic type used without (all of) its type arguments: an error
    /// unless a `fill` override names the site.
    fn bare(&mut self, site: &str, fill_site: &str, name: &str) {
        let ov = self.ov;
        let list = &ov.fill;
        match self.find(OverrideKind::Fill, list, |o| o.site == fill_site) {
            Some(i) => {
                let label = format!("fill {fill_site}");
                let raw = self.raw_types.get(fill_site).cloned();
                self.check_was(&label, "type", &list[i].was, raw.as_deref());
                self.fills.insert(fill_site.to_string());
            }
            None => self.errors.push(format!(
                "{site}: generic {name} is used without type arguments (a `fill` override for site {fill_site:?} would carry the missing ones as bytes)"
            )),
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

/// The model's typedefs, to compare types by what they are on the wire: each
/// typedef is replaced by its target, inside generic arguments too (as the
/// type descriptions resolve them).
pub(crate) struct Typedefs<'m>(HashMap<&'m str, &'m TypeRef>);

impl<'m> Typedefs<'m> {
    fn of(types: &'m [TypeDef]) -> Self {
        Typedefs(
            types
                .iter()
                .filter_map(|t| match &t.kind {
                    TypeKind::Alias { target } => Some((t.name.as_str(), target)),
                    _ => None,
                })
                .collect(),
        )
    }

    /// `t` with every typedef replaced by its target. A typedef chain longer
    /// than any real model's (a cycle) is left as it stands.
    fn wire(&self, t: &TypeRef) -> TypeRef {
        self.resolve(t, 0)
    }

    fn resolve(&self, t: &TypeRef, depth: usize) -> TypeRef {
        const MAX_DEPTH: usize = 64;
        if depth > MAX_DEPTH {
            return t.clone();
        }
        match t {
            TypeRef::Named(n) => match self.0.get(n.as_str()) {
                Some(target) => self.resolve(target, depth + 1),
                None => t.clone(),
            },
            TypeRef::Generic { name, args } => TypeRef::Generic {
                name: name.clone(),
                args: args.iter().map(|a| self.resolve(a, depth + 1)).collect(),
            },
            TypeRef::Void | TypeRef::Const(_) => t.clone(),
        }
    }

    /// True when `a` and `b` are the same type on the wire.
    fn same(&self, a: &TypeRef, b: &TypeRef) -> bool {
        a == b || self.wire(a) == self.wire(b)
    }
}

/// `m` as the getter of `p`: no inputs, and the value at output `value`
/// or, when that is not given, at the first output of `p`'s type. `min` and
/// `max` are other outputs of `p`'s type whose names start with `min` or
/// `max` (in any case). Types are compared through typedefs ([`Typedefs`]).
fn rule_getter(
    typedefs: &Typedefs,
    p: &PropertyDef,
    m: &MethodDef,
    value: Option<u8>,
) -> Option<Getter> {
    if !m.inputs.is_empty() {
        return None;
    }
    let value = match value {
        Some(v) => (usize::from(v) < m.outputs.len()).then_some(usize::from(v))?,
        None => m.outputs.iter().position(|o| typedefs.same(&o.ty, &p.ty))?,
    };
    let limit = |prefix: &str| {
        let i = m.outputs.iter().enumerate().position(|(i, o)| {
            i != value
                && typedefs.same(&o.ty, &p.ty)
                && o.name
                    .get(..prefix.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })?;
        u8::try_from(i).ok()
    };
    Some(Getter {
        method: m.id,
        value: u8::try_from(value).ok()?,
        min: limit("min"),
        max: limit("max"),
    })
}

/// `m` as the setter of `p`: exactly one input, of `p`'s type (compared
/// through typedefs).
fn rule_setter(typedefs: &Typedefs, p: &PropertyDef, m: &MethodDef) -> Option<Setter> {
    match m.inputs.as_slice() {
        [only] if typedefs.same(&only.ty, &p.ty) => Some(Setter { method: m.id }),
        _ => None,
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
