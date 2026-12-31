//! Animations inside of drawings, and what scripts do with them. When and how
//! they move is in [`crate::svg::timed`].

use super::host::{num, number};
use super::load::Ready;
use super::nodes::{arg_text, node_of, text_value, wrap};
use super::{World, fire, hook, world};
use crate::dom::NodeId;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::Arc;

impl World {
    /// What an attribute or a style says without any animation.
    fn plain_value(&self, id: NodeId, name: &str) -> Option<String> {
        let own = self.last.as_ref().and_then(|l| l.styles.get(id));
        let styled = own.and_then(|s| {
            let find = |l: &Option<Arc<crate::svg::Props>>| {
                l.as_ref()?.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
            };
            match name {
                "opacity" => Some(s.opacity.to_string()),
                _ => find(&s.svg_own).or_else(|| find(&s.svg)),
            }
        });
        styled.or_else(|| crate::svg::written(self.doc(), id, name).map(str::to_string))
    }

    fn seconds(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// When a drawing has something new to show.
    pub(super) fn timed_next(&self) -> Option<f64> {
        if !self.dom.has_timed() || self.ready != Ready::Complete {
            return None;
        }
        let now = self.seconds();
        if self.timed.is_old(self.dom.changes()) { Some(now) } else { self.timed.next(now) }
    }
}

/// Moves all of them on.
pub(super) fn step(vm: &mut Vm, time: f64) {
    let w = world(vm);
    if !w.dom.has_timed() || w.ready != Ready::Complete {
        return;
    }
    let mut timed = std::mem::take(&mut w.timed);
    let shown = timed.step(w.doc(), w.dom.changes(), time / 1000.0, &|id, name| w.plain_value(id, name));
    let (notices, new) = (std::mem::take(&mut timed.notices), timed.listen(w.doc()));
    let old = w.session.state.shown.clone();
    if shown != *old {
        let doc = w.doc();
        let of = |n: NodeId| {
            let up = std::iter::successors(Some(n), |n| doc.parent_element(*n));
            up.filter(|n| doc.tag(*n) == Some("svg")).last()
        };
        // Only drawings in which something is different.
        let mut roots: Vec<NodeId> = old.differs(&shown).into_iter().filter_map(of).collect();
        roots.sort_unstable();
        roots.dedup();
        Arc::make_mut(&mut w.session.state).shown = Arc::new(shown);
        for r in roots {
            w.dirty.nodes.insert(r);
            w.touched.insert(r);
        }
        w.state_changed();
    }
    w.timed = timed;
    if !new.is_empty() {
        vm.enter(|vm| {
            for (node, who, name) in new {
                let args = [wrap(vm, node), wrap(vm, who), text_value(&name)];
                let _ = hook(vm, "timedListen", &args);
            }
        });
    }
    for (node, kind, round) in notices {
        let is_heard = |w: &World| w.listened.contains(kind) || w.listened.contains(&kind[..kind.len() - 5]);
        if is_heard(world(vm)) && world(vm).is_connected(node) {
            vm.enter(|vm| {
                let target = wrap(vm, node);
                fire(vm, &target, kind, &[("detail", num(round))]);
            });
        }
    }
}

/// `(element, what, number)`: for `<svg>` and the animations in it.
fn control(vm: &mut Vm, c: Call) -> Res {
    let Some(id) = node_of(vm, &vm.arg(c, 0)) else { return Ok(Value::Undefined) };
    let (what, n) = (arg_text(vm, c, 1)?, number(vm, c, 2)?);
    let w = world(vm);
    let now = w.seconds();
    let t = &mut w.timed;
    let maybe = |v: Option<f64>| v.map_or(Value::Null, num);
    let answer = match what.as_str() {
        "begin" | "end" => {
            t.order(id, what == "end", n, now);
            Value::Undefined
        }
        "start" => return Ok(maybe(t.start_of(id))),
        "round" => return Ok(maybe(t.round_of(id))),
        "now" => return Ok(num(if w.ready == Ready::Complete { t.now(id, now) } else { 0.0 })),
        "paused" => return Ok(Value::Bool(t.is_paused(id))),
        "pause" | "go" => {
            t.pause(id, what == "pause", now);
            Value::Undefined
        }
        _ => {
            t.seek(id, n, now);
            Value::Undefined
        }
    };
    w.shown = false;
    Ok(answer)
}

/// `(animation, element, event)`: it has happened to the element.
fn event(vm: &mut Vm, c: Call) -> Res {
    let (Some(node), Some(who)) = (node_of(vm, &vm.arg(c, 0)), node_of(vm, &vm.arg(c, 1))) else {
        return Ok(Value::Undefined);
    };
    let name = arg_text(vm, c, 2)?;
    let w = world(vm);
    let (now, id) = (w.seconds(), w.doc().attr(who, "id").map(str::to_string));
    w.timed.event(node, who, id.as_deref(), &name, now);
    w.shown = false;
    Ok(Value::Undefined)
}

/// `(element, attribute)`: what is shown instead of it, or `null`. Without a name:
/// whether there is anything like that.
fn shown(vm: &mut Vm, c: Call) -> Res {
    let Some(id) = node_of(vm, &vm.arg(c, 0)) else { return Ok(Value::Null) };
    let name = arg_text(vm, c, 1)?.to_ascii_lowercase();
    if name.is_empty() {
        let has_any = !world(vm).session.state.shown.of(id).is_empty();
        return Ok(if has_any { Value::Bool(true) } else { Value::Null });
    }
    Ok(world(vm).session.state.shown.get(id, &name).map_or(Value::Null, text_value))
}

pub const NATIVES: &[(&str, u32, Native)] =
    &[("timed", 3, control), ("timedEvent", 3, event), ("timedValue", 2, shown)];
