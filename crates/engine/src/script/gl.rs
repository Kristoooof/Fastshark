//! WebGL for scripts, see `gl.js`.

use super::canvas::picture;
use super::host::{buffer, bytes_of};
use super::nodes::{node_of, text_value};
use super::{Msg, World, hook, world};
use crate::gl::{Given, HOST, Line, Op};
use fastshark_js::code::Code;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

const NOTHING: Res = Ok(Value::Undefined);
/// Contexts of one page. More than that would only be a mistake.
const MOST: usize = 32;
/// With so many pictures on their way the page has to wait.
const ENOUGH: usize = 2;

pub(super) struct Context {
    line: Line,
    canvas: crate::dom::NodeId,
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    match vm.arg(c, i) {
        Value::Num(n) => n,
        Value::Bool(b) => f64::from(u8::from(b)),
        // Hardly anybody writes numbers like that.
        v @ Value::Str(_) => vm.display(&v).trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn op(vm: &Vm, c: Call, i: usize) -> Option<Op> {
    Op::ALL.get(number(vm, c, i) as usize).copied()
}

fn numbers(vm: &Vm, c: Call, from: usize) -> Vec<f64> {
    (from..vm.args(c).len()).map(|i| number(vm, c, i)).collect()
}

fn list(vm: &mut Vm, all: impl IntoIterator<Item = Value>) -> Value {
    Value::Obj(vm.new_array(all.into_iter().collect()))
}

/// Whether there is a card at all.
fn has_gl(_: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(HOST.get().is_some()))
}

fn names(vm: &mut Vm, _: Call) -> Res {
    let all: Vec<_> = Op::NAMES.iter().map(|n| text_value(n)).collect();
    Ok(list(vm, all))
}

fn constants(_: &mut Vm, _: Call) -> Res {
    Ok(text_value(include_str!("webgl.txt")))
}

/// `(canvas, second version, wishes, width, height)`: a number, the
/// extensions, who made the card and what it is, how many pictures can be
/// drawn at once, and how many samples a pixel has.
fn open(vm: &mut Vm, c: Call) -> Res {
    let (Some(canvas), v) = (node_of(vm, &vm.arg(c, 0)), vm.arg(c, 2)) else { return NOTHING };
    let on: Vec<bool> = vm.array_items(&v).iter().map(Value::truthy).collect();
    let [alpha, depth, stencil, antialias, preserve, premultiplied] = on[..] else { return NOTHING };
    let given = Given { alpha, depth, stencil, antialias, preserve };
    let second = vm.arg(c, 1).truthy();
    let size = (number(vm, c, 3) as u32, number(vm, c, 4) as u32);
    let w = world(vm);
    if w.contexts.len() >= MOST {
        return Ok(Value::Null);
    }
    let (n, inbox) = (w.id(), w.inbox.clone());
    let news = Box::new(move || {
        let _ = inbox.send(Msg::Gl(n));
    });
    let Some(line) = Line::open(second, given, premultiplied, size, news) else { return Ok(Value::Null) };
    let i = line.info.clone();
    w.contexts.insert(n, Context { line, canvas });
    let extensions = list(vm, i.extensions.iter().map(|e| text_value(e)));
    let card = list(vm, i.card.iter().map(|e| text_value(e)));
    let numbers = [i.colors as f64, i.samples.into()].map(Value::Num);
    Ok(list(vm, [Value::Num(n as f64), extensions, card].into_iter().chain(numbers)))
}

fn close(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0) as u64;
    world(vm).contexts.remove(&n);
    NOTHING
}

fn data(vm: &Vm, c: Call, i: usize) -> Vec<u8> {
    match vm.arg(c, i) {
        v @ Value::Str(_) => vm.display(&v).into_bytes(),
        v => bytes_of(vm, &v).unwrap_or_default(),
    }
}

/// `(context, what, bytes or text, numbers…)`
fn call(vm: &mut Vm, c: Call) -> Res {
    let (n, Some(op)) = (number(vm, c, 0) as u64, op(vm, c, 1)) else { return NOTHING };
    let data = if let Value::Null = vm.arg(c, 2) { Vec::new() } else { data(vm, c, 2) };
    // Most have only a few, which need no memory of their own.
    let count = vm.args(c).len().saturating_sub(3);
    let (mut few, many);
    let numbers = if count <= 16 {
        few = [0.0; 16];
        few.iter_mut().take(count).enumerate().for_each(|(i, v)| *v = number(vm, c, i + 3));
        &few[..count]
    } else {
        many = numbers(vm, c, 3);
        &many
    };
    if let Some(x) = world(vm).contexts.get_mut(&n) {
        x.line.call(op, numbers, &data);
    }
    NOTHING
}

/// The same for questions: numbers, text and bytes; `null` if the answer is an
/// error, and nothing if there is nobody to answer.
fn ask(vm: &mut Vm, c: Call) -> Res {
    let (n, Some(op)) = (number(vm, c, 0) as u64, op(vm, c, 1)) else { return NOTHING };
    let (data, numbers) = (data(vm, c, 2), numbers(vm, c, 3));
    let Some(x) = world(vm).contexts.get_mut(&n) else { return NOTHING };
    let answer = x.line.ask(op, &numbers, &data);
    if x.line.is_lost {
        return NOTHING;
    }
    let Some(a) = answer else { return Ok(Value::Null) };
    let numbers = list(vm, a.numbers.into_iter().map(Value::Num));
    let bytes = if a.bytes.is_empty() { Value::Null } else { buffer(vm, a.bytes) };
    Ok(list(vm, [numbers, text_value(&a.text), bytes]))
}

