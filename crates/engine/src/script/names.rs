//! Names and namespaces, XML, and the rarer kinds of nodes.

use super::nodes::{self, arg_text, exception, node_of, text_value, wrap};
use super::{World, world};
use crate::dom::{Document, NodeId, Ns, Odd};
use crate::xml::{self, MATHML, SVG, XHTML, XML, XMLNS, is_name_part, is_name_start, split_name};
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::fmt::Write;

const XLINK: &str = "http://www.w3.org/1999/xlink";

impl World {
    pub fn is_document(&self, id: NodeId) -> bool {
        id == Document::ROOT || self.documents.contains(&id)
    }

    /// The document that a node belongs to, even if it is in no tree.
    pub fn owner_of(&self, id: NodeId) -> NodeId {
        let top = self.doc().top(id);
        if self.is_document(top) {
            return top;
        }
        if self.owners.is_empty() {
            return Document::ROOT;
        }
        self.owners.get(&top).copied().unwrap_or(Document::ROOT)
    }

    /// Whether names in a document are taken as they are.
    pub fn is_xml(&self, document: NodeId) -> bool {
        !self.xml.is_empty() && self.xml.contains_key(&document)
    }

    pub fn ns(&self, id: NodeId) -> Ns {
        let doc = self.doc();
        if let Some(Odd::Element { ns, .. }) = doc.odd(id) {
            return ns.clone();
        }
        let tag = doc.tag(id).unwrap_or_default();
        match () {
            () if self.is_svg(id, tag) => Ns::Svg,
            () if tag == "math" || doc.upwards(id).any(|n| doc.tag(n) == Some("math")) => Ns::Math,
            () => Ns::Html,
        }
    }

    /// Whether names of its attributes are written in small letters.
    pub fn is_html(&self, id: NodeId) -> bool {
        let doc = self.doc();
        match doc.odd(id) {
            Some(Odd::Element { ns: Ns::Html | Ns::Svg | Ns::Math, .. }) | None => !self.is_xml(self.owner_of(id)),
            _ => false,
        }
    }

    /// The name with its prefix, in the letters that it was given.
    pub fn qualified(&self, id: NodeId) -> String {
        let doc = self.doc();
        match doc.odd(id) {
            Some(Odd::Element { prefix: Some(p), local, .. }) => format!("{p}:{local}"),
            Some(Odd::Element { local, .. }) => local.to_string(),
            _ => {
                let tag = doc.tag(id).unwrap_or_default();
                if self.is_svg(id, tag) { nodes::drawing_name(tag).into() } else { tag.into() }
            }
        }
    }

    pub fn attribute_ns(&self, id: NodeId, name: &str) -> &str {
        if let Some(n) = self.doc().attribute_ns(id, name) {
            return n;
        }
        // The parser of HTML knows these in drawings.
        let is_foreign = || !matches!(self.ns(id), Ns::Html);
        match name.split_once(':').map(|p| p.0) {
            Some("xlink") if is_foreign() => XLINK,
            Some("xml") if is_foreign() => XML,
            Some("xmlns") if is_foreign() => XMLNS,
            None if name == "xmlns" && is_foreign() => XMLNS,
            _ => "",
        }
    }
}

pub fn uri(ns: &Ns) -> Option<&str> {
    match ns {
        Ns::Html => Some(XHTML),
        Ns::Svg => Some(SVG),
        Ns::Math => Some(MATHML),
        Ns::None => None,
        Ns::Other(n) => Some(n),
    }
}

fn node(vm: &mut Vm, c: Call, i: usize) -> Res<NodeId> {
    node_of(vm, &vm.arg(c, i)).ok_or_else(|| vm.type_error("Illegal invocation"))
}

fn optional(vm: &mut Vm, c: Call, i: usize) -> Res<String> {
    if vm.arg(c, i).is_nullish() { Ok(String::new()) } else { arg_text(vm, c, i) }
}

fn or_null(s: Option<&str>) -> Value {
    s.map_or(Value::Null, text_value)
}

fn is_name(s: &str) -> bool {
    s.starts_with(is_name_start) && s.chars().all(is_name_part)
}

/// What the parsers would take as a name; scripts may use no more than that.
fn is_element_name(s: &str) -> bool {
    let bad = |c: char| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '/' | '>' | '\0');
    match s.chars().next() {
        None => false,
        Some(c) if c.is_ascii_alphabetic() => !s.contains(bad),
        Some(c) if c == ':' || c == '_' || c as u32 >= 0x80 => s
            .chars()
            .skip(1)
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || c as u32 >= 0x80),
        _ => false,
    }
}

