//! What `<canvas>` asks for. The prelude checks and remembers the settings;
//! the drawing itself is in [`crate::canvas`].

use super::nodes::{arg_text, node_of, text_value, wrap};
use super::{Inbox, Msg, World, hook, world};
use crate::canvas::{self, Canvas, Ink, TextBox, Tiles};
use crate::css::color::Color;
use crate::css::property::Property;
use crate::css::sheet::parse_declarations;
use crate::css::values::UnitContext;
use crate::dom::NodeId;
use crate::image::{Bitmap, ImageData};
use crate::layout::image_source;
use crate::media::encode::Planes;
use crate::page::resolve;
use crate::state::Drawing;
use crate::style::ComputedStyle;
use crate::text::PageFonts;

use fastshark_js::object::{Kind, Native, Res};
use fastshark_js::realm::Proto;
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use resvg::tiny_skia::Transform;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

const NOTHING: Res = Ok(Value::Undefined);

impl World {
    /// The size a canvas has according to its attributes.
    fn canvas_size(&self, id: NodeId) -> (u32, u32) {
        crate::layout::canvas_size(self.doc(), id)
    }

    /// Makes the canvas ready for drawing, or empties it.
    pub(super) fn new_canvas(&mut self, id: NodeId) {
        let (w, h) = self.canvas_size(id);
        let c = Canvas::new(w, h);
        Arc::make_mut(&mut self.session.state).drawings.insert(id, Drawing(c.shown.clone()));
        self.canvases.insert(id, c);
        self.touched.insert(id);
        self.changed = true;
    }

    /// Somebody set the width or the height.
    pub(super) fn canvas_resized(&mut self, id: NodeId) {
        match self.canvases.get_mut(&id).map(|c| c.size()) {
            Some(old) if old == self.canvas_size(id) => {
                self.canvases.get_mut(&id).into_iter().for_each(Canvas::reset);
                self.shown = false;
            }
            Some(_) => self.new_canvas(id),
            None => {}
        }
    }

    /// Lets the window see what was drawn.
    /// Returns whether there is anything new.
    pub(super) fn publish_canvases(&mut self) -> bool {
        for (id, p) in &mut self.places {
            let Some(c) = self.canvases.get(id) else { continue };
            // A canvas of another size is another picture.
            p.news |= c.is_changed() || !Arc::ptr_eq(&p.shown, &c.shown);
        }
        // All of them, not only the first.
        let any = self.canvases.values_mut().filter_map(|c| c.publish().then_some(())).count() > 0;
        for (id, p) in &mut self.places {
            let Some(c) = self.canvases.get(id).filter(|_| std::mem::take(&mut p.news)) else { continue };
            p.shown = c.shown.clone();
            let _ = p.to.send(Msg::Placed(p.node, p.shown.clone(), c.tainted));
        }
        any | std::mem::take(&mut self.placed)
    }

    /// Whether something was drawn that a page elsewhere has to show.
    pub(super) fn has_placed(&self) -> bool {
        let is_new =
            |id, p: &Place| self.canvases.get(id).is_some_and(|c| c.is_changed() || !Arc::ptr_eq(&p.shown, &c.shown));
        self.places.iter().any(|(id, p)| is_new(id, p))
    }
}

// ---- Canvases that another thread draws on ----

/// The element that shows what is drawn on a canvas here.
pub(super) struct Place {
    to: Inbox,
    node: NodeId,
    shown: Arc<ImageData>,
    news: bool,
}

/// Elements that have given their canvas away, by number, until somebody draws.
static GIVEN: LazyLock<Mutex<HashMap<u64, (Inbox, NodeId)>>> = LazyLock::new(Mutex::default);

/// `(element)`: a number for whoever wants to draw on it.
fn give(vm: &mut Vm, c: Call) -> Res {
    let Some(node) = node_of(vm, &vm.arg(c, 0)) else { return NOTHING };
    let (n, w) = (super::worker::next_id(), world(vm));
    // One that is drawn here for somebody else goes on to a third.
    let to = w.places.remove(&node).map_or_else(|| (w.inbox.clone(), node), |p| (p.to, p.node));
    GIVEN.lock().unwrap_or_else(PoisonError::into_inner).insert(n, to);
    Ok(Value::Num(n as f64))
}

/// `(canvas, number)`: what is drawn on it is shown there.
fn place(vm: &mut Vm, c: Call) -> Res {
    let (id, n) = (node_of(vm, &vm.arg(c, 0)), number(vm, c, 1) as u64);
    let given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner).remove(&n);
    if let (Some(id), Some((to, node))) = (id, given) {
        let shown = Arc::new(ImageData::live(0, 0));
        world(vm).places.insert(id, Place { to, node, shown, news: false });
    }
    NOTHING
}

