//! View transitions: a page turns into another one while pictures of both can
//! be moved by its styles. What happens when is in `views.js`, how the pictures
//! are made in [`crate::layout::views`].

use super::nodes::{arg_node, arg_text, node_of, text_value, wrap, wrap_or_null};
use super::{World, world};
use crate::css::effects;
use crate::css::selector::{VIEW, VIEW_NEW, VIEW_OLD};
use crate::css::words::Word;
use crate::dom::{Document, NodeId};
use crate::layout::views::{Apart, Found, Stage};
use crate::page::View;
use fastshark_js::code::Code;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::{Arc, OnceLock};

/// Nobody can look at more of them at once.
const MOST: usize = 500;

#[derive(Default)]
pub(super) struct Views {
    stage: Stage,
    /// What is shown until the page is ready.
    held: Option<View>,
    /// Which layout the pieces were measured in.
    laid: u64,
}

fn kit(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    super::host::kit(vm, "views", include_str!("views.js"), &CODE)
}

/// The elements with a name for this, and which name.
fn named(w: &mut World) -> Result<Vec<(Arc<str>, NodeId, String)>, String> {
    let styles = w.styles();
    let doc = w.doc();
    let mut out: Vec<(Arc<str>, NodeId, String)> = Vec::new();
    for n in styles.flat.walk(doc) {
        let Some(s) = styles.get(n) else { continue };
        let name = match s.words.get(Word::ViewName) {
            "none" => continue,
            _ if doc.host(doc.top(n)).is_some_and(|h| doc.adds_to(h)) => continue,
            "auto" => match doc.attr(n, "id").filter(|i| !i.is_empty()) {
                Some(id) => format!("-ua-id-{id}"),
                None => format!("-ua-auto-{}", n.0),
            },
            "match-element" => format!("-ua-auto-{}", n.0),
            name => name.to_string(),
        };
        if s.display == crate::css::property::Display::None {
            continue;
        }
        if out.iter().any(|o| *o.0 == *name) {
            return Err(name);
        }
        if out.len() < MOST {
            out.push((name.into(), n, s.words.get(Word::ViewClass).replace("none", "")));
        }
    }
    Ok(out)
}

fn apart(doc: &Document, all: &[(Arc<str>, NodeId, String)]) -> Apart {
    let mut a = Apart::default();
    for (_, n, _) in all.iter().filter(|a| doc.tag(a.1) != Some("html")) {
        a.nodes.insert(*n);
        a.above.extend(crate::flat::outward(doc, *n).skip(1));
    }
    a
}

/// `matrix()` for a box that turns around its middle.
fn matrix_of(f: &Found) -> String {
    let (x, y) = (f.w / 2.0, f.h / 2.0);
    let m = effects::multiply(effects::shift(-x, -y), effects::multiply(f.matrix, effects::shift(x, y)));
    let k = if m[8] == 0.0 { 1.0 } else { m[8] };
    let n = |i: usize| (f64::from(m[i] / k) * 1e4).round() / 1e4;
    format!("matrix({}, {}, {}, {}, {}, {})", n(0), n(1), n(2), n(3), n(4), n(5))
}

