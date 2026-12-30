//! What scripts draw on a `<canvas>`.
//!
//! Everything (shapes, lines, letters and pictures) becomes a path in pixels of
//! the canvas that is filled with some ink. The pixels are the ones the window
//! uses, 0xAARRGGBB, so nothing has to be converted to show them. The
//! rasterizer expects red where these have blue; it gets its colours swapped.

use crate::css::color::Color;
use crate::effects;
use crate::image::{Bitmap, ImageData};
use crate::style::ComputedStyle;
use crate::text::{PageFonts, TextBackend};

use resvg::tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path,
    PathBuilder, Pattern, PixmapMut, PixmapPaint, PixmapRef, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke,
    StrokeDash, SweepGradient, Transform,
};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

/// Larger ones stay empty, as in other browsers.
const MAX_SIDE: u32 = 16_384;
const MAX_AREA: u64 = 64 << 20;
/// `save` without `restore` must not go on for ever.
const MAX_SAVED: usize = 4096;
const MAX_PATH: usize = 4 << 20;

/// The steps of a path as the prelude numbers them.
pub mod op {
    pub const CLOSE: u32 = 1;
    pub const MOVE: u32 = 2;
    pub const LINE: u32 = 3;
    pub const QUAD: u32 = 4;
    pub const CUBIC: u32 = 5;
    pub const ARC: u32 = 6;
    pub const ARC_TO: u32 = 7;
    pub const ELLIPSE: u32 = 8;
    pub const RECT: u32 = 9;
    pub const ROUND_RECT: u32 = 10;
}

/// Number of arguments of a step.
pub fn arity(op: u32) -> usize {
    match op {
        op::MOVE | op::LINE => 2,
        op::QUAD | op::RECT => 4,
        op::CUBIC | op::ARC => 6,
        op::ARC_TO => 5,
        op::ELLIPSE => 8,
        op::ROUND_RECT => 12,
        _ => 0,
    }
}

/// Collects a path in pixels, whatever the transformation is at each step.
#[derive(Clone, Default)]
pub struct Shape(PathBuilder);

impl Shape {
    /// The end of the path so far.
    fn at(&self, t: Transform) -> Option<(f64, f64)> {
        let mut p = self.0.last_point()?;
        t.invert()?.map_point(&mut p);
        Some((p.x.into(), p.y.into()))
    }