pub fn is_attribute_name(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\t', '\n', '\x0C', '\r', ' ', '/', '>', '=', '\0'])
}

/// Checks a name against its namespace, as the standard wants it.
fn check(vm: &mut Vm, ns: &str, name: &str, element: bool) -> Res<(Option<String>, String)> {
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) => (Some(p.to_string()), l.to_string()),
        None => (None, name.to_string()),
    };
    let prefix_ok =
        prefix.as_deref().is_none_or(|p| !p.is_empty() && !p.contains(['\t', '\n', '\x0C', '\r', ' ', '/', '>', '\0']));
    let local_ok = if element { is_element_name(&local) } else { is_attribute_name(&local) };
    if !prefix_ok || !local_ok {
        return Err(exception(vm, "InvalidCharacterError", &format!("'{name}' is not a valid name.")));
    }
    let p = prefix.as_deref();
    let is_xmlns = name == "xmlns" || p == Some("xmlns");
    if p.is_some() && ns.is_empty() || p == Some("xml") && ns != XML || is_xmlns != (ns == XMLNS) {
        return Err(exception(vm, "NamespaceError", &format!("The namespace '{ns}' does not fit the name '{name}'.")));
    }
    Ok((prefix, local))
}

/// `createElementNS`
pub fn create_ns(vm: &mut Vm, owner: NodeId, ns: &str, name: &str) -> Res {
    let (prefix, local) = check(vm, ns, name, true)?;
    let w = world(vm);
    let id = w.dom.create_named(xml::ns_of(ns), prefix.as_deref(), &local, &[]);
    if owner != Document::ROOT {
        w.owners.insert(id, owner);
    }
    let v = wrap(vm, id);
    if owner == Document::ROOT {
        nodes::created(vm, id, &v);
    }
    Ok(v)
}

/// `createElement`
pub fn create(vm: &mut Vm, owner: NodeId, name: &str) -> Res {
    if !is_element_name(name) {
        let m = format!("The tag name provided ('{name}') is not a valid name.");
        return Err(exception(vm, "InvalidCharacterError", &m));
    }
    let w = world(vm);
    let id = if let Some(kind) = w.xml.get(&owner) {
        let ns = if kind == "application/xhtml+xml" { Ns::Html } else { Ns::None };
        w.dom.create_named(ns, None, name, &[])
    } else {
        w.dom.create_element(&name.to_ascii_lowercase(), &[])
    };
    if owner != Document::ROOT {
        w.owners.insert(id, owner);
    }
    let v = wrap(vm, id);
    if owner == Document::ROOT {
        nodes::created(vm, id, &v);
    }
    Ok(v)
}

/// `(document, kind, …)`: a node of another kind than an element.
fn make(vm: &mut Vm, c: Call) -> Res {
    let (owner, kind) = (node(vm, c, 0)?, arg_text(vm, c, 1)?);
    let a = if vm.arg(c, 2).is_undefined() { String::new() } else { arg_text(vm, c, 2)? };
    let b = if vm.arg(c, 3).is_undefined() { String::new() } else { arg_text(vm, c, 3)? };
    let id = match kind.as_str() {
        "text" => world(vm).dom.create_text(&a),
        "comment" => world(vm).dom.create_comment(&a),
        "fragment" => world(vm).dom.create_fragment(),
        "cdata" => {
            if !world(vm).is_xml(owner) {
                return Err(exception(vm, "NotSupportedError", "This operation is not supported for HTML documents."));
            }
            if a.contains("]]>") {
                return Err(exception(vm, "InvalidCharacterError", "String cannot contain ']]>'."));
            }
            world(vm).dom.create_odd_text(&a, Odd::Cdata)
        }
        "instruction" => {
            if !is_name(&a) || b.contains("?>") {
                return Err(exception(vm, "InvalidCharacterError", "The target or the data is not valid."));
            }
            world(vm).dom.create_odd_comment(&b, Odd::Instruction { target: a.into() })
        }
        _ => {
            if a.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '\0')) {
                let m = format!("The qualified name provided ('{a}') contains an invalid character.");
                return Err(exception(vm, "InvalidCharacterError", &m));
            }
            let system = arg_text(vm, c, 4)?;
            let odd = Odd::Doctype { name: a.into(), public: b.into(), system: system.into() };
            world(vm).dom.create_odd_comment("", odd)
        }
    };
    nodes::made(vm, id, owner)
}