/// Another thread has drawn on the canvas of this element.
pub(super) fn arrived(vm: &mut Vm, id: NodeId, shown: Arc<ImageData>, tainted: bool) {
    if world(vm).canvas_size(id) != (shown.width, shown.height) {
        vm.enter(|vm| {
            let args = [wrap(vm, id), Value::Num(shown.width.into()), Value::Num(shown.height.into())];
            if let Err(e) = hook(vm, "canvasSized", &args) {
                super::report(vm, e);
            }
        });
    }
    let w = world(vm);
    let old = w.session.state.drawings.get(&id);
    if old.is_none_or(|d| !Arc::ptr_eq(&d.0, &shown)) {
        Arc::make_mut(&mut w.session.state).drawings.insert(id, Drawing(shown.clone()));
        w.touched.insert(id);
        w.changed = true;
    }
    w.canvases.insert(id, Canvas::placed(shown, tainted));
    (w.placed, w.shown) = (true, false);
}

/// The canvas of a call, whose first argument is its element.
fn canvas_of(vm: &mut Vm, c: Call) -> Res<(NodeId, &mut Canvas)> {
    match node_of(vm, &vm.arg(c, 0)).filter(|id| world(vm).canvases.contains_key(id)) {
        Some(id) => Ok((id, world(vm).canvases.entry(id).or_insert_with(|| Canvas::new(0, 0)))),
        None => Err(vm.type_error("Illegal invocation")),
    }
}

/// Like [`canvas_of`], for drawing on it.
fn drawn(vm: &mut Vm, c: Call) -> Res<&mut Canvas> {
    canvas_of(vm, c)?;
    world(vm).shown = false;
    canvas_of(vm, c).map(|c| c.1)
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    match vm.arg(c, i) {
        Value::Num(n) => n,
        Value::Bool(b) => f64::from(u8::from(b)),
        _ => 0.0,
    }
}

fn list(vm: &Vm, v: &Value) -> Vec<f64> {
    vm.array_items(v).iter().map(|v| if let Value::Num(n) = v { *n } else { 0.0 }).collect()
}

fn floats<const N: usize>(all: &[f64]) -> [f32; N] {
    std::array::from_fn(|i| all.get(i).copied().unwrap_or(0.0) as f32)
}

fn matrix(all: &[f64]) -> Transform {
    let [a, b, c, d, e, f] = floats(all);
    Transform::from_row(a, b, c, d, e, f)
}

fn start(vm: &mut Vm, c: Call) -> Res {
    if let Some(id) = node_of(vm, &vm.arg(c, 0)) {
        world(vm).new_canvas(id);
    }
    NOTHING
}

/// `(canvas, command, numbers…)`
fn paint(vm: &mut Vm, c: Call) -> Res {
    let op = number(vm, c, 1) as u32;
    let mut args = [0.0; 12];
    let n = c.argc.saturating_sub(2).min(args.len());
    for (i, a) in args[..n].iter_mut().enumerate() {
        *a = number(vm, c, i + 2);
        if !a.is_finite() {
            return NOTHING;
        }
    }
    let canvas = if (22..=34).contains(&op) { drawn(vm, c)? } else { canvas_of(vm, c)?.1 };
    canvas.run(op, &args[..n]);
    NOTHING
}

fn set_dash(vm: &mut Vm, c: Call) -> Res {
    let all = list(vm, &vm.arg(c, 1));
    canvas_of(vm, c)?.1.run(47, &all);
    NOTHING
}

fn draw_path(vm: &mut Vm, c: Call) -> Res {
    let (op, steps, rule) = (number(vm, c, 1) as u32, list(vm, &vm.arg(c, 2)), number(vm, c, 3) != 0.0);
    drawn(vm, c)?.draw_path(op, &steps, rule);
    NOTHING
}

fn hit(vm: &mut Vm, c: Call) -> Res {
    let steps = vm.arg(c, 1).as_obj().map(|_| list(vm, &vm.arg(c, 1)));
    let [x, y, rule, line] = std::array::from_fn(|i| number(vm, c, i + 2));
    let hit = canvas_of(vm, c)?.1.contains(steps.as_deref(), x as f32, y as f32, rule != 0.0, line != 0.0);
    Ok(Value::Bool(hit))
}