    /// Adds one step with coordinates that `t` turns into pixels.
    pub fn add(&mut self, op: u32, a: &[f64], t: Transform) {
        if a.len() < arity(op) || a.iter().any(|v| !v.is_finite()) || self.0.len() > MAX_PATH {
            return;
        }
        let p = |x: f64, y: f64| {
            // Far outside there is nothing to see, but numbers may overflow.
            let mut p = Point::from_xy(x.clamp(-1e9, 1e9) as f32, y.clamp(-1e9, 1e9) as f32);
            t.map_point(&mut p);
            Point::from_xy(p.x.clamp(-1e9, 1e9), p.y.clamp(-1e9, 1e9))
        };
        let b = &mut self.0;
        let is_new = b.is_empty();
        match op {
            op::CLOSE if !is_new => b.close(),
            op::MOVE => {
                let p = p(a[0], a[1]);
                b.move_to(p.x, p.y);
            }
            op::LINE => {
                let p = p(a[0], a[1]);
                if is_new { b.move_to(p.x, p.y) } else { b.line_to(p.x, p.y) }
            }
            op::QUAD => {
                let (c, p) = (p(a[0], a[1]), p(a[2], a[3]));
                if is_new {
                    b.move_to(c.x, c.y);
                }
                b.quad_to(c.x, c.y, p.x, p.y);
            }
            op::CUBIC => {
                let (c, d, p) = (p(a[0], a[1]), p(a[2], a[3]), p(a[4], a[5]));
                if is_new {
                    b.move_to(c.x, c.y);
                }
                b.cubic_to(c.x, c.y, d.x, d.y, p.x, p.y);
            }
            op::ARC if a[2] >= 0.0 => self.ellipse([a[0], a[1], a[2], a[2], 0.0, a[3], a[4]], a[5] != 0.0, t),
            op::ELLIPSE if a[2] >= 0.0 && a[3] >= 0.0 => {
                self.ellipse([a[0], a[1], a[2], a[3], a[4], a[5], a[6]], a[7] != 0.0, t);
            }
            op::ARC_TO => self.arc_to(a, t),
            op::RECT => {
                let [x, y, w, h] = [a[0], a[1], a[2], a[3]];
                for (i, (x, y)) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].into_iter().enumerate() {
                    let p = p(x, y);
                    if i == 0 { b.move_to(p.x, p.y) } else { b.line_to(p.x, p.y) }
                }
                b.close();
                let p = p(x, y);
                b.move_to(p.x, p.y);
            }
            op::ROUND_RECT => self.round_rect(a, t),
            _ => {}
        }
    }

    fn ellipse(&mut self, [x, y, rx, ry, turn, from, to]: [f64; 7], backwards: bool, t: Transform) {
        let mut sweep = to - from;
        if backwards {
            sweep = -sweep;
        }
        sweep = if sweep >= TAU { TAU } else { sweep.rem_euclid(TAU) };
        if backwards {
            sweep = -sweep;
        }
        let (sin, cos) = turn.sin_cos();
        let at = |px: f64, py: f64| (x + px * rx * cos - py * ry * sin, y + px * rx * sin + py * ry * cos);
        let (s, c) = from.sin_cos();
        let start = at(c, s);
        self.add(op::LINE, &[start.0, start.1], t);
        let n = (sweep.abs() / FRAC_PI_2).ceil().max(1.0);
        let step = sweep / n;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        for i in 0..n as u32 {
            let (s0, c0) = (from + step * f64::from(i)).sin_cos();
            let (s1, c1) = (from + step * f64::from(i + 1)).sin_cos();
            let (a, b, e) = (at(c0 - k * s0, s0 + k * c0), at(c1 + k * s1, s1 - k * c1), at(c1, s1));
            self.add(op::CUBIC, &[a.0, a.1, b.0, b.1, e.0, e.1], t);
        }
    }

    fn arc_to(&mut self, a: &[f64], t: Transform) {
        let (x1, y1, x2, y2, r) = (a[0], a[1], a[2], a[3], a[4]);
        let Some((x0, y0)) = self.at(t) else { return self.add(op::MOVE, &[x1, y1], t) };
        let (ax, ay, bx, by) = (x0 - x1, y0 - y1, x2 - x1, y2 - y1);
        let (la, lb) = (ax.hypot(ay), bx.hypot(by));
        let cross = ax * by - ay * bx;
        if r <= 0.0 || la < 1e-6 || lb < 1e-6 || cross.abs() < 1e-6 * la * lb {
            return self.add(op::LINE, &[x1, y1], t);
        }
        let cos = (ax * bx + ay * by) / (la * lb);
        let d = r * ((1.0 + cos) / (1.0 - cos)).sqrt();
        let (sx, sy) = (x1 + ax / la * d, y1 + ay / la * d);
        let (ex, ey) = (x1 + bx / lb * d, y1 + by / lb * d);
        // The centre is beside the first line, on the side of the second.
        let side = if cross > 0.0 { 1.0 } else { -1.0 };
        let (cx, cy) = (sx - ay / la * r * side, sy + ax / la * r * side);
        let (from, to) = ((sy - cy).atan2(sx - cx), (ey - cy).atan2(ex - cx));
        self.ellipse([cx, cy, r, r, 0.0, from, to], cross > 0.0, t);
    }

    /// Corners are given clockwise from the top left, each with two radii.
    fn round_rect(&mut self, a: &[f64], t: Transform) {
        let (x, y, w, h) = (a[0], a[1], a[2], a[3]);
        let mut r: [f64; 8] = std::array::from_fn(|i| a[4 + i].max(0.0));
        let sums = [(r[0] + r[2], w), (r[3] + r[5], h), (r[4] + r[6], w), (r[7] + r[1], h)];
        let k = sums.iter().filter(|(s, _)| *s > 0.0).map(|(s, l)| l.abs() / s).fold(1.0, f64::min);
        r.iter_mut().for_each(|r| *r *= k);
        // Negative sizes go the other way round.
        let (sx, sy) = (if w < 0.0 { -1.0 } else { 1.0 }, if h < 0.0 { -1.0 } else { 1.0 });
        r.iter_mut().enumerate().for_each(|(i, r)| *r *= if i % 2 == 0 { sx } else { sy });
        const K: f64 = 0.447_715_250_169_207;
        let (x1, y1) = (x + w, y + h);
        self.add(op::MOVE, &[x + r[0], y], t);
        self.add(op::LINE, &[x1 - r[2], y], t);
        self.add(op::CUBIC, &[x1 - r[2] * K, y, x1, y + r[3] * K, x1, y + r[3]], t);
        self.add(op::LINE, &[x1, y1 - r[5]], t);
        self.add(op::CUBIC, &[x1, y1 - r[5] * K, x1 - r[4] * K, y1, x1 - r[4], y1], t);
        self.add(op::LINE, &[x + r[6], y1], t);
        self.add(op::CUBIC, &[x + r[6] * K, y1, x, y1 - r[7] * K, x, y1 - r[7]], t);
        self.add(op::LINE, &[x, y + r[1]], t);
        self.add(op::CUBIC, &[x, y + r[1] * K, x + r[0] * K, y, x + r[0], y], t);
        self.add(op::CLOSE, &[], t);
        self.add(op::MOVE, &[x, y], t);
    }

    pub fn finish(&self) -> Option<Path> {
        self.0.clone().finish()
    }
}

/// The steps of an SVG path as `[number, arguments…]` one after the other.
/// How many numbers belong to a step.
pub fn arguments(op: u32) -> usize {
    match op {
        op::MOVE | op::LINE => 2,
        op::QUAD => 4,
        op::CUBIC => 6,
        _ => 0,
    }
}

pub fn svg_path(text: &str) -> Vec<f64> {
    use svgtypes::SimplePathSegment as S;
    let mut out = Vec::new();
    // Everything before a mistake is drawn.
    for s in svgtypes::SimplifyingPathParser::from(text).map_while(Result::ok) {
        let (op, args): (u32, &[f64]) = match &s {
            S::MoveTo { x, y } => (op::MOVE, &[*x, *y]),
            S::LineTo { x, y } => (op::LINE, &[*x, *y]),
            S::CurveTo { x1, y1, x2, y2, x, y } => (op::CUBIC, &[*x1, *y1, *x2, *y2, *x, *y]),
            S::Quadratic { x1, y1, x, y } => (op::QUAD, &[*x1, *y1, *x, *y]),
            S::ClosePath => (op::CLOSE, &[]),
        };
        out.push(f64::from(op));
        out.extend(args);
    }
    out
}

/// What shapes are filled with.
#[derive(Clone, Debug)]
pub enum Ink {
    Color(Color),
    /// Two points, and colours along the way.
    Linear([f32; 4], Vec<(f32, Color)>),
    /// Two circles.
    Radial([f32; 6], Vec<(f32, Color)>),
    /// Start angle and centre.
    Conic([f32; 3], Vec<(f32, Color)>),
    Tiles(Tiles),
}

