//! Software rasterizer: paints fragments into a 0x00RRGGBB buffer.
//!
//! Only the visible part of a page is ever turned into pixels, and it goes
//! straight into the window's buffer: no layers, no tiles, no GPU process.

use crate::crew::Crew;
use crate::css::background::{self, Composite, Extent, Gradient, Layers, Shape};
use crate::css::color::Color;
use crate::css::effects::{self, Filter, Matrix, Shadow};
use crate::css::frame::{self, BorderImage};
use crate::css::property::{Bars, Blend, BorderStyle, Float, LineStyle, ObjectFit, Position};
use crate::css::shape::{Clip, Line as Curve, Shape as Basic};
use crate::css::values::Lp;
use crate::css::words::{Word, unquoted};
use crate::dom::NodeId;
use crate::effects as pixels;
use crate::fast::HashMap;
use crate::frame::{Shown, Surface};
use crate::image::{Bitmap, ImageCache, ImageData};
use crate::layout::changes::is_same_picture;
use crate::layout::{Child, Fragment, FragmentKind, Layout, Scrolls};
use crate::media::player::{Bar, Line, Said};
use crate::media::{self, codec::Picture};
use crate::select::Lit;
use crate::style::ComputedStyle;
use crate::text::{FontContext, Glyph, PageFonts, Shaped, TextBackend};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Pages can ask for any coordinate. Within these limits a few additions can
/// never overflow, and nobody has a screen that big.
trait ToPixel {
    fn px(self) -> i32;
    /// Rounds a place. Halves always go the same way, so that nothing changes
    /// its shape while it is scrolled past the edge.
    fn snap(self) -> f32;
}

impl ToPixel for f32 {
    fn px(self) -> i32 {
        self.clamp(-1e7, 1e7) as i32
    }
    fn snap(self) -> f32 {
        (self + 0.5).floor()
    }
}

/// Pixel rectangle: left, top, right, bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x0: x, y0: y, x1: x + w, y1: y + h }
    }
    pub fn intersect(self, o: Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    /// The smallest one with both inside.
    pub fn union(self, o: Rect) -> Rect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    /// With `by` more on each side, unless it is empty.
    fn grown(self, by: i32) -> Rect {
        let by = if self.is_empty() { 0 } else { by };
        Rect { x0: self.x0 - by, y0: self.y0 - by, x1: self.x1 + by, y1: self.y1 + by }
    }

    pub fn moved(self, x: i32, y: i32) -> Rect {
        Rect { x0: self.x0 + x, y0: self.y0 + y, x1: self.x1 + x, y1: self.y1 + y }
    }
    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

/// A few separate areas, for what has to be drawn again. Those that are near
/// each other are put together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts(Vec<Rect>);

/// A box that changes the look of what is below of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glass {
    pub node: NodeId,
    pub area: Rect,
    /// How far away a pixel below still counts.
    pub reach: i32,
    pub over_film: bool,
}

impl Parts {
    /// Adds what is different because of these changes in boxes that do
    /// something to what is below of them.
    pub fn spread(&mut self, glass: &[Glass]) {
        // One may lie over another one.
        for g in glass.iter().chain(glass) {
            let more: Vec<_> = self.iter().map(|p| p.intersect(g.area).grown(g.reach).intersect(g.area)).collect();
            more.into_iter().filter(|r| !self.covers(*r)).collect::<Vec<_>>().into_iter().for_each(|r| self.add(r));
        }
    }

    /// Adds films that go on: whatever lies below of one stays the same.
    pub fn add_films(&mut self, films: &[Rect], glass: &[Glass]) {
        let mut all = Parts::default();
        films.iter().for_each(|f| all.add(*f));
        all.spread(&glass.iter().filter(|g| g.over_film).copied().collect::<Vec<_>>());
        all.iter().for_each(|r| self.add_apart(r));
    }

    /// Adds an area that is not put together with others.
    pub fn add_apart(&mut self, r: Rect) {
        if !r.is_empty() && !self.covers(r) {
            self.0.push(r);
        }
    }

    /// More of them cost more than they save.
    const MOST: usize = 8;

    pub fn add(&mut self, mut r: Rect) {
        if r.is_empty() {
            return;
        }
        let size = |r: Rect| i64::from(r.x1 - r.x0) * i64::from(r.y1 - r.y0);
        let waste = |a: Rect, b: Rect| size(a.union(b)) - size(a) - size(b);
        while let Some(i) = self.0.iter().position(|o| waste(*o, r) <= 10_000) {
            r = r.union(self.0.swap_remove(i));
        }
        if self.0.len() == Self::MOST
            && let Some(i) = (0..self.0.len()).min_by_key(|i| waste(self.0[*i], r))
        {
            r = r.union(self.0.swap_remove(i));
            return self.add(r);
        }
        self.0.push(r);
    }

    pub fn iter(&self) -> impl Iterator<Item = Rect> {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn covers(&self, r: Rect) -> bool {
        self.0.iter().any(|o| o.intersect(r) == r)
    }
}

impl From<Rect> for Parts {
    fn from(r: Rect) -> Parts {
        Parts([r].into_iter().filter(|r| !r.is_empty()).collect())
    }
}

/// Moves boxes that change what is below along with the page, apart from those
/// that have to be drawn again anyway (`drawn`). Returns where they are cut off
/// at another place now.
pub fn slide(glass: &mut Vec<Glass>, drawn: &Parts, by: i32, screen: Rect) -> Vec<Rect> {
    let mut edges = Vec::new();
    for g in glass.iter_mut().filter(|g| !drawn.covers(g.area)) {
        let r = g.area.moved(0, by);
        // Nobody knows how far it goes on outside.
        let y0 = if g.area.y0 <= screen.y0 { screen.y0 } else { r.y0 };
        let y1 = if g.area.y1 >= screen.y1 { screen.y1 } else { r.y1 };
        g.area = Rect { y0, y1, ..r }.intersect(screen);
        let row = |y: i32| Rect { y0: y, y1: y + 1, ..g.area }.intersect(g.area);
        edges.extend([row(screen.y0), row(screen.y1 - 1)].into_iter().filter(|r| !r.is_empty()));
    }
    glass.retain(|g| !g.area.is_empty());
    edges
}

/// Puts what was just seen in the place of what was known.
pub fn renew(known: &mut Vec<Glass>, seen: Vec<Glass>) {
    for g in seen {
        known.retain(|o| o.node != g.node || o.area.intersect(g.area).is_empty());
        known.push(g);
    }
}

/// `src` over an opaque destination, `alpha` in 0..=255.
#[inline]
fn blend(dst: u32, src: u32, alpha: u32) -> u32 {
    // Two channels at a time; the +128 and shifts divide by 255 exactly enough.
    let inv = 255 - alpha;
    let rb = (src & 0x00FF_00FF) * alpha + (dst & 0x00FF_00FF) * inv + 0x0080_0080;
    let g = (src >> 8 & 0xFF) * alpha + (dst >> 8 & 0xFF) * inv + 0x80;
    let rb = (rb + (rb >> 8 & 0x00FF_00FF)) >> 8 & 0x00FF_00FF;
    let g = (g + (g >> 8)) >> 8 & 0xFF;
    rb | g << 8
}

/// Like [`blend`], but keeps track of the coverage when drawing on a layer.
#[inline]
fn over(dst: u32, src: u32, alpha: u32, layer: bool) -> u32 {
    let c = blend(dst, src, alpha);
    if layer { c | (alpha + (dst >> 24) * (255 - alpha) / 255) << 24 } else { c }
}

/// Premultiplied source, scaled by `k`/256, over the destination.
#[inline]
fn compose(d: u32, s: u32, k: u32, layer: bool) -> u32 {
    let a = ((s >> 24) * k) >> 8;
    let ch = |sh: u32| ((((s >> sh & 255) * k) >> 8) + (d >> sh & 255) * (255 - a) / 255).min(255) << sh;
    let rgb = ch(16) | ch(8) | ch(0);
    if layer { rgb | ch(24) } else { rgb }
}

/// `compose` for a whole row. Large pictures and layers are mostly transparent
/// or mostly opaque, and the rest is done in parts of several pixels.
fn compose_row(to: &mut [u32], from: &[u32], k: u32, layer: bool) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor can do it.
        return unsafe { compose_wide(to, from, k, layer) };
    }
    compose_any(to, from, k, layer);
}

/// The same, but compiled for processors of the last ten years.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn compose_wide(to: &mut [u32], from: &[u32], k: u32, layer: bool) {
    compose_any(to, from, k, layer);
}

#[inline(always)]
fn compose_any(to: &mut [u32], from: &[u32], k: u32, layer: bool) {
    const N: usize = 8;
    const HALF: u32 = 0x00FF_00FF;
    let (mut to, mut from) = (to.chunks_exact_mut(N), from.chunks_exact(N));
    let keep = if layer { u32::MAX } else { 0x00FF_FFFF };
    for (d, s) in (&mut to).zip(&mut from) {
        let (any, all) = s.iter().fold((0, u32::MAX), |(any, all), s| (any | s, all & s));
        if any == 0 {
            if !layer {
                d.iter_mut().for_each(|d| *d &= keep);
            }
            continue;
        }
        if k == 256 && all >> 24 == 255 {
            d.iter_mut().zip(s).for_each(|(d, s)| *d = s & keep);
            continue;
        }
        for i in 0..N {
            let (s, below) = (s[i], d[i]);
            // Two channels at a time.
            let over = [((s & HALF) * k) >> 8 & HALF, ((s >> 8 & HALF) * k) >> 8 & HALF];
            let rest = 255 - (over[1] >> 16);
            let mix = |below: u32, over: u32| {
                let v = below * rest;
                // The same as `v / 255`.
                let sum = over + ((v + 0x0001_0001 + (v >> 8 & HALF)) >> 8 & HALF);
                // No more than 255 of anything.
                let much = sum & 0x0100_0100;
                (sum | (much - (much >> 8))) & HALF
            };
            d[i] = (mix(below & HALF, over[0]) | mix(below >> 8 & HALF, over[1]) << 8) & keep;
        }
    }
    for (d, s) in to.into_remainder().iter_mut().zip(from.remainder()) {
        *d = compose(*d, *s, k, layer);
    }
}

pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    pub width: i32,
    pub height: i32,
    pub clip: Rect,
    /// Row of the first pixel. Several threads share a picture, each with some
    /// rows of it.
    top: i32,
    /// Transparent layer with premultiplied alpha instead of an opaque buffer.
    layer: bool,
    /// Where films were drawn. They change more often than everything else.
    pub films: Vec<Rect>,
    /// Boxes that change what is below.
    glass: Vec<Glass>,
    pub frames: Vec<Place>,
    /// How many frames this is in.
    depth: u32,
}

/// Frames within frames.
const MAX_DEPTH: u32 = 12;

/// A coloured area over the text: left, top, width and height.
pub type Mark = ([f32; 4], Color);

pub fn draw_marks(canvas: &mut Canvas, marks: &[Mark], at: (i32, i32), scale: f32) {
    let px = |v: f32| (v * scale).round() as i32;
    for ([x, y, w, h], color) in marks {
        let r = Rect { x0: px(*x), y0: px(*y), x1: px(x + w), y1: px(*y) + px(*h) };
        canvas.fill(r.moved(at.0, at.1), *color);
    }
}

/// Where a frame was drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// See [`crate::frame::Surface::number`].
    pub number: u64,
    /// Set if another process draws what is inside. Then the pixels there have
    /// the coverage of what lies above in their upper eight bits.
    pub remote: Option<u64>,
    /// The colour below of it, if there is only one. Then the pixels only have
    /// what is above, and otherwise both.
    pub below: Option<u32>,
    pub area: Rect,
    /// The part that can be seen.
    pub clip: Rect,
}

/// What is special about a picture.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub films: Vec<Rect>,
    pub glass: Vec<Glass>,
    pub frames: Vec<Place>,
}

/// What there is below a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    White,
    /// The same, and the pixels tell how much of them lies above of frames.
    Counted,
    /// Nothing: the pixels have the opacity of the page.
    Clear,
}

impl<'a> Canvas<'a> {
    pub fn new(pixels: &'a mut [u32], width: u32, height: u32) -> Self {
        assert!(pixels.len() >= width as usize * height as usize);
        let (width, height) = (width as i32, height as i32);
        Canvas {
            pixels,
            width,
            height,
            clip: Rect::new(0, 0, width, height),
            top: 0,
            layer: false,
            films: Vec::new(),
            glass: Vec::new(),
            frames: Vec::new(),
            depth: 0,
        }
    }

    /// Whether the pixels say how much they cover; see [`Ground`].
    pub fn count(&mut self, on: bool) {
        self.layer = on;
    }

    /// Narrows the clip and returns the old one, to be restored by the caller.
    pub fn push_clip(&mut self, r: Rect) -> Rect {
        let clip = self.clip.intersect(r);
        std::mem::replace(&mut self.clip, clip)
    }