fn svg_path(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    let all = canvas::svg_path(&text).into_iter().map(Value::Num).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

// ---- Colours and other ink ----

fn parse_color(text: &str) -> Option<Color> {
    match parse_declarations(&format!("color:{text}")).as_slice() {
        [d] if !d.important => match d.property {
            Property::Color(c) => Some(c.unwrap_or(Color::BLACK)),
            _ => None,
        },
        _ => None,
    }
}

fn written(c: Color) -> String {
    let v = c.0;
    let (a, r, g, b) = (v >> 24, v >> 16 & 255, v >> 8 & 255, v & 255);
    if a == 255 {
        return format!("#{r:02x}{g:02x}{b:02x}");
    }
    // As many digits as are needed to tell it from its neighbours.
    let short = (a as f32 / 255.0 * 100.0).round() / 100.0;
    let alpha = if (short * 255.0).round() as u32 == a { short } else { (a as f32 / 0.255).round() / 1000.0 };
    format!("rgba({r}, {g}, {b}, {alpha})")
}

/// The normal way to write a colour, or `null`.
fn color(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    Ok(parse_color(&text).map_or(Value::Null, |c| text_value(&written(c))))
}

fn color_ink(vm: &mut Vm, c: Call) -> Res {
    let (which, text) = (number(vm, c, 1), arg_text(vm, c, 2)?);
    let Some(color) = parse_color(&text) else { return Ok(Value::Null) };
    let canvas = canvas_of(vm, c)?.1;
    match which as u32 {
        0 => canvas.set_ink(false, Ink::Color(color)),
        1 => canvas.set_ink(true, Ink::Color(color)),
        _ => canvas.set_shadow(color),
    }
    Ok(text_value(&written(color)))
}

/// `(canvas, for lines, kind, numbers, positions, colours)`
fn gradient_ink(vm: &mut Vm, c: Call) -> Res {
    let (lines, kind, at) = (number(vm, c, 1) != 0.0, number(vm, c, 2), list(vm, &vm.arg(c, 3)));
    let (stops, colors) = (list(vm, &vm.arg(c, 4)), vm.array_items(&vm.arg(c, 5)));
    let mut all = Vec::new();
    for (at, c) in stops.iter().zip(&colors) {
        let text = vm.to_str(c)?.to_text();
        all.push((*at as f32, parse_color(&text).unwrap_or(Color::BLACK)));
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let ink = match kind as u32 {
        0 => Ink::Linear(floats(&at), all),
        1 => Ink::Radial(floats(&at), all),
        _ => Ink::Conic(floats(&at), all),
    };
    canvas_of(vm, c)?.1.set_ink(lines, ink);
    NOTHING
}

/// `(canvas, for lines, source canvas, repeat x, repeat y, matrix)`
fn pattern_ink(vm: &mut Vm, c: Call) -> Res {
    let lines = number(vm, c, 1) != 0.0;
    let source = node_of(vm, &vm.arg(c, 2));
    let repeat = (number(vm, c, 3) != 0.0, number(vm, c, 4) != 0.0);
    let place = matrix(&list(vm, &vm.arg(c, 5)));
    let w = world(vm);
    let source = source.and_then(|s| w.canvases.get(&s));
    let tainted = source.is_some_and(|s| s.tainted);
    let ink = match source.and_then(Canvas::picture) {
        Some(picture) => Ink::Tiles(Tiles { picture: picture.clone(), repeat, ends: repeat != (true, true), place }),
        None => Ink::Color(Color::TRANSPARENT),
    };
    let canvas = canvas_of(vm, c)?.1;
    canvas.tainted |= tainted;
    canvas.set_ink(lines, ink);
    NOTHING
}

// ---- Pictures ----

/// `(canvas, source, left, top, width, height, to left, top, width, height)`.
fn draw_image(vm: &mut Vm, c: Call) -> Res {
    let source = node_of(vm, &vm.arg(c, 1));
    let at: [f64; 8] = std::array::from_fn(|i| number(vm, c, i + 2));
    if at.iter().any(|v| !v.is_finite()) {
        return NOTHING;
    }
    let Some((picture, natural, foreign)) = source.and_then(|s| picture(world(vm), s)) else { return NOTHING };
    let canvas = drawn(vm, c)?;
    canvas.tainted |= foreign;
    canvas.draw_image(&picture, natural, [at[0], at[1], at[2], at[3]], [at[4], at[5], at[6], at[7]]);
    NOTHING
}

/// The pixels of an `<img>` or `<canvas>`, its size, and whether another site
/// has made it.
pub(super) fn picture(w: &mut World, id: NodeId) -> Option<(Arc<Bitmap>, (f64, f64), bool)> {
    if let Some(c) = w.canvases.get(&id) {
        let b = c.picture()?.clone();
        let size = (b.width.into(), b.height.into());
        return Some((b, size, c.tainted));
    }
    if w.doc().tag(id) == Some("video") {
        return w.film_picture(id);
    }
    let src = image_source(w.doc(), id, w.viewport)?.to_string();
    let image = w.page.image(&src)?;
    let foreign = resolve(&w.base(), &w.url, &src)
        .is_none_or(|u| !matches!(u.scheme(), "data" | "blob") && u.origin() != w.url.origin())
        && !w.page.is_open(&src);
    let bitmap = w.engine.images.get_now(&image, image.width, image.height)?;
    Some((bitmap, (image.width.into(), image.height.into()), foreign))
}

/// `(canvas, left, top, width, height)`, or `null` if they are secret.
fn pixels(vm: &mut Vm, c: Call) -> Res {
    let [x, y, w, h] = std::array::from_fn(|i| number(vm, c, i + 1));
    let canvas = canvas_of(vm, c)?.1;
    if canvas.tainted {
        return Ok(Value::Null);
    }
    if w * h * 4.0 > f64::from(1 << 30) {
        return Err(vm.range_error("Out of memory at ImageData creation"));
    }
    let bytes = canvas.read(x as i64, y as i64, w as u32, h as u32);
    Ok(Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(bytes.into()))))
}

