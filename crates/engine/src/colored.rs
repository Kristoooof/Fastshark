//! Letters that are pictures, with gradients and layers (`COLR` version 1).
//! The shapes come from the font, which may be hostile: the work has an end.

use crate::text::GlyphImage;
use resvg::tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, LinearGradient, Mask, Paint as Ink, Path, PathBuilder, Pixmap,
    PixmapPaint, Point, RadialGradient, Shader, SpreadMode, SweepGradient, Transform,
};
use ttf_parser::colr::{ClipBox, CompositeMode, GradientExtend, Paint, Painter};
use ttf_parser::{Face, GlyphId, NormalizedCoordinate, OutlineBuilder, RgbaColor, Tag};

/// So many shapes, clips and layers have to be enough for one letter.
const MOST: usize = 4000;
/// So many of them in each other.
const DEEP: usize = 24;

struct Outline(PathBuilder);

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

struct Picture<'f> {
    face: &'f Face<'f>,
    coords: Vec<NormalizedCoordinate>,
    size: (u32, u32),
    layers: Vec<(Pixmap, BlendMode)>,
    /// `None`: nothing can be seen.
    clips: Vec<Option<Mask>>,
    transforms: Vec<Transform>,
    transform: Transform,
    path: Option<Path>,
    work: usize,
}

/// Ends the painting from inside of the font crate.
struct Enough;

impl Picture<'_> {
    fn step(&mut self) {
        self.work += 1;
        let deep = self.layers.len().max(self.clips.len());
        if self.work > MOST || deep > DEEP || self.transforms.len() > 200 {
            std::panic::resume_unwind(Box::new(Enough));
        }
    }

    fn clip(&mut self, path: Option<Path>) {
        self.step();
        let whole = || {
            let mut m = Mask::new(self.size.0, self.size.1)?;
            m.fill_path(path.as_ref()?, FillRule::Winding, true, Transform::identity());
            Some(m)
        };
        let new = match self.clips.last() {
            None => whole(),
            Some(None) => None,
            Some(Some(old)) => path.as_ref().map(|p| {
                let mut m = old.clone();
                m.intersect_path(p, FillRule::Winding, true, Transform::identity());
                m
            }),
        };
        self.clips.push(new);
    }
}

fn color(c: RgbaColor) -> Color {
    Color::from_rgba8(c.red, c.green, c.blue, c.alpha)
}

fn spread(e: GradientExtend) -> SpreadMode {
    match e {
        GradientExtend::Pad => SpreadMode::Pad,
        GradientExtend::Repeat => SpreadMode::Repeat,
        GradientExtend::Reflect => SpreadMode::Reflect,
    }
}

/// The stops from 0 to 1, and what these two really are.
fn stops(all: impl Iterator<Item = ttf_parser::colr::ColorStop>) -> (Vec<GradientStop>, f32, f32) {
    let mut all: Vec<(f32, Color)> = all.take(200).map(|s| (s.stop_offset, color(s.color))).collect();
    all.retain(|s| s.0.is_finite());
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (from, to) = (all.first().map_or(0.0, |s| s.0), all.last().map_or(1.0, |s| s.0));
    let long = if to - from > 1e-6 { to - from } else { 1.0 };
    (all.into_iter().map(|(at, c)| GradientStop::new((at - from) / long, c)).collect(), from, from + long)
}

