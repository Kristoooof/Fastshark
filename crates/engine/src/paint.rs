//! Software rasterizer: paints fragments into a 0x00RRGGBB buffer.
//!
//! Only the visible part of a page is ever turned into pixels, and it goes
//! straight into the window's buffer: no layers, no tiles, no GPU process.

use crate::css::background::{self, Extent, Gradient, Layers, Shape};
use crate::css::color::Color;
use crate::css::property::{BorderStyle, Float, ObjectFit, Position};
use crate::css::values::Lp;
use crate::dom::NodeId;
use crate::image::{Bitmap, ImageCache};
use crate::layout::{Child, Fragment, FragmentKind, Layout};
use crate::style::ComputedStyle;
use crate::text::{FontContext, PageFonts, Shaped, TextBackend};
use std::sync::Arc;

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
    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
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

pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    pub width: i32,
    pub height: i32,
    pub clip: Rect,
}

impl<'a> Canvas<'a> {
    pub fn new(pixels: &'a mut [u32], width: u32, height: u32) -> Self {
        assert!(pixels.len() >= width as usize * height as usize);
        let (width, height) = (width as i32, height as i32);
        Canvas { pixels, width, height, clip: Rect::new(0, 0, width, height) }
    }

    /// Narrows the clip and returns the old one, to be restored by the caller.
    pub fn push_clip(&mut self, r: Rect) -> Rect {
        let clip = self.clip.intersect(r);
        std::mem::replace(&mut self.clip, clip)
    }

    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let start = (y * self.width) as usize;
        &mut self.pixels[start + x0 as usize..start + x1 as usize]
    }

    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(self.clip);
        if r.is_empty() || c.alpha() == 0 {
            return;
        }
        let (src, a) = (c.0 & 0x00FF_FFFF, c.alpha());
        for y in r.y0..r.y1 {
            let row = self.row(y, r.x0, r.x1);
            if a == 255 {
                row.fill(src);
            } else {
                row.iter_mut().for_each(|p| *p = blend(*p, src, a));
            }
        }
    }

    /// Fills a rounded rectangle; `color` is asked per pixel for gradients.
    fn fill_rounded(
        &mut self,
        r: Rect,
        radii: [f32; 4],
        hole: Option<(Rect, [f32; 4])>,
        color: impl Fn(i32, i32) -> Color,
    ) {
        let area = r.intersect(self.clip);
        if area.is_empty() {
            return;
        }
        for y in area.y0..area.y1 {
            let start = (y * self.width) as usize;
            for x in area.x0..area.x1 {
                let mut cover = coverage(r, &radii, x, y);
                if let Some((h, hr)) = &hole {
                    cover *= 1.0 - coverage(*h, hr, x, y);
                }
                if cover <= 0.0 {
                    continue;
                }
                let c = color(x, y);
                let a = (c.alpha() as f32 * cover + 0.5) as u32;
                let p = &mut self.pixels[start + x as usize];
                *p = blend(*p, c.0 & 0x00FF_FFFF, a);
            }
        }
    }

    pub fn fill_round(&mut self, r: Rect, radius: f32, c: Color) {
        self.fill_rounded(r, [radius; 4], None, |_, _| c);
    }

    pub fn stroke_round(&mut self, r: Rect, radius: f32, width: i32, c: Color) {
        let hole = Rect { x0: r.x0 + width, y0: r.y0 + width, x1: r.x1 - width, y1: r.y1 - width };
        self.fill_rounded(r, [radius; 4], Some((hole, [(radius - width as f32).max(0.0); 4])), |_, _| c);
    }

    /// Anti-aliased line with round caps.
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        let pad = width / 2.0 + 1.0;
        let r = Rect {
            x0: (a.0.min(b.0) - pad).floor() as i32,
            y0: (a.1.min(b.1) - pad).floor() as i32,
            x1: (a.0.max(b.0) + pad).ceil() as i32,
            y1: (a.1.max(b.1) + pad).ceil() as i32,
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
                    let p = &mut self.pixels[(y * self.width + x) as usize];
                    *p = blend(*p, c.0 & 0x00FF_FFFF, (c.alpha() as f32 * cover) as u32);
                }
            }
        }
    }

    fn bitmap(&mut self, b: &Bitmap, x: i32, y: i32, frame: Option<(Rect, [f32; 4])>, opacity: f32) {
        let r = Rect::new(x, y, b.width as i32, b.height as i32).intersect(self.clip);
        if r.is_empty() {
            return;
        }
        let plain = b.opaque && opacity >= 1.0 && frame.is_none();
        for py in r.y0..r.y1 {
            let src = &b.pixels[((py - y) as u32 * b.width) as usize..][(r.x0 - x) as usize..(r.x1 - x) as usize];
            let row = self.row(py, r.x0, r.x1);
            if plain {
                row.iter_mut().zip(src).for_each(|(d, s)| *d = s & 0x00FF_FFFF);
                continue;
            }
            for (i, (d, s)) in row.iter_mut().zip(src).enumerate() {
                let mut k = opacity;
                if let Some((f, radii)) = &frame {
                    k *= coverage(*f, radii, r.x0 + i as i32, py);
                }
                // Premultiplied source over destination.
                let k = (k * 256.0) as u32;
                let a = ((s >> 24) * k) >> 8;
                let ch = |sh: u32| ((((s >> sh & 255) * k) >> 8) + (*d >> sh & 255) * (255 - a) / 255).min(255) << sh;
                *d = ch(16) | ch(8) | ch(0);
            }
        }
    }

    /// Draws shaped text with its baseline at `y`.
    pub fn text(&mut self, fonts: &FontContext, s: &Shaped, x: f32, y: f32, scale: f32, c: Color) {
        let alpha = c.alpha();
        if alpha == 0 {
            return;
        }
        let y = y.round() as i32;
        for g in &s.glyphs {
            let gx = x + g.x * scale;
            if gx > self.clip.x1 as f32 || gx < self.clip.x0 as f32 - s.size * scale * 3.0 {
                continue;
            }
            // Quarter pixel positions keep the spacing even at small sizes.
            let quarter = (gx * 4.0).round();
            let px = (quarter / 4.0).floor() as i32;
            let sub = (quarter - px as f32 * 4.0) as u8;
            let Some(img) = fonts.glyph(g.font, g.id, s.size * scale, sub) else { continue };
            let (left, top) = (px + img.left, y - img.top - (g.y * scale).round() as i32);
            let r = Rect::new(left, top, img.width as i32, img.height as i32).intersect(self.clip);
            for py in r.y0..r.y1 {
                let src = (py - top) as usize * img.width as usize;
                let row = (py * self.width) as usize;
                for px in r.x0..r.x1 {
                    let i = src + (px - left) as usize;
                    let d = &mut self.pixels[row + px as usize];
                    if img.color {
                        if let [r, g, b, a] = img.data[i * 4..i * 4 + 4] {
                            let rgb = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                            *d = blend(*d, rgb, a as u32 * alpha / 255);
                        }
                    } else {
                        let a = img.data[i] as u32;
                        if a > 0 {
                            *d = blend(*d, c.0 & 0x00FF_FFFF, if alpha == 255 { a } else { a * alpha / 255 });
                        }
                    }
                }
            }
        }
    }
}

