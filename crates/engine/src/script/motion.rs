//! `element.animate()` and everything else scripts do with animations.

use super::nodes::{arg_text, node_of, text_value, wrap};
use super::{World, world};
use crate::css::motion::{Compose, Direction, Easing, Fill, Keyframe, Offer, Timing};
use crate::css::property::Overflow;
use crate::css::selector::Pseudo;
use crate::css::syntax::parse_values;
use crate::css::timeline::{self, Axis, Edge, Inset, Place, Scroller, Timeline};
use crate::dom::{Document, NodeId};
use crate::motion::{Driver, Key};

use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};

const NOTHING: Res = Ok(Value::Undefined);

impl World {
    /// The style of an element has to be put together again.
    fn moved(&mut self, key: Key) {
        self.dirty.nodes.insert(key.0);
        self.touched.insert(key.0);
        self.state_changed();
    }
}

fn easing(text: &str) -> Option<Easing> {
    match parse_values(text).as_slice() {
        [one] => Easing::parse(one),
        _ => None,
    }
}

fn check_easing(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    Ok(easing(&text).map_or(Value::Null, |_| Value::Bool(true)))
}

fn number(v: &Value) -> f64 {
    if let Value::Num(n) = v { *n } else { 0.0 }
}

fn text(vm: &mut Vm, v: &Value) -> Res<String> {
    Ok(vm.to_str(v)?.to_text())
}

/// `(element, pseudo element, frames, times, direction, fill, easing)`
fn animate(vm: &mut Vm, c: Call) -> Res {
    let Some(id) = node_of(vm, &vm.arg(c, 0)) else { return Ok(Value::Num(0.0)) };
    let pseudo = match vm.arg(c, 1) {
        v if v.is_nullish() => None,
        v => match text(vm, &v)?.trim_start_matches(':') {
            "before" => Some(Pseudo::Before),
            "after" => Some(Pseudo::After),
            _ => return Ok(Value::Num(0.0)),
        },
    };
    let mut frames = Vec::new();
    for f in vm.array_items(&vm.arg(c, 2)) {
        let parts = vm.array_items(&f);
        let [at, how, values, sum] = parts.as_slice() else { continue };
        let how = if how.is_nullish() { None } else { easing(&text(vm, how)?) };
        let mut all = Vec::new();
        for pair in vm.array_items(values).as_chunks::<2>().0 {
            all.push((text(vm, &pair[0])?.into(), text(vm, &pair[1])?.into()));
        }
        let sum = Compose::parse(&text(vm, sum)?);
        frames.push(Keyframe { at: number(at) as f32, easing: how, how: sum, values: all });
    }
    let times: Vec<f32> = vm.array_items(&vm.arg(c, 3)).iter().map(|v| number(v) as f32).collect();
    let time = |i: usize| times.get(i).copied().filter(|t| !t.is_nan()).unwrap_or(0.0);
    let timing = Timing {
        delay: time(0),
        end_delay: time(1),
        duration: time(2).max(0.0),
        count: time(3).max(0.0),
        start: time(4).max(0.0),
        direction: Direction::parse(&arg_text(vm, c, 4)?).unwrap_or_default(),
        fill: Fill::parse(&arg_text(vm, c, 5)?).unwrap_or_default(),
        easing: easing(&arg_text(vm, c, 6)?).unwrap_or(Easing::Linear),
    };
    let how = Compose::parse(&arg_text(vm, c, 7)?).unwrap_or_default();
    let w = world(vm);
    let number = w.animator.start((id, pseudo), frames, timing, how);
    w.moved((id, pseudo));
    Ok(Value::Num(number as f64))
}

/// `(animation, what, value)`
fn control(vm: &mut Vm, c: Call) -> Res {
    let (id, what, value) = (number(&vm.arg(c, 0)) as u64, arg_text(vm, c, 1)?, number(&vm.arg(c, 2)));
    let w = world(vm);
    if !value.is_nan()
        && let Some(key) = w.animator.control(id, &what, value)
    {
        w.moved(key);
    }
    NOTHING
}

fn state(vm: &mut Vm, c: Call) -> Res {
    let id = number(&vm.arg(c, 0)) as u64;
    let is_driven = world(vm).animator.driver(id).is_some();
    let Some((time, state)) = world(vm).animator.state(id) else { return Ok(Value::Null) };
    let time = if time.is_nan() { Value::Null } else { Value::Num(time) };
    Ok(Value::Obj(vm.new_array(vec![time, text_value(state), Value::Bool(is_driven)])))
}

