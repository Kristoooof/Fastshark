//! Ranges and what is selected, as far as the prelude cannot do it alone.

use super::nodes::{self, arg_text, node_of, wrap};
use super::{Clip, Output, frames, host, world};
use crate::css::color::Color;
use crate::dom::NodeId;
use crate::select::{Place, Spot, Text};
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};

const NOTHING: Res = Ok(Value::Undefined);

fn node(vm: &mut Vm, c: Call, i: usize) -> Res<NodeId> {
    node_of(vm, &vm.arg(c, i)).ok_or_else(|| vm.type_error("parameter is not of type 'Node'."))
}

fn spot(vm: &mut Vm, c: Call, i: usize) -> Option<Spot> {
    let node = node_of(vm, &vm.arg(c, i))?;
    let offset = if let Value::Num(n) = vm.arg(c, i + 1) { n as usize } else { 0 };
    Some(Spot { node, offset })
}

/// The number of children, of any kind.
fn count(vm: &mut Vm, c: Call) -> Res {
    let n = node(vm, c, 0)?;
    Ok(Value::Num(world(vm).doc().children(n).count() as f64))
}

/// The place of a node among its siblings.
fn place(vm: &mut Vm, c: Call) -> Res {
    let n = node(vm, c, 0)?;
    let doc = world(vm).doc();
    Ok(Value::Num(std::iter::successors(doc.prev(n), |n| doc.prev(*n)).count() as f64))
}