    fn pixel(&mut self, x: i32, y: i32) -> &mut u32 {
        &mut self.pixels[((y - self.top) * self.width + x) as usize]
    }

    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let start = ((y - self.top) * self.width) as usize;
        &mut self.pixels[start + x0 as usize..start + x1 as usize]
    }

    /// Nothing lies above of these pixels so far. Only layers know about that.
    /// Returns the colour that they had, if it was one; without `clear` nobody
    /// needs to know another one.
    fn open(&mut self, r: Rect, clear: bool) -> Option<u32> {
        let r = r.intersect(self.clip);
        if !self.layer || r.is_empty() {
            return None;
        }
        let first = *self.pixel(r.x0, r.y0);
        let same = first >> 24 == 255 && (r.y0..r.y1).all(|y| self.row(y, r.x0, r.x1).iter().all(|p| *p == first));
        let mask = if same || !clear { 0 } else { 0x00FF_FFFF };
        for y in r.y0..r.y1 {
            self.row(y, r.x0, r.x1).iter_mut().for_each(|p| *p &= mask);
        }
        if same || !clear { Some(first & 0x00FF_FFFF) } else { None }
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(self.clip);
        if r.is_empty() || c.alpha() == 0 {
            return;
        }
        let (src, a) = (c.0 & 0x00FF_FFFF, c.alpha());
        let layer = self.layer;
        for y in r.y0..r.y1 {
            let row = self.row(y, r.x0, r.x1);
            if a == 255 {
                row.fill(if layer { c.0 } else { src });
            } else {
                row.iter_mut().for_each(|p| *p = over(*p, src, a, layer));
            }
        }
    }

    /// Fills a rounded rectangle, except for the hole.
    fn fill_rounded(&mut self, r: Rect, radii: [f32; 4], hole: Option<(Rect, [f32; 4])>, ink: Ink) {
        let area = r.intersect(self.clip);
        if area.is_empty() {
            return;
        }
        let layer = self.layer;
        // From left to right all rows are the same.
        let line: Vec<Color> = match &ink {
            Ink::Ramp(r) if r.same_in_columns => (area.x0..area.x1).map(|x| r.at(x, area.y0)).collect(),
            _ => Vec::new(),
        };
        for y in area.y0..area.y1 {
            let (from, to) = whole_span(r, &radii, y);
            let (from, to) = (from.clamp(area.x0, area.x1), to.clamp(area.x0, area.x1));
            let row = self.row(y, area.x0, area.x1);
            let soft = |row: &mut [u32], x0: i32, x1: i32, hole: &Option<(Rect, [f32; 4])>| {
                for x in x0..x1 {
                    let mut cover = coverage(r, &radii, x, y);
                    if let Some((h, hr)) = hole {
                        cover *= 1.0 - coverage(*h, hr, x, y);
                    }
                    if cover > 0.0 {
                        let c = ink.at(x, y);
                        let p = &mut row[(x - area.x0) as usize];
                        *p = over(*p, c.0, (c.alpha() as f32 * cover + 0.5) as u32, layer);
                    }
                }
            };
            let full = |row: &mut [u32], x0: i32, x1: i32| {
                if x0 >= x1 {
                    return;
                }
                let part = &mut row[(x0 - area.x0) as usize..(x1 - area.x0) as usize];
                let ink = match &ink {
                    Ink::Ramp(r) if r.same_in_rows => &Ink::Flat(r.at(x0, y)),
                    ink => ink,
                };
                match ink {
                    Ink::Flat(c) if c.alpha() == 255 => part.fill(if layer { c.0 } else { c.0 & 0x00FF_FFFF }),
                    Ink::Flat(c) if c.alpha() == 0 => {}
                    Ink::Flat(c) => part.iter_mut().for_each(|p| *p = over(*p, c.0, c.alpha(), layer)),
                    _ if !line.is_empty() => {
                        let line = &line[(x0 - area.x0) as usize..];
                        part.iter_mut().zip(line).for_each(|(p, c)| *p = over(*p, c.0, c.alpha(), layer));
                    }
                    ink => part.iter_mut().zip(x0..).for_each(|(p, x)| {
                        let c = ink.at(x, y);
                        *p = over(*p, c.0, c.alpha(), layer);
                    }),
                }
            };
            if from >= to {
                soft(row, area.x0, area.x1, &hole);
                continue;
            }
            soft(row, area.x0, from, &hole);
            match &hole {
                Some((h, hr)) if y >= h.y0 && y < h.y1 && h.x0 < h.x1 => {
                    // Full, then the edge of the hole, nothing, and back.
                    let (a, b) = (h.x0.clamp(from, to), h.x1.clamp(from, to));
                    let (c, d) = whole_span(*h, hr, y);
                    let (c, d) = if c < d { (c.clamp(a, b), d.clamp(a, b)) } else { (b, b) };
                    full(row, from, a);
                    soft(row, a, c, &hole);
                    soft(row, d, b, &hole);
                    full(row, b, to);
                }
                _ => full(row, from, to),
            }
            soft(row, to, area.x1, &hole);
        }
    }

    pub fn fill_round(&mut self, r: Rect, radius: f32, c: Color) {
        self.fill_rounded(r, [radius; 4], None, Ink::Flat(c));
    }

    pub fn stroke_round(&mut self, r: Rect, radius: f32, width: i32, c: Color) {
        let hole = Rect { x0: r.x0 + width, y0: r.y0 + width, x1: r.x1 - width, y1: r.y1 - width };
        self.fill_rounded(r, [radius; 4], Some((hole, [(radius - width as f32).max(0.0); 4])), Ink::Flat(c));
    }

    /// Anti-aliased line with round caps.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        let pad = width / 2.0 + 1.0;
        let r = Rect {
            x0: (a.0.min(b.0) - pad).floor().px(),
            y0: (a.1.min(b.1) - pad).floor().px(),
            x1: (a.0.max(b.0) + pad).ceil().px(),
            y1: (a.1.max(b.1) + pad).ceil().px(),
        }
        .intersect(self.clip);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).max(1e-6);
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                let t = ((px * dx + py * dy) / len).clamp(0.0, 1.0);
                let d = ((px - t * dx).powi(2) + (py - t * dy).powi(2)).sqrt();
                let cover = (width / 2.0 + 0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let layer = self.layer;
                    let p = self.pixel(x, y);
                    *p = over(*p, c.0, (c.alpha() as f32 * cover) as u32, layer);
                }
            }
        }
    }

    /// Straight border whose sides have different colours.
    fn mitred(&mut self, r: Rect, inner: Rect, widths: [i32; 4], colors: [Color; 4]) {
        let area = r.intersect(self.clip);
        let rel = |d: f32, w: i32| if w > 0 { d / w as f32 } else { f32::INFINITY };
        for y in area.y0..area.y1 {
            for x in area.x0..area.x1 {
                if inner.contains(x, y) {
                    continue;
                }
                // Four samples smooth the diagonals.
                let mut samples = [0u32; 4];
                for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    let (px, py) = (x as f32 + sx, y as f32 + sy);
                    let d = [
                        rel(py - r.y0 as f32, widths[0]),
                        rel(r.x1 as f32 - px, widths[1]),
                        rel(r.y1 as f32 - py, widths[2]),
                        rel(px - r.x0 as f32, widths[3]),
                    ];
                    let i = (0..4).min_by(|a, b| d[*a].total_cmp(&d[*b])).unwrap_or(0);
                    samples[i] += 1;
                }
                let layer = self.layer;
                let p = self.pixel(x, y);
                let (mut rgb, mut alpha) = ([0.0f32; 3], 0.0f32);
                for (c, n) in colors.iter().zip(samples) {
                    let a = c.alpha() as f32 * n as f32 / 4.0;
                    alpha += a;
                    [16, 8, 0].iter().zip(&mut rgb).for_each(|(s, v)| *v += (c.0 >> s & 255) as f32 * a);
                }
                if alpha > 0.0 {
                    let ch = |i: usize| (rgb[i] / alpha + 0.5) as u32;
                    *p = over(*p, ch(0) << 16 | ch(1) << 8 | ch(2), (alpha + 0.5) as u32, layer);
                }
            }
        }
    }

    /// A picture of a film that fills `to`.
    fn film(&mut self, p: &Picture, to: Rect, frame: Option<(Rect, [f32; 4])>, opacity: f32) {
        let area = to.intersect(self.clip);
        if area.is_empty() {
            return;
        }
        let alpha = if self.layer { 0xFF00_0000 } else { 0 };
        if frame.is_none() && opacity >= 1.0 {
            let down = |r: Rect| Rect { y0: r.y0 - self.top, y1: r.y1 - self.top, ..r };
            media::draw::draw(p, down(to), down(area), (self.pixels, self.width as usize), alpha);
            return;
        }
        let (w, h) = ((area.x1 - area.x0) as u32, (area.y1 - area.y0) as u32);
        let mut pixels = vec![0; w as usize * h as usize];
        let to = Rect { x0: to.x0 - area.x0, y0: to.y0 - area.y0, x1: to.x1 - area.x0, y1: to.y1 - area.y0 };
        media::draw::draw(p, to, Rect::new(0, 0, w as i32, h as i32), (&mut pixels, w as usize), 0xFF00_0000);
        let b = Bitmap { width: w, height: h, pixels, opaque: true };
        self.bitmap(&b, area.x0, area.y0, frame, opacity);
    }

    fn bitmap(&mut self, b: &Bitmap, x: i32, y: i32, frame: Option<(Rect, [f32; 4])>, opacity: f32) {
        let r = Rect::new(x, y, b.width as i32, b.height as i32).intersect(self.clip);
        if r.is_empty() {
            return;
        }
        let plain = b.opaque && opacity >= 1.0 && frame.is_none();
        let layer = self.layer;
        for py in r.y0..r.y1 {
            let src = &b.pixels[((py - y) as u32 * b.width) as usize..][(r.x0 - x) as usize..(r.x1 - x) as usize];
            let row = self.row(py, r.x0, r.x1);
            if plain {
                row.iter_mut().zip(src).for_each(|(d, s)| *d = if layer { *s } else { s & 0x00FF_FFFF });
                continue;
            }
            let Some((f, radii)) = &frame else {
                compose_row(row, src, (opacity * 256.0) as u32, layer);
                continue;
            };
            let (from, to) = whole_span(*f, radii, py);
            let from = (from - r.x0).clamp(0, r.x1 - r.x0) as usize;
            let to = ((to - r.x0).max(0) as usize).clamp(from, row.len());
            compose_row(&mut row[from..to], &src[from..to], (opacity * 256.0) as u32, layer);
            for i in (0..from).chain(to..row.len()) {
                let k = opacity * coverage(*f, radii, r.x0 + i as i32, py);
                // Premultiplied source over destination.
                row[i] = compose(row[i], src[i], (k * 256.0) as u32, layer);
            }
        }
    }

    /// Fills a rectangle with tiles made of a part of a picture.
    fn piece(&mut self, b: &Bitmap, part: [f32; 4], r: Rect, tiles: ([f32; 3], [f32; 3]), opacity: f32) {
        let area = r.intersect(self.clip);
        let layer = self.layer;
        // The pixel of the picture for one of the page.
        let find = |v: i32, [first, size, step]: [f32; 3], from: f32, to: f32| {
            let at = (v as f32 + 0.5 - first).rem_euclid(step.max(1.0));
            (at < size).then(|| (from + at / size * (to - from)).clamp(from, (to - 0.01).max(from)) as usize)
        };
        for y in area.y0..area.y1 {
            let Some(sy) = find(y - r.y0, tiles.1, part[1], part[3]) else { continue };
            for x in area.x0..area.x1 {
                let Some(sx) = find(x - r.x0, tiles.0, part[0], part[2]) else { continue };
                let Some(p) = b.pixels.get(sy * b.width as usize + sx) else { continue };
                let to = self.pixel(x, y);
                *to = compose(*to, *p, (opacity * 256.0) as u32, layer);
            }
        }
    }

    /// Draws a layer, which lies at `(left, top)`, through an affine transform
    /// given in pixels.
    fn transformed(&mut self, b: &Bitmap, (left, top): (i32, i32), m: Matrix, opacity: f32) {
        let Some(back) = effects::invert(m) else { return };
        let (x0, y0) = (left as f32, top as f32);
        let (x1, y1) = (x0 + b.width as f32, y0 + b.height as f32);
        let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| effects::map(m, x, y));
        let min = |f: fn(&(f32, f32)) -> f32| corners.iter().map(f).fold(f32::INFINITY, f32::min).floor().px();
        let max = |f: fn(&(f32, f32)) -> f32| corners.iter().map(f).fold(f32::NEG_INFINITY, f32::max).ceil().px();
        let r = Rect { x0: min(|p| p.0), y0: min(|p| p.1), x1: max(|p| p.0), y1: max(|p| p.1) }.intersect(self.clip);
        let at = |x: i32, y: i32| {
            if x < 0 || y < 0 || x >= b.width as i32 || y >= b.height as i32 {
                0
            } else {
                b.pixels[(y as u32 * b.width + x as u32) as usize]
            }
        };
        let k = (opacity * 256.0) as u32;
        let is_deep = m[6..] != [0.0, 0.0, 1.0];
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                if is_deep && effects::nearness(back, px, py) <= 0.0 {
                    continue;
                }
                let (u, v) = effects::map(back, px, py);
                let (u, v) = (u - 0.5, v - 0.5);
                let (iu, iv) = (u.floor(), v.floor());
                let (fu, fv) = (u - iu, v - iv);
                // Only now, or the result would depend on where the layer starts.
                let (iu, iv) = (iu.px() - left, iv.px() - top);
                let p = [at(iu, iv), at(iu + 1, iv), at(iu, iv + 1), at(iu + 1, iv + 1)];
                if p == [0; 4] {
                    continue;
                }
                let weight = [(1.0 - fu) * (1.0 - fv), fu * (1.0 - fv), (1.0 - fu) * fv, fu * fv];
                let mix = |sh: u32| {
                    let v: f32 = (0..4).map(|i| (p[i] >> sh & 255) as f32 * weight[i]).sum();
                    ((v + 0.5) as u32) << sh
                };
                let layer = self.layer;
                let d = self.pixel(x, y);
                *d = compose(*d, mix(24) | mix(16) | mix(8) | mix(0), k, layer);
            }
        }
    }

    /// Draws shaped text with its baseline at `y`.
    /// Where letters reach into some rows, from left to right.
    fn ink(
        &self,
        fonts: &FontContext,
        s: &Shaped,
        (x, y): (f32, f32),
        scale: f32,
        rows: (i32, i32),
    ) -> Vec<(i32, i32)> {
        let y = y.snap().px();
        let place = |g: &Glyph| {
            let quarter = ((x + g.x * scale) * 4.0).snap();
            let px = (quarter / 4.0).floor().px();
            (px, (quarter - px as f32 * 4.0) as u8)
        };
        let images = fonts.glyphs(s.glyphs.iter().map(|g| (g.font, g.id, place(g).1)), s.size * scale);
        let mut out = Vec::new();
        for (g, img) in s.glyphs.iter().zip(images) {
            let Some(img) = img.filter(|i| !i.color) else { continue };
            let (left, top) = (place(g).0 + img.left, y - img.top - (g.y * scale).round().px());
            let own = Rect::new(left, top, img.width as i32, img.height as i32);
            let inked = |px: i32| {
                (rows.0.max(own.y0)..rows.1.min(own.y1))
                    .any(|py| img.data[(py - top) as usize * img.width as usize + (px - left) as usize] > 60)
            };
            let mut start = None;
            for px in own.x0..=own.x1 {
                match (px < own.x1 && inked(px), start) {
                    (true, None) => start = Some(px),
                    (false, Some(from)) => {
                        out.push((from, px));
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        out.sort_unstable();
        out
    }

    pub fn text(&mut self, fonts: &FontContext, s: &Shaped, x: f32, y: f32, scale: f32, c: Color) {
        let alpha = c.alpha();
        if alpha == 0 {
            return;
        }
        let y = y.snap().px();
        // Quarter pixel positions keep the spacing even at small sizes.
        let place = |g: &Glyph| {
            let quarter = ((x + g.x * scale) * 4.0).snap();
            let px = (quarter / 4.0).floor().px();
            (px, (quarter - px as f32 * 4.0) as u8)
        };
        let visible = |g: &&Glyph| {
            let gx = x + g.x * scale;
            !(gx > self.clip.x1 as f32 || gx < self.clip.x0 as f32 - s.size * scale * 3.0)
        };
        let wanted = s.glyphs.iter().filter(visible).map(|g| (g.font, g.id, place(g).1));
        let images = fonts.glyphs(wanted, s.size * scale);
        let shown: Vec<_> = s.glyphs.iter().filter(visible).zip(images).collect();
        for (g, img) in shown {
            let Some(img) = img else { continue };
            let px = place(g).0;
            let (left, top) = (px + img.left, y - img.top - (g.y * scale).round().px());
            let r = Rect::new(left, top, img.width as i32, img.height as i32).intersect(self.clip);
            for py in r.y0..r.y1 {
                let src = (py - top) as usize * img.width as usize;
                let row = ((py - self.top) * self.width) as usize;
                for px in r.x0..r.x1 {
                    let i = src + (px - left) as usize;
                    let d = &mut self.pixels[row + px as usize];
                    if img.color {
                        if let [r, g, b, a] = img.data[i * 4..i * 4 + 4] {
                            let rgb = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                            *d = over(*d, rgb, a as u32 * alpha / 255, self.layer);
                        }
                    } else {
                        let a = img.data[i] as u32;
                        if a > 0 {
                            *d = over(*d, c.0, if alpha == 255 { a } else { a * alpha / 255 }, self.layer);
                        }
                    }
                }
            }
        }
    }
}

/// How much of a mask is left together with those below, from 0 to 255.
fn composed(m: u32, below: u32, how: Composite) -> u32 {
    let (inside, outside) = (m * below / 255, m * (255 - below) / 255);
    match how {
        Composite::Add => outside + below,
        Composite::Subtract => outside,
        Composite::Intersect => inside,
        Composite::Exclude => outside + below * (255 - m) / 255,
    }
}

/// What an area is filled with.
enum Ink<'a> {
    Flat(Color),
    At(&'a dyn Fn(i32, i32) -> Color),
    Ramp(&'a Ramp),
}

impl Ink<'_> {
    fn at(&self, x: i32, y: i32) -> Color {
        match self {
            Ink::Flat(c) => *c,
            Ink::At(f) => f(x, y),
            Ink::Ramp(r) => r.at(x, y),
        }
    }
}

/// The pixels of a row that lie inside of a rounded rectangle as a whole. No
/// other ones need [`coverage`].
fn whole_span(r: Rect, radii: &[f32; 4], y: i32) -> (i32, i32) {
    if y < r.y0 || y >= r.y1 {
        return (r.x0, r.x0);
    }
    let (top, bottom) = ((y - r.y0) as f32 + 0.5, (r.y1 - y) as f32 - 0.5);
    let side = |above: f32, below: f32| {
        let above = if top < above { above } else { 0.0 };
        above.max(if bottom < below { below } else { 0.0 }).ceil().px()
    };
    (r.x0 + side(radii[0], radii[3]), r.x1 - side(radii[1], radii[2]))
}

/// How much of pixel (x, y) lies inside a rounded rectangle.
fn coverage(r: Rect, radii: &[f32; 4], x: i32, y: i32) -> f32 {
    if !r.contains(x, y) {
        return 0.0;
    }
    coverage_at([r.x0, r.y0, r.x1, r.y1].map(|v| v as f32), radii, x as f32 + 0.5, y as f32 + 0.5)
}

/// The same for any point, with soft straight edges as well.
fn coverage_at(r: [f32; 4], radii: &[f32; 4], px: f32, py: f32) -> f32 {
    let (left, top, right, bottom) = (px - r[0], py - r[1], r[2] - px, r[3] - py);
    let edge = left.min(top).min(right).min(bottom) + 0.5;
    if edge <= 0.0 {
        return 0.0;
    }
    let corner = |rad: f32, dx: f32, dy: f32| {
        if dx >= rad || dy >= rad {
            return 1.0;
        }
        let d = ((rad - dx).powi(2) + (rad - dy).powi(2)).sqrt();
        (rad + 0.5 - d).clamp(0.0, 1.0)
    };
    edge.min(1.0)
        .min(corner(radii[0], left, top))
        .min(corner(radii[1], right, top))
        .min(corner(radii[2], right, bottom))
        .min(corner(radii[3], left, bottom))
}

/// Paints into a transparent bitmap that covers `area`.
fn layer(area: Rect, paint: impl FnOnce(&mut Canvas)) -> Bitmap {
    let (w, h) = ((area.x1 - area.x0).max(0) as u32, (area.y1 - area.y0).max(0) as u32);
    let mut pixels = spare::take(w as usize * h as usize);
    let mut canvas = Canvas::new(&mut pixels, w, h);
    canvas.layer = true;
    paint(&mut canvas);
    Bitmap { width: w, height: h, pixels, opaque: false }
}

/// Whatever moves over the page needs the same large layers for each picture,
/// and getting them from the system takes longer than painting on them.
pub mod spare {
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    /// Kept for so long.
    const REST: Duration = Duration::from_millis(500);
    /// All of them together, in pixels, or two if they are larger.
    const MOST: usize = 3 << 20;
    /// Smaller ones are quick to get.
    const LEAST: usize = 16 << 10;

    /// With when each was used last, the latest at the end.
    static ALL: Mutex<Vec<(Vec<u32>, Instant)>> = Mutex::new(Vec::new());

    pub(super) fn take(n: usize) -> Vec<u32> {
        if n >= LEAST {
            let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
            let fits = |v: &Vec<u32>| v.capacity() >= n && v.capacity() <= n + n / 2;
            // The latest, so that those nobody needs grow old.
            if let Some(i) = all.iter().rposition(|v| fits(&v.0)) {
                let mut v = all.remove(i).0;
                drop(all);
                v.clear();
                v.resize(n, 0);
                return v;
            }
        }
        vec![0; n]
    }

    pub(super) fn give(v: Vec<u32>) {
        if v.capacity() < LEAST {
            return;
        }
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        if all.iter().map(|v| v.0.capacity()).sum::<usize>() + v.capacity() <= MOST.max(v.capacity() * 2) {
            all.push((v, Instant::now()));
        }
    }

    /// Gives them back once nobody needs them. Returns when to ask again.
    pub fn tidy(now: Instant) -> Option<Instant> {
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|v| v.1 + REST > now);
        all.first().map(|v| v.1 + REST)
    }
}

/// Puts a pixel on another one whose colours it changes. Both are layers.
#[inline(always)]
fn mixed(below: u32, above: u32, how: Blend) -> u32 {
    let one = |p: u32| (p & 255) as f32 / 255.0;
    let apart = |p: u32| [one(p >> 16), one(p >> 8), one(p), one(p >> 24)];
    let c = pixels::mix(apart(below), apart(above), how);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    byte(c[3]) << 24 | byte(c[0]) << 16 | byte(c[1]) << 8 | byte(c[2])
}

fn mix_row(row: &mut [u32], from: &[u32], solid: u32, mask: u32, mix: impl Fn(u32, u32) -> u32) {
    for (to, s) in row.iter_mut().zip(from).filter(|(_, s)| **s != 0) {
        *to = mix(*to | solid, *s) & mask;
    }
}

/// Light on light, two channels at a time.
fn add_row(row: &mut [u32], from: &[u32], solid: u32, mask: u32) {
    const HALF: u32 = 0x00FF_00FF;
    let add = |a: u32, b: u32| {
        let sum = a + b;
        let much = sum & 0x0100_0100;
        (sum | (much - (much >> 8))) & HALF
    };
    for (to, s) in row.iter_mut().zip(from) {
        let below = *to | solid;
        *to = (add(below & HALF, s & HALF) | add(below >> 8 & HALF, s >> 8 & HALF) << 8) & mask;
    }
}

/// Where the first tile begins, how large each is, and the distance from one to
/// the next.
fn tiling(how: frame::Fill, room: f32, size: f32) -> [f32; 3] {
    let size = size.max(1.0);
    match how {
        frame::Fill::Stretch => [0.0, room, room],
        frame::Fill::Repeat => {
            // One is in the middle.
            let before = ((room - size) / 2.0 / size).ceil();
            [(room - size) / 2.0 - before * size, size, size]
        }
        frame::Fill::Round => {
            let size = room / (room / size).round().max(1.0);
            [0.0, size, size]
        }
        frame::Fill::Space => {
            let n = (room / size).floor();
            let gap = (room - n * size) / (n + 1.0);
            if n < 1.0 { [0.0, 0.0, room] } else { [gap, size, size + gap] }
        }
    }
}

/// How many times smaller the picture for a blur is.
fn blur_step(sigma: f32) -> usize {
    (sigma / 3.0).floor().clamp(1.0, 16.0) as usize
}

/// How far away what is below of a box still changes its look.
fn blur_reach(f: &Fragment, k: f32) -> i32 {
    let filters = f.style.backdrop.iter().flat_map(|l| l.iter());
    let one = |f: &Filter| match f {
        Filter::Blur(v) if *v > 0.0 => (v * k * 3.0).ceil().min(1000.0) as i32 + 3 * blur_step(v * k) as i32,
        _ => 0,
    };
    filters.map(one).sum::<i32>().min(1000)
}

/// Blurs a part of a picture without mixing in what is outside of it.
fn blur_inside(b: &mut Bitmap, sigma: f32) {
    if sigma <= 0.0 || b.width == 0 || b.height == 0 {
        return;
    }
    // Strong blurs hide all detail, so a smaller picture will do.
    let z = blur_step(sigma);
    let (w, h) = (b.width as usize, b.height as usize);
    let around = (sigma * 3.0 / z as f32).ceil() as usize;
    let (sw, sh) = (w.div_ceil(z) + 2 * around, h.div_ceil(z) + 2 * around);
    let mut small = Bitmap { width: sw as u32, height: sh as u32, pixels: Vec::with_capacity(sw * sh), opaque: false };
    let place = |i: usize, n: usize| {
        // The picture goes on as its mirror.
        let i = (i as i64 - around as i64).unsigned_abs() as usize * z;
        let i = i % (2 * n);
        if i >= n { 2 * n - 1 - i } else { i }
    };
    let columns: Vec<_> = (0..sw).map(|x| place(x, w)).collect();
    for y in 0..sh {
        let from = &b.pixels[place(y, h) * w..][..w];
        if z == 1 {
            small.pixels.extend(columns.iter().map(|x| from[*x]));
            continue;
        }
        small.pixels.extend(columns.iter().map(|x| {
            // The mean of some neighbours, or thin lines would flicker.
            let part = &from[*x..(x + z).min(w)];
            let sum = part.iter().fold([0; 4], |s: [u32; 4], p| {
                let p = p.to_le_bytes();
                std::array::from_fn(|i| s[i] + p[i] as u32)
            });
            u32::from_le_bytes(sum.map(|v| (v / part.len() as u32) as u8))
        }));
    }
    pixels::blur(&mut small, sigma / z as f32);
    if z == 1 {
        for (to, from) in b.pixels.chunks_exact_mut(w).zip(small.pixels.chunks_exact(sw).skip(around)) {
            to.copy_from_slice(&from[around..][..w]);
        }
        return;
    }
    let small: Vec<_> = small.pixels.iter().map(|p| p.to_le_bytes()).collect();
    let mut large = vec![[0; 4]; w * h];
    pixels::enlarge(&small, (sw, sh), &mut large, w, |i| {
        let v = (i as f32 + 0.5) / z as f32 - 0.5 + around as f32;
        (v as usize, (v.fract() * 256.0) as u32)
    });
    b.pixels.iter_mut().zip(large).for_each(|(p, l)| *p = u32::from_le_bytes(l));
}

fn premultiplied(rgb: u32, alpha: u32) -> u32 {
    blend(0, rgb, alpha) | alpha << 24
}

fn clip_layer(b: &mut Bitmap, clip: &Clip, (x, y): (f32, f32), (w, h): (f32, f32), k: f32, s: &ComputedStyle) {
    let (from, (w, h)) = crate::layout::area_of(clip.around, s, w, h);
    let (x, y) = (x + from.0 * k, y + from.1 * k);
    if let Basic::Inset(sides, radii) = &clip.shape {
        let s: [f32; 4] = std::array::from_fn(|i| sides[i].resolve(if i % 2 == 0 { h } else { w }) * k);
        let r = Rect {
            x0: (x + s[3]).snap().px(),
            y0: (y + s[0]).snap().px(),
            x1: (x + w * k - s[1]).snap().px(),
            y1: (y + h * k - s[2]).snap().px(),
        };
        let radii = radii.each_ref().map(|r| r.resolve(w) * k);
        let width = b.width as usize;
        for (y, row) in b.pixels.chunks_exact_mut(width.max(1)).enumerate() {
            let (from, to) = whole_span(r, &radii, y as i32);
            for (x, p) in (0..).zip(row).filter(|(x, _)| *x < from || *x >= to) {
                *p = pixels::scale_alpha(*p, (coverage(r, &radii, x, y as i32) * 255.0) as u32);
            }
        }
        return;
    }
    let line = clip.shape.outline(w, h).map(|p| Curve::new(&p));
    let parts = line.iter().flat_map(|l| l.parts()).map(|part| part.map(|p| (x + p.x * k, y + p.y * k)).collect());
    pixels::clip_polygon(b, &parts.collect::<Vec<_>>(), clip.shape.is_odd());
}

/// Everything a page needs to become pixels.
pub struct Painter<'a> {
    pub fonts: &'a FontContext,
    pub images: &'a Arc<ImageCache>,
    pub layout: &'a Layout,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    pub scrolls: &'a Scrolls,
    pub stash: Option<&'a Stash>,
}

/// Keeps pictures of boxes with expensive effects, for as long as those stay
/// the same.
pub struct Stash {
    kept: Mutex<Stashed>,
    /// Less time than this for one box is not worth the memory.
    pub least: Duration,
}

impl Default for Stash {
    fn default() -> Self {
        Stash { kept: Mutex::default(), least: Duration::from_millis(1) }
    }
}

#[derive(Default)]
struct Stashed {
    /// Counts what was painted.
    round: u64,
    all: Vec<Kept>,
}

type Pictures = HashMap<Arc<str>, Arc<ImageData>>;

/// Whether more pictures have come than those for the backgrounds and masks
/// in this box.
fn has_same_images(f: &Fragment, a: &Pictures, b: &Pictures) -> bool {
    let layers = f.style.layers.iter().chain(&f.style.mask);
    let same = |u: &Arc<str>| a.get(u).map(Arc::as_ptr) == b.get(u).map(Arc::as_ptr);
    layers.flat_map(|l| l.urls()).all(same) && f.children.iter().all(|c| has_same_images(&c.frag, a, b))
}

struct Kept {
    frag: Arc<Fragment>,
    images: Arc<Pictures>,
    scale: f32,
    /// Where it begins inside of a pixel.
    part: (f32, f32),
    first: u64,
    last: u64,
    bitmap: Arc<OnceLock<Option<Bitmap>>>,
}

impl Stash {
    fn lock(&self) -> std::sync::MutexGuard<'_, Stashed> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Something new is painted, `size` pixels large.
    fn next(&self, size: usize) {
        let mut s = self.lock();
        s.round += 1;
        s.all.sort_by_key(|k| std::cmp::Reverse(k.last));
        let (mut room, mut empty) = (3 * size, 0);
        s.all.retain(|k| {
            let own = k.bitmap.get().and_then(|b| b.as_ref()).map_or(0, |b| b.pixels.len());
            // Most are seen only once, and must not drive out the others.
            if own == 0 {
                empty += 1;
                return empty <= 30;
            }
            let fits = own <= room;
            room = room.saturating_sub(own);
            fits
        });
    }

    pub fn memory(&self) -> usize {
        let bitmaps = |k: &Kept| k.bitmap.get().and_then(|b| b.as_ref()).map_or(0, |b| b.pixels.len() * 4);
        self.lock().all.iter().map(bitmaps).sum()
    }
}

/// A painter with the settings of the box being painted.
#[derive(Clone, Copy)]
struct Pass<'a> {
    fonts: &'a FontContext,
    images: &'a Arc<ImageCache>,
    layout: &'a Layout,
    scale: f32,
    scrolls: &'a Scrolls,
    stash: Option<&'a Stash>,
    /// Vertical range of the surrounding scroll area, for sticky boxes.
    port: (f32, f32),
    /// Where the page begins that is seen.
    window: (f32, f32),
    /// Paints only text, in black, to be used as a stencil.
    stencil: bool,
}