/// `(context, what, element or bytes, their width, height, upside down,
/// multiplied by transparency, order, where the size stands, a size of its
/// own, numbers…)`: 1 if the page may not see it, 2 if there is nothing.
fn send_picture(vm: &mut Vm, c: Call) -> Res {
    let (n, Some(op)) = (number(vm, c, 0) as u64, op(vm, c, 1)) else { return NOTHING };
    let source = vm.arg(c, 2);
    let (flip, multiply, order) = (vm.arg(c, 5).truthy(), vm.arg(c, 6).truthy(), number(vm, c, 7) as u8);
    let (at, own) = (number(vm, c, 8) as usize, vm.arg(c, 9));
    let own: Vec<f64> = vm.array_items(&own).iter().map(|v| if let Value::Num(n) = v { *n } else { 0.0 }).collect();
    let mut numbers = numbers(vm, c, 10);
    let (width, pixels): (usize, Cow<[u8]>) = if let Some(bytes) = bytes_of(vm, &source) {
        // As scripts have them: not multiplied.
        let mut bytes = bytes;
        if multiply {
            for p in bytes.as_chunks_mut::<4>().0 {
                let a = u32::from(p[3]);
                p[..3].iter_mut().for_each(|v| *v = ((u32::from(*v) * a + 127) / 255) as u8);
            }
        }
        (number(vm, c, 3) as usize, bytes.into())
    } else {
        let Some(id) = node_of(vm, &source) else { return Ok(Value::Num(2.0)) };
        let Some((b, _, foreign)) = picture(world(vm), id) else { return Ok(Value::Num(2.0)) };
        if foreign {
            return Ok(Value::Num(1.0));
        }
        let mut out = Vec::with_capacity(b.pixels.len() * 4);
        for p in &b.pixels {
            let [b, g, r, a] = p.to_le_bytes();
            let one = |v: u8| {
                if multiply || a == 255 || a == 0 { v } else { (u32::from(v) * 255 / u32::from(a)).min(255) as u8 }
            };
            out.extend([one(r), one(g), one(b), a]);
        }
        (b.width as usize, out.into())
    };
    let height = (pixels.len() / 4).checked_div(width).unwrap_or(0);
    // A size of the page's own only takes a part, from the top on the left.
    let size = |i: usize, all: usize| own.get(i).map_or(all, |v| (v.max(0.0) as usize).min(all));
    let (w, h) = (size(0, width), size(1, height));
    if w == 0 || h == 0 || own.iter().zip([w, h]).any(|(a, b)| *a != b as f64) {
        return Ok(Value::Num(2.0));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let y = if flip { h - 1 - y } else { y };
        out.extend_from_slice(&pixels[y * width * 4..][..w * 4]);
    }
    match order {
        // Only transparency, which the machine keeps as the first number.
        1 => out.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[0] = p[3]),
        2 => out.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[1] = p[3]),
        _ => {}
    }
    if let Some(place) = numbers.get_mut(at..at + 2) {
        place.copy_from_slice(&[w as f64, h as f64]);
    }
    if let Some(x) = world(vm).contexts.get_mut(&n) {
        x.line.call(op, &numbers, &out);
    }
    Ok(Value::Num(0.0))
}

impl World {
    /// Puts pictures that have come onto their canvases.
    fn take_picture(&mut self, n: u64, wait: bool) {
        let Some(x) = self.contexts.get_mut(&n) else { return };
        if let Some(b) = x.line.picture(wait)
            && let Some(c) = self.canvases.get_mut(&x.canvas)
        {
            c.set(b);
            self.shown = false;
        }
    }

    /// Whether the page draws faster than the card.
    pub(super) fn is_ahead(&self) -> bool {
        self.contexts.values().any(|x| x.line.under_way >= ENOUGH)
    }

    /// After every task: what was drawn gets on its way.
    pub(super) fn send_drawings(&mut self) {
        for x in self.contexts.values_mut() {
            x.line.show(false);
            x.line.flush();
        }
    }
}

/// `(context)`: the canvas has the current picture after this.
fn show(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0) as u64;
    let w = world(vm);
    if let Some(x) = w.contexts.get_mut(&n) {
        x.line.show(true);
    }
    w.take_picture(n, true);
    NOTHING
}

/// Something has come from the machine.
pub(super) fn arrived(vm: &mut Vm, n: u64) {
    let w = world(vm);
    w.take_picture(n, false);
    if w.contexts.get_mut(&n).is_some_and(|x| x.line.look()) {
        w.contexts.remove(&n);
        vm.enter(|vm| {
            if let Err(e) = hook(vm, "glLost", &[Value::Num(n as f64)]) {
                super::report(vm, e);
            }
        });
    }
}

fn code(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    super::host::kit(vm, "gl", include_str!("gl.js"), &CODE)
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("hasGl", 0, has_gl),
    ("glKit", 0, code),
    ("glNames", 0, names),
    ("glConstants", 0, constants),
    ("glOpen", 5, open),
    ("glClose", 1, close),
    ("gl", 3, call),
    ("glAsk", 3, ask),
    ("glPicture", 10, send_picture),
    ("glShow", 1, show),
];