fn kids(vm: &mut Vm, c: Call) -> Res {
    let n = node(vm, c, 0)?;
    let all: Vec<NodeId> = world(vm).doc().children(n).collect();
    let all = all.into_iter().map(|n| wrap(vm, n)).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

/// From now on ranges have to hear about changes.
fn ranging(vm: &mut Vm, _: Call) -> Res {
    world(vm).ranging = true;
    NOTHING
}

fn may_insert(vm: &mut Vm, c: Call) -> Res {
    let (parent, child) = (node(vm, c, 0)?, node(vm, c, 1)?);
    let before = node_of(vm, &vm.arg(c, 2));
    nodes::may_insert(vm, parent, child, before)?;
    NOTHING
}

/// `(node, text, from, how many went, how many came)`
fn set_data(vm: &mut Vm, c: Call) -> Res {
    let (n, text) = (node(vm, c, 0)?, arg_text(vm, c, 1)?);
    let number = |vm: &Vm, i| if let Value::Num(n) = vm.arg(c, i) { n as usize } else { 0 };
    let change = (number(vm, 2), number(vm, 3), number(vm, 4));
    nodes::change_text(vm, n, &text, change);
    NOTHING
}

/// The words of the page as it is laid out, and two places among them.
fn laid_out<X>(
    vm: &mut Vm,
    a: Spot,
    b: Spot,
    f: impl FnOnce(&Text, Place, Place, &crate::text::PageFonts) -> X,
) -> Option<X> {
    let w = frames::laid_out(vm);
    if !w.is_connected(a.node) || !w.is_connected(b.node) {
        return None;
    }
    let v = w.view();
    let text = v.text(w.scroll, &w.scrolls);
    let doc = &w.dom.doc;
    let (from, to) = (text.place(a, doc, false)?, text.place(b, doc, true)?);
    (from < to).then(|| v.with_fonts(&w.engine, |fonts| f(&text, from, to, fonts)))
}

/// `(from, offset, to, offset)`: rectangles, four numbers each.
fn rects_of(vm: &mut Vm, c: Call) -> Res {
    let (Some(a), Some(b)) = (spot(vm, c, 0), spot(vm, c, 2)) else { return NOTHING };
    let mut all: Vec<f32> = Vec::new();
    if a == b {
        // Where the cursor would be.
        let w = frames::laid_out(vm);
        if w.is_connected(a.node) {
            let v = w.view();
            let text = v.text(w.scroll, &w.scrolls);
            let doc = &w.dom.doc;
            if let Some(p) = text.place(a, doc, true).or_else(|| text.place(a, doc, false)) {
                all = v.with_fonts(&w.engine, |fonts| text.caret(p, fonts)).to_vec();
            }
        }
    } else {
        // Elements that lie in it whole count with their boxes.
        let w = frames::laid_out(vm);
        let doc = w.dom.doc.clone();
        let whole: Vec<NodeId> = if a.node == b.node && doc.is_element(a.node) {
            let kids = doc.children(a.node).skip(a.offset).take(b.offset.saturating_sub(a.offset));
            kids.flat_map(|k| std::iter::once(k).chain(doc.descendants(k))).filter(|n| doc.is_element(*n)).collect()
        } else {
            Vec::new()
        };
        for n in whole {
            if let Some(m) = w.measure(n).filter(|m| m.is_box) {
                all.extend([m.rect[0], m.rect[1], m.rect[2] - m.rect[0], m.rect[3] - m.rect[1]]);
            }
        }
        let words = laid_out(vm, a, b, |text, from, to, fonts| text.rects(from, to, fonts)).unwrap_or_default();
        all.extend(words.into_iter().flatten());
    }
    Ok(host::numbers(vm, &all))
}

/// `(text, offset)`: where the cursor would be, its height, and how many
/// lines further down; nothing if the text cannot be seen.
fn caret_in(vm: &mut Vm, c: Call) -> Res {
    let Some(s) = spot(vm, c, 0) else { return NOTHING };
    let w = frames::laid_out(vm);
    let doc = w.dom.doc.clone();
    let Some(raw) = doc.text(s.node).filter(|_| w.is_connected(s.node)) else { return NOTHING };
    let v = w.view();
    let text = v.text(w.scroll, &w.scrolls);
    let found = v.with_fonts(&w.engine, |fonts| text.caret_in(s.node, raw, s.offset, fonts));
    let Some(([x, y, _, h], lines)) = found else { return NOTHING };
    Ok(host::numbers(vm, &[x, y, h, lines as f32]))
}

/// `(left, top, height, red, green, blue, alpha)`, from the corner of the
/// page: the cursor in a text of the page, or none.
fn show_caret(vm: &mut Vm, c: Call) -> Res {
    let n = |vm: &Vm, i| if let Value::Num(n) = vm.arg(c, i) { n as f32 } else { 0.0 };
    let caret = matches!(vm.arg(c, 0), Value::Num(_)).then(|| {
        let [r, g, b, a] = [3, 4, 5, 6].map(|i| n(vm, i).clamp(0.0, 255.0) as u32);
        ([n(vm, 0), n(vm, 1), 1.5, n(vm, 2)], Color(a << 24 | r << 16 | g << 8 | b))
    });
    let w = world(vm);
    w.show();
    (w.sink)(Output::Caret(caret));
    NOTHING
}

fn text_between(vm: &mut Vm, c: Call) -> Res {
    let (Some(a), Some(b)) = (spot(vm, c, 0), spot(vm, c, 2)) else { return NOTHING };
    let text = laid_out(vm, a, b, |text, from, to, _| text.copy(from, to));
    Ok(nodes::text_value(&text.unwrap_or_default()))
}

/// `(anchor, offset, focus, offset)`: what is to look selected.
fn select(vm: &mut Vm, c: Call) -> Res {
    let chosen = spot(vm, c, 0).zip(spot(vm, c, 2));
    let w = world(vm);
    let chosen = chosen.filter(|(a, b)| w.is_connected(a.node) && w.is_connected(b.node));
    // The window has to know the page that it is in.
    w.show();
    (w.sink)(Output::Select(chosen));
    NOTHING
}

/// `(node, offset, forwards, unit)`: the place one step further.
fn step(vm: &mut Vm, c: Call) -> Res {
    let Some(s) = spot(vm, c, 0) else { return NOTHING };
    let (forwards, unit) = (vm.arg(c, 2).truthy(), arg_text(vm, c, 3)?);
    let w = frames::laid_out(vm);
    let v = w.view();
    let text = v.text(w.scroll, &w.scrolls);
    let doc = w.dom.doc.clone();
    let Some(p) = text.place(s, &doc, !forwards).or_else(|| text.place(s, &doc, forwards)) else { return NOTHING };
    let to = text.spot(text.step(p, forwards, &unit), &doc);
    let node = wrap(vm, to.node);
    Ok(Value::Obj(vm.new_array(vec![node, Value::Num(to.offset as f64)])))
}

/// The user has selected something, or nothing any more.
pub fn chosen(vm: &mut Vm, s: Option<(Spot, Spot)>) {
    let mut args = Vec::new();
    vm.enter(|vm| {
        if let Some((a, b)) = s {
            let n = world(vm).doc().len();
            // The page may have changed since.
            if (a.node.0 as usize) < n && (b.node.0 as usize) < n {
                let w = world(vm);
                if w.is_connected(a.node) && w.is_connected(b.node) {
                    args = vec![
                        wrap(vm, a.node),
                        Value::Num(a.offset as f64),
                        wrap(vm, b.node),
                        Value::Num(b.offset as f64),
                    ];
                }
            }
        }
        if let Err(e) = super::hook(vm, "userChose", &args) {
            super::report(vm, e);
        }
    });
}

/// Tells ranges that a node is about to go.
pub fn node_goes(vm: &mut Vm, id: NodeId, parent: NodeId) {
    if world(vm).ranging {
        let doc = world(vm).doc();
        let at = std::iter::successors(doc.prev(id), |n| doc.prev(*n)).count();
        let args = [wrap(vm, id), wrap(vm, parent), Value::Num(at as f64)];
        let _ = super::hook(vm, "rangeGone", &args);
    }
}

/// Tells ranges that nodes have come.
pub fn nodes_came(vm: &mut Vm, parent: NodeId, all: &[NodeId]) {
    if world(vm).ranging
        && let Some(first) = all.first()
    {
        let doc = world(vm).doc();
        let at = std::iter::successors(doc.prev(*first), |n| doc.prev(*n)).count();
        let args = [wrap(vm, parent), Value::Num(at as f64), Value::Num(all.len() as f64)];
        let _ = super::hook(vm, "rangeCame", &args);
    }
}

/// Tells ranges that a text is another one: from where, how much went, and how
/// much came.
pub fn text_changed(vm: &mut Vm, id: NodeId, (from, went, came): (usize, usize, usize)) {
    if world(vm).ranging {
        let n = |v: usize| Value::Num(v as f64);
        let args = [wrap(vm, id), n(from), n(went), n(came)];
        let _ = super::hook(vm, "rangeText", &args);
    }
}

/// Copies or cuts for the user: what a script puts there instead, what is
/// selected in the field with the focus, or what is selected in the page.
/// Returns whether there was anything.
pub fn copy(vm: &mut Vm, cut: bool) -> bool {
    let words = |v: Option<&Value>| if let Some(Value::Str(s)) = v { Some(s.to_text()) } else { None };
    if let Ok(v @ Value::Obj(_)) = super::hook(vm, "copying", &[Value::Bool(cut)]) {
        let all = vm.array_items(&v);
        (world(vm).sink)(Output::Copy(Clip { text: words(all.first()), html: words(all.get(1)), picture: None }));
        return true;
    }
    let w = world(vm);
    let doc = w.dom.doc.clone();
    if let Some(Some(text)) = w.session.copy(&doc, cut) {
        w.state_changed();
        (w.sink)(Output::Copy(Clip::text(text)));
        if let Some(n) = w.session.state.focus.filter(|_| cut) {
            super::edited(vm, n, "deleteByCut", None);
        }
        return true;
    }
    let text = super::hook(vm, "chosenText", &[]);
    let html = super::hook(vm, "chosenHtml", &[]).ok();
    if cut {
        let _ = super::hook(vm, "editCut", &[]);
    }
    match text {
        Ok(Value::Str(s)) if !s.is_empty() => {
            let html = words(html.as_ref());
            (world(vm).sink)(Output::Copy(Clip { text: Some(s.to_text()), html, picture: None }));
            true
        }
        _ => false,
    }
}

fn copy_now(vm: &mut Vm, c: Call) -> Res {
    let cut = vm.arg(c, 0).truthy();
    Ok(Value::Bool(copy(vm, cut)))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("copyNow", 1, copy_now),
    ("count", 1, count),
    ("place", 1, place),
    ("kids", 1, kids),
    ("ranging", 1, ranging),
    ("mayInsert", 3, may_insert),
    ("setData", 5, set_data),
    ("rectsOf", 4, rects_of),
    ("textBetween", 4, text_between),
    ("select", 4, select),
    ("caretIn", 2, caret_in),
    ("showCaret", 7, show_caret),
    ("step", 4, step),
];