/// A clip with round corners, inside of others. Drawing itself only knows
/// rectangles: what lies under the corners is put back afterwards.
struct Rounded {
    rect: Rect,
    radii: [f32; 4],
    up: Option<Rc<Rounded>>,
}

/// Pixels as they were before something was drawn over them.
struct Corner {
    rect: Rect,
    /// Middle and radius of the circle the corner belongs to.
    circle: (f32, f32, f32),
    pixels: Vec<u32>,
}

/// Remembers the corners of all these clips, the innermost first.
fn keep_corners(canvas: &Canvas, clip: Option<&Rc<Rounded>>) -> Vec<Corner> {
    let mut out = Vec::new();
    for c in std::iter::successors(clip, |c| c.up.as_ref()) {
        let r = c.rect;
        for (i, radius) in c.radii.iter().enumerate().filter(|(_, v)| **v > 0.5) {
            let (left, top) = (i == 0 || i == 3, i < 2);
            let size = radius.ceil().px();
            let (x, y) = (if left { r.x0 } else { r.x1 - size }, if top { r.y0 } else { r.y1 - size });
            let rect = Rect::new(x, y, size, size).intersect(canvas.clip).intersect(r);
            if rect.is_empty() {
                continue;
            }
            let middle = |low: bool, a: i32, b: i32| if low { a as f32 + radius } else { b as f32 - radius };
            let circle = (middle(left, r.x0, r.x1), middle(top, r.y0, r.y1), *radius);
            let row = |y: i32| {
                let start = ((y - canvas.top) * canvas.width) as usize;
                &canvas.pixels[start + rect.x0 as usize..start + rect.x1 as usize]
            };
            let pixels = (rect.y0..rect.y1).flat_map(row).copied().collect();
            out.push(Corner { rect, circle, pixels });
        }
    }
    out
}

fn restore_corners(canvas: &mut Canvas, all: Vec<Corner>) {
    for c in all {
        let (r, (mx, my, radius)) = (c.rect, c.circle);
        let width = (r.x1 - r.x0) as usize;
        for (y, old) in (r.y0..r.y1).zip(c.pixels.chunks_exact(width)) {
            let dy = y as f32 + 0.5 - my;
            for (x, (new, old)) in (r.x0..).zip(canvas.row(y, r.x0, r.x1).iter_mut().zip(old)) {
                let dx = x as f32 + 0.5 - mx;
                let inside = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                if inside < 1.0 && *new != *old {
                    let k = (inside * 256.0) as u32;
                    let mix = |a: u32, b: u32| (a * k + b * (256 - k)) >> 8 & 0x00FF_00FF;
                    let (a, b) = (*new, *old);
                    *new = mix(a & 0x00FF_00FF, b & 0x00FF_00FF) | mix(a >> 8 & 0x00FF_00FF, b >> 8 & 0x00FF_00FF) << 8;
                }
            }
        }
    }
}

/// Collected out of paint order because of `z-index` or positioning.
struct Raised<'f> {
    z: i32,
    frag: &'f Arc<Fragment>,
    x: f32,
    y: f32,
    opacity: f32,
    clip: Rect,
    port: (f32, f32),
    /// Its raised descendants stand in the same list.
    flat: bool,
    round: Option<Rc<Rounded>>,
}

impl Raised<'_> {
    /// Where a blurred box begins inside of a pixel cannot be seen. So one
    /// that moves slowly stays the same picture.
    fn settled(&self, scale: f32) -> Self {
        let is_soft = |f: &Filter| matches!(f, Filter::Blur(b) if b * scale >= 2.0);
        let is_soft = self.frag.style.filter.iter().flat_map(|l| l.iter()).any(is_soft);
        let place = |v: f32| if is_soft { v.round() } else { v };
        Raised { x: place(self.x), y: place(self.y), round: self.round.clone(), ..*self }
    }
}

/// Fewer pixels than this are not worth a thread.
const BAND: i32 = 80_000;

impl Painter<'_> {
    /// The same as `page` for a whole picture, or the part of it in `clip`,
    /// with several threads. Returns where films and frames are.
    pub fn page_at_once(
        &self,
        pixels: &mut [u32],
        (w, h): (i32, i32),
        scroll: f32,
        clip: Rect,
        ground: Ground,
    ) -> Seen {
        let area = Rect::new(0, 0, w, h);
        let clip = clip.intersect(area);
        if clip.is_empty() {
            return Seen::default();
        }
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) as i32;
        let rows = clip.y1 - clip.y0;
        // Boxes that show what is below in another way need some more of it, and
        // may lie over each other.
        if let Some(s) = self.stash {
            s.next(w as usize * h as usize);
        }
        let (pass, at) = self.pass(area, scroll);
        let mut around = pass.reach(&self.layout.root, at, Some(clip));
        for c in &self.layout.fixed {
            around = around.max(pass.reach(&c.frag, (c.x * self.scale, c.y * self.scale), Some(clip)));
        }
        let around = 2 * around;
        let count = ((clip.x1 - clip.x0) * rows / BAND).min(rows / (around + 1)).clamp(1, cores);
        let mut rest = &mut pixels[(clip.y0 * w) as usize..(clip.y1.max(clip.y0) * w) as usize];
        let mut bands = Vec::new();
        for i in 0..count {
            let (y0, y1) = (clip.y0 + rows * i / count, clip.y0 + rows * (i + 1) / count);
            let (own, next) = rest.split_at_mut(((y1 - y0) * w) as usize);
            rest = next;
            bands.push((own, Rect { y0, y1, ..clip }));
        }
        let work = |own: &mut [u32], part: Rect| {
            let clip = part.grown(around).intersect(area);
            let mut more = if around > 0 { vec![0; ((clip.y1 - clip.y0) * w) as usize] } else { Vec::new() };
            let mut c = Canvas {
                pixels: if around > 0 { &mut more } else { &mut *own },
                width: w,
                height: h,
                clip,
                top: clip.y0,
                layer: ground != Ground::White,
                films: Vec::new(),
                glass: Vec::new(),
                frames: Vec::new(),
                depth: 0,
            };
            if ground == Ground::Clear {
                for y in clip.y0..clip.y1 {
                    c.row(y, clip.x0, clip.x1).fill(0);
                }
            }
            self.page(&mut c, scroll, area, ground != Ground::Clear);
            let mut seen = Seen { films: c.films, glass: c.glass, frames: c.frames };
            if around > 0 {
                for y in part.y0..part.y1 {
                    let row = |top: i32| ((y - top) * w + part.x0) as usize..((y - top) * w + part.x1) as usize;
                    own[row(part.y0)].copy_from_slice(&more[row(clip.y0)]);
                }
                seen.films.iter_mut().for_each(|f| *f = f.intersect(part));
                seen.films.retain(|f| !f.is_empty());
                seen.frames.iter_mut().for_each(|f| f.clip = f.clip.intersect(part));
                seen.frames.retain(|f| !f.clip.is_empty());
            }
            seen
        };
        static CREW: Crew = Crew::new("paint");
        let bands: Vec<_> = bands.into_iter().map(|b| Mutex::new((Some(b), Seen::default()))).collect();
        CREW.each(bands.len(), &|i| {
            let mut band = bands[i].lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((own, part)) = band.0.take() {
                band.1 = work(own, part);
            }
        });
        let mut all = Seen::default();
        for b in bands {
            let seen = b.into_inner().unwrap_or_else(PoisonError::into_inner).1;
            all.films.extend(seen.films);
            all.glass.extend(seen.glass);
            all.frames.extend(seen.frames);
        }
        // A film may lie in several bands.
        let mut out: Vec<Rect> = Vec::new();
        for f in all.films {
            match out.iter_mut().find(|o| (o.x0, o.x1) == (f.x0, f.x1) && (o.y1 == f.y0 || o.y0 == f.y1)) {
                Some(o) => *o = o.union(f),
                None => out.push(f),
            }
        }
        let mut frames: Vec<Place> = Vec::new();
        for f in all.frames {
            match frames.iter_mut().find(|o| o.number == f.number && o.remote.is_none()) {
                Some(o) => o.clip = o.clip.union(f.clip),
                None => frames.push(f),
            }
        }
        Seen { films: out, glass: all.glass, frames }
    }

    /// The start of painting in `area`, and where the page begins.
    fn pass(&self, area: Rect, scroll: f32) -> (Pass<'_>, (f32, f32)) {
        let (x, y) = (area.x0 as f32, area.y0 as f32);
        // Snap scrolling to device pixels, or text would shimmer.
        let top = y - (scroll * self.scale).round();
        let left = x + (crate::layout::left_of(self.scrolls) * self.scale).round();
        let pass = Pass {
            fonts: self.fonts,
            images: self.images,
            layout: self.layout,
            scale: self.scale,
            scrolls: self.scrolls,
            stash: self.stash,
            port: (area.y0 as f32, area.y1 as f32),
            window: (x, y),
            stencil: false,
        };
        (pass, (left, top))
    }

    /// Paints the part of the page that starts `scroll` CSS pixels from the top
    /// into `area` of the canvas.
    pub fn page(&self, canvas: &mut Canvas, scroll: f32, area: Rect, on_white: bool) {
        let layout = self.layout;
        self.images.set_scale(self.scale);
        let old = canvas.push_clip(area);
        let (x, y) = (area.x0 as f32, area.y0 as f32);
        let (pass, (left, top)) = self.pass(area, scroll);
        // While a film is running, often nothing else has to be painted.
        let hidden = pass.film_covers(&layout.root, left, top, canvas.clip, false);
        if !hidden && on_white {
            canvas.fill(area, Color::WHITE);
        }
        if !hidden {
            canvas.fill(area, layout.background);
        }
        if let Some((_, s)) = layout.canvas.as_ref().filter(|_| !hidden)
            && let Some(l) = &s.layers
        {
            let size = |v: f32| (v * self.scale).round().px();
            let whole = Rect::new(
                left.px(),
                top.px(),
                size(layout.root.w.max(layout.width)),
                size(layout.height.max(layout.root.h)),
            );
            pass.layers(canvas, l, whole, s, [0.0; 4], 1.0);
        }
        let fixed = layout
            .fixed_in_order()
            .into_iter()
            .map(|(c, place)| {
                let Child { x: cx, y: cy, frag } = c;
                let (z, clip) = (frag.over.unwrap_or(frag.z()), canvas.clip);
                let (x, y) = (x + cx * self.scale, y + cy * self.scale);
                let port = pass.port;
                (place, Raised { z, frag, x, y, opacity: frag.fade, clip, port, flat: false, round: None })
            })
            .collect();
        let root = &layout.root;
        let mut raised = Vec::new();
        let key = |r: &Raised| (r.z, r.frag.node);
        if let Some(first) = root.children.first() {
            pass.collect_child(root, first, (left, top), 1.0, [(canvas.clip, None); 2], &mut raised);
        }
        raised.sort_by_key(|r| r.z);
        for (c, place) in layout.over() {
            let mut own = Vec::new();
            pass.collect_child(root, c, (left, top), 1.0, [(canvas.clip, None); 2], &mut own);
            own.sort_by_key(|r| r.z);
            layout.weave(&mut raised, own.into_iter().map(|r| (place, r)).collect(), key);
        }
        layout.weave(&mut raised, fixed, key);
        pass.stack(canvas, root, (left, top), 1.0, raised);
        canvas.clip = old;
    }
}

/// Whether a box is painted after the ordinary ones around it.
pub fn is_raised(f: &Fragment) -> bool {
    // Text fragments carry the style of the element they belong to.
    f.is_box() && (f.style.is_positioned() || f.style.layer.is_some() || f.style.opacity < 1.0 || has_effects(f))
}

/// Whether nothing inside of a raised box can get between those outside.
pub fn is_context(f: &Fragment) -> bool {
    let s = &f.style;
    let pinned = matches!(s.position, Position::Fixed | Position::Sticky);
    pinned || s.is_positioned() && s.z_index.is_some() || s.layer.is_some() || s.opacity < 1.0 || has_effects(f)
}

/// Whether painting this box needs its own layer or coordinates.
pub fn has_effects(f: &Fragment) -> bool {
    let s = &f.style;
    s.transform.is_some() || s.filter.is_some() || s.clip_path.is_some() || masks_content(f)
}

/// Whether something in this box may lie over something else in it, so that it
/// can only become translucent as a whole.
fn is_piled(f: &Fragment) -> bool {
    fn look(f: &Fragment, boxes: &mut u32, texts: &mut bool) -> bool {
        if f.lasts {
            *boxes += 1;
            return *boxes > 1 || *texts;
        }
        match f.kind {
            FragmentKind::Text { .. } => *texts = true,
            FragmentKind::Image(..) => *boxes += 1,
            FragmentKind::Box => *boxes += u32::from(is_decorated(&f.style)),
            FragmentKind::Anonymous => {}
        }
        *boxes > 1 || *boxes == 1 && *texts || f.children.iter().any(|c| look(&c.frag, boxes, texts))
    }
    f.mixes && is_context(f) || f.style.opacity < 1.0 && look(f, &mut 0, &mut false)
}

/// Whether the box itself can be seen.
pub fn is_decorated(s: &ComputedStyle) -> bool {
    s.background_color().alpha() > 0
        || s.layers.is_some()
        || s.shadows.is_some()
        || s.outline.is_some()
        || s.borders() != [0.0; 4]
}

/// Masks on empty boxes are icons and take the short way in `decoration`.
fn masks_content(f: &Fragment) -> bool {
    f.style.mask.as_ref().is_some_and(|m| {
        let gradient = m.images.iter().any(|i| matches!(i, background::Image::Gradient(_)));
        // Icons have one colour, and no picture of their own.
        m.has_image()
            && (gradient
                || f.style.layers.is_some()
                || m.is_composed()
                || !f.children.is_empty()
                || !matches!(f.kind, FragmentKind::Box))
    })
}

