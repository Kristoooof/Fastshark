//! `element.animate()` and everything else scripts do with animations.

use super::nodes::{arg_text, node_of, text_value, wrap};
use super::{World, world};
use crate::css::motion::{Direction, Easing, Fill, Keyframe, Timing};
use crate::css::selector::Pseudo;
use crate::css::syntax::parse_values;
use crate::dom::NodeId;
use crate::motion::Key;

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
        let [at, how, values] = parts.as_slice() else { continue };
        let how = if how.is_nullish() { None } else { easing(&text(vm, how)?) };
        let mut all = Vec::new();
        for pair in vm.array_items(values).as_chunks::<2>().0 {
            all.push((text(vm, &pair[0])?.into(), text(vm, &pair[1])?.into()));
        }
        frames.push(Keyframe { at: number(at) as f32, easing: how, values: all });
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
    let w = world(vm);
    let number = w.animator.start((id, pseudo), frames, timing);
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
    let Some((time, state)) = world(vm).animator.state(id) else { return Ok(Value::Null) };
    Ok(Value::Obj(vm.new_array(vec![Value::Num(time), text_value(state)])))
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

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("animate", 7, animate),
    ("motion", 3, control),
    ("motionState", 1, state),
    ("motions", 1, motions),
    ("easing", 1, check_easing),
];
