//! The page's end of the inspector. What it answers is in `tools.js`, which is
//! only there while somebody inspects the page; the window it is shown in is a
//! page of its own, `fastshark://tools`.

use super::host::{num, number};
use super::nodes::{arg_node, arg_text, text_value, wrap, wrap_or_null};
use super::{Mouse, MouseKind, Output, World, hook, world};
use crate::css::written::rules_for;
use crate::dom::NodeId;
use crate::page::{SheetSource, sheet_source};
use fastshark_js::code::Code;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::{Arc, OnceLock};

const NOTHING: Res = Ok(Value::Undefined);
/// Longer messages are nothing that somebody could read.
const MOST: usize = 16 << 20;

fn kit(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    super::host::kit(vm, "tools", include_str!("tools.js"), &CODE)
}

/// To the other end.
fn say(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    if text.len() <= MOST {
        (world(vm).sink)(Output::Tools(text));
    }
    NOTHING
}

/// `(element or null, its margins)`: shows where it is.
fn light(vm: &mut Vm, c: Call) -> Res {
    let id = if vm.arg(c, 0).is_nullish() { None } else { Some(arg_node(vm, c, 0)?) };
    let mut margins = [0.0; 4];
    for (i, m) in margins.iter_mut().enumerate() {
        *m = number(vm, c, i + 1)? as f32;
    }
    (world(vm).sink)(Output::Light(id.map(|n| (n, margins))));
    NOTHING
}

/// Whether the mouse chooses an element now instead of using the page.
fn pick(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 0).truthy();
    let w = world(vm);
    w.picking = on;
    (w.sink)(Output::Picking(on));
    NOTHING
}

fn element_at(w: &mut World, (x, y): (f32, f32)) -> Option<NodeId> {
    let v = w.view();
    let doc = w.doc();
    let hit = v.layout.hit(x, y, w.scroll, &w.scrolls).node;
    hit.and_then(|n| doc.upwards(n).find(|n| doc.is_element(*n))).or_else(|| doc.find("html"))
}

/// Where the user has clicked last.
fn clicked(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let found = w.acted_at.and_then(|at| element_at(w, at));
    Ok(wrap_or_null(vm, found))
}

/// The mouse while an element is chosen with it.
pub(super) fn mouse(vm: &mut Vm, m: &Mouse) {
    let is_over = match m.kind {
        MouseKind::Move => false,
        MouseKind::Up if m.button == 0 => true,
        _ => return,
    };
    let Some(n) = element_at(world(vm), (m.x, m.y)) else { return };
    let e = wrap(vm, n);
    let _ = hook(vm, "toolPicked", &[e, Value::Bool(is_over)]);
}

/// `(element, text of a sheet)`: for each rule about it the selector, its
/// strength, the declarations, the rules around it, and whether it is only
/// about a part of the element.
fn written(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let text = arg_text(vm, c, 1)?;
    let w = world(vm);
    let all = rules_for(&text, w.doc(), &w.session.state, w.viewport, id);
    let list = all.iter().flat_map(|r| {
        let around = text_value(&r.around.join("\n"));
        [text_value(&r.selector), num(f64::from(r.specificity)), text_value(&r.body), around, Value::Bool(r.is_part)]
    });
    let list = list.collect();
    Ok(Value::Obj(vm.new_array(list)))
}

/// What a `<link>` has brought, wherever it is from.
fn linked(vm: &mut Vm, c: Call) -> Res {
    let id = arg_node(vm, c, 0)?;
    let w = world(vm);
    let (base, page) = (w.base(), w.page.clone());
    let text = match sheet_source(w.doc(), id, &base, &page.url, None) {
        Some(SheetSource::Link(u, _)) => page.sheet_text(&w.engine, &u),
        _ => None,
    };
    Ok(text.map_or(Value::Null, |t| text_value(&t)))
}

/// `(text)`: what the user types into the console, whatever the page allows.
fn run(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    vm.run_script("konzol", &text)
}

/// Whether it is a script at all.
fn readable(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    Ok(Value::Bool(fastshark_js::parser::parse(&text, false).is_ok()))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("toolKit", 0, kit),
    ("toolSay", 1, say),
    ("toolLight", 5, light),
    ("toolPick", 1, pick),
    ("toolRun", 1, run),
    ("toolReadable", 1, readable),
    ("toolClicked", 0, clicked),
    ("toolWritten", 2, written),
    ("toolLinked", 1, linked),
];

/// Something from the other end.
pub(super) fn heard(vm: &mut Vm, text: &str) {
    vm.enter(|vm| {
        let text = text_value(text);
        let _ = hook(vm, "tools", &[text]);
    });
}