impl<'a> Painter<'a> for Picture<'_> {
    fn outline_glyph(&mut self, glyph: GlyphId) {
        self.step();
        let mut o = Outline(PathBuilder::new());
        self.path = None;
        if self.face.outline_glyph(glyph, &mut o).is_some() {
            self.path = o.0.finish().and_then(|p| p.transform(self.transform));
        }
    }

    fn paint(&mut self, paint: Paint<'a>) {
        self.step();
        let shader = match &paint {
            Paint::Solid(c) => Some(Shader::SolidColor(color(*c))),
            Paint::LinearGradient(g) => {
                let (all, from, to) = stops(g.stops(0, &self.coords));
                // The third point says how the lines of one colour lie.
                let (dx, dy) = (g.x1 - g.x0, g.y1 - g.y0);
                let (px, py) = (g.y2 - g.y0, g.x0 - g.x2);
                let len = px * px + py * py;
                let k = if len > 0.0 { (dx * px + dy * py) / len } else { 0.0 };
                let end = if len > 0.0 { (px * k, py * k) } else { (dx, dy) };
                let at = |t: f32| Point::from_xy(g.x0 + end.0 * t, g.y0 + end.1 * t);
                LinearGradient::new(at(from), at(to), all, spread(g.extend), self.transform)
            }
            Paint::RadialGradient(g) => {
                let (all, from, to) = stops(g.stops(0, &self.coords));
                let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
                let at = |t: f32| Point::from_xy(mix(g.x0, g.x1, t), mix(g.y0, g.y1, t));
                let r = |t: f32| mix(g.r0, g.r1, t).max(0.0);
                RadialGradient::new(at(from), r(from), at(to), r(to), all, spread(g.extend), self.transform)
            }
            Paint::SweepGradient(g) => {
                let (all, from, to) = stops(g.stops(0, &self.coords));
                // In half turns.
                let at = |t: f32| (g.start_angle + (g.end_angle - g.start_angle) * t) * 180.0;
                let c = Point::from_xy(g.center_x, g.center_y);
                SweepGradient::new(c, at(from), at(to), all, spread(g.extend), self.transform)
            }
        };
        let clip = match self.clips.last() {
            None => None,
            Some(None) => return,
            Some(Some(m)) => Some(m),
        };
        let (Some(shader), Some(path), Some((to, _))) = (shader, &self.path, self.layers.last_mut()) else { return };
        let ink = Ink { shader, anti_alias: true, ..Ink::default() };
        to.fill_path(path, &ink, FillRule::Winding, Transform::identity(), clip);
    }

    fn push_clip(&mut self) {
        let path = self.path.clone();
        self.clip(path);
    }

    fn push_clip_box(&mut self, b: ClipBox) {
        let mut p = PathBuilder::new();
        p.move_to(b.x_min, b.y_min);
        p.line_to(b.x_max, b.y_min);
        p.line_to(b.x_max, b.y_max);
        p.line_to(b.x_min, b.y_max);
        p.close();
        let path = p.finish().and_then(|p| p.transform(self.transform));
        self.clip(path);
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn push_layer(&mut self, mode: CompositeMode) {
        self.step();
        use CompositeMode as C;
        let mode = match mode {
            C::Clear => BlendMode::Clear,
            C::Source => BlendMode::Source,
            C::Destination => BlendMode::Destination,
            C::SourceOver => BlendMode::SourceOver,
            C::DestinationOver => BlendMode::DestinationOver,
            C::SourceIn => BlendMode::SourceIn,
            C::DestinationIn => BlendMode::DestinationIn,
            C::SourceOut => BlendMode::SourceOut,
            C::DestinationOut => BlendMode::DestinationOut,
            C::SourceAtop => BlendMode::SourceAtop,
            C::DestinationAtop => BlendMode::DestinationAtop,
            C::Xor => BlendMode::Xor,
            C::Plus => BlendMode::Plus,
            C::Screen => BlendMode::Screen,
            C::Overlay => BlendMode::Overlay,
            C::Darken => BlendMode::Darken,
            C::Lighten => BlendMode::Lighten,
            C::ColorDodge => BlendMode::ColorDodge,
            C::ColorBurn => BlendMode::ColorBurn,
            C::HardLight => BlendMode::HardLight,
            C::SoftLight => BlendMode::SoftLight,
            C::Difference => BlendMode::Difference,
            C::Exclusion => BlendMode::Exclusion,
            C::Multiply => BlendMode::Multiply,
            C::Hue => BlendMode::Hue,
            C::Saturation => BlendMode::Saturation,
            C::Color => BlendMode::Color,
            C::Luminosity => BlendMode::Luminosity,
        };
        if let Some(p) = Pixmap::new(self.size.0, self.size.1) {
            self.layers.push((p, mode));
        }
    }

    fn pop_layer(&mut self) {
        if self.layers.len() < 2 {
            return;
        }
        let Some((top, blend_mode)) = self.layers.pop() else { return };
        let clip = match self.clips.last() {
            None => None,
            Some(None) => return,
            Some(Some(m)) => Some(m),
        };
        if let Some((below, _)) = self.layers.last_mut() {
            let how = PixmapPaint { blend_mode, ..PixmapPaint::default() };
            below.draw_pixmap(0, 0, top.as_ref(), &how, Transform::identity(), clip);
        }
    }

    fn push_transform(&mut self, t: ttf_parser::Transform) {
        self.step();
        self.transforms.push(self.transform);
        self.transform = self.transform.pre_concat(Transform::from_row(t.a, t.b, t.c, t.d, t.e, t.f));
    }

    fn pop_transform(&mut self) {
        self.transform = self.transforms.pop().unwrap_or(self.transform);
    }
}