impl Pass<'_> {
    fn stacking_context(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32) {
        let mut raised = Vec::new();
        let clip = canvas.clip;
        // First pass finds positioned descendants without painting anything.
        self.collect(f, x, y, opacity * f.style.opacity, clip, None, &mut raised, true);
        raised.sort_by_key(|r| r.z);
        self.stack(canvas, f, (x, y), opacity, raised);
    }

    /// The same with the boxes that lie above or below the rest, in their order.
    fn stack(&self, canvas: &mut Canvas, f: &Fragment, (x, y): (f32, f32), opacity: f32, raised: Vec<Raised>) {
        let clip = canvas.clip;
        let split = raised.partition_point(|r| r.z < 0);
        // Whatever lies below a film cannot be seen.
        let seen = |r: &Raised| {
            let is_plain = r.opacity >= 1.0 && r.round.is_none() && r.clip.intersect(clip) == clip;
            is_plain && self.film_covers(r.frag, r.x, r.y, clip, r.flat)
        };
        if !self.stencil
            && let Some(top) = raised.iter().rposition(seen)
        {
            for r in &raised[top..] {
                self.raise(canvas, r);
            }
            canvas.clip = clip;
            return;
        }
        if split > 0 {
            // Below the content but above this element's own background.
            self.own(canvas, f, x, y, opacity * f.style.opacity);
        }
        for r in &raised[..split] {
            self.raise(canvas, r);
        }
        // It was visible before it was moved to this place, which `flow` cannot know.
        self.contents(canvas, f, x, y, opacity, split == 0);
        for r in &raised[split..] {
            self.raise(canvas, r);
        }
        canvas.clip = clip;
    }

    /// Whether a film in this box hides all that lies below, in all of `clip`.
    /// `flat`: raised boxes in it are painted at another time.
    fn film_covers(&self, f: &Fragment, x: f32, y: f32, clip: Rect, flat: bool) -> bool {
        let s = &f.style;
        let is_box = f.is_box();
        if clip.is_empty() || !self.visible(f, x, y, clip) {
            return false;
        }
        if is_box && (s.opacity < 1.0 || s.blend != Blend::Normal || has_effects(f)) {
            return false;
        }
        let rect = self.rect(f, x, y);
        let round = || f.style.radius.iter().any(|r| r.resolve(f.w) > 0.0);
        if let FragmentKind::Image(data, place) = &f.kind {
            return !s.hidden
                && !round()
                && self
                    .film_place(f, data, place, x, y)
                    .is_some_and(|(r, t, _)| r.intersect(t).intersect(clip) == clip);
        }
        if is_box && s.clip && (round() || self.padding_rect(f, rect).intersect(clip) != clip) {
            return false;
        }
        let pass = self.inside(f, rect);
        f.children.iter().filter(|c| !(flat && is_raised(&c.frag))).any(|c| {
            let (cx, cy) = f.place(c, (x, y), self.scale, pass.port, self.scrolls);
            pass.film_covers(&c.frag, cx, cy, clip, flat)
        })
    }

    /// How far around `clip` the picture has to be known because of boxes that
    /// blur what is below. No `clip`: such a box may be anywhere.
    fn reach(&self, f: &Fragment, (x, y): (f32, f32), clip: Option<Rect>) -> i32 {
        if !f.glass || clip.is_some_and(|c| !self.visible(f, x, y, c) || self.film_covers(f, x, y, c, false)) {
            return 0;
        }
        let rect = self.rect(f, x, y);
        let clip = clip.filter(|_| !(f.is_box() && has_effects(f)));
        let is_here = f.is_box() && clip.is_none_or(|c| !c.intersect(rect).is_empty());
        let own = if is_here { blur_reach(f, self.scale) } else { 0 };
        let pass = self.inside(f, rect);
        let inner = f.children.iter().filter(|c| c.frag.glass).map(|c| {
            let at = f.place(c, (x, y), self.scale, pass.port, self.scrolls);
            pass.reach(&c.frag, at, clip)
        });
        inner.fold(own, i32::max)
    }

    /// The box of a film, where its picture is, and whether nothing else is
    /// painted there. `None` if there is no picture.
    fn film_place(
        &self,
        f: &Fragment,
        data: &ImageData,
        place: &[f32; 4],
        x: f32,
        y: f32,
    ) -> Option<(Rect, Rect, bool)> {
        let surface = data.surface()?;
        surface.picture().filter(|_| surface.poster().is_none())?;
        let [ix, iy, iw, ih] = *place;
        let r = Rect {
            x0: (x + ix * self.scale).snap().px(),
            y0: (y + iy * self.scale).snap().px(),
            x1: (x + (ix + iw) * self.scale).snap().px(),
            y1: (y + (iy + ih) * self.scale).snap().px(),
        };
        let alone = surface.said().is_empty() && !surface.bar().is_some_and(|b| b.shown);
        Some((r, fit_object(&f.style, (data.width as f32, data.height as f32), r, self.scale), alone))
    }

    fn raise(&self, canvas: &mut Canvas, r: &Raised) {
        let s = &r.frag.style;
        if r.opacity * s.opacity <= 0.0 || r.frag.is_away() {
            return;
        }
        if !self.stencil && r.frag.is_box() {
            let is_plain = r.opacity >= 1.0 && r.round.is_none() && r.clip.intersect(canvas.clip) == canvas.clip;
            let is_hidden = || is_plain && self.film_covers(r.frag, r.x, r.y, canvas.clip, r.flat);
            if s.backdrop.is_some() && !is_hidden() {
                self.glass(canvas, r);
            }
            if s.blend != Blend::Normal {
                return self.blended(canvas, r);
            }
        }
        self.raise_plainly(canvas, r);
    }

    /// Changes what lies below of a box.
    fn glass(&self, canvas: &mut Canvas, r: &Raised) {
        let (f, k) = (r.frag, self.scale);
        // Only where it is easy to tell what lies below.
        let moved = match f.matrix() {
            None => (0.0, 0.0),
            Some(m) if m == effects::shift(m[4], m[5]) => (m[4] * k, m[5] * k),
            Some(_) => return,
        };
        let rect = self.rect(f, r.x + moved.0, r.y + moved.1);
        let inside = Rect::new(0, 0, canvas.width, canvas.height);
        // The boxes around may cut something off, but what lies below there still
        // has a part in it.
        let (old, whole) = (canvas.clip, rect.intersect(inside));
        let mut area = whole.intersect(old);
        if area.intersect(r.clip).is_empty() {
            return;
        }
        let over_film = canvas.films.iter().any(|f| !f.intersect(whole).is_empty());
        canvas.glass.push(Glass { node: f.node, area: whole, reach: blur_reach(f, k), over_film });
        // Strong blurs work with squares, which should be the same each time.
        let blurs = f.style.backdrop.iter().flat_map(|l| l.iter()).filter_map(|b| match b {
            Filter::Blur(v) => Some(blur_step(v * k) as i32),
            _ => None,
        });
        let step = blurs.max().unwrap_or(1);
        area.x0 += (whole.x0 - area.x0).rem_euclid(step);
        area.y0 += (whole.y0 - area.y0).rem_euclid(step);
        if area.is_empty() {
            return;
        }
        let radii = self.radii(f);
        let frame = radii.iter().any(|r| *r > 0.0).then_some((rect, radii));
        let (w, h) = (area.x1 - area.x0, area.y1 - area.y0);
        let solid = if canvas.layer { 0 } else { 0xFF00_0000 };
        let mut pixels = Vec::with_capacity(w as usize * h as usize);
        for y in area.y0..area.y1 {
            pixels.extend(canvas.row(y, area.x0, area.x1).iter().map(|p| *p | solid));
        }
        let mut b = Bitmap { width: w as u32, height: h as u32, pixels, opaque: false };
        for filter in f.style.backdrop.iter().flat_map(|l| l.iter()) {
            match filter {
                Filter::Blur(v) => blur_inside(&mut b, v * k),
                other => pixels::recolor(&mut b, other),
            }
        }
        canvas.clip = area.intersect(r.clip);
        canvas.bitmap(&b, area.x0, area.y0, frame, r.opacity * f.style.opacity);
        canvas.clip = old;
    }

    /// Paints a box whose colours are mixed with those below.
    fn blended(&self, canvas: &mut Canvas, r: &Raised) {
        let (f, k) = (r.frag, self.scale);
        let ink = f.outer_ink();
        let area = Rect {
            x0: (r.x + ink[0] * k).floor().px() - 1,
            y0: (r.y + ink[1] * k).floor().px() - 1,
            x1: (r.x + ink[2] * k).ceil().px() + 1,
            y1: (r.y + ink[3] * k).ceil().px() + 1,
        };
        let area = area.intersect(canvas.clip).intersect(r.clip);
        if area.is_empty() {
            return;
        }
        let (dx, dy) = (area.x0 as f32, area.y0 as f32);
        let pass = self.shifted(dx, dy);
        let l = layer(area, |c| {
            let moved = Raised {
                x: r.x - dx,
                y: r.y - dy,
                clip: c.clip,
                port: (r.port.0 - dy, r.port.1 - dy),
                round: None,
                ..*r
            };
            pass.raise_plainly(c, &moved);
        });
        let is_layer = canvas.layer;
        let (solid, mask) = if is_layer { (0, u32::MAX) } else { (0xFF00_0000, 0x00FF_FFFF) };
        for (y, from) in (area.y0..).zip(l.pixels.chunks_exact(l.width.max(1) as usize)) {
            let row = canvas.row(y, area.x0, area.x1);
            // One loop for each of the most common ones is many times faster.
            match f.style.blend {
                Blend::Lighten => mix_row(row, from, solid, mask, |a, b| mixed(a, b, Blend::Lighten)),
                Blend::Multiply => mix_row(row, from, solid, mask, |a, b| mixed(a, b, Blend::Multiply)),
                Blend::Screen => mix_row(row, from, solid, mask, |a, b| mixed(a, b, Blend::Screen)),
                Blend::Plus => add_row(row, from, solid, mask),
                Blend::Overlay => mix_row(row, from, solid, mask, |a, b| mixed(a, b, Blend::Overlay)),
                Blend::Color => mix_row(row, from, solid, mask, |a, b| mixed(a, b, Blend::Color)),
                how => mix_row(row, from, solid, mask, |a, b| mixed(a, b, how)),
            }
        }
        spare::give(l.pixels);
    }

    fn raise_plainly(&self, canvas: &mut Canvas, r: &Raised) {
        let old = std::mem::replace(&mut canvas.clip, r.clip);
        let pass = Pass { port: r.port, ..*self };
        let corners = if self.stencil { Vec::new() } else { keep_corners(canvas, r.round.as_ref()) };
        if r.flat {
            pass.flow(canvas, r.frag, r.x, r.y, r.opacity, true);
        } else if (has_effects(r.frag) || r.frag.lasts) && !self.stencil {
            pass.kept_effects(canvas, r);
        } else if is_piled(r.frag) && !self.stencil {
            pass.faded(canvas, r.frag, (r.x, r.y), r.opacity);
        } else {
            pass.stacking_context(canvas, r.frag, r.x, r.y, r.opacity);
        }
        restore_corners(canvas, corners);
        canvas.clip = old;
    }

    /// Paints a box that is translucent as a whole.
    fn faded(&self, canvas: &mut Canvas, f: &Fragment, (x, y): (f32, f32), opacity: f32) {
        let k = self.scale;
        let area = Rect {
            x0: (x + f.ink[0] * k).floor().px() - 1,
            y0: (y + f.ink[1] * k).floor().px() - 1,
            x1: (x + f.ink[2] * k).ceil().px() + 1,
            y1: (y + f.ink[3] * k).ceil().px() + 1,
        };
        let area = area.intersect(canvas.clip);
        if area.is_empty() {
            return;
        }
        let (dx, dy) = (area.x0 as f32, area.y0 as f32);
        let pass = self.shifted(dx, dy);
        let mut seen = Seen::default();
        let own = f.style.opacity;
        let l = layer(area, |c| {
            // What it would do to each part of it comes at the end instead.
            pass.stacking_context(c, f, x - dx, y - dy, 1.0 / own);
            let films = std::mem::take(&mut c.films);
            seen = Seen { films, glass: std::mem::take(&mut c.glass), frames: std::mem::take(&mut c.frames) };
        });
        canvas.bitmap(&l, area.x0, area.y0, None, opacity * own);
        spare::give(l.pixels);
        canvas.films.extend(seen.films.into_iter().map(|r| r.moved(area.x0, area.y0)));
        canvas.glass.extend(seen.glass.into_iter().map(|g| Glass { area: g.area.moved(area.x0, area.y0), ..g }));
        for p in seen.frames {
            let (clip, area) = (p.clip.moved(area.x0, area.y0), p.area.moved(area.x0, area.y0));
            let below = if p.remote.is_some() { canvas.open(clip, true) } else { None };
            canvas.frames.push(Place { below, clip, area, ..p });
        }
    }

    /// The same as `with_effects`, with a picture from the last time if nothing
    /// has changed in the box.
    fn kept_effects(&self, canvas: &mut Canvas, r: &Raised) {
        let Some(stash) = self.stash else { return self.with_effects(canvas, &r.settled(self.scale)) };
        let (f, k) = (r.frag, self.scale);
        let r = &r.settled(k);
        let part = (r.x - r.x.floor(), r.y - r.y.floor());
        let near = |a: f32, b: f32| (a - b).abs() < 0.004;
        let same = |o: &Kept| {
            o.frag.node == f.node
                && is_same_picture(&o.frag, f)
                && (Arc::ptr_eq(&o.images, &self.layout.images) || has_same_images(f, &o.images, &self.layout.images))
                && o.scale == k
                && near(o.part.0, part.0)
                && near(o.part.1, part.1)
        };
        let mut all = stash.lock();
        let round = all.round;
        let Some(kept) = all.all.iter_mut().find(|o| same(o)) else {
            drop(all);
            let start = Instant::now();
            self.with_effects(canvas, r);
            if start.elapsed() >= stash.least && self.is_steady(f) {
                let mut all = stash.lock();
                if !all.all.iter().any(same) {
                    let (frag, images, bitmap) = (f.clone(), self.layout.images.clone(), Arc::default());
                    all.all.push(Kept { frag, images, scale: k, part, first: round, last: round, bitmap });
                }
            }
            return;
        };
        kept.last = round;
        // The next layout most often has the same one, and comparing is easier then.
        if !Arc::ptr_eq(&kept.frag, f) {
            kept.frag = f.clone();
        }
        if !Arc::ptr_eq(&kept.images, &self.layout.images) {
            kept.images = self.layout.images.clone();
        }
        let bitmap = kept.bitmap.clone();
        // Many things are painted only once.
        let is_new = kept.first == round && bitmap.get().is_none();
        drop(all);
        let glow = f.style.filter_reach();
        let ink = f.outer_ink();
        let area = Rect {
            x0: (part.0 + (ink[0] - glow) * k).floor().px() - 1,
            y0: (part.1 + (ink[1] - glow) * k).floor().px() - 1,
            x1: (part.0 + (ink[2] + glow) * k).ceil().px() + 1,
            y1: (part.1 + (ink[3] + glow) * k).ceil().px() + 1,
        };
        let size = i64::from(area.x1 - area.x0) * i64::from(area.y1 - area.y0);
        let settled = self.images.settled();
        // The canvas may only be a small part of the window.
        let v = self.layout.viewport;
        let most = 2.0 * v.width * v.height * k * k;
        if is_new || settled.is_none() || size as f32 > most {
            return self.with_effects(canvas, r);
        }
        let made = bitmap.get_or_init(|| {
            let pass = Pass { stash: None, port: (f32::MIN, f32::MAX), window: (0.0, 0.0), ..*self };
            let (z, frag, port, flat) = (r.z, r.frag, r.port, r.flat);
            let make = |area: Rect| {
                layer(area, |c| {
                    let (x, y) = (part.0 - area.x0 as f32, part.1 - area.y0 as f32);
                    let r = Raised { z, frag, x, y, opacity: 1.0, clip: c.clip, port, flat, round: None };
                    pass.with_effects(c, &r);
                })
            };
            // The other painters wait for it meanwhile.
            let rows = area.y1 - area.y0;
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) as i32;
            let count = (size as i32 / BAND).clamp(1, cores);
            let band = |i: i32| Rect { y0: area.y0 + rows * i / count, y1: area.y0 + rows * (i + 1) / count, ..area };
            let b = std::thread::scope(|s| {
                let rest: Vec<_> = (1..count).map(|i| (i, s.spawn(move || make(band(i))))).collect();
                let mut b = make(band(0));
                for (i, t) in rest {
                    let more = t.join().unwrap_or_else(|_| make(band(i)));
                    b.pixels.extend(more.pixels);
                    b.height += more.height;
                }
                b
            });
            // Without a picture that has just been asked for it is not worth much.
            (self.images.settled() == settled).then_some(b)
        });
        match made {
            Some(b) => {
                let (x, y) = (r.x.floor().px() + area.x0, r.y.floor().px() + area.y0);
                canvas.bitmap(b, x, y, None, r.opacity);
            }
            None => {
                stash.lock().all.retain(|o| !Arc::ptr_eq(&o.bitmap, &bitmap));
                self.with_effects(canvas, r);
            }
        }
    }

    /// Whether it looks the same each time, wherever it is.
    fn is_steady(&self, f: &Fragment) -> bool {
        if f.glass || f.still || f.sticks || f.is_box() && f.style.moves {
            return false;
        }
        let is_still = |l: &Arc<Layers>| {
            !l.images.iter().any(|i| match i {
                background::Image::Url(u) => self.layout.images.get(u).is_some_and(|d| d.is_live()),
                _ => false,
            })
        };
        !matches!(&f.kind, FragmentKind::Image(d, _) if d.is_live())
            && f.style.layers.iter().chain(&f.style.mask).all(is_still)
            && f.children.iter().all(|c| self.is_steady(&c.frag))
    }

    /// Paints a box that is transformed, filtered, clipped or masked.
    fn with_effects(&self, canvas: &mut Canvas, r: &Raised) {
        let (f, k) = (r.frag, self.scale);
        let s = &f.style;
        let matrix = f.matrix();
        let plain = s.filter.is_none() && s.clip_path.is_none() && !masks_content(f);
        if let Some(m) = matrix
            .filter(|m| plain && m[1] == 0.0 && m[2] == 0.0 && m[0] == m[3] && m[0] > 0.0 && m[6..] == [0.0, 0.0, 1.0])
        {
            // Moving and uniform scaling need no detour and stay sharp.
            let pass = Pass { scale: k * m[0], ..*self };
            let at = (r.x + m[4] * k, r.y + m[5] * k);
            if is_piled(f) {
                return pass.faded(canvas, f, at, r.opacity);
            }
            return pass.stacking_context(canvas, f, at.0, at.1, r.opacity);
        }
        // Neither does moving alone, whatever comes on top of it.
        let moved = matrix.filter(|m| *m == effects::shift(m[4], m[5])).map(|m| (m[4] * k, m[5] * k));
        let matrix = matrix.filter(|_| moved.is_none());
        let (dx, dy) = moved.unwrap_or_default();
        let at = (r.x + dx, r.y + dy);
        // A strongly blurred box is painted small and enlarged afterwards.
        let blurs = s.filter.iter().flat_map(|l| l.iter()).map(|f| if let Filter::Blur(b) = f { *b } else { 0.0 });
        let sharp = s.clip_path.is_some() || masks_content(f);
        let z = if sharp { 1.0 } else { (blurs.fold(0.0, f32::max) * k / 4.0).floor().max(1.0) };
        // What is enlarged is painted that large at once, to be sharp.
        let grown = matrix.map_or(1.0, |m| m[0].hypot(m[1]).max(m[2].hypot(m[3])) / m[8].abs().max(1e-3));
        let z = if z == 1.0 && grown > 1.05 && f.w * f.h < 4e6 { 1.0 / grown.min(4.0) } else { z };
        let k = k / z;
        // The part of the page this box covers before being transformed.
        let glow = (s.filter_reach() * k).ceil().px() + 1;
        let mut area = Rect {
            x0: (at.0 / z + f.ink[0] * k).floor().px() - 1,
            y0: (at.1 / z + f.ink[1] * k).floor().px() - 1,
            x1: (at.0 / z + f.ink[2] * k).ceil().px() + 1,
            y1: (at.1 / z + f.ink[3] * k).ceil().px() + 1,
        };
        let c = canvas.clip;
        let small = |v: i32| (v as f32 / z).floor().px();
        let c = Rect { x0: small(c.x0), y0: small(c.y0), x1: small(c.x1) + 1, y1: small(c.y1) + 1 };
        // Filters rarely carry pixels further than one screen.
        let slack = glow.min((c.x1 - c.x0).max(c.y1 - c.y0));
        let to_screen = |m: Matrix| {
            let to_box = effects::shift(-at.0 / z, -at.1 / z);
            let m = [m[0], m[1], m[2], m[3], m[4] * k, m[5] * k, m[6] / k, m[7] / k, m[8]];
            effects::multiply([z, 0.0, 0.0, z, at.0, at.1, 0.0, 0.0, 1.0], effects::multiply(m, to_box))
        };
        // What can be seen after the transform, before it.
        let c = match matrix {
            None => c,
            Some(m) => {
                let Some(back) = effects::invert(to_screen(m)) else { return };
                let c = canvas.clip;
                let corners = [(c.x0, c.y0), (c.x1, c.y0), (c.x0, c.y1), (c.x1, c.y1)];
                let is_before = corners.iter().all(|p| effects::nearness(back, p.0 as f32, p.1 as f32) > 0.01);
                let corners = corners.map(|(x, y)| effects::map(back, x as f32, y as f32));
                let low = |f: fn(&(f32, f32)) -> f32| corners.iter().map(f).fold(f32::INFINITY, f32::min).floor().px();
                let high =
                    |f: fn(&(f32, f32)) -> f32| corners.iter().map(f).fold(f32::NEG_INFINITY, f32::max).ceil().px();
                // Beyond the horizon there is no such place.
                if !is_before {
                    area
                } else {
                    Rect { x0: low(|p| p.0) - 1, y0: low(|p| p.1) - 1, x1: high(|p| p.0) + 1, y1: high(|p| p.1) + 1 }
                }
            }
        };
        area = area.intersect(Rect { x0: c.x0 - slack, y0: c.y0 - slack, x1: c.x1 + slack, y1: c.y1 + slack });
        if area.is_empty() || c.is_empty() {
            return;
        }
        let (dx, dy) = (area.x0 as f32, area.y0 as f32);
        let (x, y) = (at.0 / z - dx, at.1 / z - dy);
        let pass = Pass {
            port: (self.port.0 / z - dy, self.port.1 / z - dy),
            window: (self.window.0 / z - dx, self.window.1 / z - dy),
            scale: k,
            ..*self
        };
        let (mut films, mut frames) = (false, Vec::new());
        let mut layer = layer(area, |c| {
            pass.stacking_context(c, f, x, y, 1.0 / s.opacity.max(1e-4));
            films = !c.films.is_empty();
            frames = std::mem::take(&mut c.frames);
        });
        if frames.is_empty() && layer.pixels.iter().all(|p| *p == 0) {
            return; // often made in advance, for something that comes later
        }
        if films {
            // Where exactly is hard to tell under effects.
            canvas.films.push(canvas.clip);
        }
        let frames: Vec<Place> = frames
            .into_iter()
            .filter(|_| matrix.is_none() && z == 1.0)
            .map(|p| {
                let area = p.area.moved(area.x0, area.y0);
                Place { area, clip: p.clip.moved(area.x0 - p.area.x0, area.y0 - p.area.y0).intersect(canvas.clip), ..p }
            })
            .collect();
        for filter in s.filter.iter().flat_map(|l| l.iter()) {
            match filter {
                Filter::Blur(sigma) => pixels::blur(&mut layer, sigma * k),
                Filter::DropShadow(shadow) => {
                    let color = shadow.color.unwrap_or(s.color);
                    let mut under = Bitmap {
                        width: layer.width,
                        height: layer.height,
                        pixels: layer
                            .pixels
                            .iter()
                            .map(|p| premultiplied(color.0, (p >> 24) * color.alpha() / 255))
                            .collect(),
                        opaque: false,
                    };
                    pixels::blur(&mut under, shadow.blur * k / 2.0);
                    let (sx, sy) = ((shadow.x * k).round().px(), (shadow.y * k).round().px());
                    let top = layer;
                    layer = self::layer(area, |c| {
                        c.bitmap(&under, sx, sy, None, 1.0);
                        c.bitmap(&top, 0, 0, None, 1.0);
                    });
                }
                f => pixels::recolor(&mut layer, f),
            }
        }
        if let Some(clip) = &s.clip_path {
            clip_layer(&mut layer, clip, (x, y), (f.w, f.h), k, s);
        }
        if masks_content(f)
            && let Some(mask) = &s.mask
        {
            let bounds = pass.rect(f, x, y);
            let one = |i: usize| self::layer(area, |c| pass.layer(c, mask, i, bounds, s, pass.radii(f), 1.0)).pixels;
            if mask.is_composed() {
                let mut all = vec![0; layer.pixels.len()];
                for i in (0..mask.images.len()).rev() {
                    let how = if i + 1 == mask.images.len() { Composite::Add } else { mask.composite(i) };
                    all.iter_mut().zip(one(i)).for_each(|(below, m)| *below = composed(m >> 24, *below, how));
                }
                layer.pixels.iter_mut().zip(all).for_each(|(p, m)| *p = pixels::scale_alpha(*p, m));
            } else {
                let m = self::layer(area, |c| pass.layers(c, mask, bounds, s, [0.0; 4], 1.0));
                layer.pixels.iter_mut().zip(&m.pixels).for_each(|(p, m)| *p = pixels::scale_alpha(*p, m >> 24));
            }
        }
        match matrix {
            None if z == 1.0 => canvas.bitmap(&layer, area.x0, area.y0, None, r.opacity * s.opacity),
            m => {
                // Layer pixels → box → transformed box → screen.
                let m = m.unwrap_or(effects::shift(0.0, 0.0));
                canvas.transformed(&layer, (area.x0, area.y0), to_screen(m), r.opacity * s.opacity);
            }
        }
        spare::give(layer.pixels);
        for p in frames {
            // What is above of it in here is lost, but not the page inside.
            let below = canvas.open(p.clip, true);
            canvas.frames.push(Place { below, ..p });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect<'f>(
        &self,
        f: &'f Fragment,
        x: f32,
        y: f32,
        opacity: f32,
        clip: Rect,
        round: Option<&Rc<Rounded>>,
        out: &mut Vec<Raised<'f>>,
        top: bool,
    ) {
        if !top && !self.visible(f, x, y, clip) {
            return;
        }
        let rect = self.rect(f, x, y);
        let inner = if f.style.clip && f.is_box() { clip.intersect(self.padding_rect(f, rect)) } else { clip };
        let own = self.rounded(f, rect, round);
        let inner_round = own.as_ref().or(round);
        let pass = self.inside(f, rect);
        for c in &f.children {
            pass.collect_child(f, c, (x, y), opacity, [(clip, round), (inner, inner_round)], out);
        }
    }

    /// `clips`: of the box `f` around it, and of what is in that box.
    fn collect_child<'f>(
        &self,
        f: &'f Fragment,
        c: &'f Child,
        at: (f32, f32),
        opacity: f32,
        clips: [(Rect, Option<&Rc<Rounded>>); 2],
        out: &mut Vec<Raised<'f>>,
    ) {
        let (cx, cy) = f.place(c, at, self.scale, self.port, self.scrolls);
        let s = &c.frag.style;
        if !is_raised(&c.frag) {
            let (clip, round) = clips[1];
            return self.collect(&c.frag, cx, cy, opacity, clip, round, out, false);
        }
        // Absolutely positioned boxes escape the clip of ancestors that are not
        // their containing block.
        let escapes = s.position == Position::Absolute && !f.style.contains_absolute();
        let (clip, round) = clips[usize::from(!escapes)];
        if !self.visible(&c.frag, cx, cy, clip) {
            return;
        }
        let flat = !is_context(&c.frag);
        let opacity = opacity * c.frag.fade;
        let (z, port, round_) = (c.frag.z(), self.port, round.cloned());
        out.push(Raised { z, frag: &c.frag, x: cx, y: cy, opacity, clip, port, flat, round: round_ });
        if flat {
            self.collect(&c.frag, cx, cy, opacity, clip, round, out, false);
        }
    }

    /// The clip of `f` for what is inside, if it has round corners.
    fn rounded(&self, f: &Fragment, rect: Rect, up: Option<&Rc<Rounded>>) -> Option<Rc<Rounded>> {
        if !f.style.clip || !f.is_box() || f.children.is_empty() {
            return None;
        }
        let (radii, b) = (self.radii(f), f.style.borders().map(|w| w * self.scale));
        // The inner edge of the border is less round.
        let inner = [b[0].max(b[3]), b[0].max(b[1]), b[2].max(b[1]), b[2].max(b[3])];
        let radii: [f32; 4] = std::array::from_fn(|i| (radii[i] - inner[i]).max(0.0));
        let any = radii.iter().any(|r| *r > 0.5);
        any.then(|| Rc::new(Rounded { rect: self.padding_rect(f, rect), radii, up: up.cloned() }))
    }

    /// Clipped contents stay inside the border.
    fn padding_rect(&self, f: &Fragment, r: Rect) -> Rect {
        let b = f.style.borders().map(|w| (w * self.scale).round().px());
        Rect { x0: r.x0 + b[3], y0: r.y0 + b[0], x1: r.x1 - b[1], y1: r.y1 - b[2] }
    }

    /// Settings for a picture that begins at this place.
    fn shifted(&self, dx: f32, dy: f32) -> Self {
        let port = (self.port.0 - dy, self.port.1 - dy);
        Pass { port, window: (self.window.0 - dx, self.window.1 - dy), ..*self }
    }

    /// Settings for the children of `f`.
    fn inside(&self, f: &Fragment, rect: Rect) -> Self {
        let port = if f.style.moves && f.is_box() { (rect.y0 as f32, rect.y1 as f32) } else { self.port };
        Pass { port, ..*self }
    }

    fn rect(&self, f: &Fragment, x: f32, y: f32) -> Rect {
        Rect {
            x0: x.snap().px(),
            y0: y.snap().px(),
            x1: (x + f.w * self.scale).snap().px(),
            y1: (y + f.h * self.scale).snap().px(),
        }
    }

    fn visible(&self, f: &Fragment, x: f32, y: f32, clip: Rect) -> bool {
        // A little slack for glyphs that reach out of their line box.
        let slack = 8.0 * self.scale;
        let ink = f.outer_ink();
        x + ink[2] * self.scale + slack > clip.x0 as f32
            && x + ink[0] * self.scale - slack < clip.x1 as f32
            && y + ink[3] * self.scale + slack > clip.y0 as f32
            && y + ink[1] * self.scale - slack < clip.y1 as f32
    }

    /// Paints `f` and its descendants that are in normal paint order.
    fn flow(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32, own: bool) {
        if !f.is_away() && self.visible(f, x, y, canvas.clip) {
            self.contents(canvas, f, x, y, opacity, own);
        }
    }

    fn contents(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32, own: bool) {
        let is_box = f.is_box();
        let opacity = if is_box { opacity * f.style.opacity } else { opacity };
        if opacity <= 0.0 {
            return;
        }
        if own {
            self.own(canvas, f, x, y, opacity);
        }
        let old = canvas.clip;
        let rect = self.rect(f, x, y);
        if f.style.clip && is_box {
            canvas.push_clip(self.padding_rect(f, rect));
        }
        let round = if self.stencil { None } else { self.rounded(f, rect, None) };
        let corners = keep_corners(canvas, round.as_ref());
        let pass = self.inside(f, rect);
        // Floats lie above the backgrounds of the blocks around them.
        let is_float =
            |c: &&Child| c.frag.style.float != Float::None && !matches!(c.frag.kind, FragmentKind::Text { .. });
        let blocks = f.children.iter().filter(|c| !is_float(c));
        for c in blocks.chain(f.children.iter().filter(is_float)) {
            if !is_raised(&c.frag) {
                let (cx, cy) = f.place(c, (x, y), self.scale, pass.port, self.scrolls);
                pass.flow(canvas, &c.frag, cx, cy, opacity, true);
            }
        }
        // Over the neighbours, too.
        for c in f.children.iter().filter(|c| c.frag.style.outline.is_some() && !is_raised(&c.frag)) {
            let (cx, cy) = f.place(c, (x, y), self.scale, pass.port, self.scrolls);
            self.outline(canvas, &c.frag, cx, cy, opacity);
        }
        if f.style.outline.is_some() && is_raised(f) {
            let inner = std::mem::replace(&mut canvas.clip, old);
            self.outline(canvas, f, x, y, opacity);
            canvas.clip = inner;
        }
        if is_box && f.style.scroll && !self.stencil {
            self.scroll_bar(canvas, f, rect);
        }
        if is_box && f.style.has_grip() && !self.stencil {
            let inner = self.padding_rect(f, rect);
            let (k, x, y) = (self.scale, inner.x1 as f32 - 3.0, inner.y1 as f32 - 3.0);
            let dark = crate::css::color::is_dark(f.style.words.get(Word::Scheme));
            let ink = if dark { Color(0xFFC0_C0C0) } else { Color(0xFF80_8080) };
            for long in [8.0, 4.0] {
                canvas.line((x - long * k, y), (x, y - long * k), k, ink.with_opacity(opacity));
            }
        }
        restore_corners(canvas, corners);
        canvas.clip = old;
    }

    fn text_shadow(
        &self,
        canvas: &mut Canvas,
        f: &Fragment,
        words: &[(f32, std::sync::Arc<Shaped>)],
        s: &Shadow,
        (x, y, base): (f32, f32, f32),
        opacity: f32,
    ) {
        let k = self.scale;
        let color = s.color.unwrap_or(f.style.color).with_opacity(opacity);
        let (x, y, base) = (x + s.x * k, y + s.y * k, base + s.y * k);
        if s.blur <= 0.0 {
            words.iter().for_each(|(wx, w)| canvas.text(self.fonts, w, x + wx * k, base, k, color));
            return;
        }
        let sigma = s.blur * k / 2.0;
        // Letters may reach out of their line.
        let slack = (sigma * 3.0 + f.style.font_size * k * 0.5).ceil().px();
        let whole = Rect::new(x.floor().px(), y.floor().px(), (f.w * k).ceil().px() + 1, (f.h * k).ceil().px() + 1);
        let whole = Rect { x0: whole.x0 - slack, y0: whole.y0 - slack, x1: whole.x1 + slack, y1: whole.y1 + slack };
        let c = canvas.clip;
        let near = Rect { x0: c.x0 - slack, y0: c.y0 - slack, x1: c.x1 + slack, y1: c.y1 + slack };
        let area = whole.intersect(near);
        if area.is_empty() || whole.intersect(c).is_empty() {
            return;
        }
        let (dx, dy) = (area.x0 as f32, area.y0 as f32);
        let mut l = layer(area, |c| {
            words.iter().for_each(|(wx, w)| c.text(self.fonts, w, x - dx + wx * k, base - dy, k, color));
        });
        pixels::blur(&mut l, sigma);
        canvas.bitmap(&l, area.x0, area.y0, None, 1.0);
    }

    /// Letters that stay upright while their line is turned to the right.
    fn upright(&self, canvas: &mut Canvas, f: &Fragment, w: &Shaped, (x, base): (f32, f32), c: Color) {
        use resvg::tiny_skia::{FillRule, Paint, Pixmap, Transform};
        let k = self.scale;
        let m = PageFonts { context: self.fonts, set: self.layout.fonts.as_ref() }.metrics(&f.style);
        let area = Rect::new(
            x.floor().px() - 2,
            (base - m.ascent * k).floor().px() - 2,
            (w.width * k).ceil().px() + 4,
            ((m.ascent + m.descent) * k).ceil().px() + 4,
        );
        let size = |a: i32, b: i32| (b - a).max(0) as u32;
        if area.intersect(canvas.clip).is_empty() {
            return;
        }
        let Some(mut map) = Pixmap::new(size(area.x0, area.x1), size(area.y0, area.y1)) else { return };
        let mut paint = Paint::default();
        let [r, g, b, a] = c.channels();
        let Some(ink) = resvg::tiny_skia::Color::from_rgba(r, g, b, a) else { return };
        paint.set_color(ink);
        // Other letters among them lie on their side.
        let is_own = |i: usize| {
            let c = w.text.chars().nth(i).filter(|_| w.text.chars().count() == w.glyphs.len());
            c.is_none_or(crate::text::is_ideographic)
        };
        for (i, g) in w.glyphs.iter().enumerate() {
            let path = self.fonts.outline(g.font, g.id, w.size * k, false).and_then(|o| o.finish());
            let Some(path) = path else { continue };
            let end = w.glyphs.get(i + 1).map_or(w.width, |g| g.x);
            // Around the middle of the letter.
            let middle = ((g.x + end) / 2.0 * k, -(m.ascent - m.descent) / 2.0 * k);
            let t = Transform::from_translate(x - area.x0 as f32 + middle.0, base - area.y0 as f32 + middle.1)
                .pre_concat(Transform::from_rotate(if is_own(i) { -90.0 } else { 0.0 }))
                .pre_translate(-(end - g.x) / 2.0 * k, -middle.1);
            map.fill_path(&path, &paint, FillRule::Winding, t, None);
        }
        canvas.bitmap(&crate::image::from_pixmap(map), area.x0, area.y0, None, 1.0);
    }

    /// A short text that stands upright in the place of one letter:
    /// `text-combine-upright`.
    fn combined(&self, canvas: &mut Canvas, f: &Fragment, w: &Shaped, (x, base): (f32, f32), c: Color) {
        use resvg::tiny_skia::{FillRule, Paint, Pixmap, Transform};
        let k = self.scale;
        let m = PageFonts { context: self.fonts, set: self.layout.fonts.as_ref() }.metrics(&f.style);
        let up = (m.ascent - m.descent) / 2.0 * k;
        let (mx, my) = (x + w.size / 2.0 * k, base - up);
        let half = ((m.ascent + m.descent).max(w.size) / 2.0 * k).ceil().px() + 2;
        let (x0, y0) = (mx.floor().px() - half, my.floor().px() - half);
        let area = Rect::new(x0, y0, 2 * half, 2 * half);
        if area.intersect(canvas.clip).is_empty() {
            return;
        }
        let Some(mut map) = Pixmap::new(2 * half as u32, 2 * half as u32) else { return };
        let mut paint = Paint::default();
        let [r, g, b, a] = c.channels();
        let Some(ink) = resvg::tiny_skia::Color::from_rgba(r, g, b, a) else { return };
        paint.set_color(ink);
        let narrow = (w.size / w.width.max(0.01)).min(1.0);
        for g in &w.glyphs {
            let Some(path) = self.fonts.outline(g.font, g.id, w.size * k, false).and_then(|o| o.finish()) else {
                continue;
            };
            let t = Transform::from_translate(mx - x0 as f32, my - y0 as f32)
                .pre_concat(Transform::from_rotate(-90.0))
                .pre_scale(narrow, 1.0)
                .pre_translate((g.x - w.width / 2.0) * k, up);
            map.fill_path(&path, &paint, FillRule::Winding, t, None);
        }
        canvas.bitmap(&crate::image::from_pixmap(map), x0, y0, None, 1.0);
    }

    /// A line around each letter: `-webkit-text-stroke`.
    fn stroke_text(
        &self,
        canvas: &mut Canvas,
        f: &Fragment,
        words: &[(f32, std::sync::Arc<Shaped>)],
        (x, y, base): (f32, f32, f32),
        opacity: f32,
    ) {
        use resvg::tiny_skia::{LineJoin, Paint, Pixmap, Stroke, Transform};
        let (k, s) = (self.scale, &f.style);
        let width = s.words.px(Word::StrokeWidth) * k;
        let slack = (width + s.font_size * k * 0.5).ceil().px();
        let whole = Rect::new(x.floor().px(), y.floor().px(), (f.w * k).ceil().px() + 1, (f.h * k).ceil().px() + 1);
        let area = whole.grown(slack).intersect(canvas.clip);
        let size = |a: i32, b: i32| (b - a).max(0) as u32;
        let Some(mut map) = Pixmap::new(size(area.x0, area.x1), size(area.y0, area.y1)) else { return };
        let color = if self.stencil { Color::BLACK } else { s.words.color(Word::StrokeColor, s.color) };
        let [r, g, b, a] = color.with_opacity(opacity).channels();
        let mut paint = Paint::default();
        let Some(ink) = resvg::tiny_skia::Color::from_rgba(r, g, b, a) else { return };
        paint.set_color(ink);
        let stroke = Stroke { width, line_join: LineJoin::Miter, ..Stroke::default() };
        for (wx, w) in words {
            for g in w.glyphs.iter() {
                let path = self.fonts.outline(g.font, g.id, w.size * k, false).and_then(|o| o.finish());
                let Some(path) = path else { continue };
                let at = (x + (wx + g.x) * k - area.x0 as f32, base.snap() - g.y * k - area.y0 as f32);
                map.stroke_path(&path, &paint, &stroke, Transform::from_translate(at.0, at.1), None);
            }
        }
        canvas.bitmap(&crate::image::from_pixmap(map), area.x0, area.y0, None, 1.0);
    }

    /// Marks above or below each letter: `text-emphasis`.
    fn emphasis(
        &self,
        canvas: &mut Canvas,
        f: &Fragment,
        words: &[(f32, std::sync::Arc<Shaped>)],
        (x, base): (f32, f32),
        opacity: f32,
    ) {
        let s = &f.style;
        let style = s.words.get(Word::EmphasisStyle);
        if style == "none" {
            return;
        }
        let own = unquoted(style).and_then(|t| t.chars().next());
        let sign = own.unwrap_or(match style {
            "dot" => '•',
            "open dot" => '◦',
            "open circle" => '○',
            "double-circle" => '◉',
            "open double-circle" => '◎',
            "triangle" => '▲',
            "open triangle" => '△',
            "sesame" => '﹅',
            "open sesame" => '﹆',
            _ => '●',
        });
        let mut half = s.child();
        half.font_size = s.font_size / 2.0;
        half.letter_spacing = 0.0;
        let fonts = PageFonts { context: self.fonts, set: self.layout.fonts.as_ref() };
        let mark = fonts.shape(sign.encode_utf8(&mut [0; 4]), &half);
        let (m, small) = (fonts.metrics(s), fonts.metrics(&half));
        let y = if s.words.get(Word::EmphasisPlace).starts_with("under") {
            base + (m.descent + small.ascent) * self.scale
        } else {
            base - (m.ascent + small.descent) * self.scale
        };
        let color = s.words.color(Word::EmphasisColor, s.color).with_opacity(opacity);
        for (wx, w) in words {
            let mut from = 0.0;
            let ends = w.text.char_indices().skip(1).map(|c| c.0).chain([w.text.len()]);
            for (c, end) in w.text.chars().zip(ends) {
                let to = if end == w.text.len() { w.width } else { fonts.shape(&w.text[..end], s).width };
                // Nobody stresses a comma.
                if !c.is_whitespace() && !c.is_ascii_punctuation() && !"、。，．！？：；「」『』（）…".contains(c)
                {
                    let at = x + (wx + (from + to - mark.width) / 2.0) * self.scale;
                    canvas.text(self.fonts, &mark, at, y, self.scale, color);
                }
                from = to;
            }
        }
    }

    /// A picture in this size, smooth or as large dots.
    fn sized(
        &self,
        data: &std::sync::Arc<ImageData>,
        w: u32,
        h: u32,
        s: &ComputedStyle,
    ) -> Option<std::sync::Arc<Bitmap>> {
        let as_dots =
            matches!(s.words.get(Word::ImageRendering), "pixelated" | "crisp-edges" | "-webkit-optimize-contrast");
        let (nw, nh) = (data.width, data.height);
        if !as_dots || w <= nw && h <= nh || nw == 0 || nh == 0 || u64::from(w) * u64::from(h) > 16 << 20 {
            return self.images.get(data, w, h);
        }
        let small = self.images.get(data, nw, nh)?;
        let columns: Vec<usize> =
            (0..w).map(|x| (u64::from(2 * x + 1) * u64::from(small.width) / u64::from(2 * w)) as usize).collect();
        let mut pixels = Vec::with_capacity(w as usize * h as usize);
        for y in 0..h {
            let row = (u64::from(2 * y + 1) * u64::from(small.height) / u64::from(2 * h)) as usize;
            let row = &small.pixels[row * small.width as usize..][..small.width as usize];
            pixels.extend(columns.iter().map(|x| row[*x]));
        }
        Some(std::sync::Arc::new(Bitmap { width: w, height: h, pixels, opaque: small.opaque }))
    }

    fn outline(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32) {
        let s = &f.style;
        let Some(o) = s.outline.as_ref().filter(|o| o.style != BorderStyle::None && o.width > 0.0) else { return };
        if s.hidden || !f.is_box() || self.stencil {
            return;
        }
        let opacity = opacity * s.opacity;
        let r = self.rect(f, x, y);
        let grown = |by: i32| Rect { x0: r.x0 - by, y0: r.y0 - by, x1: r.x1 + by, y1: r.y1 + by };
        let radii = self.radii(f);
        let round = |by: i32| radii.map(|v| if v > 0.5 { (v + by as f32).max(0.0) } else { 0.0 });
        let offset = (o.offset * self.scale).round().px();
        if o.is_auto {
            // Can be seen on anything: a dark line and a light one.
            let w = self.scale.round().max(1.0).px();
            let radii = |by: i32| radii.map(|v| v.max(2.0 * self.scale) + by as f32);
            for (from, to, c) in [(0, 2 * w, o.color.unwrap_or(Color(0xFF10_1010))), (2 * w, 3 * w, Color::WHITE)] {
                let (inner, outer) = (offset - w + from, offset - w + to);
                let hole = Some((grown(inner), radii(inner)));
                canvas.fill_rounded(grown(outer), radii(outer), hole, Ink::Flat(c.with_opacity(opacity)));
            }
            return;
        }
        let w = (o.width.floor().max(1.0) * self.scale).round().max(1.0).px();
        let c = o.color.unwrap_or(s.color).with_opacity(opacity);
        let inner = grown(offset);
        if inner.x1 >= inner.x0 && inner.y1 >= inner.y0 {
            canvas.frame(grown(offset + w), round(offset + w), w, o.style, c);
        }
    }

    /// A thin bar that shows how far an inner box is scrolled.
    fn scroll_bar(&self, canvas: &mut Canvas, f: &Fragment, r: Rect) {
        let (_, range) = f.user_range();
        let bars = f.style.rare.as_ref().map_or(Bars::Auto, |r| r.bars);
        if range < 1.0 || bars == Bars::None {
            return;
        }
        let offset = self.scrolls.get(&f.node).map_or(0.0, |s| s.1);
        let track = (r.y1 - r.y0) as f32;
        let size = (f.h / (f.h + range) * track).max(24.0 * self.scale).min(track);
        let width = (if bars == Bars::Thin { 4.0 } else { 6.0 } * self.scale).px();
        let y = r.y0 as f32 + offset / range * (track - size);
        let bar = Rect::new(r.x1 - width - 2, y.px(), width, size.px());
        let color = f.style.bar_colors.map_or(Color(0x7070_7F87), |c| c.0);
        canvas.fill_round(bar, width as f32 / 2.0, color);
    }

    fn own(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32) {
        if f.style.hidden || self.stencil && !matches!(f.kind, FragmentKind::Text { .. }) {
            return;
        }
        match &f.kind {
            FragmentKind::Anonymous => {}
            FragmentKind::Box => self.decoration(canvas, f, x, y, opacity),
            FragmentKind::Image(data, [ix, iy, iw, ih]) => {
                self.decoration(canvas, f, x, y, opacity);
                let r = Rect {
                    x0: (x + ix * self.scale).snap().px(),
                    y0: (y + iy * self.scale).snap().px(),
                    x1: (x + (ix + iw) * self.scale).snap().px(),
                    y1: (y + (iy + ih) * self.scale).snap().px(),
                };
                if r.intersect(canvas.clip).is_empty() {
                    return;
                }
                if let Some(s) = data.inner_page() {
                    return self.inner_page(canvas, s, r, opacity);
                }
                let t = fit_object(&f.style, (data.width as f32, data.height as f32), r, self.scale);
                if let Some(surface) = data.surface() {
                    // Only the picture changes, not what is around it.
                    let place = self.film_place(f, data, &[*ix, *iy, *iw, *ih], x, y);
                    let changes = place.filter(|p| p.2).map_or(r, |p| p.1.intersect(r));
                    canvas.films.push(changes.intersect(canvas.clip));
                    if let Some(b) = surface.poster() {
                        let t = fit_object(&f.style, (b.width as f32, b.height as f32), r, self.scale);
                        let size = |v: i32| v.max(0) as u32;
                        if let Some(b) = self.images.get(&b, size(t.x1 - t.x0), size(t.y1 - t.y0)) {
                            let old = canvas.push_clip(r);
                            canvas.bitmap(&b, t.x0, t.y0, None, opacity);
                            canvas.clip = old;
                        }
                    } else if let Some(p) = surface.picture() {
                        let radii = self.radii(f);
                        let frame = radii.iter().any(|r| *r > 0.0).then_some((r, radii));
                        let old = canvas.push_clip(r);
                        canvas.film(&p, t, frame, opacity);
                        canvas.clip = old;
                    }
                    let said = surface.said();
                    let bar = surface.bar().filter(|b| b.shown);
                    if !said.is_empty() {
                        let old = canvas.push_clip(r);
                        self.said(canvas, r, &said, if bar.is_some() { 40.0 * self.scale } else { 0.0 });
                        canvas.clip = old;
                    }
                    if let Some(b) = bar {
                        let old = canvas.push_clip(r);
                        self.bar(canvas, r, &b);
                        canvas.clip = old;
                    }
                } else if let Some(b) =
                    self.sized(data, (t.x1 - t.x0).max(0) as u32, (t.y1 - t.y0).max(0) as u32, &f.style)
                {
                    if data.moves() {
                        canvas.films.push(r.intersect(canvas.clip));
                    }
                    let radii = self.radii(f);
                    let frame = radii.iter().any(|r| *r > 0.0).then_some((r, radii));
                    let old = canvas.push_clip(r);
                    canvas.bitmap(&b, t.x0, t.y0, frame, opacity);
                    canvas.clip = old;
                }
            }
            FragmentKind::Text { words, baseline } => {
                let s = &f.style;
                let c = if self.stencil { Color::BLACK } else { s.letters.unwrap_or(s.color).with_opacity(opacity) };
                let base = y + baseline * self.scale;
                if let Some(l) = s.text_shadows.as_ref().filter(|_| !self.stencil) {
                    for shadow in l.iter().rev() {
                        self.text_shadow(canvas, f, words, shadow, (x, y, base), opacity);
                    }
                }
                match &self.layout.lit {
                    Some(l) if !self.stencil => self.lit(canvas, f, l, (x, y, base), c, opacity),
                    _ => {
                        let stroke = s.words.px(Word::StrokeWidth);
                        // The line lies above the letters unless they come later.
                        let below = s.words.get(Word::PaintOrder).starts_with("stroke");
                        if stroke > 0.0 && below {
                            self.stroke_text(canvas, f, words, (x, y, base), opacity);
                        }
                        let turned = s.words.get(Word::WritingMode).starts_with("vertical")
                            && s.words.get(Word::Upright) != "sideways";
                        let combined = crate::css::words::is_combined(&s.words);
                        for (wx, shaped) in words {
                            let at = x + wx * self.scale;
                            if combined {
                                self.combined(canvas, f, shaped, (at, base), c);
                                continue;
                            }
                            if turned && shaped.text.chars().any(crate::text::is_ideographic) {
                                self.upright(canvas, f, shaped, (at, base), c);
                                continue;
                            }
                            canvas.text(self.fonts, shaped, at, base, self.scale, c);
                        }
                        if stroke > 0.0 && !below {
                            self.stroke_text(canvas, f, words, (x, y, base), opacity);
                        }
                    }
                }
                self.emphasis(canvas, f, words, (x, base), opacity);
                let underline = s.underline_color;
                if underline.is_some() || s.overline_color.is_some() || s.strike_color.is_some() {
                    let m = PageFonts { context: self.fonts, set: self.layout.fonts.as_ref() }.metrics(s);
                    let (look, width) = s.lines;
                    // Without a word about it, a tenth of the letters.
                    let thick = (width.unwrap_or(s.font_size / 10.0) * self.scale + 0.01).floor().max(1.0).px();
                    let skips = s.words.get(Word::SkipInk) != "none" && look != LineStyle::Wavy;
                    let mut line = |offset: f32, c: Color| {
                        let ly = (base + offset * self.scale).snap().px();
                        // It may begin and end inside of the text.
                        let [from, to, _] = f.gap.as_deref().copied().unwrap_or_default();
                        let x0 = (x + from * self.scale).snap().px();
                        let x1 = (x + (f.w - to) * self.scale).snap().px();
                        let whole = Rect::new(x0, ly, x1 - x0, thick);
                        // Letters that reach below the text interrupt the line.
                        let lines = if look == LineStyle::Double { 3 } else { 1 };
                        let gaps: Vec<(i32, i32)> = if skips && offset > 0.0 {
                            let of = |(wx, w): &(f32, std::sync::Arc<Shaped>)| {
                                let at = (x + wx * self.scale, base);
                                canvas.ink(self.fonts, w, at, self.scale, (ly, ly + thick * lines))
                            };
                            words.iter().flat_map(of).collect()
                        } else {
                            Vec::new()
                        };
                        let mut from = x0;
                        for (a, b) in gaps.into_iter().chain([(x1 + thick, x1 + thick)]) {
                            let to = (a - thick).min(x1);
                            if to > from {
                                let part = Rect { x0: from, x1: to, ..whole };
                                let old = canvas.push_clip(part_of(canvas.clip, part));
                                text_line(canvas, whole, look, c.with_opacity(opacity));
                                canvas.clip = old;
                            }
                            from = from.max(b + thick);
                        }
                    };
                    if let Some(c) = underline {
                        // An offset is measured from the baseline, or from below the letters.
                        let place = match s.words.get(Word::UnderlinePlace) {
                            "under" => m.descent + s.underline_offset.unwrap_or(1.0),
                            _ => s.underline_offset.unwrap_or(m.underline_offset),
                        };
                        line(place, c);
                    }
                    if let Some(c) = s.overline_color {
                        line(-m.ascent, c);
                    }
                    if let Some(c) = s.strike_color {
                        line(-m.x_height / 2.0, c);
                    }
                }
            }
        }
    }

    /// The words of a text, some of which a script has marked.
    fn lit(&self, canvas: &mut Canvas, f: &Fragment, lit: &Lit, (x, y, base): (f32, f32, f32), c: Color, opacity: f32) {
        let FragmentKind::Text { words, .. } = &f.kind else { return };
        let s = &f.style;
        let fonts = PageFonts { context: self.fonts, set: self.layout.fonts.as_ref() };
        let home = |i: usize| lit.get(&(std::ptr::from_ref(f) as usize, i)).map_or(&[][..], |l| l);
        let is_rtl = |t: &str| t.chars().any(|c| crate::bidi::is_rtl(c) && !crate::bidi::is_control(c));
        // How far a place in a word is from its start.
        let far = |shaped: &Shaped, at: usize| match at {
            0 => 0.0,
            at if at >= shaped.text.len() => shaped.width,
            at => fonts.shape(shaped.text.get(..at).unwrap_or_default(), s).width,
        };
        let edge = |i: usize, at: usize, more: f32| {
            let (wx, shaped) = &words[i];
            let d = far(shaped, at);
            let d = if is_rtl(&shaped.text) { shaped.width - d } else { d };
            (x + (wx + d + more) * self.scale).snap().px()
        };
        let part = |i: usize, from: usize, to: usize, more: f32| {
            let (a, b) = (edge(i, from, 0.0), edge(i, to, 0.0));
            let (x0, x1, end) = (a.min(b), a.max(b), edge(i, to, more));
            Rect { x0: x0.min(end), y0: y.snap().px(), x1: x1.max(end), y1: (y + f.h * self.scale).snap().px() }
        };
        // The background lies below all letters, and goes on between words.
        let layers = (0..words.len()).map(|i| home(i).len()).max().unwrap_or(0);
        for layer in 0..layers {
            for l in (0..words.len()).filter_map(|i| Some((i, home(i).get(layer)?))) {
                let (i, l) = l;
                canvas.fill(part(i, l.from, l.to, l.more), l.look.background_color().with_opacity(opacity));
            }
        }
        let m = fonts.metrics(s);
        for (i, (wx, shaped)) in words.iter().enumerate() {
            let own = home(i);
            let at = x + wx * self.scale;
            if own.is_empty() {
                canvas.text(self.fonts, shaped, at, base, self.scale, c);
                continue;
            }
            let mut edges: Vec<usize> = own.iter().flat_map(|l| [l.from, l.to]).chain([0, shaped.text.len()]).collect();
            edges.sort_unstable();
            edges.dedup();
            for e in edges.windows(2) {
                let over = || own.iter().rev().filter(|l| l.from <= e[0] && l.to >= e[1]);
                let color = over().find(|l| l.look.color != s.color).map_or(c, |l| l.look.color.with_opacity(opacity));
                let r = part(i, e[0], e[1], 0.0);
                // Letters may reach out of the word, but not into the next part.
                let (low, high) = (canvas.clip.x0.min(r.x0), canvas.clip.x1.max(r.x1));
                let left = if e[0] == 0 { low } else { r.x0 };
                let right = if e[1] >= shaped.text.len() { high } else { r.x1 };
                let room = if is_rtl(&shaped.text) { (r.x0, r.x1) } else { (left, right) };
                let old = canvas.push_clip(Rect { x0: room.0, y0: i32::MIN / 2, x1: room.1, y1: i32::MAX / 2 });
                canvas.text(self.fonts, shaped, at, base, self.scale, color);
                canvas.clip = old;
                for l in over().filter(|l| l.look.underline_color != s.underline_color) {
                    let Some(c) = l.look.underline_color else { continue };
                    let thick =
                        (l.look.lines.1.unwrap_or(s.font_size / 10.0) * self.scale + 0.01).floor().max(1.0).px();
                    let ly = base + l.look.underline_offset.unwrap_or(m.underline_offset) * self.scale;
                    let r = part(i, e[0], e[1], if e[1] == l.to { l.more } else { 0.0 });
                    let line = Rect::new(r.x0, ly.snap().px(), r.x1 - r.x0, thick);
                    text_line(canvas, line, l.look.lines.0, c.with_opacity(opacity));
                }
            }
        }
    }

    /// What is said in a film, above the lowest `taken` pixels.
    fn said(&self, canvas: &mut Canvas, r: Rect, all: &[Said], taken: f32) {
        let (w, h) = ((r.x1 - r.x0) as f32, (r.y1 - r.y0) as f32);
        // Like in Chromium: a twentieth of the height, and some room around.
        let size = (h * 0.05).max(8.0);
        let high = size * 1.2;
        let mut style = ComputedStyle::initial().child();
        (style.font_family, style.font_size) = ("sans-serif".into(), size / self.scale);
        let style = std::sync::Arc::new(style);
        let space = self.fonts.shape(" ", &style).width * self.scale;
        let mut low = r.y1 as f32 - taken - h * 0.01;
        for s in all.iter().rev() {
            let size = (s.size / 100.0).clamp(0.0, 1.0) * w;
            let anchor = r.x0 as f32 + (s.position / 100.0).clamp(0.0, 1.0) * w;
            let left = (anchor - size * s.align).clamp(r.x0 as f32, (r.x1 as f32 - size).max(r.x0 as f32));
            // Lines, as far as words fit.
            let mut lines: Vec<(Vec<_>, f32)> = Vec::new();
            for line in s.text.lines() {
                lines.push((Vec::new(), 0.0));
                for word in line.split_whitespace() {
                    let shaped = self.fonts.shape(word, &style);
                    let wide = shaped.width * self.scale;
                    if lines.last().is_some_and(|l| !l.0.is_empty() && l.1 + space + wide > size) {
                        lines.push((Vec::new(), 0.0));
                    }
                    let Some((words, end)) = lines.last_mut() else { continue };
                    let at = if words.is_empty() { 0.0 } else { *end + space };
                    words.push((shaped, at));
                    *end = at + wide;
                }
            }
            let tall = high * lines.len() as f32;
            let top = match s.line {
                None => {
                    low -= tall;
                    low
                }
                Some(Line::Number(n)) if n < 0 => r.y1 as f32 - taken + n as f32 * high - (tall - high),
                Some(Line::Number(n)) => r.y0 as f32 + n as f32 * high,
                Some(Line::Percent(p)) => r.y0 as f32 + p / 100.0 * h,
            };
            let top = top.min(r.y1 as f32 - taken - tall).max(r.y0 as f32);
            for (i, (words, wide)) in lines.iter().enumerate() {
                let x = left + (size - wide) * s.align;
                let y = top + i as f32 * high;
                let ground = Rect::new(x.px(), y.px(), wide.ceil() as i32, (y + high).px() - y.px());
                canvas.fill(ground, Color(0xCC00_0000));
                for (shaped, at) in words {
                    canvas.text(self.fonts, shaped, x + at, y + high * 0.8, self.scale, Color::WHITE);
                }
            }
        }
    }

    /// Paints the page in a frame, or leaves room for it.
    fn inner_page(&self, canvas: &mut Canvas, s: &Surface, r: Rect, opacity: f32) {
        let clip = r.intersect(canvas.clip);
        let mut place = Place { number: s.number, remote: None, below: None, area: r, clip };
        match s.shown() {
            Shown::Nothing => return,
            Shown::Remote(id, clear) => {
                place.remote = Some(id);
                place.below = canvas.open(clip, clear);
            }
            Shown::Local(shot) if canvas.depth < MAX_DEPTH => {
                let painter = Painter {
                    fonts: self.fonts,
                    images: self.images,
                    layout: &shot.layout,
                    scale: self.scale,
                    scrolls: &shot.scrolls,
                    stash: None,
                };
                canvas.depth += 1;
                if opacity < 1.0 {
                    let mut seen = Vec::new();
                    let l = layer(clip, |c| {
                        painter.page(c, shot.scroll, r.moved(-clip.x0, -clip.y0), false);
                        seen.append(&mut c.films);
                    });
                    canvas.films.extend(seen.into_iter().map(|f| f.moved(clip.x0, clip.y0)));
                    canvas.bitmap(&l, clip.x0, clip.y0, None, opacity);
                } else {
                    painter.page(canvas, shot.scroll, r, false);
                    let old = canvas.push_clip(r);
                    draw_marks(canvas, &shot.marks, (r.x0, r.y0), self.scale);
                    canvas.clip = old;
                }
                canvas.depth -= 1;
            }
            Shown::Local(_) => return,
        }
        canvas.frames.push(place);
    }

    /// Controls of a film. `controls` in the prelude knows the same places.
    fn bar(&self, canvas: &mut Canvas, r: Rect, b: &Bar) {
        let k = self.scale;
        let px = |v: f32| (v * k).round() as i32;
        let (ink, ground) =
            if b.is_sound { (Color(0xFF30_3438), Color(0xFFEE_F0F2)) } else { (Color::WHITE, Color(0x9900_0000)) };
        let width = (r.x1 - r.x0) as f32 / k;
        let top = r.y1 - px(40.0) - if b.is_sound { ((r.y1 - r.y0 - px(40.0)) / 2).max(0) } else { 0 };
        if b.is_sound {
            canvas.fill_round(r, 20.0 * k, ground);
        } else {
            canvas.fill(Rect { y0: top, ..r }, ground);
        }
        let (x, y) = (r.x0 as f32 / k, top as f32 / k + 20.0);
        let line = |c: &mut Canvas, a: (f32, f32), b: (f32, f32), w: f32| {
            c.line(((x + a.0) * k, (y + a.1) * k), ((x + b.0) * k, (y + b.1) * k), w * k, ink);
        };
        if b.paused {
            for i in 0..px(12.0) {
                let part = 1.0 - (i as f32 / k - 6.0).abs() / 6.0;
                canvas.fill(Rect::new(r.x0 + px(15.0), px(y - 6.0) + i, px(11.0 * part), 1), ink);
            }
        } else {
            line(canvas, (17.0, -6.0), (17.0, 6.0), 4.0);
            line(canvas, (24.0, -6.0), (24.0, 6.0), 4.0);
        }
        let mut left = 44.0;
        if width >= 260.0 {
            left += 100.0;
            let clock = |s: f64| {
                let s = if s.is_finite() { s.clamp(0.0, 1e6) as u32 } else { 0 };
                match s / 3600 {
                    0 => format!("{}:{:02}", s / 60, s % 60),
                    h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
                }
            };
            let mut style = ComputedStyle::initial().child();
            (style.font_family, style.font_size) = ("system-ui".into(), 13.0);
            let style = std::sync::Arc::new(style);
            let text = self.fonts.shape(&format!("{} / {}", clock(b.time), clock(b.duration)), &style);
            canvas.text(self.fonts, &text, (x + 44.0) * k, (y + 4.5) * k, k, ink);
        }
        let right = width - if b.is_sound { 48.0 } else { 84.0 };
        if right > left {
            let part = |t: f64| if b.duration > 0.0 { (t / b.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
            for (end, o) in [(1.0, 0.25), (part(b.loaded), 0.3), (part(b.time), 1.0)] {
                let w = px((right - left) * end);
                let track = Rect::new(px(x + left), px(y - 2.0), w, px(4.0));
                canvas.fill_round(track, 2.0 * k, ink.with_opacity(o));
            }
            let at = x + left + (right - left) * part(b.time);
            canvas.fill_round(Rect::new(px(at - 6.0), px(y - 6.0), px(12.0), px(12.0)), 6.0 * k, ink);
        }
        let v = width - if b.is_sound { 24.0 } else { 60.0 };
        canvas.fill(Rect::new(px(x + v - 8.0), px(y - 3.0), px(4.0), px(6.0)), ink);
        for i in 0..4 {
            let (i, h) = (i as f32, 3.0 + i as f32 * 1.5);
            canvas.fill(Rect::new(px(x + v - 4.0 + i * 1.5), px(y - h), px(1.5).max(1), px(2.0 * h)), ink);
        }
        if b.volume > 0.0 {
            line(canvas, (v + 5.0, -3.0), (v + 5.0, 3.0), 1.5);
            if b.volume > 0.5 {
                line(canvas, (v + 8.5, -6.0), (v + 8.5, 6.0), 1.5);
            }
        } else {
            line(canvas, (v + 5.0, -3.5), (v + 11.0, 3.5), 1.5);
            line(canvas, (v + 5.0, 3.5), (v + 11.0, -3.5), 1.5);
        }
        if !b.is_sound {
            // Corners that point outwards, or inwards when it is large already.
            let c = width - 22.0;
            let (far, near) = if b.full { (3.0, 7.0) } else { (7.0, 3.0) };
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                line(canvas, (c + sx * far, sy * far), (c + sx * near, sy * far), 1.8);
                line(canvas, (c + sx * far, sy * far), (c + sx * far, sy * near), 1.8);
            }
        }
    }

    fn radii(&self, f: &Fragment) -> [f32; 4] {
        let r: [f32; 4] = std::array::from_fn(|i| f.style.radius[i].resolve(f.w).max(0.0));
        // Overlapping corners shrink together.
        let fit = |a: f32, b: f32, side: f32| if a + b > side { side / (a + b) } else { 1.0 };
        let k = fit(r[0], r[1], f.w).min(fit(r[2], r[3], f.w)).min(fit(r[0], r[3], f.h)).min(fit(r[1], r[2], f.h));
        r.map(|v| v * k * self.scale)
    }

    fn decoration(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32) {
        if let Some(gap) = &f.gap {
            // The line is interrupted by a title.
            let k = self.scale;
            let [shift, from, to] = **gap;
            let mut frame = Fragment::clone(f);
            (frame.children, frame.gap) = (Vec::new(), None);
            frame.h -= shift;
            let y = y + shift * k;
            let (a, b) = ((x + from * k).snap().px(), (x + to * k).snap().px());
            let below = (y + f.style.borders()[0] * k).snap().px();
            let old = canvas.clip;
            for part in [Rect { x1: a, ..old }, Rect { x0: b, ..old }, Rect { x0: a, x1: b, y0: below, ..old }] {
                canvas.clip = part.intersect(old);
                if !canvas.clip.is_empty() {
                    self.decoration(canvas, &frame, x, y, opacity);
                }
            }
            canvas.clip = old;
            return;
        }
        let s = &f.style;
        let r = self.rect(f, x, y);
        let radii = self.radii(f);
        if r.intersect(canvas.clip).is_empty() {
            // Shadows reach further than the box.
            return self.shadows(canvas, f, r, radii, opacity, false);
        }
        let round = radii.iter().any(|v| *v > 0.5);
        let bg = s.background_color().with_opacity(opacity);
        self.shadows(canvas, f, r, radii, opacity, false);
        let on_canvas = self.layout.canvas.as_ref().is_some_and(|(n, _)| *n == f.node) && f.is_box();
        if on_canvas {
            // Already painted behind everything else.
        } else if s.clip_text {
            // The background is visible through the letters only.
            let area = r.intersect(canvas.clip);
            let (dx, dy) = (area.x0, area.y0);
            let at = Rect { x0: r.x0 - dx, y0: r.y0 - dy, x1: r.x1 - dx, y1: r.y1 - dy };
            let text = Pass { stencil: true, ..*self };
            let letters = layer(area, |c| text.flow(c, f, x - dx as f32, y - dy as f32, 1.0, false));
            let mut fill = layer(area, |c| {
                c.fill(at, bg);
                if let Some(l) = &s.layers {
                    self.layers(c, l, at, s, [0.0; 4], opacity);
                }
            });
            fill.pixels.iter_mut().zip(&letters.pixels).for_each(|(p, l)| *p = pixels::scale_alpha(*p, l >> 24));
            canvas.bitmap(&fill, dx, dy, None, 1.0);
        } else if let Some(mask) = s.mask.as_ref().filter(|m| m.has_image() && !masks_content(f)) {
            // Icons drawn as a coloured box behind a stencil.
            self.stencil(canvas, mask, r, bg);
        } else {
            // The colour lies below the last image and has the same edges.
            let clip = s.layers.as_ref().map_or(background::Area::Border, |l| l.clip(l.images.len().max(1) - 1));
            let is_blended = s.layers.as_ref().is_some_and(|l| l.is_blended());
            if is_blended && let Some(l) = &s.layers {
                self.mixed_layers(canvas, l, r, s, radii, bg, opacity);
            } else if bg.alpha() > 0 && clip != background::Area::Border {
                let (r, radii) = self.part_of(r, s, radii, clip);
                canvas.fill_rounded(r, radii, None, Ink::Flat(bg));
            } else if bg.alpha() > 0 && !is_blended {
                if round { canvas.fill_rounded(r, radii, None, Ink::Flat(bg)) } else { canvas.fill(r, bg) }
            }
            if let Some(l) = s.layers.as_ref().filter(|_| !is_blended) {
                self.layers(canvas, l, r, s, radii, opacity);
            }
        }

        self.shadows(canvas, f, r, radii, opacity, true);
        if let Some(b) = &s.frame
            && self.border_image(canvas, b, s, r, opacity)
        {
            return;
        }
        let widths = s.borders().map(|w| if w > 0.0 { (w * self.scale).round().max(1.0).px() } else { 0 });
        let style = s.border_style;
        // These are two frames, one in the other, which are lit from different sides.
        if style.iter().any(|b| matches!(b, BorderStyle::Groove | BorderStyle::Ridge)) {
            let half = |outer: bool| {
                style.map(|b| match b {
                    BorderStyle::Groove if outer => BorderStyle::Inset,
                    BorderStyle::Groove => BorderStyle::Outset,
                    BorderStyle::Ridge if outer => BorderStyle::Outset,
                    BorderStyle::Ridge => BorderStyle::Inset,
                    b => b,
                })
            };
            let (out, rest) = (widths.map(|w| w - w / 2), widths.map(|w| w / 2));
            let inner = Rect { x0: r.x0 + out[3], y0: r.y0 + out[0], x1: r.x1 - out[1], y1: r.y1 - out[2] };
            self.borders(canvas, s, r, radii, out, half(true), opacity);
            let radii = std::array::from_fn(|i| (radii[i] - out[i] as f32).max(0.0));
            return self.borders(canvas, s, inner, radii, rest, half(false), opacity);
        }
        self.borders(canvas, s, r, radii, widths, style, opacity);
    }

    /// The frame of a box.
    #[allow(clippy::too_many_arguments)]
    fn borders(
        &self,
        canvas: &mut Canvas,
        s: &ComputedStyle,
        r: Rect,
        radii: [f32; 4],
        widths: [i32; 4],
        style: [BorderStyle; 4],
        opacity: f32,
    ) {
        let round = radii.iter().any(|r| *r > 0.5);
        if widths == [0; 4] {
            return;
        }
        let color = |i: usize| {
            let lit_up = matches!(style[i], BorderStyle::Inset | BorderStyle::Outset);
            // Light and shadow would look odd in the colour of the text.
            let usual = if lit_up { Color(0xFFEE_EEEE) } else { s.color };
            let c = s.border_color[i].unwrap_or(usual).with_opacity(opacity);
            // Inset and outset fake a light source at the top left.
            match style[i] {
                BorderStyle::Inset => lit(c, i == 1 || i == 2),
                BorderStyle::Outset => lit(c, i == 0 || i == 3),
                _ => c,
            }
        };
        if matches!(style[0], BorderStyle::Dashed | BorderStyle::Dotted | BorderStyle::Double)
            && style == [style[0]; 4]
            && widths == [widths[0]; 4]
            && s.border_color == [s.border_color[0]; 4]
        {
            return canvas.frame(r, radii, widths[0], style[0], color(0));
        }
        let inner = Rect { x0: r.x0 + widths[3], y0: r.y0 + widths[0], x1: r.x1 - widths[1], y1: r.y1 - widths[2] };
        if round {
            let shrink = |i: usize, a: i32, b: i32| (radii[i] - a.max(b) as f32).max(0.0);
            let inner_radii = [
                shrink(0, widths[0], widths[3]),
                shrink(1, widths[0], widths[1]),
                shrink(2, widths[2], widths[1]),
                shrink(3, widths[2], widths[3]),
            ];
            let c: [Color; 4] = std::array::from_fn(color);
            let sides = |x, y| c[side(r, widths, x, y)];
            let ink = if c == [c[0]; 4] { Ink::Flat(c[0]) } else { Ink::At(&sides) };
            canvas.fill_rounded(r, radii, Some((inner, inner_radii)), ink);
            return;
        }
        let colors: [Color; 4] = std::array::from_fn(color);
        let solid = (0..4).all(|i| {
            widths[i] == 0 || !matches!(style[i], BorderStyle::Dashed | BorderStyle::Dotted | BorderStyle::Double)
        });
        let sides: Vec<usize> = (0..4).filter(|i| widths[*i] > 0).collect();
        if solid
            && widths.iter().any(|w| *w > 1)
            && sides.len() > 1
            && sides.iter().any(|i| colors[*i] != colors[sides[0]])
        {
            // Differently coloured sides meet in a diagonal; that is also how
            // little triangles are drawn.
            canvas.mitred(r, inner, widths, colors);
            return;
        }
        for (i, strip) in strips(r, inner).into_iter().enumerate() {
            let (w, c) = (widths[i], color(i));
            if w == 0 || c.alpha() == 0 {
                continue;
            }
            let strip = match style[i] {
                BorderStyle::Dashed | BorderStyle::Dotted if i % 2 == 1 => Rect { y0: r.y0, y1: r.y1, ..strip },
                _ => strip,
            };
            canvas.edge(strip, i % 2 == 0, w, style[i], c);
        }
    }
}