/// `(whether it is the new state)`: takes the pictures. Returns name, classes,
/// width, height and place of each from the lowest to the highest, or the name
/// that two elements have.
fn take(vm: &mut Vm, c: Call) -> Res {
    let is_new = vm.arg(c, 0).truthy();
    let w = world(vm);
    let v = w.view();
    let all = match named(w) {
        Ok(a) => a,
        Err(name) => return Ok(text_value(&name)),
    };
    let doc = w.dom.doc.clone();
    let root = all.iter().find(|a| doc.tag(a.1) == Some("html"));
    let mut views = std::mem::take(&mut w.views);
    let stage = &mut views.stage;
    stage.apart = apart(&doc, &all);
    let found = v.layout.parts(&stage.apart, w.scroll, &w.scrolls);
    if is_new {
        stage.whole = root.is_some();
        stage.now = all.iter().map(|a| (a.0.clone(), a.1)).collect();
        views.laid = w.laid;
    } else {
        let shots = v.layout.shots(&found, stage, w.scroll, &w.scrolls);
        let name = |f: &Found| all.iter().find(|a| a.1 == f.node).map(|a| a.0.clone());
        let mut names: Vec<_> = found.iter().map(name).collect();
        names.push(root.map(|r| r.0.clone()));
        stage.old = names.into_iter().zip(shots).filter_map(|(n, s)| Some((n?, s))).collect();
    }
    let size = (w.viewport.width, w.viewport.height);
    w.views = views;
    let mut out = Vec::new();
    let mut add = |a: &(Arc<str>, NodeId, String), (w, h): (f32, f32), at: String| {
        out.extend([text_value(&a.0), text_value(&a.2), Value::Num(w.into()), Value::Num(h.into()), text_value(&at)]);
    };
    if let Some(r) = root {
        add(r, size, "matrix(1, 0, 0, 1, 0, 0)".into());
    }
    for f in &found {
        if let Some(a) = all.iter().find(|a| a.1 == f.node) {
            add(a, (f.w, f.h), matrix_of(f));
        }
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// Goes on showing what is there now, or what is there really.
fn hold(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 0).truthy();
    let w = world(vm);
    w.views.held = if on { Some(w.view()) } else { None };
    w.shown = false;
    Ok(Value::Undefined)
}

/// The top of the tree in which the pieces are, on this element.
fn layer(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let w = world(vm);
    let root = match w.doc().shadow_root(id) {
        Some(r) => r,
        None => w.dom.add_layer(id),
    };
    w.touch(id);
    w.dirty.moved = true;
    w.touched.insert(id);
    Ok(wrap(vm, root))
}

/// Everything in there is ready to be shown.
fn show(vm: &mut Vm, c: Call) -> Res {
    let root = arg_node(vm, c, 0)?;
    let w = world(vm);
    let doc = w.dom.doc.clone();
    let mut views = std::mem::take(&mut w.views);
    let stage = &mut views.stage;
    for n in doc.descendants(root) {
        let name = || doc.attr(n, "name").unwrap_or_default().into();
        match doc.tag(n) {
            Some(VIEW) => stage.top = Some(n),
            Some(VIEW_OLD) => drop(stage.places.insert(n, (name(), false))),
            Some(VIEW_NEW) => drop(stage.places.insert(n, (name(), true))),
            _ => {}
        }
    }
    w.views = views;
    w.state_changed();
    Ok(Value::Undefined)
}

/// Whether the pieces may lie elsewhere since they were measured.
fn moved(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    w.view();
    Ok(Value::Bool(w.laid != w.views.laid))
}

fn end(vm: &mut Vm, c: Call) -> Res {
    let id = node_of(vm, &vm.arg(c, 0));
    let w = world(vm);
    w.views = Views::default();
    if let Some(id) = id.filter(|i| w.doc().adds_to(*i)) {
        let gone = w.doc().shadow_root(id).map(|r| w.doc().descendants(r).collect::<Vec<_>>());
        w.nodes_gone(gone.into_iter().flatten());
        w.dom.drop_layer();
        w.touch(id);
        w.dirty.moved = true;
        w.touched.insert(id);
    }
    w.state_changed();
    Ok(Value::Undefined)
}

/// `(name of the kind, name of the part)`
fn part(vm: &mut Vm, c: Call) -> Res {
    let (tag, name) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?);
    let doc = world(vm).doc();
    let root = doc.find("html").filter(|h| doc.adds_to(*h)).and_then(|h| doc.shadow_root(h));
    let is_it = |n: &NodeId| doc.tag(*n) == Some(&tag) && (tag == VIEW || doc.attr(*n, "name") == Some(&name));
    let found = root.and_then(|r| doc.descendants(r).find(is_it));
    Ok(wrap_or_null(vm, found))
}

impl World {
    /// What is really shown of the page now, or nothing new.
    pub(super) fn staged(&mut self, v: View) -> Option<View> {
        if self.views.held.is_some() {
            return None;
        }
        if self.views.stage.top.is_none() {
            return Some(v);
        }
        let staged = v.layout.staged(&mut self.views.stage, self.scroll, &self.scrolls);
        Some(staged.map_or_else(|| v.clone(), |l| v.with_layout(l)))
    }

    /// What an element of these is called by the page.
    pub(super) fn view_part(&self, id: NodeId) -> Option<String> {
        let doc = self.doc();
        doc.host(doc.top(id)).filter(|h| doc.adds_to(*h))?;
        let kind = match doc.tag(id)? {
            VIEW => return Some("::view-transition".into()),
            "fsviewgroup" => "group",
            "fsviewpair" => "image-pair",
            VIEW_OLD => "old",
            _ => "new",
        };
        Some(format!("::view-transition-{kind}({})", doc.attr(id, "name")?))
    }

    /// The mouse finds nothing but the document while that goes on.
    pub(super) fn veil(&self, v: &mut View) {
        if self.views.stage.top.is_some()
            && v.layout.is_veiled(&self.views.stage)
            && let Some(l) = Arc::get_mut(&mut v.layout)
        {
            l.veil = self.dom.doc.find("html");
        }
    }
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("viewKit", 0, kit),
    ("viewTake", 1, take),
    ("viewHold", 1, hold),
    ("viewLayer", 1, layer),
    ("viewShow", 1, show),
    ("viewMoved", 0, moved),
    ("viewEnd", 1, end),
    ("viewPart", 2, part),
];