/// Whether the letters of a font may be such pictures.
pub fn has_pictures(font: &swash::FontRef) -> bool {
    font.table(swash::tag_from_bytes(b"COLR")).is_some_and(|t| t.starts_with(&[0, 1]))
}

/// Paints one in this size, `sub` pixels to the right, and leaning over.
pub fn paint(font: &[u8], glyph: u16, size: f32, axes: &[(u32, f32)], (sub, lean): (f32, f32)) -> Option<GlyphImage> {
    let mut face = Face::parse(font, 0).ok()?;
    for (tag, v) in axes {
        face.set_variation(Tag(*tag), *v);
    }
    let glyph = GlyphId(glyph);
    if !face.is_color_glyph(glyph) {
        return None;
    }
    let k = size / f32::from(face.units_per_em()).max(1.0);
    let wide = f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * k;
    // Some room around, as nobody says how far it reaches.
    let more = size * 0.4;
    let left = more.ceil();
    let top = (f32::from(face.ascender()) * k + more).ceil().max(1.0);
    let w = (left + wide + more).ceil().clamp(1.0, 3000.0) as u32;
    let h = (top - f32::from(face.descender()) * k + more).ceil().clamp(1.0, 3000.0) as u32;
    let mut p = Picture {
        coords: face.variation_coordinates().to_vec(),
        face: &face,
        size: (w, h),
        layers: vec![(Pixmap::new(w, h)?, BlendMode::SourceOver)],
        clips: Vec::new(),
        transforms: Vec::new(),
        transform: Transform::from_row(k, 0.0, k * lean, -k, left + sub, top),
        path: None,
        work: 0,
    };
    let black = RgbaColor::new(0, 0, 0, 255);
    let work = || face.paint_color_glyph(glyph, 0, black, &mut p);
    // What has been painted until then is shown.
    if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        && !e.is::<Enough>()
    {
        return None;
    }
    while p.layers.len() > 1 {
        p.clips.clear();
        p.pop_layer();
    }
    let map = p.layers.pop()?.0;
    cropped(&map, left as i32, top as i32)
}

/// Without the empty edges.
fn cropped(map: &Pixmap, left: i32, top: i32) -> Option<GlyphImage> {
    let (w, h) = (map.width() as usize, map.height() as usize);
    let all = map.pixels();
    let is_full = |y: usize| all[y * w..(y + 1) * w].iter().any(|p| p.alpha() > 0);
    let y0 = (0..h).find(|y| is_full(*y))?;
    let y1 = (0..h).rfind(|y| is_full(*y))? + 1;
    let ends = |x: usize| (y0..y1).any(|y| all[y * w + x].alpha() > 0);
    let x0 = (0..w).find(|x| ends(*x))?;
    let x1 = (0..w).rfind(|x| ends(*x))? + 1;
    let mut data = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
    for y in y0..y1 {
        for p in &all[y * w + x0..y * w + x1] {
            let p = p.demultiply();
            data.extend([p.red(), p.green(), p.blue(), p.alpha()]);
        }
    }
    let (width, height) = ((x1 - x0) as u32, (y1 - y0) as u32);
    Some(GlyphImage { left: x0 as i32 - left, top: top - y0 as i32, width, height, data, color: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strange_fonts() {
        // A table that says it is one of these, and then only noise.
        let mut n = 7u32;
        for len in [0, 1, 11, 12, 28, 200, 3000] {
            let mut font =
                b"\0\x01\0\0\0\x02\0\0\0\0\0\0COLR\0\0\0\0\0\0\0\x2C\0\0\x01\0CPAL\0\0\0\0\0\0\0\x40\0\0\x01\0"
                    .to_vec();
            for _ in 0..len {
                n = n.wrapping_mul(1_103_515_245).wrapping_add(12345);
                font.push((n >> 16) as u8);
            }
            for glyph in 0..20 {
                assert!(paint(&font, glyph, 20.0, &[(1, f32::NAN)], (0.0, 0.0)).is_none());
            }
        }
    }
}