/// A colour in the light, or in the shadow, the way Chromium has it.
fn lit(c: Color, light: bool) -> Color {
    let [r, g, b, a] = c.channels();
    let most = r.max(g).max(b);
    let times = |[r, g, b]: [f32; 3], k: f32| [r, g, b].map(|v| (v * k).clamp(0.0, 1.0));
    let lighter = |c: [f32; 3]| match c.into_iter().fold(0.0, f32::max) {
        0.0 => [0.33; 3],
        m => times(c, (m + 0.33).min(1.0) / m),
    };
    let rgb = [r, g, b];
    let out = match () {
        // Shadows would not be seen on these.
        () if most <= 32.5 / 255.0 && light => lighter(lighter(rgb)),
        () if light && most > 0.9 => rgb,
        () if most <= 32.5 / 255.0 || light => lighter(rgb),
        () => times(rgb, (most - 0.33).max(0.0) / most),
    };
    Color::rgba(out[0], out[1], out[2], a)
}

/// The four sides between two rectangles: top, right, bottom and left.
fn strips(r: Rect, inner: Rect) -> [Rect; 4] {
    [
        Rect { y1: inner.y0, ..r },
        Rect { x0: inner.x1, y0: inner.y0, y1: inner.y1, ..r },
        Rect { y0: inner.y1, ..r },
        Rect { x1: inner.x0, y0: inner.y0, y1: inner.y1, ..r },
    ]
}

