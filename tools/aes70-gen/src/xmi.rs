// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! First stage of the generator: read the AES70 Enterprise Architect XMI export
//! into a flat, unresolved [`RawModel`]. Nothing here interprets the data; later
//! stages parse style strings, resolve types and emit code.

use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

const XMI_NS: &str = "http://schema.omg.org/spec/XMI/2.1";
const RETURN_ID_PREFIX: &str = "EAID_RETURNID";

#[derive(Debug, Clone, PartialEq)]
pub struct RawModel {
    pub elements: Vec<RawElement>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawElement {
    pub name: String,
    pub stereotype: Option<String>,
    pub is_abstract: bool,
    /// Enclosing packages, outermost first.
    pub package_path: Vec<String>,
    /// Every `ClassID` tag, in file order.
    pub class_id_tags: Vec<String>,
    /// Name at the `end` of this element's own Generalization.
    pub parent: Option<String>,
    /// Template arguments bound by this element's own Generalization, as
    /// (formal name, actual text) from its connector's `parameterSubstitutions`,
    /// in file order. Empty when there are none.
    pub parent_args: Vec<(String, String)>,
    pub doc: Option<String>,
    pub attributes: Vec<RawAttribute>,
    pub operations: Vec<RawOperation>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawAttribute {
    pub name: String,
    pub type_str: Option<String>,
    pub initial: Option<String>,
    /// Raw, untrimmed.
    pub style: Option<String>,
    pub stereotype: Option<String>,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawOperation {
    pub name: String,
    /// Raw, untrimmed.
    pub style: Option<String>,
    pub stereotype: Option<String>,
    pub doc: Option<String>,
    pub params: Vec<RawParam>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawParam {
    pub name: String,
    pub type_str: Option<String>,
    pub direction: Direction,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
    InOut,
    Return,
}

/// Failure to read or understand an XMI file; always carries the path.
#[derive(Debug)]
pub struct XmiError {
    path: PathBuf,
    message: String,
}

impl fmt::Display for XmiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for XmiError {}

/// `<workspace>/reference/AES70-2-2024-AnnexA.xmi`, if it exists.
pub fn real_model_path() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2)?;
    let p = root.join("reference").join("AES70-2-2024-AnnexA.xmi");
    p.is_file().then_some(p)
}

/// Set to `1` to make the real model's absence a failure, not a skip.
pub const REQUIRE_MODEL_ENV: &str = "AES70_REQUIRE_MODEL";

/// The real model, for a test that needs it. When the file is absent: with
/// `AES70_REQUIRE_MODEL=1` this panics, failing the test; otherwise it prints
/// `SKIP: reference model absent` and returns `None`.
pub fn real_model_for_test() -> Option<PathBuf> {
    if let Some(p) = real_model_path() {
        return Some(p);
    }
    if std::env::var(REQUIRE_MODEL_ENV).as_deref() == Ok("1") {
        panic!("reference model absent and {REQUIRE_MODEL_ENV}=1: put it at reference/AES70-2-2024-AnnexA.xmi");
    }
    eprintln!("SKIP: reference model absent");
    None
}

pub fn read_xmi(path: &Path) -> Result<RawModel, XmiError> {
    let err = |message: String| XmiError {
        path: path.to_path_buf(),
        message,
    };
    let bytes = std::fs::read(path).map_err(|e| err(format!("cannot read file: {e}")))?;
    let (text, _, _) = encoding_rs::WINDOWS_1252.decode(&bytes);
    let doc = Document::parse(&text).map_err(|e| err(format!("invalid XML: {e}")))?;
    build(&doc).map_err(err)
}

fn xmi_attr<'a>(n: Node<'a, '_>, local: &str) -> Option<&'a str> {
    n.attribute((XMI_NS, local))
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children()
        .find(|c| c.is_element() && c.has_tag_name(name))
}

fn children<'a, 'i>(n: Node<'a, 'i>, name: &str) -> impl Iterator<Item = Node<'a, 'i>> {
    let name = name.to_string();
    n.children()
        .filter(move |c| c.is_element() && c.has_tag_name(name.as_str()))
}

/// A non-empty attribute value of a named child element.
fn child_attr(n: Node<'_, '_>, child_name: &str, attr: &str) -> Option<String> {
    non_empty(child(n, child_name)?.attribute(attr))
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.filter(|s| !s.is_empty()).map(str::to_string)
}

fn is_class(n: Node<'_, '_>) -> bool {
    xmi_attr(n, "type") == Some("uml:Class")
}

fn build(doc: &Document) -> Result<RawModel, String> {
    let root = doc.root_element();
    let model = root
        .children()
        .find(|c| c.is_element() && c.has_tag_name("Model"))
        .ok_or("no uml:Model element")?;

    let mut params = HashMap::new();
    let mut packages = HashMap::new();
    for n in model.descendants().filter(|n| n.is_element()) {
        if n.has_tag_name("ownedParameter") {
            if let Some(id) = xmi_attr(n, "id") {
                let name = n.attribute("name").unwrap_or("").to_string();
                params.insert(id, (name, n.attribute("direction")));
            }
        }
    }
    collect_packages(model, &mut Vec::new(), &mut packages);

    let elements = root
        .children()
        .find(|c| c.is_element() && c.has_tag_name("Extension"))
        .and_then(|e| child(e, "elements"))
        .ok_or("no xmi:Extension/elements")?;
    let substitutions = extension_substitutions(root);
    let classes: Vec<Node> = children(elements, "element")
        .filter(|n| is_class(*n))
        .collect();

    let names: HashMap<&str, &str> = classes
        .iter()
        .filter_map(|n| Some((xmi_attr(*n, "idref")?, n.attribute("name")?)))
        .collect();

    let mut out = Vec::with_capacity(classes.len());
    for n in classes {
        let id = xmi_attr(n, "idref").unwrap_or("");
        let name = n
            .attribute("name")
            .ok_or_else(|| format!("class element without a name (xmi:idref {id:?})"))?;
        let props = child(n, "properties");
        let package_path = child(n, "model")
            .and_then(|m| m.attribute("package"))
            .and_then(|p| packages.get(p))
            .cloned()
            .unwrap_or_default();
        let class_id_tags = child(n, "tags")
            .into_iter()
            .flat_map(|t| children(t, "tag"))
            .filter(|t| t.attribute("name") == Some("ClassID"))
            .filter_map(|t| t.attribute("value").map(str::to_string))
            .collect();
        let generalization = child(n, "links")
            .into_iter()
            .flat_map(|l| children(l, "Generalization"))
            .find(|g| g.attribute("start") == Some(id));
        let parent = generalization
            .and_then(|g| g.attribute("end"))
            .and_then(|end| names.get(end))
            .map(|s| s.to_string());
        let parent_args = generalization
            .and_then(|g| xmi_attr(g, "id"))
            .and_then(|gid| substitutions.get(gid))
            .cloned()
            .unwrap_or_default();
        let attributes = child(n, "attributes")
            .into_iter()
            .flat_map(|a| children(a, "attribute"))
            .map(read_attribute)
            .collect();
        let operations = child(n, "operations")
            .into_iter()
            .flat_map(|o| children(o, "operation"))
            .map(|o| read_operation(o, &params))
            .collect();
        out.push(RawElement {
            name: name.to_string(),
            stereotype: props.and_then(|p| non_empty(p.attribute("stereotype"))),
            is_abstract: props.and_then(|p| p.attribute("isAbstract")) == Some("true"),
            package_path,
            class_id_tags,
            parent,
            parent_args,
            doc: props.and_then(|p| non_empty(p.attribute("documentation"))),
            attributes,
            operations,
        });
    }
    Ok(RawModel { elements: out })
}

/// Map each connector id under `xmi:Extension/connectors` to its parameter
/// substitutions, as (formal name, actual text) in file order.
fn extension_substitutions<'a>(root: Node<'a, '_>) -> HashMap<&'a str, Vec<(String, String)>> {
    root.children()
        .filter(|c| c.is_element() && c.has_tag_name("Extension"))
        .filter_map(|e| child(e, "connectors"))
        .flat_map(|c| children(c, "connector"))
        .filter_map(|c| {
            let subs: Vec<(String, String)> = child(c, "parameterSubstitutions")
                .into_iter()
                .flat_map(|p| children(p, "parameterSubstitution"))
                .map(|p| {
                    (
                        p.attribute("formalName").unwrap_or("").to_string(),
                        p.attribute("actualName").unwrap_or("").to_string(),
                    )
                })
                .collect();
            if subs.is_empty() {
                return None;
            }
            Some((xmi_attr(c, "idref")?, subs))
        })
        .collect()
}

/// Map each package id to its path (outermost first), by nesting under `uml:Model`.
fn collect_packages(
    n: Node<'_, '_>,
    path: &mut Vec<String>,
    map: &mut HashMap<String, Vec<String>>,
) {
    for c in n.children().filter(|c| c.is_element()) {
        if c.has_tag_name("packagedElement") && xmi_attr(c, "type") == Some("uml:Package") {
            path.push(c.attribute("name").unwrap_or("").to_string());
            if let Some(id) = xmi_attr(c, "id") {
                map.insert(id.to_string(), path.clone());
            }
            collect_packages(c, path, map);
            path.pop();
        }
    }
}

fn read_attribute(a: Node<'_, '_>) -> RawAttribute {
    RawAttribute {
        name: a.attribute("name").unwrap_or("").to_string(),
        type_str: child_attr(a, "properties", "type"),
        initial: child_attr(a, "initial", "body"),
        style: child_attr(a, "style", "value"),
        stereotype: child_attr(a, "stereotype", "stereotype"),
        doc: child_attr(a, "documentation", "value"),
    }
}

fn read_operation(
    o: Node<'_, '_>,
    uml_params: &HashMap<&str, (String, Option<&str>)>,
) -> RawOperation {
    let params = child(o, "parameters")
        .into_iter()
        .flat_map(|p| children(p, "parameter"))
        .map(|p| {
            let id = xmi_attr(p, "idref").unwrap_or("");
            let is_return = id.starts_with(RETURN_ID_PREFIX);
            let found = uml_params.get(id);
            let name = match found {
                Some((n, _)) if !n.is_empty() => n.clone(),
                _ if is_return => "return".to_string(),
                _ => String::new(),
            };
            let direction = if is_return {
                Direction::Return
            } else {
                match found.and_then(|(_, d)| *d) {
                    Some("out") => Direction::Out,
                    Some("inout") => Direction::InOut,
                    Some("return") => Direction::Return,
                    _ => Direction::In,
                }
            };
            RawParam {
                name,
                type_str: child_attr(p, "properties", "type"),
                direction,
                doc: child_attr(p, "documentation", "value"),
            }
        })
        .collect();
    RawOperation {
        name: o.attribute("name").unwrap_or("").to_string(),
        style: child_attr(o, "style", "value"),
        stereotype: child_attr(o, "stereotype", "stereotype"),
        doc: child_attr(o, "documentation", "value"),
        params,
    }
}