#[derive(Clone, Debug)]
pub struct Tiles {
    pub picture: Arc<Bitmap>,
    /// Whether it goes on in each direction.
    pub repeat: (bool, bool),
    /// Whether nothing is drawn beside the tiles, instead of their edge.
    pub ends: bool,
    pub place: Transform,
}

/// The pixels as the rasterizer wants them.
fn pixels(b: &Bitmap) -> Option<PixmapRef<'_>> {
    PixmapRef::from_bytes(bytemuck::cast_slice(&b.pixels), b.width, b.height)
}

fn pixels_mut(b: &mut Bitmap) -> Option<PixmapMut<'_>> {
    PixmapMut::from_bytes(bytemuck::cast_slice_mut(&mut b.pixels), b.width, b.height)
}

fn swapped(c: Color) -> resvg::tiny_skia::Color {
    let v = c.0;
    resvg::tiny_skia::Color::from_rgba8(v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8)
}

impl Ink {
    /// `None` draws nothing.
    fn shader(&self, alpha: f32, t: Transform, smooth: bool) -> Option<Shader<'_>> {
        let stops = |s: &[(f32, Color)]| -> Vec<GradientStop> {
            s.iter().map(|(at, c)| GradientStop::new(*at, swapped(c.with_opacity(alpha)))).collect()
        };
        let p = Point::from_xy;
        match self {
            Ink::Color(c) => Some(Shader::SolidColor(swapped(c.with_opacity(alpha)))),
            Ink::Linear([x0, y0, x1, y1], s) => {
                if (x0, y0) == (x1, y1) {
                    return None;
                }
                LinearGradient::new(p(*x0, *y0), p(*x1, *y1), stops(s), SpreadMode::Pad, t)
            }
            Ink::Radial([x0, y0, r0, x1, y1, r1], s) => {
                if (x0, y0, r0) == (x1, y1, r1) {
                    return None;
                }
                RadialGradient::new(p(*x0, *y0), *r0, p(*x1, *y1), *r1, stops(s), SpreadMode::Pad, t)
            }
            Ink::Conic([angle, x, y], s) => {
                let t = t.pre_concat(Transform::from_rotate_at(angle.to_degrees(), *x, *y));
                SweepGradient::new(p(*x, *y), 0.0, 360.0, stops(s), SpreadMode::Pad, t)
            }
            Ink::Tiles(k) => {
                let quality = if smooth { FilterQuality::Bilinear } else { FilterQuality::Nearest };
                let mode = if k.repeat.0 || k.repeat.1 { SpreadMode::Repeat } else { SpreadMode::Pad };
                Some(Pattern::new(pixels(&k.picture)?, mode, quality, alpha, t.pre_concat(k.place)))
            }
        }
    }
}

#[derive(Clone)]
struct Look {
    t: Transform,
    fill: Ink,
    line: Ink,
    alpha: f32,
    blend: BlendMode,
    stroke: Stroke,
    dash: Vec<f32>,
    dash_offset: f32,
    smooth: bool,
    shadow: Color,
    blur: f32,
    offset: (f32, f32),
    clip: Option<Arc<Mask>>,
    font: Arc<ComputedStyle>,
}