/// How long dashes and the gaps between them are, so that they come out even.
/// For dots the first is nothing.
fn rhythm(style: BorderStyle, w: f32, length: f32, closed: bool) -> (f32, f32) {
    // Thin dots are short dashes.
    let (dash, gap) = match style {
        BorderStyle::Dotted => (w, w),
        _ if w < 3.0 => (3.0 * w, 2.0 * w),
        _ => (2.0 * w, w),
    };
    let few = ((if closed { length } else { length + gap }) / (dash + gap)).floor();
    let gap_for = |n: f32| (length - n * dash) / if closed { n } else { n - 1.0 };
    let (wide, tight) = (gap_for(few), gap_for(few + 1.0));
    let gap = if tight <= 0.0 || (wide - gap).abs() < (tight - gap).abs() { wide } else { tight };
    (dash, if gap.is_finite() { gap.max(0.0) } else { length })
}

impl Canvas<'_> {
    /// One side of a frame.
    fn edge(&mut self, strip: Rect, horizontal: bool, w: i32, style: BorderStyle, c: Color) {
        match style {
            BorderStyle::Dashed | BorderStyle::Dotted => {
                let (a, b) = if horizontal { (strip.x0, strip.x1) } else { (strip.y0, strip.y1) };
                let (dash, gap) = rhythm(style, w as f32, (b - a) as f32, false);
                let step = (dash + gap).max(1.0);
                // Only those that can be seen: lines may be very long.
                let seen = if horizontal { (self.clip.x0, self.clip.x1) } else { (self.clip.y0, self.clip.y1) };
                let first = (((seen.0 - a) as f32 / step).floor() - 1.0).max(0.0) as i32;
                for i in first.. {
                    let p = a + (i as f32 * step).round().px();
                    if p >= b.min(seen.1) {
                        break;
                    }
                    let end = (p + dash.round().px()).min(b);
                    let dash =
                        if horizontal { Rect { x0: p, x1: end, ..strip } } else { Rect { y0: p, y1: end, ..strip } };
                    if style == BorderStyle::Dotted && w > 3 {
                        self.fill_round(dash, w as f32 / 2.0, c);
                    } else {
                        self.fill(dash, c);
                    }
                }
            }
            BorderStyle::Double if w >= 3 => {
                let t = (w as f32 / 3.0).round().px();
                let (a, b) = if horizontal {
                    (Rect { y1: strip.y0 + t, ..strip }, Rect { y0: strip.y1 - t, ..strip })
                } else {
                    (Rect { x1: strip.x0 + t, ..strip }, Rect { x0: strip.x1 - t, ..strip })
                };
                self.fill(a, c);
                self.fill(b, c);
            }
            _ => self.fill(strip, c),
        }
    }

    /// A frame that is the same on all sides, `w` wide.
    fn frame(&mut self, r: Rect, radii: [f32; 4], w: i32, style: BorderStyle, c: Color) {
        let shrunk = |by: i32| Rect { x0: r.x0 + by, y0: r.y0 + by, x1: r.x1 - by, y1: r.y1 - by };
        let less = |by: f32| radii.map(|v| (v - by).max(0.0));
        let round = radii.iter().any(|v| *v > 0.5);
        match style {
            BorderStyle::Double if w >= 3 => {
                let t = (w as f32 / 3.0).round().px();
                for (from, to) in [(0, t), (w - t, w)] {
                    let hole = Some((shrunk(to), less(to as f32)));
                    self.fill_rounded(shrunk(from), less(from as f32), hole, Ink::Flat(c));
                }
            }
            BorderStyle::Dashed | BorderStyle::Dotted if !round => {
                let sides = [
                    Rect { y1: r.y0 + w, ..r },
                    Rect { x0: r.x1 - w, ..r },
                    Rect { y0: r.y1 - w, ..r },
                    Rect { x1: r.x0 + w, ..r },
                ];
                sides.into_iter().enumerate().for_each(|(i, s)| self.edge(s, i % 2 == 0, w, style, c));
            }
            BorderStyle::Dashed | BorderStyle::Dotted => {
                // Along the middle of the line, clockwise from the end of the
                // first corner.
                let half = w as f32 / 2.0;
                let [x0, y0, x1, y1] = [r.x0 as f32 + half, r.y0 as f32 + half, r.x1 as f32 - half, r.y1 as f32 - half];
                let [a, b, c1, d] = less(half);
                let quarter = std::f32::consts::FRAC_PI_2;
                let lengths = [
                    x1 - x0 - a - b,
                    b * quarter,
                    y1 - y0 - b - c1,
                    c1 * quarter,
                    x1 - x0 - c1 - d,
                    d * quarter,
                    y1 - y0 - d - a,
                    a * quarter,
                ];
                let start = |i: usize| lengths[..i].iter().sum::<f32>();
                let length = start(8);
                let (dash, gap) = rhythm(style, w as f32, length, true);
                let is_dots = style == BorderStyle::Dotted && w > 3;
                let ink = |x: i32, y: i32| {
                    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                    // The corner: its middle, how round it is, where it begins.
                    let corner = if x < x0 + a && y < y0 + a {
                        Some((x0 + a, y0 + a, a, 7, (y0 + a - y).atan2(x0 + a - x)))
                    } else if x > x1 - b && y < y0 + b {
                        Some((x1 - b, y0 + b, b, 1, (x - x1 + b).atan2(y0 + b - y)))
                    } else if x > x1 - c1 && y > y1 - c1 {
                        Some((x1 - c1, y1 - c1, c1, 3, (y - y1 + c1).atan2(x - x1 + c1)))
                    } else if x < x0 + d && y > y1 - d {
                        Some((x0 + d, y1 - d, d, 5, (x0 + d - x).atan2(y - y1 + d)))
                    } else {
                        None
                    };
                    let (along, off) = match corner {
                        Some((mx, my, r, i, angle)) => (start(i) + angle * r, (x - mx).hypot(y - my) - r),
                        None => {
                            let sides = [
                                (y - y0, start(0) + x - x0 - a),
                                (x1 - x, start(2) + y - y0 - b),
                                (y1 - y, start(4) + x1 - c1 - x),
                                (x - x0, start(6) + y1 - d - y),
                            ];
                            let near = sides.into_iter().min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
                            near.map_or((0.0, 0.0), |(off, along)| (along, off))
                        }
                    };
                    let far = ((along - dash / 2.0).rem_euclid(dash + gap) - (dash + gap) / 2.0).abs();
                    // `far` is zero in the middle of a gap.
                    let from_dash = (dash + gap) / 2.0 - far;
                    let inside = if is_dots { half - from_dash.hypot(off) } else { dash / 2.0 - from_dash };
                    c.with_opacity((inside + 0.5).clamp(0.0, 1.0))
                };
                self.fill_rounded(r, radii, Some((shrunk(w), less(w as f32))), Ink::At(&ink));
            }
            _ => self.fill_rounded(r, radii, Some((shrunk(w), less(w as f32))), Ink::Flat(c)),
        }
    }
}