/// `(canvas, bytes, width of a row, left, top, part)`
fn put_pixels(vm: &mut Vm, c: Call) -> Res {
    let bytes = super::host::bytes_of(vm, &vm.arg(c, 1)).unwrap_or_default();
    let [width, x, y] = std::array::from_fn(|i| number(vm, c, i + 2));
    let part = list(vm, &vm.arg(c, 5));
    let far = f64::from(1 << 24);
    let part = std::array::from_fn(|i| part.get(i).map_or(0.0, |v| v.clamp(-far, far)) as i64);
    let (x, y) = (x.clamp(-far, far) as i64, y.clamp(-far, far) as i64);
    drawn(vm, c)?.write(&bytes, width as u32, x, y, part);
    NOTHING
}

/// `(canvas, watcher)`: its picture as planes, with width and height, or
/// nothing if the same watcher has seen it already. `false` if it is secret.
/// Without a canvas the watcher is gone.
fn take(vm: &mut Vm, c: Call) -> Res {
    let key = number(vm, c, 1) as u64;
    let id = node_of(vm, &vm.arg(c, 0));
    let w = world(vm);
    let Some(canvas) = id.and_then(|id| w.canvases.get(&id)) else {
        w.watched_canvases.remove(&key);
        return Ok(Value::Null);
    };
    if canvas.tainted {
        return Ok(Value::Bool(false));
    }
    let Some(b) = canvas.picture().cloned() else { return Ok(Value::Null) };
    // As long as it is held here, whoever draws on it has to make a copy.
    if w.watched_canvases.get(&key).is_some_and(|old| Arc::ptr_eq(old, &b)) {
        return Ok(Value::Null);
    }
    w.watched_canvases.insert(key, b.clone());
    let Some(p) = Planes::from_pixels(&b.pixels, b.width as usize, b.height as usize) else { return Ok(Value::Null) };
    let planes = super::host::buffer(vm, p.data);
    let size = [b.width, b.height].map(|n| Value::Num(n.into()));
    Ok(Value::Obj(vm.new_array([planes].into_iter().chain(size).collect())))
}

/// `(canvas, type, quality)`: the file and its type, or `null` if secret.
fn export(vm: &mut Vm, c: Call) -> Res {
    let id = node_of(vm, &vm.arg(c, 0));
    let (kind, quality) = (arg_text(vm, c, 1)?, vm.arg(c, 2));
    let w = world(vm);
    let Some(id) = id else { return NOTHING };
    let (width, height) = w.canvas_size(id);
    let canvas = w.canvases.get(&id);
    if canvas.is_some_and(|c| c.tainted) {
        return Ok(Value::Null);
    }
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 64 << 20 {
        return NOTHING;
    }
    let bytes = match canvas {
        Some(c) => c.read(0, 0, width, height),
        None => vec![0; width as usize * height as usize * 4],
    };
    let quality = if let Value::Num(q) = quality { q } else { 0.92 };
    let Some((kind, bytes)) = crate::image::encode(width, height, bytes, &kind, quality) else { return NOTHING };
    let bytes = Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(bytes.into())));
    Ok(Value::Obj(vm.new_array(vec![text_value(kind), bytes])))
}

// ---- Text ----