impl Default for Look {
    fn default() -> Look {
        let mut font = ComputedStyle::clone(ComputedStyle::initial());
        (font.font_size, font.font_family) = (10.0, "sans-serif".into());
        Look {
            t: Transform::identity(),
            fill: Ink::Color(Color::BLACK),
            line: Ink::Color(Color::BLACK),
            alpha: 1.0,
            blend: BlendMode::SourceOver,
            stroke: Stroke { miter_limit: 10.0, ..Default::default() },
            dash: Vec::new(),
            dash_offset: 0.0,
            smooth: true,
            shadow: Color(0),
            blur: 0.0,
            offset: (0.0, 0.0),
            clip: None,
            font: Arc::new(font),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextBox {
    pub width: f32,
    /// Around the ink: left, top, right, bottom, relative to the start of the
    /// text on its baseline.
    pub ink: [f32; 4],
    pub ascent: f32,
    pub descent: f32,
}

pub struct Canvas {
    /// What the page shows. Gets new pixels with [`Canvas::publish`].
    pub shown: Arc<ImageData>,
    bitmap: Arc<Bitmap>,
    size: (u32, u32),
    changed: bool,
    /// Has pixels of other sites, which scripts must not read.
    pub tainted: bool,
    look: Look,
    saved: Vec<Look>,
    path: Shape,
}

fn empty() -> Arc<Bitmap> {
    Arc::new(Bitmap { width: 0, height: 0, pixels: Vec::new(), opaque: false })
}

fn blank(width: u32, height: u32) -> Bitmap {
    Bitmap { width, height, pixels: vec![0; width as usize * height as usize], opaque: false }
}

/// Whether pixels outside of the shape change as well.
fn reaches_outside(m: BlendMode) -> bool {
    use BlendMode as B;
    matches!(m, B::Source | B::SourceIn | B::SourceOut | B::DestinationIn | B::DestinationAtop)
}

/// The rasterizer gives up on some very strange paths. Only that one drawing
/// may be lost.
fn careful<T: Default>(f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_default()
}

fn swap_channels(b: &mut Bitmap) {
    b.pixels.iter_mut().for_each(|p| *p = *p & 0xFF00_FF00 | (*p & 255) << 16 | *p >> 16 & 255);
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Canvas {
        Canvas {
            shown: Arc::new(ImageData::live(width, height)),
            bitmap: empty(),
            size: (width, height),
            changed: false,
            tainted: false,
            look: Look::default(),
            saved: Vec::new(),
            path: Shape::default(),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Whether there may be pixels in it.
    fn is_usable(&self) -> bool {
        let (w, h) = self.size;
        w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_AREA
    }

    /// The pixels for drawing on. They only exist from the first use on, and
    /// are copied if the window still has them.
    fn target(&mut self) -> Option<&mut Bitmap> {
        if !self.is_usable() {
            return None;
        }
        if self.bitmap.width == 0 {
            self.bitmap = Arc::new(blank(self.size.0, self.size.1));
        }
        self.changed = true;
        Some(Arc::make_mut(&mut self.bitmap))
    }

    /// Somebody else has drawn all of it.
    pub fn set(&mut self, b: Arc<Bitmap>) {
        if (b.width, b.height) == self.size {
            self.bitmap = b;
            self.changed = true;
        }
    }

    /// The current pixels, if anything was drawn.
    pub fn picture(&self) -> Option<&Arc<Bitmap>> {
        (self.bitmap.width > 0).then_some(&self.bitmap)
    }

    /// One that somebody else draws on. Here it can only be looked at.
    pub fn placed(shown: Arc<ImageData>, tainted: bool) -> Canvas {
        let mut c = Canvas::new(shown.width, shown.height);
        (c.bitmap, c.shown, c.tainted) = (shown.current().unwrap_or_else(empty), shown, tainted);
        c
    }

    /// Lets the window have what was drawn since the last time.
    pub fn publish(&mut self) -> bool {
        if !std::mem::take(&mut self.changed) {
            return false;
        }
        self.shown.show(self.bitmap.clone());
        true
    }

    pub fn is_changed(&self) -> bool {
        self.changed
    }

    /// Back to the start: empty and with default settings.
    pub fn reset(&mut self) {
        (self.look, self.saved, self.path) = (Look::default(), Vec::new(), Shape::default());
        self.tainted = false;
        if self.bitmap.width > 0 {
            self.bitmap = empty();
            self.changed = true;
        }
    }

    pub fn transform(&self) -> Transform {
        self.look.t
    }

    /// One of the commands that only have numbers. The prelude has checked
    /// that those are finite.
    pub fn run(&mut self, op: u32, a: &[f64]) {
        careful(|| self.run_now(op, a));
    }

    fn run_now(&mut self, op: u32, a: &[f64]) {
        let v = |i: usize| a.get(i).copied().unwrap_or(0.0) as f32;
        let l = &mut self.look;
        match op {
            0 => self.path = Shape::default(),
            1..=10 => self.path.add(op, a, l.t),
            20 if self.saved.len() < MAX_SAVED => self.saved.push(l.clone()),
            21 => {
                if let Some(s) = self.saved.pop() {
                    self.look = s;
                }
            }
            22 => self.reset(),
            23 => l.t = Transform::from_row(v(0), v(1), v(2), v(3), v(4), v(5)),
            24 => l.t = l.t.pre_concat(Transform::from_row(v(0), v(1), v(2), v(3), v(4), v(5))),
            30 => self.clear_rect(a),
            31 | 32 => {
                if let Some(p) = rect_path(a) {
                    let t = self.look.t;
                    if op == 31 {
                        self.fill(p.transform(t), FillRule::Winding);
                    } else {
                        self.stroke(p);
                    }
                }
            }
            33 => self.fill(self.path.finish(), rule(v(0))),
            34 => self.stroke_pixels(self.path.finish()),
            35 => self.clip(self.path.finish(), rule(v(0))),
            40 => l.alpha = v(0).clamp(0.0, 1.0),
            41 => l.blend = BLENDS.get(v(0) as usize).copied().unwrap_or_default(),
            42 => l.stroke.width = v(0),
            43 => l.stroke.line_cap = [LineCap::Butt, LineCap::Round, LineCap::Square][(v(0) as usize).min(2)],
            44 => l.stroke.line_join = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(v(0) as usize).min(2)],
            45 => l.stroke.miter_limit = v(0),
            46 => l.dash_offset = v(0),
            47 => l.dash = a.iter().take(1000).map(|v| *v as f32).collect(),
            48 => l.smooth = v(0) != 0.0,
            49 => l.blur = v(0).min(500.0),
            50 => l.offset.0 = v(0),
            51 => l.offset.1 = v(0),
            _ => {}
        }
    }

    pub fn set_ink(&mut self, for_lines: bool, ink: Ink) {
        *(if for_lines { &mut self.look.line } else { &mut self.look.fill }) = ink;
    }

    pub fn set_shadow(&mut self, c: Color) {
        self.look.shadow = c;
    }

    pub fn set_font(&mut self, f: Arc<ComputedStyle>) {
        self.look.font = f;
    }

    /// A path of its own instead of the one collected here.
    pub fn draw_path(&mut self, op: u32, steps: &[f64], even_odd: bool) {
        let path = self.shape_of(steps).finish();
        let rule = rule(even_odd.into());
        careful(|| match op {
            33 => self.fill(path, rule),
            34 => self.stroke_pixels(path),
            35 => self.clip(path, rule),
            _ => {}
        });
    }

    fn shape_of(&self, steps: &[f64]) -> Shape {
        let mut s = Shape::default();
        add_steps(&mut s, steps, self.look.t);
        s
    }

    /// Whether a point in pixels is inside a path, or on its line.
    pub fn contains(&self, steps: Option<&[f64]>, x: f32, y: f32, even_odd: bool, line: bool) -> bool {
        careful(|| self.contains_now(steps, x, y, even_odd, line)).is_some()
    }

    fn contains_now(&self, steps: Option<&[f64]>, x: f32, y: f32, even_odd: bool, line: bool) -> Option<()> {
        let path = match steps {
            Some(s) => self.shape_of(s).finish(),
            None => self.path.finish(),
        };
        let path = if line { path.and_then(|p| self.outline(p)) } else { path };
        let path = path?.transform(Transform::from_translate(0.5 - x, 0.5 - y))?;
        let mut one = blank(1, 1);
        if let Some(mut m) = pixels_mut(&mut one) {
            let paint = Paint { anti_alias: false, ..Default::default() };
            m.fill_path(&path, &paint, rule(even_odd.into()), Transform::identity(), None);
        }
        (one.pixels[0] != 0).then_some(())
    }

    // ---- Shapes ----

    fn clear_rect(&mut self, a: &[f64]) {
        let Some(p) = rect_path(a).and_then(|p| p.transform(self.look.t)) else { return };
        let (w, h) = self.size;
        let b = p.bounds();
        let all = b.left() <= 0.0 && b.top() <= 0.0 && b.right() >= w as f32 && b.bottom() >= h as f32;
        if all && !self.look.t.has_skew() && self.look.clip.is_none() {
            if self.bitmap.width > 0 {
                self.target().into_iter().for_each(|b| b.pixels.fill(0));
            }
            // Nothing of what others drew is left.
            return;
        }
        let clip = self.look.clip.clone();
        if let Some(mut m) = self.target().and_then(pixels_mut) {
            let paint = Paint { blend_mode: BlendMode::DestinationOut, ..Default::default() };
            m.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), clip.as_deref());
        }
    }

    fn clip(&mut self, path: Option<Path>, rule: FillRule) {
        if !self.is_usable() {
            return;
        }
        let Some(mut m) = Mask::new(self.size.0, self.size.1) else { return };
        if let Some(p) = path {
            m.fill_path(&p, rule, true, Transform::identity());
        }
        if let Some(old) = &self.look.clip {
            let both = |(a, b): (&mut u8, &u8)| *a = ((u32::from(*a) * u32::from(*b) + 127) / 255) as u8;
            m.data_mut().iter_mut().zip(old.data()).for_each(both);
        }
        self.look.clip = Some(Arc::new(m));
    }

    /// The area a line covers, in pixels. Takes a path in pixels.
    fn outline(&self, path: Path) -> Option<Path> {
        let t = self.look.t;
        self.outline_of(path.transform(t.invert()?)?)
    }

    fn outline_of(&self, path: Path) -> Option<Path> {
        let l = &self.look;
        let scale = resvg::tiny_skia::PathStroker::compute_resolution_scale(&l.t);
        let mut dash = l.dash.clone();
        if dash.len() % 2 == 1 {
            dash.extend_from_within(..);
        }
        let dashed = StrokeDash::new(dash, l.dash_offset).and_then(|d| {
            // Very many tiny dashes look like a thinner line and take for ever.
            let b = path.bounds();
            let long = (b.width() + b.height()) * path.len() as f32;
            (long / l.dash.iter().sum::<f32>().max(1e-3) < 1e6).then(|| path.dash(&d, scale)).flatten()
        });
        dashed.as_ref().unwrap_or(&path).stroke(&l.stroke, scale)?.transform(l.t)
    }

    fn stroke(&mut self, path: Path) {
        let p = self.outline_of(path);
        self.draw(p, FillRule::Winding, &self.look.line.clone());
    }

    fn stroke_pixels(&mut self, path: Option<Path>) {
        let p = path.and_then(|p| self.outline(p));
        self.draw(p, FillRule::Winding, &self.look.line.clone());
    }

    fn fill(&mut self, path: Option<Path>, rule: FillRule) {
        self.draw(path, rule, &self.look.fill.clone());
    }

    /// Fills an area given in pixels, with everything that is set.
    fn draw(&mut self, path: Option<Path>, rule: FillRule, ink: &Ink) {
        let Some(path) = path.filter(|_| self.is_usable()) else { return };
        let l = self.look.clone();
        if l.shadow.alpha() > 0 && (l.blur > 0.0 || l.offset != (0.0, 0.0)) {
            self.draw_shadow(&path, rule, ink, &l);
        }
        use BlendMode as B;
        let odd = matches!(l.blend, B::Hue | B::Saturation | B::Color | B::Luminosity);
        let ends = matches!(ink, Ink::Tiles(t) if t.ends);
        if !reaches_outside(l.blend) && !odd && !ends {
            let Some(shader) = ink.shader(l.alpha, l.t, l.smooth) else { return };
            let paint = Paint { shader, blend_mode: l.blend, ..Default::default() };
            if let Some(mut m) = self.target().and_then(pixels_mut) {
                m.fill_path(&path, &paint, rule, Transform::identity(), l.clip.as_deref());
            }
            return;
        }
        let mut layer = blank(self.size.0, self.size.1);
        fill_layer(&mut layer, &path, rule, ink, &l, (0.0, 0.0));
        let Some(target) = self.target() else { return };
        if odd {
            // These treat the colours differently, so they must be in place.
            swap_channels(&mut layer);
            swap_channels(target);
        }
        if let (Some(mut m), Some(s)) = (pixels_mut(target), pixels(&layer)) {
            let paint = PixmapPaint { blend_mode: l.blend, ..Default::default() };
            m.draw_pixmap(0, 0, s, &paint, Transform::identity(), l.clip.as_deref());
        }
        if odd {
            swap_channels(target);
        }
    }

    fn draw_shadow(&mut self, path: &Path, rule: FillRule, ink: &Ink, l: &Look) {
        let sigma = l.blur / 2.0;
        let reach = (3.0 * sigma).ceil() + 1.0;
        let b = path.bounds();
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        // Only what reaches the canvas is needed.
        let x0 = (b.left() - reach).max(-l.offset.0 - reach).floor();
        let y0 = (b.top() - reach).max(-l.offset.1 - reach).floor();
        let x1 = (b.right() + reach).min(w - l.offset.0 + reach).ceil();
        let y1 = (b.bottom() + reach).min(h - l.offset.1 + reach).ceil();
        if x1 <= x0 || y1 <= y0 || (x1 - x0) * (y1 - y0) > MAX_AREA as f32 {
            return;
        }
        let mut layer = blank((x1 - x0) as u32, (y1 - y0) as u32);
        fill_layer(&mut layer, path, rule, ink, l, (-x0, -y0));
        let [r, g, b, a] = l.shadow.channels();
        for p in &mut layer.pixels {
            let k = (*p >> 24) as f32 / 255.0 * a * 255.0;
            let c = |v: f32| (v * k + 0.5) as u32;
            *p = c(1.0) << 24 | c(r) << 16 | c(g) << 8 | c(b);
        }
        if sigma > 0.0 {
            effects::blur(&mut layer, sigma);
        }
        let whole = reaches_outside(l.blend).then(|| {
            let mut all = blank(self.size.0, self.size.1);
            let t = Transform::from_translate(x0 + l.offset.0, y0 + l.offset.1);
            if let (Some(mut m), Some(s)) = (pixels_mut(&mut all), pixels(&layer)) {
                m.draw_pixmap(0, 0, s, &PixmapPaint::default(), t, None);
            }
            all
        });
        let (layer, t) = match &whole {
            Some(w) => (w, Transform::identity()),
            None => (&layer, Transform::from_translate(x0 + l.offset.0, y0 + l.offset.1)),
        };
        if let (Some(mut m), Some(s)) = (self.target().and_then(pixels_mut), pixels(layer)) {
            let quality = if t.tx.fract() == 0.0 && t.ty.fract() == 0.0 {
                FilterQuality::Nearest
            } else {
                FilterQuality::Bilinear
            };
            let paint = PixmapPaint { blend_mode: l.blend, quality, ..Default::default() };
            m.draw_pixmap(0, 0, s, &paint, t, l.clip.as_deref());
        }
    }

    // ---- Pictures ----

    /// Draws the part `from` of a picture into the area `to`, both given as
    /// left, top, width and height. The part is measured in units of which the
    /// picture has `natural`.
    pub fn draw_image(&mut self, picture: &Arc<Bitmap>, natural: (f64, f64), from: [f64; 4], to: [f64; 4]) {
        careful(|| self.draw_part(picture, natural, from, to));
    }

    fn draw_part(&mut self, picture: &Arc<Bitmap>, natural: (f64, f64), from: [f64; 4], to: [f64; 4]) {
        let (kx, ky) = (f64::from(picture.width) / natural.0, f64::from(picture.height) / natural.1);
        let mut s = [from[0] * kx, from[1] * ky, from[2] * kx, from[3] * ky];
        let mut d = to;
        for i in 0..2 {
            if s[i + 2] < 0.0 {
                (s[i], s[i + 2]) = (s[i] + s[i + 2], -s[i + 2]);
            }
            if d[i + 2] < 0.0 {
                (d[i], d[i + 2]) = (d[i] + d[i + 2], -d[i + 2]);
            }
            // What lies outside of the picture is left out on both sides.
            let size = f64::from([picture.width, picture.height][i]);
            let k = d[i + 2] / s[i + 2];
            let (a, b) = (s[i].max(0.0), (s[i] + s[i + 2]).min(size));
            if !k.is_finite() || b <= a {
                return;
            }
            (d[i], d[i + 2]) = (d[i] + (a - s[i]) * k, (b - a) * k);
            (s[i], s[i + 2]) = (a, b - a);
        }
        let mut picture = picture.clone();
        let whole = s[0] == 0.0 && s[1] == 0.0 && s[2] == picture.width.into() && s[3] == picture.height.into();
        if !whole && (s[2], s[3]) != (d[2], d[3]) {
            // Neighbours in a sheet of pictures must not shine through.
            let (x0, y0) = (s[0].floor() as u32, s[1].floor() as u32);
            let (x1, y1) = ((s[0] + s[2]).ceil() as u32, (s[1] + s[3]).ceil() as u32);
            let row = |y: u32| &picture.pixels[(y * picture.width + x0) as usize..(y * picture.width + x1) as usize];
            let pixels = (y0..y1).flat_map(row).copied().collect();
            let opaque = picture.opaque;
            picture = Arc::new(Bitmap { width: x1 - x0, height: y1 - y0, pixels, opaque });
            (s[0], s[1]) = (s[0] - f64::from(x0), s[1] - f64::from(y0));
        }
        let (sx, sy) = (d[2] / s[2], d[3] / s[3]);
        let place = [sx, 0.0, 0.0, sy, d[0] - s[0] * sx, d[1] - s[1] * sy].map(|v| v as f32);
        let place = Transform::from_row(place[0], place[1], place[2], place[3], place[4], place[5]);
        let ink = Ink::Tiles(Tiles { picture, repeat: (false, false), ends: false, place });
        let path = rect_path(&d).and_then(|p| p.transform(self.look.t));
        self.draw(path, FillRule::Winding, &ink);
    }

    /// Straight colours, four bytes per pixel. Outside is clear.
    pub fn read(&self, x: i64, y: i64, w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0; w as usize * h as usize * 4];
        let Some(b) = self.picture() else { return out };
        for (i, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (px_x, px_y) = (x + i as i64 % i64::from(w), y + i as i64 / i64::from(w));
            if px_x < 0 || px_y < 0 || px_x >= b.width.into() || px_y >= b.height.into() {
                continue;
            }
            *px = straight(b.pixels[px_y as usize * b.width as usize + px_x as usize]);
        }
        out
    }

    /// Replaces pixels. `part` is what to take: left, top, right, bottom.
    pub fn write(&mut self, data: &[u8], width: u32, x: i64, y: i64, part: [i64; 4]) {
        let Some(b) = self.target() else { return };
        let (w, h) = (i64::from(b.width), i64::from(b.height));
        for sy in part[1].max(-y).max(0)..part[3].min(h - y) {
            for sx in part[0].max(-x).max(0)..part[2].min(w - x).min(width.into()) {
                let at = (sy * i64::from(width) + sx) as usize * 4;
                let Some(&[r, g, bl, a]) = data.get(at..at + 4).and_then(|p| p.first_chunk::<4>()) else { return };
                let k = |c: u8| (u32::from(c) * u32::from(a) + 127) / 255;
                b.pixels[((y + sy) * w + x + sx) as usize] = u32::from(a) << 24 | k(r) << 16 | k(g) << 8 | k(bl);
            }
        }
    }

    // ---- Text ----

    /// How far below the baseline the given line of the text is.
    fn baseline(&self, fonts: &PageFonts, which: u32) -> f32 {
        let m = fonts.metrics(&self.look.font);
        let k = self.look.font.font_size / (m.ascent + m.descent).max(1e-3);
        match which {
            1 => m.ascent * k,
            2 => m.ascent * 0.8,
            3 => (m.ascent - m.descent) * k / 2.0,
            4 => -m.descent,
            5 => -m.descent * k,
            _ => 0.0,
        }
    }

    pub fn measure(&self, fonts: &PageFonts, text: &str, baseline: u32) -> TextBox {
        let font = &self.look.font;
        let shaped = fonts.shape(text, font);
        let m = fonts.metrics(font);
        let down = self.baseline(fonts, baseline);
        let mut ink: Option<Rect> = None;
        for g in &shaped.glyphs {
            let Some(p) = fonts.context.outline(g.font, g.id, shaped.size, false).and_then(|s| s.finish()) else {
                continue;
            };
            let Some(b) = p.compute_tight_bounds().and_then(|b| b.transform(Transform::from_translate(g.x, g.y)))
            else {
                continue;
            };
            ink = Some(ink.and_then(|i| i.join(&b)).unwrap_or(b));
        }
        let ink = ink.map_or([0.0; 4], |b| [b.left(), b.top() + down, b.right(), b.bottom() + down]);
        TextBox { width: shaped.width, ink, ascent: m.ascent - down, descent: m.descent + down }
    }

    /// `align` is the part of the width that lies before `x`.
    pub fn text(&mut self, fonts: &PageFonts, text: &str, at: (f64, f64), max: Option<f64>, how: (f32, u32, bool)) {
        careful(|| self.write_text(fonts, text, at, max, how));
    }

    fn write_text(&mut self, fonts: &PageFonts, text: &str, at: (f64, f64), max: Option<f64>, how: (f32, u32, bool)) {
        let (align, baseline, for_lines) = how;
        let font = self.look.font.clone();
        let shaped = fonts.shape(text, &font);
        if shaped.width <= 0.0 && shaped.glyphs.is_empty() || max.is_some_and(|m| m <= 0.0) {
            return;
        }
        let squeeze = max.map_or(1.0, |m| (m as f32 / shaped.width).min(1.0));
        let x = at.0 as f32 - shaped.width * squeeze * align;
        let y = at.1 as f32 + self.baseline(fonts, baseline);
        let t = self.look.t.pre_translate(x, y).pre_scale(squeeze, 1.0);
        // Letters in their final size look best.
        let straight = !t.has_skew() && t.sx > 0.0 && t.sy > 0.0 && squeeze == 1.0 && !for_lines;
        let k = if straight { t.sy.clamp(0.01, 100.0) } else { 1.0 };
        let mut all = Shape::default();
        let mut pictures = Vec::new();
        for g in &shaped.glyphs {
            let place = t.pre_translate(g.x, g.y).pre_scale(1.0 / k, 1.0 / k);
            let one = std::iter::once((g.font, g.id, 0));
            let image = fonts.context.glyphs(one, shaped.size * k).pop().flatten();
            if let Some(image) = image.filter(|i| i.color) {
                pictures.push((image, place));
                continue;
            }
            let outline = fonts.context.outline(g.font, g.id, shaped.size * k, straight).and_then(|s| s.finish());
            if let Some(p) = outline.and_then(|p| p.transform(place)) {
                all.0.push_path(&p);
            }
        }
        if for_lines {
            self.stroke_pixels(all.finish());
        } else {
            self.fill(all.finish(), FillRule::Winding);
        }
        for (g, place) in pictures {
            let pixel = |p: &[u8; 4]| {
                let [r, g, b, a] = p.map(u32::from);
                a << 24 | r.min(a) << 16 | g.min(a) << 8 | b.min(a)
            };
            let pixels: Vec<u32> = g.data.as_chunks::<4>().0.iter().map(pixel).collect();
            if g.width == 0 || pixels.len() != g.width as usize * g.height as usize {
                continue;
            }
            let picture = Arc::new(Bitmap { width: g.width, height: g.height, pixels, opaque: false });
            let place = place.pre_translate(g.left as f32, -g.top as f32);
            let area = rect_path(&[0.0, 0.0, g.width.into(), g.height.into()]).and_then(|p| p.transform(place));
            // Ink is placed relative to the transformation.
            let Some(back) = self.look.t.invert() else { return };
            let ink = Ink::Tiles(Tiles { picture, repeat: (false, false), ends: false, place: back.pre_concat(place) });
            self.draw(area, FillRule::Winding, &ink);
        }
    }
}

/// Adds the steps of a separate path.
pub fn add_steps(s: &mut Shape, steps: &[f64], t: Transform) {
    let mut rest = steps;
    while let Some((op, tail)) = rest.split_first() {
        let n = arity(*op as u32);
        let Some(args) = tail.get(..n) else { return };
        s.add(*op as u32, args, t);
        rest = &tail[n..];
    }
}

fn fill_layer(layer: &mut Bitmap, path: &Path, rule: FillRule, ink: &Ink, l: &Look, move_by: (f32, f32)) {
    let shift = Transform::from_translate(move_by.0, move_by.1);
    let t = shift.pre_concat(l.t);
    let Some(shader) = ink.shader(l.alpha, t, l.smooth) else { return };
    let paint = Paint { shader, ..Default::default() };
    let (w, h) = (layer.width, layer.height);
    let Some(mut m) = pixels_mut(layer) else { return };
    match ink {
        Ink::Tiles(k) if k.ends => {
            // Draw the strip that has tiles, but only inside of the shape.
            let Some(mut mask) = Mask::new(w, h) else { return };
            mask.fill_path(path, rule, true, shift);
            let (pw, ph) = (f64::from(k.picture.width), f64::from(k.picture.height));
            let far = 1e5;
            let along = |goes_on: bool, size: f64| if goes_on { (-far, 2.0 * far) } else { (0.0, size) };
            let ((x, w), (y, h)) = (along(k.repeat.0, pw), along(k.repeat.1, ph));
            let strip = [x, y, w, h];
            // Paths are moved here: the rasterizer would move the ink as well.
            if let Some(p) = rect_path(&strip).and_then(|p| p.transform(t.pre_concat(k.place))) {
                m.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), Some(&mask));
            }
        }
        _ => {
            if let Some(p) = path.clone().transform(shift) {
                m.fill_path(&p, &paint, rule, Transform::identity(), None);
            }
        }
    }
}