/// Which border side owns a pixel of the frame.
fn side(r: Rect, w: [i32; 4], x: i32, y: i32) -> usize {
    let rel = |d: i32, w: i32| if w > 0 { (d as f32 + 0.5) / w as f32 } else { f32::INFINITY };
    let d = [rel(y - r.y0, w[0]), rel(r.x1 - 1 - x, w[1]), rel(r.y1 - 1 - y, w[2]), rel(x - r.x0, w[3])];
    (0..4).min_by(|a, b| d[*a].total_cmp(&d[*b])).unwrap_or(0)
}

/// Where `object-fit` puts an image inside its box.
/// A line below or through some text.
/// What of an area lies between the left and right edge of another.
fn part_of(all: Rect, part: Rect) -> Rect {
    Rect { x0: part.x0, x1: part.x1, ..all }
}

fn text_line(canvas: &mut Canvas, r: Rect, look: LineStyle, c: Color) {
    let thick = r.y1 - r.y0;
    let mut pieces = |long: i32, gap: i32| {
        let first = r.x0.max(canvas.clip.x0 - (canvas.clip.x0 - r.x0).rem_euclid(long + gap));
        for x in (first..r.x1.min(canvas.clip.x1)).step_by((long + gap) as usize) {
            canvas.fill(Rect { x0: x, x1: (x + long).min(r.x1), ..r }, c);
        }
    };
    match look {
        LineStyle::Solid => canvas.fill(r, c),
        LineStyle::Dotted => pieces(thick, thick),
        LineStyle::Dashed => pieces(3 * thick, 2 * thick),
        LineStyle::Double => {
            canvas.fill(r, c);
            canvas.fill(Rect { y0: r.y1 + thick, y1: r.y1 + 2 * thick, ..r }, c);
        }
        LineStyle::Wavy => {
            let (t, high) = (thick as f32, 1.5 * thick as f32);
            let y = |x: i32| r.y0 as f32 + t + high * (x as f32 / (2.0 * t)).sin();
            let (from, to) = (r.x0.max(canvas.clip.x0 - 2), r.x1.min(canvas.clip.x1 + 2));
            for x in from..to {
                canvas.line((x as f32, y(x)), (x as f32 + 1.0, y(x + 1)), t, c);
            }
        }
    }
}

pub fn fit_object(s: &ComputedStyle, natural: (f32, f32), r: Rect, scale: f32) -> Rect {
    let (w, h) = ((r.x1 - r.x0) as f32, (r.y1 - r.y0) as f32);
    let (nw, nh) = natural;
    let (contain, cover) = ((w / nw).min(h / nh), (w / nw).max(h / nh));
    let k = match s.object_fit {
        ObjectFit::Fill => return r,
        ObjectFit::Contain => contain,
        ObjectFit::Cover => cover,
        ObjectFit::None => scale,
        ObjectFit::ScaleDown => contain.min(scale),
    };
    let (iw, ih) = ((nw * k).round(), (nh * k).round());
    let at = |p: &Lp, room: f32| (p.resolve(room / scale) * scale).round().px();
    let (x, y) = (r.x0 + at(&s.object_position.0, w - iw), r.y0 + at(&s.object_position.1, h - ih));
    Rect::new(x, y, iw.px(), ih.px())
}

impl Pass<'_> {
    fn shadows(&self, canvas: &mut Canvas, f: &Fragment, r: Rect, radii: [f32; 4], opacity: f32, inset: bool) {
        let k = self.scale;
        for s in f.style.shadows.iter().flat_map(|s| s.iter()).rev().filter(|s| s.inset == inset) {
            let color = s.color.unwrap_or(f.style.color).with_opacity(opacity);
            let px = |v: f32| (v * k).round().px();
            let grow = if inset { -px(s.spread) } else { px(s.spread) };
            let shape = Rect {
                x0: r.x0 + px(s.x) - grow,
                y0: r.y0 + px(s.y) - grow,
                x1: r.x1 + px(s.x) + grow,
                y1: r.y1 + px(s.y) + grow,
            };
            let shape_radii = radii.map(|v| if v > 0.0 { (v + grow as f32).max(0.0) } else { 0.0 });
            let sigma = s.blur * k / 2.0;
            let reach = (sigma * 3.0).ceil().px().max(1);
            let outer = Rect { x0: shape.x0 - reach, y0: shape.y0 - reach, x1: shape.x1 + reach, y1: shape.y1 + reach };
            // Outside for normal shadows, inside for inset ones.
            let area = if inset { r } else { outer }.intersect(canvas.clip);
            if area.is_empty() {
                continue;
            }
            // Strong blurs hide all detail, so the stencil can be smaller.
            let z = (sigma / 3.0).floor().max(1.0);
            // In the middle of long sides nothing changes, so the stencil
            // leaves most of that out.
            let edge = shape_radii.iter().fold(0.0, |a: f32, b| a.max(*b)).ceil().px() + 2 * reach + 2 * z as i32;
            let spare = |len: i32| (len - 2 * edge).max(0) / z as i32 * z as i32;
            let (mut cut_x, mut cut_y) = (spare(shape.x1 - shape.x0), spare(shape.y1 - shape.y0));
            let (sw, sh) = ((shape.x1 - shape.x0 - cut_x).max(0), (shape.y1 - shape.y0 - cut_y).max(0));
            let size = |len: i32| ((len as f32 / z).ceil() as usize + 1).max(2);
            let (mut w, mut h) = (size(sw + 2 * reach), size(sh + 2 * reach));
            let mut from = (outer.x0, outer.y0);
            let mut stencil = [reach, reach, reach + sw, reach + sh];
            // Of a shape with huge corners only what can be seen is made.
            let seen = Rect { x0: area.x0 - reach, y0: area.y0 - reach, x1: area.x1 + reach, y1: area.y1 + reach };
            let (seen_w, seen_h) = (size(seen.x1 - seen.x0), size(seen.y1 - seen.y0));
            if seen_w * seen_h < w * h {
                (w, h, cut_x, cut_y, from) = (seen_w, seen_h, 0, 0, (seen.x0, seen.y0));
                stencil = [shape.x0 - from.0, shape.y0 - from.1, shape.x1 - from.0, shape.y1 - from.1];
            }
            let small = stencil.map(|v| v as f32 / z);
            let small_radii = shape_radii.map(|v| v / z);
            let mut mask = vec![0u8; w * h];
            for (y, row) in mask.chunks_exact_mut(w).enumerate() {
                for (x, m) in row.iter_mut().enumerate() {
                    *m = (coverage_at(small, &small_radii, x as f32 + 0.5, y as f32 + 0.5) * 255.0) as u8;
                }
            }
            pixels::blur_channel(&mut mask, w, h, sigma / z);
            // Place in the stencil, and how much of the next dot is in it.
            let place = |v: i32, cut: i32, n: usize| {
                let v = if v <= reach + edge { v } else { (v - cut).max(reach + edge) };
                let v = if z == 1.0 { v as f32 } else { (v as f32 + 0.5) / z - 0.5 }.clamp(0.0, (n - 1) as f32);
                (v as usize, (v as usize + 1).min(n - 1), v.fract())
            };
            let columns: Vec<_> = (area.x0..area.x1).map(|x| place(x - from.0, cut_x, w)).collect();
            let mut line = vec![0u32; columns.len()];
            let mut last = None;
            let layer = canvas.layer;
            for y in area.y0..area.y1 {
                let at = place(y - from.1, cut_y, h);
                if last.replace(at) != Some(at) {
                    let (a, b) = (&mask[at.0 * w..][..w], &mask[at.1 * w..][..w]);
                    for (out, (i, j, f)) in line.iter_mut().zip(&columns) {
                        let row = |r: &[u8]| r[*i] as f32 * (1.0 - f) + r[*j] as f32 * f;
                        let m = (row(a) * (1.0 - at.2) + row(b) * at.2 + 0.5) as u32;
                        *out = if inset { 255 - m.min(255) } else { m } * color.alpha() / 255;
                    }
                }
                let (from, to) = whole_span(r, &radii, y);
                let row = canvas.row(y, area.x0, area.x1);
                let (a, b) = ((from - area.x0).clamp(0, row.len() as i32) as usize, (to - area.x0).max(0) as usize);
                let (a, b) = (a, b.clamp(a, row.len()));
                if inset {
                    // Next to nothing is left in the middle of most boxes.
                    let inner = row[a..b].iter_mut().zip(&line[a..b]).filter(|(_, m)| **m > 0);
                    inner.for_each(|(p, m)| *p = over(*p, color.0, *m, layer));
                }
                for i in (0..a).chain(b..row.len()).filter(|i| line[*i] > 0) {
                    let own = coverage(r, &radii, area.x0 + i as i32, y);
                    let a = line[i] as f32 * if inset { own } else { 1.0 - own };
                    row[i] = over(row[i], color.0, a as u32, layer);
                }
            }
        }
    }

    /// Size and offset of one tile of a layer, in device pixels.
    fn tile(&self, l: &Layers, i: usize, r: Rect, natural: Option<(f32, f32)>) -> (f32, f32, f32, f32) {
        let k = self.scale;
        let (w, h) = ((r.x1 - r.x0) as f32, (r.y1 - r.y0) as f32);
        // Gradients have no size of their own and fill the box.
        let (nw, nh) = natural.map_or((w, h), |(a, b)| (a * k, b * k));
        let (tw, th) = match l.size(i) {
            background::Size::Cover if natural.is_some() => {
                let f = (w / nw).max(h / nh);
                (nw * f, nh * f)
            }
            background::Size::Contain if natural.is_some() => {
                let f = (w / nw).min(h / nh);
                (nw * f, nh * f)
            }
            background::Size::Length(a, b) => {
                let a = a.map(|a| a.resolve(w / k) * k);
                let b = b.map(|b| b.resolve(h / k) * k);
                match (a, b) {
                    (Some(a), Some(b)) => (a, b),
                    (Some(a), None) => (a, if natural.is_some() { a * nh / nw } else { h }),
                    (None, Some(b)) => (if natural.is_some() { b * nw / nh } else { w }, b),
                    (None, None) => (nw, nh),
                }
            }
            _ => (w, h),
        };
        let (px, py) = l.position(i);
        (tw, th, px.resolve((w - tw) / k) * k, py.resolve((h - th) / k) * k)
    }

    /// Calls `f` with the top left corner of every visible tile.
    /// Without a repetition they begin at `from`.
    fn tiles(
        from: Rect,
        r: Rect,
        clip: Rect,
        t: (f32, f32, f32, f32),
        repeat: (bool, bool),
        mut f: impl FnMut(i32, i32),
    ) {
        let (tw, th, ox, oy) = t;
        let range = |repeat: bool, start: i32, offset: f32, size: f32, lo: i32, hi: i32| {
            let first = start as f32 + offset;
            // Tiny tiles would mean millions of draws.
            if !repeat || size < 1.0 {
                return (first, 1);
            }
            let skip = ((lo as f32 - first) / size).floor();
            let count = ((hi as f32 - first) / size).ceil() - skip;
            (first + skip * size, count.clamp(0.0, 4096.0) as i32)
        };
        let area = r.intersect(clip);
        let (x0, nx) = range(repeat.0, from.x0, ox, tw, area.x0, area.x1);
        let (y0, ny) = range(repeat.1, from.y0, oy, th, area.y0, area.y1);
        for y in 0..ny {
            for x in 0..nx {
                f((x0 + x as f32 * tw).snap().px(), (y0 + y as f32 * th).snap().px());
            }
        }
    }

    /// The part of a box with this name, and how round it is.
    fn part_of(&self, r: Rect, s: &ComputedStyle, radii: [f32; 4], part: background::Area) -> (Rect, [f32; 4]) {
        let borders = s.borders();
        let width = (r.x1 - r.x0) as f32 / self.scale;
        let edge = |i: usize| match part {
            background::Area::Border => 0.0,
            background::Area::Padding => borders[i],
            background::Area::Content => borders[i] + s.padding[i].resolve(width),
        };
        let e: [f32; 4] = std::array::from_fn(|i| (edge(i) * self.scale).round());
        let inner = Rect { x0: r.x0 + e[3].px(), y0: r.y0 + e[0].px(), x1: r.x1 - e[1].px(), y1: r.y1 - e[2].px() };
        let shrink = |i: usize, a: usize, b: usize| (radii[i] - e[a].max(e[b])).max(0.0);
        (inner, [shrink(0, 0, 3), shrink(1, 0, 1), shrink(2, 2, 1), shrink(3, 2, 3)])
    }

    /// Backgrounds whose colours are mixed with those below.
    #[allow(clippy::too_many_arguments)]
    fn mixed_layers(
        &self,
        canvas: &mut Canvas,
        l: &Layers,
        r: Rect,
        s: &ComputedStyle,
        radii: [f32; 4],
        bg: Color,
        opacity: f32,
    ) {
        let area = r.intersect(canvas.clip);
        let (dx, dy) = (area.x0, area.y0);
        let at = r.moved(-dx, -dy);
        let pass = self.shifted(dx as f32, dy as f32);
        let mut all = layer(area, |c| c.fill(at, bg));
        for i in (0..l.images.len()).rev() {
            let one = layer(area, |c| pass.layer(c, l, i, at, s, [0.0; 4], opacity));
            for (to, from) in all.pixels.iter_mut().zip(&one.pixels).filter(|(_, p)| **p != 0) {
                *to = mixed(*to, *from, l.blend(i));
            }
        }
        canvas.bitmap(&all, dx, dy, Some((r, radii)), 1.0);
    }

    /// Paints the picture that stands for the border. Returns false if it is
    /// not there.
    fn border_image(&self, canvas: &mut Canvas, b: &BorderImage, s: &ComputedStyle, r: Rect, opacity: f32) -> bool {
        let k = self.scale;
        let borders = s.borders();
        let out: [f32; 4] = std::array::from_fn(|i| match &b.outset[i] {
            frame::Extent::Times(n) => n * borders[i] * k,
            frame::Extent::Length(l) => l.resolve(0.0) * k,
            frame::Extent::Auto => 0.0,
        });
        let area =
            Rect { x0: r.x0 - out[3].px(), y0: r.y0 - out[0].px(), x1: r.x1 + out[1].px(), y1: r.y1 + out[2].px() };
        let (w, h) = ((area.x1 - area.x0) as f32, (area.y1 - area.y0) as f32);
        if w < 1.0 || h < 1.0 || w * h > 5e7 {
            return true;
        }
        // The picture, and how many of its pixels are one of the page.
        let (picture, dots) = match &b.source {
            background::Image::None => return false,
            background::Image::Gradient(g) => {
                let whole = Rect::new(0, 0, w as i32, h as i32);
                let ramp = Ramp::new(g, whole, s.color, 1.0, k);
                (Arc::new(layer(whole, |c| c.fill_rounded(whole, [0.0; 4], None, Ink::Ramp(&ramp)))), k)
            }
            background::Image::Url(u) => {
                let Some(data) = self.layout.images.get(u) else { return false };
                let size = |v: f32| (v * k).round().max(1.0) as u32;
                match self.images.get(data, size(data.width as f32), size(data.height as f32)) {
                    Some(p) => (p, k),
                    None => return true,
                }
            }
        };
        let (pw, ph) = (picture.width as f32, picture.height as f32);
        let cut: [f32; 4] = std::array::from_fn(|i| {
            let side = if i % 2 == 0 { ph } else { pw };
            let (v, percent) = b.slice[i];
            if percent { v / 100.0 * side } else { v * dots }.min(side)
        });
        let mut edge: [f32; 4] = std::array::from_fn(|i| match &b.width[i] {
            frame::Extent::Times(n) => n * borders[i] * k,
            frame::Extent::Length(l) => l.resolve(if i % 2 == 0 { h } else { w } / k) * k,
            frame::Extent::Auto => cut[i],
        });
        let fit = (w / (edge[1] + edge[3]).max(1.0)).min(h / (edge[0] + edge[2]).max(1.0)).min(1.0);
        edge.iter_mut().for_each(|e| *e = (*e * fit).round());
        // Beginning and end of the three parts in each direction.
        let from = ([0.0, cut[3], pw - cut[1], pw], [0.0, cut[0], ph - cut[2], ph]);
        let to = ([0.0, edge[3], w - edge[1], w], [0.0, edge[0], h - edge[2], h]);
        for y in 0..3 {
            for x in 0..3 {
                if (x, y) == (1, 1) && !b.middle {
                    continue;
                }
                let part = [from.0[x], from.1[y], from.0[x + 1], from.1[y + 1]];
                let (pw, ph) = (part[2] - part[0], part[3] - part[1]);
                let place = Rect {
                    x0: area.x0 + to.0[x].px(),
                    y0: area.y0 + to.1[y].px(),
                    x1: area.x0 + to.0[x + 1].px(),
                    y1: area.y0 + to.1[y + 1].px(),
                };
                let (w, h) = ((place.x1 - place.x0) as f32, (place.y1 - place.y0) as f32);
                if pw < 0.5 || ph < 0.5 || w < 1.0 || h < 1.0 {
                    continue;
                }
                // Along the edges tiles keep their shape.
                let scale = |edge: f32, cut: f32| if cut > 0.0 && edge > 0.0 { edge / cut } else { 1.0 };
                let kx = if y == 0 { scale(edge[0], cut[0]) } else { scale(edge[2], cut[2]) };
                let ky = if x == 0 { scale(edge[3], cut[3]) } else { scale(edge[1], cut[1]) };
                let across = tiling(if x == 1 { b.fills[0] } else { frame::Fill::Stretch }, w, pw * kx);
                let down = tiling(if y == 1 { b.fills[1] } else { frame::Fill::Stretch }, h, ph * ky);
                canvas.piece(&picture, part, place, (across, down), opacity);
            }
        }
        true
    }

    fn layers(&self, canvas: &mut Canvas, l: &Layers, r: Rect, s: &ComputedStyle, radii: [f32; 4], opacity: f32) {
        (0..l.images.len()).rev().for_each(|i| self.layer(canvas, l, i, r, s, radii, opacity));
    }

    #[allow(clippy::too_many_arguments)]
    fn layer(
        &self,
        canvas: &mut Canvas,
        l: &Layers,
        i: usize,
        r: Rect,
        s: &ComputedStyle,
        radii: [f32; 4],
        opacity: f32,
    ) {
        let (mut from, _) = self.part_of(r, s, radii, l.origin(i));
        if l.is_fixed(i) {
            let v = self.layout.viewport;
            let size = |v: f32| (v * self.scale).round().px();
            from = Rect::new(self.window.0.px(), self.window.1.px(), size(v.width), size(v.height));
        }
        let (r, radii) = self.part_of(r, s, radii, l.clip(i));
        let round = radii.iter().any(|v| *v > 0.5);
        match &l.images[i] {
            background::Image::None => {}
            background::Image::Gradient(g) => {
                let t = self.tile(l, i, from, None);
                let old = canvas.push_clip(r);
                let clip = canvas.clip;
                Self::tiles(from, r, clip, t, l.repeat(i), |x, y| {
                    let area = Rect::new(x, y, t.0.round().px(), t.1.round().px());
                    let ramp = Ramp::new(g, area, s.color, opacity, self.scale);
                    let whole = area == r;
                    canvas.fill_rounded(area, if whole { radii } else { [0.0; 4] }, None, Ink::Ramp(&ramp));
                });
                canvas.clip = old;
            }
            background::Image::Url(u) => {
                let Some(data) = self.layout.images.get(u) else { return };
                let t = self.tile(l, i, from, Some((data.width as f32, data.height as f32)));
                let size = (t.0.round().max(0.0) as u32, t.1.round().max(0.0) as u32);
                let Some(b) = self.images.get(data, size.0, size.1) else { return };
                let frame = round.then_some((r, radii));
                let old = canvas.push_clip(r);
                let clip = canvas.clip;
                if data.moves() && !clip.is_empty() {
                    canvas.films.push(clip);
                }
                Self::tiles(from, r, clip, t, l.repeat(i), |x, y| canvas.bitmap(&b, x, y, frame, opacity));
                canvas.clip = old;
            }
        }
    }

    /// Fills the opaque parts of the mask image with one colour.
    fn stencil(&self, canvas: &mut Canvas, l: &Layers, r: Rect, color: Color) {
        let Some((i, u)) = l.images.iter().enumerate().find_map(|(i, m)| match m {
            background::Image::Url(u) => Some((i, u)),
            _ => None,
        }) else {
            return canvas.fill(r, color);
        };
        // Until the stencil is there, a solid box would only be noise.
        let Some(data) = self.layout.images.get(u) else { return };
        let t = self.tile(l, i, r, Some((data.width as f32, data.height as f32)));
        let size = (t.0.round().max(0.0) as u32, t.1.round().max(0.0) as u32);
        let Some(b) = self.images.get(data, size.0, size.1) else { return };
        let clip = canvas.clip.intersect(r);
        let mut tiles = Vec::new();
        Self::tiles(r, r, clip, t, l.repeat(i), |x, y| tiles.push(Rect::new(x, y, size.0 as i32, size.1 as i32)));
        for tile in tiles {
            let area = tile.intersect(clip);
            for y in area.y0..area.y1 {
                for x in area.x0..area.x1 {
                    let a = b.pixels[((y - tile.y0) as u32 * b.width + (x - tile.x0) as u32) as usize] >> 24;
                    if a > 0 {
                        let layer = canvas.layer;
                        let p = canvas.pixel(x, y);
                        *p = over(*p, color.0, a * color.alpha() / 255, layer);
                    }
                }
            }
        }
    }
}