/// `(canvas, font, letter spacing)`: the size, or `null` if it is no font.
fn set_font(vm: &mut Vm, c: Call) -> Res {
    let (text, spacing) = (arg_text(vm, c, 1)?, number(vm, c, 2) as f32);
    let all = parse_declarations(&format!("font:{text}"));
    if !all.iter().any(|d| matches!(d.property, Property::FontFamily(_))) || all.iter().any(|d| d.important) {
        return Ok(Value::Null);
    }
    let (id, _) = canvas_of(vm, c)?;
    let w = world(vm);
    let parent = match w.styles.as_ref().and_then(|s| s.get(id)) {
        Some(s) => s.clone(),
        None => {
            let mut s = ComputedStyle::clone(ComputedStyle::initial());
            s.font_size = 10.0;
            Arc::new(s)
        }
    };
    let mut s = ComputedStyle::clone(ComputedStyle::initial());
    let u = UnitContext::new(parent.font_size, 16.0, w.viewport.width, w.viewport.height);
    all.iter().for_each(|d| d.property.apply(&mut s, &parent, &u));
    s.letter_spacing = spacing;
    let size = s.font_size;
    canvas_of(vm, c)?.1.set_font(Arc::new(s));
    Ok(Value::Num(size.into()))
}

/// `(canvas, text, x, y, widest, share before x, baseline, as lines)`
fn draw_text(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 1)?;
    let max = if let Value::Num(m) = vm.arg(c, 4) { Some(m) } else { None };
    let [x, y] = std::array::from_fn(|i| number(vm, c, i + 2));
    let how = (number(vm, c, 5) as f32, number(vm, c, 6) as u32, number(vm, c, 7) != 0.0);
    drawn(vm, c)?;
    with_fonts(vm, c, |canvas, fonts| canvas.text(fonts, &text, (x, y), max, how))?;
    NOTHING
}

fn with_fonts<R>(vm: &mut Vm, c: Call, f: impl FnOnce(&mut Canvas, &PageFonts) -> R) -> Res<R> {
    let w = world(vm);
    let set = w.page.fonts();
    let engine = w.engine.clone();
    let canvas = canvas_of(vm, c)?.1;
    Ok(f(canvas, &PageFonts { context: &engine.fonts, set: set.as_ref() }))
}

fn measure(vm: &mut Vm, c: Call) -> Res {
    let (text, baseline) = (arg_text(vm, c, 1)?, number(vm, c, 2) as u32);
    let TextBox { width, ink, ascent, descent } = with_fonts(vm, c, |c, f| c.measure(f, &text, baseline))?;
    let all = [width, ink[0], ink[1], ink[2], ink[3], ascent, descent].map(|v| Value::Num(v.into()));
    Ok(Value::Obj(vm.new_array(all.to_vec())))
}

/// The transformation as `[a, b, c, d, e, f]`.
fn get_matrix(vm: &mut Vm, c: Call) -> Res {
    let t = canvas_of(vm, c)?.1.transform();
    // Shortest digits, so that 0.1 stays 0.1.
    let n = |v: f32| Value::Num(v.to_string().parse().unwrap_or(v.into()));
    let all = [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(n);
    Ok(Value::Obj(vm.new_array(all.to_vec())))
}

/// What a list of CSS transformations does, or `null`.
fn matrix_of(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    let all = parse_declarations(&format!("transform:{text}"));
    let [d] = all.as_slice() else { return Ok(Value::Null) };
    let initial = ComputedStyle::initial();
    let mut s = ComputedStyle::clone(initial);
    d.property.apply(&mut s, initial, &UnitContext::new(16.0, 16.0, 0.0, 0.0));
    let m = s.transform.as_ref().map_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0], |t| t.numbers(0.0, 0.0));
    let all = m.iter().map(|v| Value::Num(v.to_string().parse().unwrap_or((*v).into()))).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("canvasTake", 2, take),
    ("canvas", 1, start),
    ("canvasGive", 1, give),
    ("canvasPlace", 2, place),
    ("paint", 2, paint),
    ("dash", 2, set_dash),
    ("drawPath", 4, draw_path),
    ("hitPath", 6, hit),
    ("svgPath", 1, svg_path),
    ("color", 1, color),
    ("ink", 3, color_ink),
    ("gradientInk", 6, gradient_ink),
    ("patternInk", 6, pattern_ink),
    ("drawImage", 10, draw_image),
    ("pixels", 5, pixels),
    ("putPixels", 6, put_pixels),
    ("export", 3, export),
    ("font", 3, set_font),
    ("text", 8, draw_text),
    ("measureText", 3, measure),
    ("matrix", 1, get_matrix),
    ("matrixOf", 1, matrix_of),
];