/// Name, public and system identifier of a doctype, or the target of an
/// instruction.
fn odd_names(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    let all = match world(vm).doc().odd(id) {
        Some(Odd::Doctype { name, public, system }) => vec![text_value(name), text_value(public), text_value(system)],
        Some(Odd::Instruction { target }) => vec![text_value(target)],
        _ => Vec::new(),
    };
    Ok(Value::Obj(vm.new_array(all)))
}

/// `(content type, text)`: a document of XML. With a text it is read; the
/// second part of the answer says what is wrong with it.
fn xml_document(vm: &mut Vm, c: Call) -> Res {
    let kind = arg_text(vm, c, 0)?;
    let text = if vm.arg(c, 1).is_undefined() { None } else { Some(arg_text(vm, c, 1)?) };
    let w = world(vm);
    let mut id = w.dom.create_fragment();
    let mut wrong = Value::Null;
    if let Some(t) = &text
        && let Err(m) = xml::parse(&mut w.dom, id, t)
    {
        w.dom.free(id);
        id = w.dom.create_fragment();
        wrong = text_value(&format!("error on line {}: {}", m.line, m.what));
    }
    w.documents.insert(id);
    w.xml.insert(id, kind);
    w.note(id, false);
    let d = wrap(vm, id);
    Ok(Value::Obj(vm.new_array(vec![d, wrong])))
}

fn content_type(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    let w = world(vm);
    let shown = w.page.mime.as_deref().filter(|_| id == Document::ROOT).unwrap_or("text/html");
    Ok(text_value(w.xml.get(&id).map_or(shown, |k| k.as_str())))
}

/// `(node, document)`: `adoptNode`
fn set_owner(vm: &mut Vm, c: Call) -> Res {
    let (id, owner) = (node(vm, c, 0)?, node(vm, c, 1)?);
    let w = world(vm);
    if owner == Document::ROOT {
        w.owners.remove(&id);
    } else {
        w.owners.insert(id, owner);
    }
    Ok(Value::Undefined)
}

fn namespace(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    Ok(or_null(uri(&world(vm).ns(id))))
}

fn prefix(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    Ok(match world(vm).doc().odd(id) {
        Some(Odd::Element { prefix: Some(p), .. }) => text_value(p),
        _ => Value::Null,
    })
}

/// The names of all attributes and their namespaces, one after the other.
fn attributes(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    let w = world(vm);
    let svg = matches!(w.ns(id), Ns::Svg);
    let out: Vec<Value> = w
        .doc()
        .attrs(id)
        .flat_map(|(k, _)| {
            let ns = w.attribute_ns(id, k);
            [text_value(if svg { nodes::drawing_name(k) } else { k }), or_null((!ns.is_empty()).then_some(ns))]
        })
        .collect();
    Ok(Value::Obj(vm.new_array(out)))
}

/// `(element, namespace, local name)`: the whole name of the attribute.
fn find_attribute(vm: &mut Vm, c: Call) -> Res {
    let (id, ns, local) = (node(vm, c, 0)?, optional(vm, c, 1)?, arg_text(vm, c, 2)?);
    let w = world(vm);
    let svg = matches!(w.ns(id), Ns::Svg);
    let is_it = |k: &str| {
        let own = w.attribute_ns(id, k);
        let l = if own.is_empty() { k } else { split_name(k).map_or(k, |n| n.1) };
        own == ns && (l == local || svg && nodes::drawing_name(l) == local)
    };
    let found = w.doc().attrs(id).map(|a| a.0).find(|k| is_it(k));
    Ok(or_null(found))
}

/// `(element, namespace, name, value)`
fn set_attribute_ns(vm: &mut Vm, c: Call) -> Res {
    let (id, ns, name, value) = (node(vm, c, 0)?, optional(vm, c, 1)?, arg_text(vm, c, 2)?, arg_text(vm, c, 3)?);
    let (_, local) = check(vm, &ns, &name, false)?;
    let w = world(vm);
    // The same attribute keeps its prefix.
    let old = w
        .doc()
        .attrs(id)
        .map(|a| a.0)
        .find(|k| {
            w.attribute_ns(id, k) == ns && (if ns.is_empty() { k } else { split_name(k).map_or(*k, |n| n.1) }) == local
        })
        .map(str::to_string);
    let small = matches!(w.ns(id), Ns::Svg) && w.is_html(id);
    let name = old.unwrap_or(if small && nodes::drawing_name(&name.to_ascii_lowercase()) == name {
        name.to_ascii_lowercase()
    } else {
        name
    });
    world(vm).dom.name_attribute(id, &name, &ns);
    nodes::set_attr(vm, id, &name, Some(&value));
    Ok(Value::Undefined)
}