fn rect_path(a: &[f64]) -> Option<Path> {
    let mut s = Shape::default();
    let &[x, y, w, h] = a.first_chunk::<4>()?;
    s.add(op::RECT, &[x, y, w, h], Transform::identity());
    s.finish()
}

fn rule(v: f32) -> FillRule {
    if v != 0.0 { FillRule::EvenOdd } else { FillRule::Winding }
}

fn straight(p: u32) -> [u8; 4] {
    let a = p >> 24;
    if a == 0 {
        return [0; 4];
    }
    let c = |v: u32| ((v & 255) * 255 + a / 2).div_euclid(a).min(255) as u8;
    [c(p >> 16), c(p >> 8), c(p), a as u8]
}

/// In the order in which the prelude lists their names.
const BLENDS: [BlendMode; 26] = {
    use BlendMode as B;
    [
        B::SourceOver,
        B::SourceIn,
        B::SourceOut,
        B::SourceAtop,
        B::DestinationOver,
        B::DestinationIn,
        B::DestinationOut,
        B::DestinationAtop,
        B::Plus,
        B::Source,
        B::Xor,
        B::Multiply,
        B::Screen,
        B::Overlay,
        B::Darken,
        B::Lighten,
        B::ColorDodge,
        B::ColorBurn,
        B::HardLight,
        B::SoftLight,
        B::Difference,
        B::Exclusion,
        B::Hue,
        B::Saturation,
        B::Color,
        B::Luminosity,
    ]
};

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(c: &Canvas, x: i64, y: i64) -> [u8; 4] {
        *c.read(x, y, 1, 1).first_chunk().expect("one pixel")
    }

    #[test]
    fn colours_end_up_in_their_place() {
        let mut c = Canvas::new(20, 10);
        c.set_ink(false, Ink::Color(Color(0xFFFF_8000)));
        c.run(31, &[2.0, 2.0, 5.0, 5.0]);
        assert_eq!((pixel(&c, 3, 3), pixel(&c, 8, 3)), ([255, 128, 0, 255], [0; 4]));
        assert_eq!(c.picture().map(|b| b.pixels[3 * 20 + 3]), Some(0xFFFF_8000));
        c.run(30, &[0.0, 0.0, 4.0, 10.0]);
        assert_eq!((pixel(&c, 3, 3), pixel(&c, 5, 3)), ([0; 4], [255, 128, 0, 255]));
    }

    #[test]
    fn the_window_keeps_its_picture_while_a_script_draws() {
        let mut c = Canvas::new(4, 4);
        c.run(31, &[0.0, 0.0, 4.0, 4.0]);
        assert!(c.publish() && !c.publish());
        c.run(30, &[0.0, 0.0, 4.0, 4.0]);
        assert_eq!(c.shown.current().map(|b| b.pixels[0]), Some(0xFF00_0000));
        assert_eq!(pixel(&c, 0, 0), [0; 4]);
    }

    #[test]
    fn strange_numbers_do_no_harm() {
        let odd = [0.0, -1.0, 1e300, -1e300, 1e-300, 3e9, f64::MAX, 0.5];
        for size in [(0, 0), (1, 1), (30, 20), (u32::MAX, u32::MAX)] {
            let mut c = Canvas::new(size.0, size.1);
            for op in 0..60 {
                for (i, v) in odd.iter().enumerate() {
                    let a: Vec<f64> = (0..12).map(|k| if k == i { *v } else { odd[(k + op) % odd.len()] }).collect();
                    c.run(op as u32, &a);
                    c.run(if op % 2 == 0 { 33 } else { 34 }, &[0.0]);
                }
            }
            c.draw_path(33, &[1.0, 99.0, 6.0, 1.0], false);
            c.read(-5, i64::MAX / 4, 3, 3);
            c.write(&[1, 2, 3], 1, -3, 5, [-9, -9, 99, 99]);
        }
    }
}