/// How much of pixel (x, y) lies inside a rounded rectangle.
fn coverage(r: Rect, radii: &[f32; 4], x: i32, y: i32) -> f32 {
    if !r.contains(x, y) {
        return 0.0;
    }
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    let (left, top) = (px - r.x0 as f32, py - r.y0 as f32);
    let (right, bottom) = (r.x1 as f32 - px, r.y1 as f32 - py);
    let corner = |rad: f32, dx: f32, dy: f32| {
        if dx >= rad || dy >= rad {
            return 1.0;
        }
        let d = ((rad - dx).powi(2) + (rad - dy).powi(2)).sqrt();
        (rad + 0.5 - d).clamp(0.0, 1.0)
    };
    corner(radii[0], left, top)
        .min(corner(radii[1], right, top))
        .min(corner(radii[2], right, bottom))
        .min(corner(radii[3], left, bottom))
}

/// Everything a page needs to become pixels.
pub struct Painter<'a> {
    pub fonts: &'a FontContext,
    pub images: &'a Arc<ImageCache>,
    pub layout: &'a Layout,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    /// Link under the mouse, highlighted by underlining.
    pub hover: Option<NodeId>,
}

/// Collected out of paint order because of `z-index` or positioning.
struct Raised<'f> {
    z: i32,
    frag: &'f Fragment,
    x: f32,
    y: f32,
    opacity: f32,
    clip: Rect,
}