/// `(element, name)`: the name as `getAttribute` looks for it.
fn attribute_name(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (node(vm, c, 0)?, arg_text(vm, c, 1)?);
    let name = if world(vm).is_html(id) { name.to_ascii_lowercase() } else { name };
    Ok(text_value(&name))
}

/// `(element, whole name, value or null)`: exactly this attribute.
fn set_exact(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (node(vm, c, 0)?, arg_text(vm, c, 1)?);
    let value = if vm.arg(c, 2).is_nullish() { None } else { Some(arg_text(vm, c, 2)?) };
    nodes::set_attr(vm, id, &name, value.as_deref());
    if value.is_none() {
        world(vm).dom.name_attribute(id, &name, "");
    }
    Ok(Value::Undefined)
}

/// `(element, whole name)`: exactly this attribute.
fn exact(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (node(vm, c, 0)?, arg_text(vm, c, 1)?);
    Ok(or_null(world(vm).doc().attr(id, &name)))
}

/// Whether a node belongs to a document of XML.
fn is_xml(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    let w = world(vm);
    Ok(Value::Bool(w.is_xml(w.owner_of(id))))
}

/// `(parent, node or null)`: `replaceChildren`
fn replace_all(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    let new = node_of(vm, &vm.arg(c, 1));
    nodes::replace_all(vm, id, new)?;
    Ok(Value::Undefined)
}

fn attr_nodes(vm: &mut Vm, _: Call) -> Res {
    world(vm).attr_nodes = true;
    Ok(Value::Undefined)
}

/// Whether it is not part of the page.
fn content_node(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    Ok(Value::Bool(!world(vm).is_document(id)))
}