/// A gradient prepared for one box.
struct Ramp {
    /// Where the box is. Everything else is seen from there, so that the same
    /// pixel of a box gets the same colour wherever that is painted.
    origin: (i32, i32),
    kind: RampKind,
    repeating: bool,
    /// Straight up or down.
    same_in_rows: bool,
    /// Straight to one side.
    same_in_columns: bool,
    stops: Vec<(f32, Color)>,
    /// The colours from the first stop to the last in small steps, and how
    /// many there are for a distance of 1. Mixing colours for every pixel
    /// takes many times as long.
    table: Vec<Color>,
    steps: f32,
}

enum RampKind {
    Linear { dir: (f32, f32), start: f32, length: f32 },
    Radial { center: (f32, f32), radius: (f32, f32) },
    Conic { center: (f32, f32), from: f32 },
}

impl Ramp {
    fn new(g: &Gradient, r: Rect, current: Color, opacity: f32, scale: f32) -> Ramp {
        let (w, h) = ((r.x1 - r.x0) as f32, (r.y1 - r.y0) as f32);
        let place = |c: &(Lp, Lp)| {
            let at = |l: &Lp, size: f32| l.resolve(size / scale) * scale;
            (at(&c.0, w), at(&c.1, h))
        };
        let (kind, length) = match &g.shape {
            Shape::Angle(_) | Shape::Corner(..) => {
                let (dx, dy) = match g.shape {
                    // Perpendicular to the other diagonal, as the specification asks.
                    Shape::Corner(x, y) => {
                        let len = (w * w + h * h).sqrt().max(1.0);
                        (x * h / len, y * w / len)
                    }
                    Shape::Angle(a) => (a.to_radians().sin(), -a.to_radians().cos()),
                    _ => (0.0, 1.0),
                };
                let length = ((w * dx).abs() + (h * dy).abs()).max(1.0);
                let (cx, cy) = (w / 2.0, h / 2.0);
                (RampKind::Linear { dir: (dx, dy), start: cx * dx + cy * dy - length / 2.0, length }, length)
            }
            Shape::Radial { circle, extent, center } => {
                let (cx, cy) = place(center);
                let (near_x, far_x) = (cx.abs().min((w - cx).abs()), cx.abs().max((w - cx).abs()));
                let (near_y, far_y) = (cy.abs().min((h - cy).abs()), cy.abs().max((h - cy).abs()));
                let diagonal = |a: f32, b: f32| (a * a + b * b).sqrt();
                // An ellipse through a corner has the proportions of the sides.
                let root = std::f32::consts::SQRT_2;
                let (rx, ry) = match (extent, circle) {
                    (Extent::Size(a, b), _) => place(&(a.clone(), b.clone())),
                    (Extent::ClosestSide, true) => (near_x.min(near_y), near_x.min(near_y)),
                    (Extent::FarthestSide, true) => (far_x.max(far_y), far_x.max(far_y)),
                    (Extent::ClosestCorner, true) => (diagonal(near_x, near_y), diagonal(near_x, near_y)),
                    (Extent::FarthestCorner, true) => (diagonal(far_x, far_y), diagonal(far_x, far_y)),
                    (Extent::ClosestSide, false) => (near_x, near_y),
                    (Extent::FarthestSide, false) => (far_x, far_y),
                    (Extent::ClosestCorner, false) => (near_x * root, near_y * root),
                    (Extent::FarthestCorner, false) => (far_x * root, far_y * root),
                };
                (RampKind::Radial { center: (cx, cy), radius: (rx.max(0.01), ry.max(0.01)) }, rx)
            }
            Shape::Conic { from, center } => {
                let (cx, cy) = place(center);
                (RampKind::Conic { center: (cx, cy), from: *from }, 1.0)
            }
        };
        let css_length = (length / scale).max(0.01);
        let mut pos: Vec<Option<f32>> =
            g.stops.iter().map(|s| s.1.as_ref().map(|p| p.resolve(css_length) / css_length)).collect();
        let last = pos.len() - 1;
        pos[0].get_or_insert(0.0);
        pos[last].get_or_insert(1.0);
        let mut stops: Vec<(f32, Color)> = Vec::with_capacity(pos.len());
        for i in 0..pos.len() {
            let p = pos[i].unwrap_or_else(|| {
                let before = stops.last().map_or(0.0, |s| s.0);
                let next = (i..pos.len()).find(|j| pos[*j].is_some()).unwrap_or(last);
                before + (pos[next].unwrap_or(1.0) - before) / (next - i + 1) as f32
            });
            let p = p.max(stops.last().map_or(f32::NEG_INFINITY, |s| s.0));
            stops.push((p, g.stops[i].0.unwrap_or(current).with_opacity(opacity)));
        }
        let origin = (r.x0, r.y0);
        let same_in_rows = matches!(kind, RampKind::Linear { dir, .. } if dir.0.abs() < 1e-6);
        let same_in_columns = matches!(kind, RampKind::Linear { dir, .. } if dir.1.abs() < 1e-6);
        let (table, repeating) = (Vec::new(), g.repeating);
        let mut ramp = Ramp { origin, kind, repeating, same_in_rows, same_in_columns, stops, table, steps: 0.0 };
        let span = ramp.stops[last].0 - ramp.stops[0].0;
        // Finer than the pixels, so that hard edges stay where they are.
        let count = (length * span * 4.0).clamp(1024.0, 16384.0);
        if span > 0.0 && f64::from(w) * f64::from(h) > f64::from(count) {
            ramp.steps = count / span;
            ramp.table =
                (0..count as u32).map(|i| ramp.mixed(ramp.stops[0].0 + (i as f32 + 0.5) / ramp.steps)).collect();
        }
        ramp
    }

    fn at(&self, x: i32, y: i32) -> Color {
        // Without a hint of a slope from rounding.
        let x = if self.same_in_rows { 0 } else { x - self.origin.0 };
        let y = if self.same_in_columns { 0 } else { y - self.origin.1 };
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let mut t = match &self.kind {
            RampKind::Linear { dir, start, length } => (x * dir.0 + y * dir.1 - start) / length,
            RampKind::Radial { center, radius } => {
                let (dx, dy) = ((x - center.0) / radius.0, (y - center.1) / radius.1);
                (dx * dx + dy * dy).sqrt()
            }
            RampKind::Conic { center, from } => {
                let a = (x - center.0).atan2(center.1 - y).to_degrees() - from;
                a.rem_euclid(360.0) / 360.0
            }
        };
        let (first, last) = (self.stops[0].0, self.stops[self.stops.len() - 1].0);
        if self.repeating && last > first {
            t = first + (t - first).rem_euclid(last - first);
        }
        if t >= first && t < last && !self.table.is_empty() {
            let i = ((t - first) * self.steps) as usize;
            return self.table[i.min(self.table.len() - 1)];
        }
        self.mixed(t)
    }

    /// The colour at this place between the stops.
    fn mixed(&self, t: f32) -> Color {
        let i = self.stops.partition_point(|s| s.0 <= t);
        if i == 0 {
            return self.stops[0].1;
        }
        let Some(b) = self.stops.get(i) else { return self.stops[i - 1].1 };
        let a = self.stops[i - 1];
        a.1.mix(b.1, (t - a.0) / (b.0 - a.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts() {
        let mut p = Parts::default();
        p.add(Rect::new(0, 0, 100, 10));
        p.add(Rect::new(50, 5, 100, 10));
        p.add(Rect::new(5, 5, 0, 10));
        assert_eq!(p, Rect::new(0, 0, 150, 15).into());
        // What is far away stays on its own, but not without end.
        let far = |i: i32| Rect::new(i * 1000 % 7000, i * 900, 200, 200);
        (1..30).for_each(|i| p.add(far(i)));
        assert!(p.0.len() > 2 && p.0.len() <= Parts::MOST);
        assert!((1..30).all(|i| p.covers(far(i))) && p.covers(Rect::new(0, 0, 150, 15)));
    }

    #[test]
    fn layers_keep_their_transparency() {
        let area = Rect::new(0, 0, 4, 1);
        let b = layer(area, |c| {
            c.fill(Rect::new(1, 0, 1, 1), Color(0x80FF_0000));
            c.fill(Rect::new(2, 0, 1, 1), Color::WHITE);
        });
        assert_eq!(b.pixels, [0, 0x8080_0000, 0xFFFF_FFFF, 0]);
        // Painting the layer equals painting directly.
        let mut px = vec![0x0000_00FF; 4];
        Canvas::new(&mut px, 4, 1).bitmap(&b, 0, 0, None, 1.0);
        assert_eq!((px[0], px[2]), (0x0000_00FF, 0x00FF_FFFF));
        assert!((px[1] >> 16).abs_diff(0x80) <= 1 && (px[1] & 0xFF).abs_diff(0x7F) <= 1);
    }

    #[test]
    fn rows_are_composed_like_pixels() {
        let mut n = 12345u32;
        let mut next = || {
            n ^= n << 13;
            n ^= n >> 17;
            n ^= n << 5;
            n
        };
        for round in 0..400 {
            // Also some that are not possible, brighter than their alpha.
            let below: Vec<u32> = (0..37).map(|_| next()).collect();
            let above: Vec<u32> = (0..37).map(|_| if round % 3 == 0 { next() & 0x00FF_FFFF } else { next() }).collect();
            let k = [0, 1, 77, 128, 255, 256][round % 6];
            for layer in [false, true] {
                let one: Vec<u32> = below.iter().zip(&above).map(|(d, s)| compose(*d, *s, k, layer)).collect();
                let mut all = below.clone();
                compose_any(&mut all, &above, k, layer);
                assert_eq!(all, one, "{k} {layer}");
                all.clone_from(&below);
                compose_row(&mut all, &above, k, layer);
                assert_eq!(all, one, "{k} {layer}");
            }
            let mut all = below.clone();
            add_row(&mut all, &above, 0, u32::MAX);
            let sum = |a: u32, b: u32| {
                (0..4).map(|i| ((a >> (i * 8) & 255) + (b >> (i * 8) & 255)).min(255) << (i * 8)).sum::<u32>()
            };
            assert!(all.iter().zip(&below).zip(&above).all(|((c, a), b)| *c == sum(*a, *b)));
        }
    }

    #[test]
    fn blending() {
        assert_eq!(blend(0x000000, 0xFFFFFF, 255), 0xFFFFFF);
        assert_eq!(blend(0x123456, 0xFFFFFF, 0), 0x123456);
        assert_eq!(blend(0x000000, 0xFF8040, 128), 0x804020);
    }

    #[test]
    fn drawing_stays_inside_the_clip() {
        let mut px = vec![0; 100];
        let mut c = Canvas::new(&mut px, 10, 10);
        c.push_clip(Rect::new(2, 2, 3, 3));
        c.fill(Rect::new(-50, -50, 200, 200), Color::WHITE);
        c.fill_round(Rect::new(-50, -50, 200, 200), 5.0, Color::WHITE);
        c.line((-5.0, -5.0), (20.0, 20.0), 9.0, Color::WHITE);
        assert_eq!(px.iter().filter(|p| **p != 0).count(), 9);
    }

    #[test]
    fn rows_are_composed_like_single_pixels() {
        let mut seed = 1u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed ^ seed >> 13
        };
        for round in 0..4000 {
            let n = round % 29;
            // Premultiplied: no channel is above alpha.
            let from: Vec<u32> = (0..n)
                .map(|_| {
                    let a = [0, 255, random() % 256][(random() % 3) as usize];
                    let a = if round % 5 == 0 {
                        255
                    } else if round % 5 == 1 {
                        0
                    } else {
                        a
                    };
                    let c = |v: u32| v % (a + 1);
                    a << 24 | c(random()) << 16 | c(random()) << 8 | c(random())
                })
                .collect();
            let to: Vec<u32> = (0..n).map(|_| random()).collect();
            let k = [256, 0, 128, random() % 257][(random() % 4) as usize];
            for layer in [false, true] {
                let mut got = to.clone();
                compose_row(&mut got, &from, k, layer);
                let want: Vec<u32> = to.iter().zip(&from).map(|(d, s)| compose(*d, *s, k, layer)).collect();
                assert_eq!(got, want, "{k} {layer}");
            }
        }
    }

    #[test]
    fn gradients_reach_both_ends() {
        let g = Gradient {
            shape: Shape::Angle(90.0),
            repeating: false,
            stops: vec![(Some(Color::BLACK), None), (Some(Color::WHITE), None)],
        };
        let r = Ramp::new(&g, Rect::new(0, 0, 256, 1), Color::BLACK, 1.0, 1.0);
        assert_eq!(r.at(0, 0).0 & 0xFF, 0);
        assert_eq!(r.at(255, 0).0 & 0xFF, 255);
        assert_eq!(r.at(128, 0).0 & 0xFF, 128);
    }

    #[test]
    fn gradients_from_a_table_look_the_same() {
        let c = [Some(Color(0xFFFF_2040)), Some(Color(0x2000_FF80)), Some(Color::BLACK), Some(Color::WHITE)];
        let at = |p: f32| Some(Lp::Linear { px: 0.0, pct: p });
        // The last two make a hard edge.
        let stops = vec![(c[0], at(0.0)), (c[1], at(40.0)), (c[2], at(40.0)), (c[3], at(100.0))];
        for (angle, repeating) in [(90.0, false), (37.0, true), (180.0, false)] {
            let g = Gradient { shape: Shape::Angle(angle), repeating, stops: stops.clone() };
            let r = Ramp::new(&g, Rect::new(0, 0, 700, 300), Color::BLACK, 1.0, 1.0);
            assert!(!r.table.is_empty());
            let exact = Ramp { table: Vec::new(), ..Ramp::new(&g, Rect::new(0, 0, 700, 300), Color::BLACK, 1.0, 1.0) };
            let off = |a: Color, b: Color| (0..4).any(|i| (a.0 >> (i * 8) & 255).abs_diff(b.0 >> (i * 8) & 255) > 2);
            let all = (0..300).flat_map(|y| (0..700).map(move |x| (x, y)));
            let bad = all.filter(|(x, y)| off(r.at(*x, *y), exact.at(*x, *y))).count();
            // Only right at an edge.
            assert!(bad < 700, "{bad} pixels at {angle}");
        }
    }
}