/// `[number, kind, name, element]` of all animations of an element, or of the
/// whole page.
fn motions(vm: &mut Vm, c: Call) -> Res {
    let id = node_of(vm, &vm.arg(c, 0));
    let w = world(vm);
    w.styles();
    let nodes: Vec<NodeId> = match id {
        Some(id) => vec![id],
        None => w.animator.elements(),
    };
    let mut out = Vec::new();
    for n in nodes {
        for (number, kind, name) in world(vm).animator.list(n) {
            let e = wrap(vm, n);
            let one = vec![Value::Num(number as f64), text_value(kind), text_value(&name), e];
            out.push(Value::Obj(vm.new_array(one)));
        }
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// `(animation, [scrolled box or element in view, whether it is that, axis,
/// inset, start, end])`: what moves it instead of time.
fn drive_by(vm: &mut Vm, c: Call) -> Res {
    let id = number(&vm.arg(c, 0)) as u64;
    let all = vm.array_items(&vm.arg(c, 1));
    let by = match all.as_slice() {
        [node, view, axis, inset, from, to] => {
            let node = node_of(vm, node).unwrap_or(Document::ROOT);
            let axis = Axis::parse(&text(vm, axis)?).unwrap_or_default();
            let view = if view.truthy() { Some(inset_of(&text(vm, inset)?)) } else { None };
            let edge = |t: String, is_end| timeline::edges(&parse_values(&t), is_end).and_then(|mut l| l.pop());
            let (from, to) = (edge(text(vm, from)?, false), edge(text(vm, to)?, true));
            let node = if world(vm).is_root(node) { Document::ROOT } else { node };
            Some(Driver::Script { node, view, axis, from: from.unwrap_or_default(), to: to.unwrap_or_default() })
        }
        _ => None,
    };
    let w = world(vm);
    w.animator.set_driver(id, by);
    w.state_changed();
    NOTHING
}

fn inset_of(text: &str) -> Inset {
    timeline::insets(&parse_values(text)).and_then(|mut l| l.pop()).unwrap_or_default()
}

/// Whether these can be the ends of a range or an inset.
fn check_range(vm: &mut Vm, c: Call) -> Res {
    let (v, kind) = (parse_values(&arg_text(vm, c, 0)?), arg_text(vm, c, 1)?);
    let is_good = if kind == "inset" { timeline::insets(&v).is_some() } else { timeline::edges(&v, false).is_some() };
    Ok(Value::Bool(is_good))
}

/// `(scrolled box or element in view, whether it is that, axis, inset)`: how
/// far it is, and where the scroll bar is at both ends; or nothing.
fn timeline_at(vm: &mut Vm, c: Call) -> Res {
    let node = node_of(vm, &vm.arg(c, 0)).unwrap_or(Document::ROOT);
    let is_view = vm.arg(c, 1).truthy();
    let axis = Axis::parse(&arg_text(vm, c, 2)?).unwrap_or_default();
    let inset = inset_of(&arg_text(vm, c, 3)?);
    let w = world(vm);
    let node = if w.is_root(node) { Document::ROOT } else { node };
    let edge = Edge::default();
    let Some(p) = w.place_on(node, is_view, axis) else { return Ok(Value::Null) };
    let inset = is_view.then_some(&inset);
    let Some(at) = p.progress(inset, &edge, &edge) else { return Ok(Value::Null) };
    let (a, b) = p.ends(inset);
    let all = [at, a.into(), b.into()].map(Value::Num).to_vec();
    Ok(Value::Obj(vm.new_array(all)))
}

/// `[whether it is an element in view, that or the scrolled box, axis]` of
/// what moves an animation.
fn driver_of(vm: &mut Vm, c: Call) -> Res {
    let id = number(&vm.arg(c, 0)) as u64;
    let w = world(vm);
    w.view();
    let Some(Driver::Css(b)) = w.animator.driver(id) else { return Ok(Value::Null) };
    let key = w.animator.driven().into_iter().find(|d| d.0 == id).map(|d| d.1.0);
    let Some((node, view, axis)) = key.and_then(|k| w.timeline_of(k, &b.timeline)) else {
        return Ok(Value::Bool(false));
    };
    let node = if node == Document::ROOT { w.doc().find("html").unwrap_or(node) } else { node };
    let node = wrap(vm, node);
    Ok(Value::Obj(vm.new_array(vec![Value::Bool(view.is_some()), node, text_value(axis.name())])))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("animate", 7, animate),
    ("motion", 3, control),
    ("motionState", 1, state),
    ("motions", 1, motions),
    ("motionBy", 2, drive_by),
    ("rangeFits", 2, check_range),
    ("timelineAt", 4, timeline_at),
    ("motionDriver", 1, driver_of),
    ("easing", 1, check_easing),
];

// ---- Animations that are moved by scrolling ----

impl World {
    /// Moves what depends on how far something is scrolled.
    pub(super) fn drive(&mut self) {
        let all = self.animator.driven();
        if all.is_empty() {
            return;
        }
        self.view();
        let mut moved = Vec::new();
        for (id, key, by) in all {
            let (from, to, found) = match &by {
                Driver::Css(b) => (&b.from, &b.to, self.timeline_of(key.0, &b.timeline)),
                Driver::Script { node, view, axis, from, to } => (from, to, Some((*node, view.clone(), *axis))),
            };
            let progress = found.and_then(|(node, view, axis)| {
                self.place_on(node, view.is_some(), axis)?.progress(view.as_ref(), from, to)
            });
            moved.extend(self.animator.drive(id, progress));
        }
        self.went_on(moved);
    }

    /// The box that scrolls an element: one around it, or the page.
    fn scroller_of(&self, id: NodeId) -> NodeId {
        let Some(styles) = &self.styles else { return Document::ROOT };
        let around = std::iter::successors(styles.flat.parent(self.doc(), id), |n| styles.flat.parent(self.doc(), *n));
        let scrolls = |s: &crate::style::ComputedStyle| {
            s.used_overflow().iter().any(|o| !matches!(o, Overflow::Visible | Overflow::Clip))
        };
        let is_one = |n: &NodeId| styles.get(*n).is_some_and(|s| scrolls(s));
        around.into_iter().find(is_one).filter(|n| !self.is_root(*n)).unwrap_or(Document::ROOT)
    }

    /// What `<html>` and `<body>` say about it goes for the page.
    fn is_root(&self, id: NodeId) -> bool {
        id == Document::ROOT || matches!(self.doc().tag(id), Some("html" | "body"))
    }

    /// The box that is scrolled or the element that comes into view, how much
    /// is cut off then, and the axis.
    fn timeline_of(&self, id: NodeId, t: &Timeline) -> Option<(NodeId, Option<Inset>, Axis)> {
        match t {
            Timeline::Auto | Timeline::None => None,
            Timeline::Scroll(Scroller::Root, a) => Some((Document::ROOT, None, *a)),
            Timeline::Scroll(Scroller::Nearest, a) => Some((self.scroller_of(id), None, *a)),
            Timeline::Scroll(Scroller::Itself, a) => {
                Some((if self.is_root(id) { Document::ROOT } else { id }, None, *a))
            }
            Timeline::View(a, i) => Some((id, Some(i.clone()), *a)),
            Timeline::Named(name) => {
                let styles = self.styles.as_ref()?;
                let up = std::iter::successors(Some(id), |n| styles.flat.parent(self.doc(), *n));
                let offers = |n: NodeId| Some((n, styles.get(n)?.motion.as_ref()?.offer(name)?));
                let own = |n: &NodeId| styles.get(*n).and_then(|s| s.motion.as_ref());
                let near =
                    up.into_iter().find(|n| own(n).is_some_and(|m| m.offer(name).is_some() || m.is_scope(name)))?;
                let (n, offer) = offers(near).or_else(|| {
                    // Somebody inside has it, but it must be only one.
                    let mut found = None;
                    let mut all: Vec<NodeId> = styles.flat.children(self.doc(), near).collect();
                    while let Some(n) = all.pop() {
                        if own(&n).is_some_and(|m| m.is_scope(name)) {
                            continue;
                        }
                        if let Some(o) = offers(n) {
                            if found.is_some() {
                                return None;
                            }
                            found = Some(o);
                        }
                        all.extend(styles.flat.children(self.doc(), n));
                    }
                    found
                })?;
                Some(match offer {
                    Offer::Scroll(a) => (if self.is_root(n) { Document::ROOT } else { n }, None, a),
                    Offer::View(a, i) => (n, Some(i), a),
                })
            }
        }
    }

    /// Where the scroll bar of a box is, or that around an element (`is_view`)
    /// together with where the element lies.
    pub(super) fn place_on(&mut self, id: NodeId, is_view: bool, axis: Axis) -> Option<Place> {
        self.view();
        let scroller = if is_view { self.scroller_of(id) } else { id };
        let pick = |both: (f32, f32)| if axis.is_sideways() { both.0 } else { both.1 };
        let mut p = if scroller == Document::ROOT {
            let v = self.view();
            let l = &v.layout;
            let room = ((l.width - l.viewport.width).max(0.0), (l.height - l.viewport.height).max(0.0));
            let scrolled = (-crate::layout::left_of(&self.scrolls), self.scroll);
            let port = (l.viewport.width, l.viewport.height);
            Place { scrolled: pick(scrolled), room: pick(room), port: pick(port), ..Place::default() }
        } else {
            let a = self.measure(scroller).filter(|a| a.is_box)?;
            let port = (a.w - a.borders[1] - a.borders[3], a.h - a.borders[0] - a.borders[2]);
            let scrolled = self.scrolls.get(&scroller).copied().unwrap_or_default();
            Place { scrolled: pick(scrolled), room: pick(a.scroll_room()), port: pick(port), ..Place::default() }
        };
        if is_view {
            let v = self.view();
            let styles = self.styles.clone()?;
            let above: Vec<NodeId> =
                std::iter::successors(styles.flat.parent(self.doc(), id), |n| styles.flat.parent(self.doc(), *n))
                    .collect();
            let [x, y, w, h] = v.layout.plain_place(id, scroller, &above)?;
            (p.start, p.size) = (pick((x, y)), pick((w, h)));
        }
        Some(p)
    }
}