fn check_name(vm: &mut Vm, c: Call) -> Res {
    let (name, ns) = (arg_text(vm, c, 0)?, optional(vm, c, 1)?);
    if vm.arg(c, 2).truthy() {
        check(vm, &ns, &name, false)?;
    } else if !is_attribute_name(&name) {
        return Err(exception(vm, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    Ok(Value::Undefined)
}

// ---- Writing XML ----

fn escaped(s: &str, attribute: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\n' if attribute => out.push_str("&#xA;"),
            '\r' if attribute => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

/// Markup that an XML parser can read again. Without recursion, as in HTML.
fn write_xml(w: &World, top: NodeId) -> String {
    enum Step {
        Node(NodeId, Option<String>),
        End(String),
    }
    let doc = w.doc();
    let mut out = String::new();
    let mut todo = vec![Step::Node(top, None)];
    let mut made = 0;
    // Prefixes known at the open elements, one list for each.
    let mut known: Vec<Vec<(String, String)>> = Vec::new();
    while let Some(s) = todo.pop() {
        let (n, around) = match s {
            Step::End(name) => {
                known.pop();
                let _ = write!(out, "</{name}>");
                continue;
            }
            Step::Node(n, around) => (n, around),
        };
        let below = |todo: &mut Vec<Step>, n: NodeId, ns: &Option<String>| {
            let mut c = doc.last_child(w.contents.get(&n).copied().unwrap_or(n));
            while let Some(x) = c {
                todo.push(Step::Node(x, ns.clone()));
                c = doc.prev(x);
            }
        };
        match doc.odd(n) {
            Some(Odd::Doctype { name, public, system }) => {
                let _ = write!(out, "<!DOCTYPE {name}");
                if !public.is_empty() {
                    let _ = write!(out, " PUBLIC \"{public}\"");
                } else if !system.is_empty() {
                    out.push_str(" SYSTEM");
                }
                if !system.is_empty() {
                    let _ = write!(out, " \"{system}\"");
                }
                out.push('>');
                continue;
            }
            Some(Odd::Instruction { target }) => {
                let _ = write!(out, "<?{target} {}?>", doc.comment(n).unwrap_or_default());
                continue;
            }
            Some(Odd::Cdata) => {
                let _ = write!(out, "<![CDATA[{}]]>", doc.text(n).unwrap_or_default());
                continue;
            }
            _ => {}
        }
        if let Some(t) = doc.text(n) {
            escaped(t, false, &mut out);
        } else if let Some(t) = doc.comment(n) {
            let _ = write!(out, "<!--{t}-->");
        } else if doc.tag(n).is_some() {
            let ns = uri(&w.ns(n)).map(str::to_string);
            let full = w.qualified(n);
            let (prefix, local) = full.split_once(':').map_or((None, full.as_str()), |(p, l)| (Some(p), l));
            let mut own: Vec<(String, String)> = Vec::new();
            let mut attrs = String::new();
            let is_known = |own: &[(String, String)], p: &str, u: &str| {
                let all = own.iter().chain(known.iter().rev().flatten());
                all.into_iter().find(|k| k.0 == p).is_some_and(|k| k.1 == u)
            };
            let mut default = None;
            for (k, v) in doc.attrs(n) {
                if w.attribute_ns(n, k) == XMLNS {
                    match k.strip_prefix("xmlns:") {
                        Some(p) => own.push((p.into(), v.into())),
                        None => default = Some(v.to_string()),
                    }
                }
            }
            let mut inside = around.clone();
            let name = if ns == around && prefix.is_none() {
                local.to_string()
            } else if let Some(p) = prefix.filter(|_| ns.is_some()) {
                let u = ns.as_deref().unwrap_or_default();
                if p != "xml" && !is_known(&own, p, u) {
                    own.push((p.into(), u.into()));
                    let _ = write!(attrs, " xmlns:{p}=\"");
                    escaped(u, true, &mut attrs);
                    attrs.push('"');
                }
                if let Some(d) = &default {
                    inside = Some(d.clone()).filter(|d| !d.is_empty());
                }
                full.clone()
            } else {
                if default.as_deref() != Some(ns.as_deref().unwrap_or_default()) {
                    default = None;
                    attrs.push_str(" xmlns=\"");
                    escaped(ns.as_deref().unwrap_or_default(), true, &mut attrs);
                    attrs.push('"');
                }
                inside = ns.clone();
                local.to_string()
            };
            for (k, v) in doc.attrs(n) {
                let u = w.attribute_ns(n, k);
                let mut k = if matches!(w.ns(n), Ns::Svg) { nodes::drawing_name(k).to_string() } else { k.to_string() };
                if u == XMLNS {
                    if k == "xmlns" && default.is_none() && ns.as_deref() != Some(v) {
                        continue;
                    }
                    if k == "xmlns" && attrs.contains(" xmlns=\"") {
                        continue;
                    }
                } else if !u.is_empty() && u != XML {
                    let (p, l) =
                        split_name(&k).map_or((None, k.clone()), |(p, l)| (p.map(str::to_string), l.to_string()));
                    let p = match p {
                        Some(p) if is_known(&own, &p, u) => p,
                        p => {
                            let taken = |own: &[(String, String)], p: &str| own.iter().any(|k| k.0 == p);
                            let p = p.filter(|p| !taken(&own, p)).unwrap_or_else(|| {
                                made += 1;
                                format!("ns{made}")
                            });
                            own.push((p.clone(), u.to_string()));
                            let _ = write!(attrs, " xmlns:{p}=\"");
                            escaped(u, true, &mut attrs);
                            attrs.push('"');
                            p
                        }
                    };
                    k = format!("{p}:{l}");
                }
                let _ = write!(attrs, " {k}=\"");
                escaped(v, true, &mut attrs);
                attrs.push('"');
            }
            let empty = doc.first_child(w.contents.get(&n).copied().unwrap_or(n)).is_none();
            let _ = write!(out, "<{name}{attrs}");
            const VOID: &[&str] = &[
                "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track",
                "wbr",
            ];
            let html = ns.as_deref() == Some(XHTML);
            if empty && (!html || VOID.contains(&local)) {
                out.push_str(if html { " />" } else { "/>" });
                continue;
            }
            out.push('>');
            known.push(own);
            todo.push(Step::End(name));
            below(&mut todo, n, &inside);
        } else {
            below(&mut todo, n, &around);
        }
    }
    out
}

fn serialize_xml(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0)?;
    let s = write_xml(world(vm), id);
    Ok(text_value(&s))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("make", 4, make),
    ("oddNames", 1, odd_names),
    ("xmlDocument", 2, xml_document),
    ("contentType", 1, content_type),
    ("setOwner", 2, set_owner),
    ("namespace", 1, namespace),
    ("prefix", 1, prefix),
    ("attributesOf", 1, attributes),
    ("findAttribute", 3, find_attribute),
    ("setAttributeNS", 4, set_attribute_ns),
    ("attributeName", 2, attribute_name),
    ("setExact", 3, set_exact),
    ("checkName", 3, check_name),
    ("exact", 2, exact),
    ("byNames", 3, super::lists::by_names),
    ("replaceAll", 2, replace_all),
    ("attrNodes", 0, attr_nodes),
    ("isXml", 1, is_xml),
    ("contentNode", 1, content_node),
    ("serializeXml", 1, serialize_xml),
];