impl Painter<'_> {
    /// Paints the part of the page that starts `scroll` CSS pixels from the top
    /// into `area` of the canvas.
    pub fn page(&self, canvas: &mut Canvas, scroll: f32, area: Rect) {
        let layout = self.layout;
        let old = canvas.push_clip(area);
        let white = Color::WHITE;
        canvas.fill(area, white);
        canvas.fill(area, layout.background);
        let (x, y) = (area.x0 as f32, area.y0 as f32);
        // Snap scrolling to device pixels, or text would shimmer.
        let top = y - (scroll * self.scale).round();
        self.stacking_context(canvas, &layout.root, x, top, 1.0);
        for c in &layout.fixed {
            self.stacking_context(canvas, &c.frag, x + c.x * self.scale, y + c.y * self.scale, 1.0);
        }
        canvas.clip = old;
    }

    fn stacking_context(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32) {
        let mut raised = Vec::new();
        let clip = canvas.clip;
        // First pass finds positioned descendants without painting anything.
        self.collect(f, x, y, opacity * f.style.opacity, clip, &mut raised, true);
        raised.sort_by_key(|r| r.z);
        let split = raised.partition_point(|r| r.z < 0);
        if split > 0 {
            // Below the content but above this element's own background.
            self.own(canvas, f, x, y, opacity * f.style.opacity);
        }
        for r in &raised[..split] {
            self.raise(canvas, r);
        }
        self.flow(canvas, f, x, y, opacity, split == 0);
        for r in &raised[split..] {
            self.raise(canvas, r);
        }
        canvas.clip = clip;
    }

    fn raise(&self, canvas: &mut Canvas, r: &Raised) {
        let old = std::mem::replace(&mut canvas.clip, r.clip);
        self.stacking_context(canvas, r.frag, r.x, r.y, r.opacity);
        canvas.clip = old;
    }

    fn is_raised(s: &ComputedStyle) -> bool {
        s.is_positioned() || s.opacity < 1.0
    }

    #[allow(clippy::too_many_arguments)]
    fn collect<'f>(
        &self,
        f: &'f Fragment,
        x: f32,
        y: f32,
        opacity: f32,
        clip: Rect,
        out: &mut Vec<Raised<'f>>,
        top: bool,
    ) {
        if !top && !self.visible(f, x, y, clip) {
            return;
        }
        let inner = if f.style.clip { clip.intersect(self.rect(f, x, y)) } else { clip };
        for c in &f.children {
            let (cx, cy) = (x + c.x * self.scale, y + c.y * self.scale);
            let s = &c.frag.style;
            // Text fragments carry the style of the element they belong to.
            if Self::is_raised(s) && matches!(c.frag.kind, FragmentKind::Box | FragmentKind::Image(..)) {
                // Absolutely positioned boxes escape the clip of ancestors
                // that are not their containing block.
                let escapes = s.position == Position::Absolute && !f.style.is_positioned();
                let clip = if escapes { clip } else { inner };
                let z = if s.is_positioned() { s.z_index.unwrap_or(0) } else { 0 };
                if self.visible(&c.frag, cx, cy, clip) {
                    out.push(Raised { z, frag: &c.frag, x: cx, y: cy, opacity, clip });
                }
            } else {
                self.collect(&c.frag, cx, cy, opacity, inner, out, false);
            }
        }
    }

    fn rect(&self, f: &Fragment, x: f32, y: f32) -> Rect {
        Rect {
            x0: x.round() as i32,
            y0: y.round() as i32,
            x1: (x + f.w * self.scale).round() as i32,
            y1: (y + f.h * self.scale).round() as i32,
        }
    }

    fn visible(&self, f: &Fragment, x: f32, y: f32, clip: Rect) -> bool {
        // A little slack for glyphs that reach out of their line box.
        let slack = 8.0 * self.scale;
        x + f.ink[2] * self.scale + slack > clip.x0 as f32
            && x + f.ink[0] * self.scale - slack < clip.x1 as f32
            && y + f.ink[3] * self.scale + slack > clip.y0 as f32
            && y + f.ink[1] * self.scale - slack < clip.y1 as f32
    }

    /// Paints `f` and its descendants that are in normal paint order.
    fn flow(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32, own: bool) {
        if !self.visible(f, x, y, canvas.clip) {
            return;
        }
        let is_box = matches!(f.kind, FragmentKind::Box | FragmentKind::Image(..));
        let opacity = if is_box { opacity * f.style.opacity } else { opacity };
        if opacity <= 0.0 {
            return;
        }
        if own {
            self.own(canvas, f, x, y, opacity);
        }
        let old = canvas.clip;
        if f.style.clip && is_box {
            canvas.push_clip(self.rect(f, x, y));
        }
        // Floats lie above the backgrounds of the blocks around them.
        let is_float =
            |c: &&Child| c.frag.style.float != Float::None && !matches!(c.frag.kind, FragmentKind::Text { .. });
        let blocks = f.children.iter().filter(|c| !is_float(c));
        for Child { x: cx, y: cy, frag } in blocks.chain(f.children.iter().filter(is_float)) {
            let raised =
                Self::is_raised(&frag.style) && matches!(frag.kind, FragmentKind::Box | FragmentKind::Image(..));
            if !raised {
                self.flow(canvas, frag, x + cx * self.scale, y + cy * self.scale, opacity, true);
            }
        }
        canvas.clip = old;
    }

    fn own(&self, canvas: &mut Canvas, f: &Fragment, x: f32, y: f32, opacity: f32) {
        if f.style.hidden {
            return;
        }
        match &f.kind {
            FragmentKind::Anonymous => {}
            FragmentKind::Box => self.decoration(canvas, f, x, y, opacity),
            FragmentKind::Image(data, [ix, iy, iw, ih]) => {
                self.decoration(canvas, f, x, y, opacity);
                let r = Rect {
                    x0: (x + ix * self.scale).round() as i32,
                    y0: (y + iy * self.scale).round() as i32,
                    x1: (x + (ix + iw) * self.scale).round() as i32,
                    y1: (y + (iy + ih) * self.scale).round() as i32,
                };
                if r.intersect(canvas.clip).is_empty() {
                    return;
                }
                let t = fit_object(&f.style, (data.width as f32, data.height as f32), r, self.scale);
                if let Some(b) = self.images.get(data, (t.x1 - t.x0).max(0) as u32, (t.y1 - t.y0).max(0) as u32) {
                    let radii = self.radii(f);
                    let frame = radii.iter().any(|r| *r > 0.0).then_some((r, radii));
                    let old = canvas.push_clip(r);
                    canvas.bitmap(&b, t.x0, t.y0, frame, opacity);
                    canvas.clip = old;
                }
            }
            FragmentKind::Text { words, baseline } => {
                let s = &f.style;
                let c = s.color.with_opacity(opacity);
                let base = y + baseline * self.scale;
                for (wx, shaped) in words {
                    canvas.text(self.fonts, shaped, x + wx * self.scale, base, self.scale, c);
                }
                let hovered = self.hover.is_some_and(|h| h == f.node);
                let underline = s.underline_color.or(hovered.then_some(s.color));
                if underline.is_some() || s.strike_color.is_some() {
                    let m = PageFonts { context: self.fonts, set: self.layout.fonts.as_ref() }.metrics(s);
                    let thick = (m.underline_size * self.scale).round().max(1.0) as i32;
                    let mut line = |offset: f32, c: Color| {
                        let ly = (base + offset * self.scale).round() as i32;
                        let (x0, x1) = (x.round() as i32, (x + f.w * self.scale).round() as i32);
                        canvas.fill(Rect::new(x0, ly, x1 - x0, thick), c.with_opacity(opacity));
                    };
                    if let Some(c) = underline {
                        line(m.underline_offset, c);
                    }
                    if let Some(c) = s.strike_color {
                        line(-m.x_height / 2.0, c);
                    }
                }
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
        let s = &f.style;
        let r = self.rect(f, x, y);
        if r.intersect(canvas.clip).is_empty() {
            return;
        }
        let radii = self.radii(f);
        let round = radii.iter().any(|v| *v > 0.5);
        let bg = s.background_color().with_opacity(opacity);
        if let Some(mask) = s.mask.as_ref().filter(|m| m.has_image()) {
            // Icons drawn as a coloured box behind a stencil.
            self.stencil(canvas, mask, r, bg);
        } else {
            if bg.alpha() > 0 {
                if round { canvas.fill_rounded(r, radii, None, |_, _| bg) } else { canvas.fill(r, bg) }
            }
            if let Some(l) = &s.layers {
                self.layers(canvas, l, r, s, radii, opacity);
            }
        }

        let widths = s.borders().map(|w| if w > 0.0 { (w * self.scale).round().max(1.0) as i32 } else { 0 });
        if widths == [0; 4] {
            return;
        }
        let color = |i: usize| {
            let c = s.border_color[i].unwrap_or(s.color).with_opacity(opacity);
            // Inset and outset fake a light source at the top left.
            let dark = match s.border_style[i] {
                BorderStyle::Inset => i == 0 || i == 3,
                BorderStyle::Outset => i == 1 || i == 2,
                _ => false,
            };
            if dark { c.mix(Color(c.0 & 0xFF00_0000), 0.33) } else { c }
        };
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
            canvas.fill_rounded(r, radii, Some((inner, inner_radii)), |x, y| c[side(r, widths, x, y)]);
            return;
        }
        let strips = [
            Rect { y1: inner.y0, ..r },
            Rect { x0: inner.x1, y0: inner.y0, y1: inner.y1, ..r },
            Rect { y0: inner.y1, ..r },
            Rect { x1: inner.x0, y0: inner.y0, y1: inner.y1, ..r },
        ];
        for (i, strip) in strips.into_iter().enumerate() {
            let (w, c) = (widths[i], color(i));
            if w == 0 || c.alpha() == 0 {
                continue;
            }
            let horizontal = i == 0 || i == 2;
            match s.border_style[i] {
                BorderStyle::Dashed | BorderStyle::Dotted => {
                    let on = if s.border_style[i] == BorderStyle::Dotted { w } else { w * 3 };
                    let (a, b) = if horizontal { (strip.x0, strip.x1) } else { (strip.y0, strip.y1) };
                    for p in (a..b).step_by((on * 2) as usize) {
                        let end = (p + on).min(b);
                        let dash = if horizontal {
                            Rect { x0: p, x1: end, ..strip }
                        } else {
                            Rect { y0: p, y1: end, ..strip }
                        };
                        canvas.fill(dash, c);
                    }
                }
                BorderStyle::Double if w >= 3 => {
                    let t = w / 3;
                    let (a, b) = if horizontal {
                        (Rect { y1: strip.y0 + t, ..strip }, Rect { y0: strip.y1 - t, ..strip })
                    } else {
                        (Rect { x1: strip.x0 + t, ..strip }, Rect { x0: strip.x1 - t, ..strip })
                    };
                    canvas.fill(a, c);
                    canvas.fill(b, c);
                }
                // Differently coloured sides meet in a diagonal.
                _ if widths.iter().all(|v| *v > 1) && (0..4).any(|j| color(j) != c) => {
                    let colors: [Color; 4] = std::array::from_fn(color);
                    canvas.fill_rounded(strip, [0.0; 4], None, |x, y| colors[side(r, widths, x, y)]);
                }
                _ => canvas.fill(strip, c),
            }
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
fn fit_object(s: &ComputedStyle, natural: (f32, f32), r: Rect, scale: f32) -> Rect {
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
    let at = |p: &Lp, room: f32| (p.resolve(room / scale) * scale).round() as i32;
    let (x, y) = (r.x0 + at(&s.object_position.0, w - iw), r.y0 + at(&s.object_position.1, h - ih));
    Rect::new(x, y, iw as i32, ih as i32)
}

impl Painter<'_> {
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
    fn tiles(r: Rect, clip: Rect, t: (f32, f32, f32, f32), repeat: (bool, bool), mut f: impl FnMut(i32, i32)) {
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
        let (x0, nx) = range(repeat.0, r.x0, ox, tw, area.x0, area.x1);
        let (y0, ny) = range(repeat.1, r.y0, oy, th, area.y0, area.y1);
        for y in 0..ny {
            for x in 0..nx {
                f((x0 + x as f32 * tw).round() as i32, (y0 + y as f32 * th).round() as i32);
            }
        }
    }

    fn layers(&self, canvas: &mut Canvas, l: &Layers, r: Rect, s: &ComputedStyle, radii: [f32; 4], opacity: f32) {
        let round = radii.iter().any(|v| *v > 0.5);
        for (i, image) in l.images.iter().enumerate().rev() {
            match image {
                background::Image::None => {}
                background::Image::Gradient(g) => {
                    let t = self.tile(l, i, r, None);
                    let old = canvas.push_clip(r);
                    let clip = canvas.clip;
                    Self::tiles(r, clip, t, l.repeat(i), |x, y| {
                        let area = Rect::new(x, y, t.0.round() as i32, t.1.round() as i32);
                        let ramp = Ramp::new(g, area, s.color, opacity, self.scale);
                        let whole = area == r;
                        canvas.fill_rounded(area, if whole { radii } else { [0.0; 4] }, None, |x, y| ramp.at(x, y));
                    });
                    canvas.clip = old;
                }
                background::Image::Url(u) => {
                    let Some(data) = self.layout.images.get(u) else { continue };
                    let t = self.tile(l, i, r, Some((data.width as f32, data.height as f32)));
                    let size = (t.0.round().max(0.0) as u32, t.1.round().max(0.0) as u32);
                    let Some(b) = self.images.get(data, size.0, size.1) else { continue };
                    let frame = round.then_some((r, radii));
                    let old = canvas.push_clip(r);
                    let clip = canvas.clip;
                    Self::tiles(r, clip, t, l.repeat(i), |x, y| canvas.bitmap(&b, x, y, frame, opacity));
                    canvas.clip = old;
                }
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
        Self::tiles(r, clip, t, l.repeat(i), |x, y| tiles.push(Rect::new(x, y, size.0 as i32, size.1 as i32)));
        for tile in tiles {
            let area = tile.intersect(clip);
            for y in area.y0..area.y1 {
                for x in area.x0..area.x1 {
                    let a = b.pixels[((y - tile.y0) as u32 * b.width + (x - tile.x0) as u32) as usize] >> 24;
                    if a > 0 {
                        let p = &mut canvas.pixels[(y * canvas.width + x) as usize];
                        *p = blend(*p, color.0 & 0x00FF_FFFF, a * color.alpha() / 255);
                    }
                }
            }
        }
    }
}

/// A gradient prepared for one box.
struct Ramp {
    kind: RampKind,
    repeating: bool,
    stops: Vec<(f32, Color)>,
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
                let (cx, cy) = (r.x0 as f32 + w / 2.0, r.y0 as f32 + h / 2.0);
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
                let center = (r.x0 as f32 + cx, r.y0 as f32 + cy);
                (RampKind::Radial { center, radius: (rx.max(0.01), ry.max(0.01)) }, rx)
            }
            Shape::Conic { from, center } => {
                let (cx, cy) = place(center);
                (RampKind::Conic { center: (r.x0 as f32 + cx, r.y0 as f32 + cy), from: *from }, 1.0)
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
        Ramp { kind, repeating: g.repeating, stops }
    }

    fn at(&self, x: i32, y: i32) -> Color {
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
}
