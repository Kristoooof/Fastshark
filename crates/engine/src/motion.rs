//! Animations and transitions: what elements look like between two styles.
//!
//! The cascade first computes the style an element would have without them. The
//! [`Animator`] keeps that, puts what moves on top, and later only repeats
//! the second part, once per picture.

use crate::css::color::Color;
use crate::css::effects::{Filter, Shadow, Transform};
use crate::css::motion::{By, Compose, Direction, Easing, Keyframes, Timing, covers};
use crate::css::property::{LineHeight, Size, parse_declaration};
use crate::css::selector::Pseudo;
use crate::css::shape::Clip;
use crate::css::timeline::{Axis, Edge, Inset};
use crate::css::values::{Calc, Lp, UnitContext};
use crate::dom::NodeId;
use crate::style::ComputedStyle;

use crate::fast::HashMap;
use std::sync::Arc;

type Style = ComputedStyle;

/// A property that can take values in between.
struct Field {
    name: &'static str,
    /// Children look different as well.
    inherits: bool,
    same: fn(&Style, &Style) -> bool,
    /// Sets the value at `t` of the way, which may be a bit outside of 0…1.
    /// Returns `false` if there is nothing in between.
    mix: fn(&mut Style, &Style, &Style, f32) -> bool,
}

fn num(a: &f32, b: &f32, t: f32) -> Option<f32> {
    Some(a + (b - a) * t)
}

fn positive(a: &f32, b: &f32, t: f32) -> Option<f32> {
    num(a, b, t).map(|v| v.max(0.0))
}

fn depth(c: &Calc) -> u32 {
    match c {
        Calc::Sum(v) | Calc::Min(v) | Calc::Max(v) => 1 + v.iter().map(depth).max().unwrap_or(0),
        Calc::Mul(c, _) => 1 + depth(c),
        _ => 0,
    }
}

fn lp(a: &Lp, b: &Lp, t: f32) -> Option<Lp> {
    if let (Lp::Linear { px: p, pct: q }, Lp::Linear { px: r, pct: s }) = (a, b) {
        return Some(Lp::Linear { px: p + (r - p) * t, pct: q + (s - q) * t });
    }
    let calc = |l: &Lp| match l {
        Lp::Linear { px, pct } => Calc::Sum(Box::new(vec![Calc::Px(*px), Calc::Pct(*pct)])),
        Lp::Calc(c) => Calc::clone(c),
    };
    let (a, b) = (calc(a), calc(b));
    // Interrupted again and again, this would grow without end.
    if depth(&a).max(depth(&b)) > 12 {
        return None;
    }
    Some(Lp::Calc(Arc::new(Calc::Sum(Box::new(vec![Calc::Mul(Box::new(a), 1.0 - t), Calc::Mul(Box::new(b), t)])))))
}

fn size(a: &Size, b: &Size, t: f32) -> Option<Size> {
    match (a, b) {
        (Size::Len(a), Size::Len(b)) => lp(a, b, t).map(Size::Len),
        _ => None,
    }
}

/// The same where `interpolate-size` allows it to end at the automatic size.
fn size_or_auto(a: &Size, b: &Size, t: f32, may: bool) -> Option<Size> {
    let parts = |s: &Size| match s {
        Size::Len(l) => Some((l.clone(), 0.0)),
        Size::Mix(l, k) => Some((l.clone(), *k)),
        Size::Auto if may => Some((Lp::ZERO, 1.0)),
        _ => None,
    };
    if a == b || !matches!((a, b), (Size::Auto | Size::Mix(..), _) | (_, Size::Auto | Size::Mix(..))) {
        return size(a, b, t);
    }
    let ((la, ka), (lb, kb)) = (parts(a)?, parts(b)?);
    Some(Size::Mix(lp(&la, &lb, t)?, ka + (kb - ka) * t))
}

fn color(a: Color, b: Color, t: f32) -> Color {
    let ([r, g, b0, a0], [r1, g1, b1, a1]) = (a.channels(), b.channels());
    let alpha = (a0 + (a1 - a0) * t).clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let c = |x: f32, y: f32| ((x * a0 * (1.0 - t) + y * a1 * t) / alpha).clamp(0.0, 1.0);
    Color::rgba(c(r, r1), c(g, g1), c(b0, b1), alpha)
}

fn shadow(a: &Shadow, b: &Shadow, own: (Color, Color), t: f32) -> Option<Shadow> {
    if a.inset != b.inset {
        return None;
    }
    let n = |x: f32, y: f32| x + (y - x) * t;
    let c = color(a.color.unwrap_or(own.0), b.color.unwrap_or(own.1), t);
    let blur = n(a.blur, b.blur).max(0.0);
    Some(Shadow { x: n(a.x, b.x), y: n(a.y, b.y), blur, spread: n(a.spread, b.spread), color: Some(c), inset: a.inset })
}

fn shadows(s: &mut Style, a: &Style, b: &Style, t: f32) -> bool {
    let (x, y) = (a.shadows.as_deref().unwrap_or_default(), b.shadows.as_deref().unwrap_or_default());
    let clear =
        |s: &Shadow| Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, color: Some(Color::TRANSPARENT), inset: s.inset };
    let all: Option<Vec<Shadow>> = (0..x.len().max(y.len()))
        .map(|i| match (x.get(i), y.get(i)) {
            (Some(x), Some(y)) => shadow(x, y, (a.color, b.color), t),
            (Some(x), None) => shadow(x, &clear(x), (a.color, b.color), t),
            (None, Some(y)) => shadow(&clear(y), y, (a.color, b.color), t),
            (None, None) => None,
        })
        .collect();
    let Some(all) = all else { return false };
    s.shadows = (!all.is_empty()).then(|| all.into());
    true
}

fn filter(a: &Option<Arc<[Filter]>>, b: &Option<Arc<[Filter]>>, t: f32) -> Option<Option<Arc<[Filter]>>> {
    let none = |f: &Filter| match f {
        Filter::Blur(_) => Filter::Blur(0.0),
        Filter::Brightness(_) => Filter::Brightness(1.0),
        Filter::Contrast(_) => Filter::Contrast(1.0),
        Filter::Grayscale(_) => Filter::Grayscale(0.0),
        Filter::Invert(_) => Filter::Invert(0.0),
        Filter::Saturate(_) => Filter::Saturate(1.0),
        Filter::Sepia(_) => Filter::Sepia(0.0),
        Filter::HueRotate(_) => Filter::HueRotate(0.0),
        Filter::Opacity(_) => Filter::Opacity(1.0),
        Filter::DropShadow(s) => {
            Filter::DropShadow(Shadow { x: 0.0, y: 0.0, blur: 0.0, color: Some(Color::TRANSPARENT), ..s.clone() })
        }
    };
    let (x, y) = (a.as_deref().unwrap_or_default(), b.as_deref().unwrap_or_default());
    let n = |a: &f32, b: &f32| (a + (b - a) * t).max(0.0);
    let one = |a: &Filter, b: &Filter| {
        Some(match (a, b) {
            (Filter::Blur(a), Filter::Blur(b)) => Filter::Blur(n(a, b)),
            (Filter::Brightness(a), Filter::Brightness(b)) => Filter::Brightness(n(a, b)),
            (Filter::Contrast(a), Filter::Contrast(b)) => Filter::Contrast(n(a, b)),
            (Filter::Grayscale(a), Filter::Grayscale(b)) => Filter::Grayscale(n(a, b)),
            (Filter::Invert(a), Filter::Invert(b)) => Filter::Invert(n(a, b)),
            (Filter::Saturate(a), Filter::Saturate(b)) => Filter::Saturate(n(a, b)),
            (Filter::Sepia(a), Filter::Sepia(b)) => Filter::Sepia(n(a, b)),
            (Filter::HueRotate(a), Filter::HueRotate(b)) => Filter::HueRotate(a + (b - a) * t),
            (Filter::Opacity(a), Filter::Opacity(b)) => Filter::Opacity(n(a, b)),
            (Filter::DropShadow(a), Filter::DropShadow(b)) => {
                Filter::DropShadow(shadow(a, b, (Color::BLACK, Color::BLACK), t)?)
            }
            _ => return None,
        })
    };
    let all: Option<Vec<Filter>> = (0..x.len().max(y.len()))
        .map(|i| match (x.get(i), y.get(i)) {
            (Some(x), Some(y)) => one(x, y),
            (Some(x), None) => one(x, &none(x)),
            (None, Some(y)) => one(&none(y), y),
            (None, None) => None,
        })
        .collect();
    all.map(|l| (!l.is_empty()).then(|| l.into()))
}

/// One part of the transformation: the list, or `translate`, `rotate`, `scale`
/// or the origin.
fn part<const N: usize>(s: &mut Style, a: &Style, b: &Style, t: f32) -> bool {
    let none = Transform::default();
    let get = |s: &Style| s.transform.as_deref().unwrap_or(&none).clone();
    let Some(new) = get(s).with_part(N, &get(a), &get(b), t) else { return false };
    s.transform = (new != none).then(|| Arc::new(new));
    true
}

fn same_part<const N: usize>(a: &Style, b: &Style) -> bool {
    let none = Transform::default();
    a.transform.as_deref().unwrap_or(&none).same_part(N, b.transform.as_deref().unwrap_or(&none))
}

fn svg_value<'a>(s: &'a Style, name: &str) -> Option<&'a str> {
    s.svg.as_ref()?.iter().find(|(n, _)| *n == name).map(|(_, v)| &**v)
}

/// Mixes all numbers of two texts that are the same otherwise.
fn mix_text(a: &str, b: &str, t: f32) -> Option<String> {
    use crate::css::color;
    use crate::css::syntax::parse_values;
    let paint = |s: &str| parse_values(s).first().and_then(color::parse).flatten();
    if let (Some(a), Some(b)) = (paint(a), paint(b)) {
        let [r, g, b, a] = self::color(a, b, t).channels();
        return Some(format!("rgba({}, {}, {}, {a})", (r * 255.0).round(), (g * 255.0).round(), (b * 255.0).round()));
    }
    let split = |s: &str| -> Vec<(f32, String)> {
        s.split([' ', ','])
            .filter(|w| !w.is_empty())
            .map_while(|w| {
                let end = w.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(w.len());
                Some((w[..end].parse().ok()?, w[end..].to_string()))
            })
            .collect()
    };
    let (mut x, mut y) = (split(a), split(b));
    if x.is_empty() || y.is_empty() || x.len().max(y.len()) > 64 {
        return None;
    }
    // Dash lists of different length repeat.
    let n = if x.len() == y.len() { x.len() } else { x.len() * y.len() };
    (x, y) = (x.iter().cycle().take(n).cloned().collect(), y.iter().cycle().take(n).cloned().collect());
    let one = |((a, u), (b, v)): (&(f32, String), &(f32, String))| {
        let unit = if u.is_empty() || *a == 0.0 { v } else { u };
        (unit == v || *b == 0.0 || v.is_empty() || unit == "px").then(|| format!("{}{unit}", a + (b - a) * t))
    };
    x.iter().zip(&y).map(one).collect::<Option<Vec<_>>>().map(|l| l.join(" "))
}

fn mix_svg(s: &mut Style, a: &Style, b: &Style, t: f32, name: &'static str) -> bool {
    let initial = match name {
        "stroke-dashoffset" => "0",
        "stroke-dasharray" => "none",
        "stroke" => "none",
        "fill" => "#000",
        _ => "1",
    };
    let (x, y) = (svg_value(a, name).unwrap_or(initial), svg_value(b, name).unwrap_or(initial));
    let (v, smooth) = match mix_text(x, y, t) {
        Some(v) => (v, true),
        None => (if t < 0.5 { x } else { y }.to_string(), false),
    };
    let v: Arc<str> = v.into();
    for list in [&mut s.svg, &mut s.svg_own] {
        let mut props = list.as_deref().cloned().unwrap_or_default();
        props.retain(|(n, _)| *n != name);
        props.push((name, v.clone()));
        *list = Some(Arc::new(props));
    }
    smooth
}

fn mix_shape(a: &Option<Arc<Clip>>, b: &Option<Arc<Clip>>, t: f32) -> Option<Option<Arc<Clip>>> {
    let (Some(a), Some(b)) = (a, b) else { return None };
    let shape = a.shape.mix(&b.shape, &|a, b| lp(a, b, t)).filter(|_| a.around == b.around)?;
    Some(Some(Arc::new(Clip { shape, around: a.around })))
}

macro_rules! plain {
    ($name:literal, $inherits:literal, $mix:expr, $($path:tt)+) => {
        Field {
            name: $name,
            inherits: $inherits,
            same: |a, b| a.$($path)+ == b.$($path)+,
            mix: |s, a, b, t| match $mix(&a.$($path)+, &b.$($path)+, t) {
                Some(v) => { s.$($path)+ = v; true }
                None => { s.$($path)+ = if t < 0.5 { a.$($path)+.clone() } else { b.$($path)+.clone() }; false }
            },
        }
    };
}

macro_rules! sized {
    ($name:literal, $path:ident) => {
        Field {
            name: $name,
            inherits: false,
            same: |a, b| a.$path == b.$path,
            mix: |s, a, b, t| match size_or_auto(&a.$path, &b.$path, t, s.mixes_auto) {
                Some(v) => {
                    s.$path = v;
                    true
                }
                None => {
                    s.$path = if t < 0.5 { a.$path.clone() } else { b.$path.clone() };
                    false
                }
            },
        }
    };
}

macro_rules! svg {
    ($name:literal) => {
        Field {
            name: $name,
            inherits: true,
            same: |a, b| svg_value(a, $name) == svg_value(b, $name),
            mix: |s, a, b, t| mix_svg(s, a, b, t, $name),
        }
    };
}

/// Colours that may be the one of the text.
macro_rules! tint {
    ($name:literal, $($path:tt)+) => {
        Field {
            name: $name,
            inherits: false,
            same: |a, b| a.$($path)+.unwrap_or(a.color) == b.$($path)+.unwrap_or(b.color),
            mix: |s, a, b, t| {
                s.$($path)+ = Some(color(a.$($path)+.unwrap_or(a.color), b.$($path)+.unwrap_or(b.color), t));
                true
            },
        }
    };
}

static FIELDS: &[Field] = &[
    plain!("opacity", false, |a: &f32, b: &f32, t| num(a, b, t).map(|v| v.clamp(0.0, 1.0)), opacity),
    Field { name: "transform", inherits: false, same: same_part::<0>, mix: part::<0> },
    Field { name: "translate", inherits: false, same: same_part::<1>, mix: part::<1> },
    Field { name: "rotate", inherits: false, same: same_part::<2>, mix: part::<2> },
    Field { name: "scale", inherits: false, same: same_part::<3>, mix: part::<3> },
    Field { name: "transform-origin", inherits: false, same: same_part::<4>, mix: part::<4> },
    Field { name: "offset-distance", inherits: false, same: same_part::<5>, mix: part::<5> },
    plain!("clip-path", false, mix_shape, clip_path),
    plain!("color", true, |a: &Color, b: &Color, t| Some(color(*a, *b, t)), color),
    tint!("background-color", background),
    tint!("border-top-color", border_color[0]),
    tint!("border-right-color", border_color[1]),
    tint!("border-bottom-color", border_color[2]),
    tint!("border-left-color", border_color[3]),
    Field {
        name: "visibility",
        inherits: true,
        same: |a, b| a.hidden == b.hidden,
        mix: |s, a, b, t| {
            // Shown all the time in between.
            s.hidden = if t <= 0.0 { a.hidden } else { b.hidden && (t >= 1.0 || a.hidden) };
            true
        },
    },
    Field { name: "box-shadow", inherits: false, same: |a, b| a.shadows == b.shadows, mix: shadows },
    plain!("filter", false, filter, filter),
    sized!("width", width),
    sized!("height", height),
    plain!("min-width", false, size, min_width),
    plain!("min-height", false, size, min_height),
    plain!("max-width", false, size, max_width),
    plain!("max-height", false, size, max_height),
    plain!("top", false, size, inset[0]),
    plain!("right", false, size, inset[1]),
    plain!("bottom", false, size, inset[2]),
    plain!("left", false, size, inset[3]),
    plain!("margin-top", false, size, margin[0]),
    plain!("margin-right", false, size, margin[1]),
    plain!("margin-bottom", false, size, margin[2]),
    plain!("margin-left", false, size, margin[3]),
    plain!("padding-top", false, lp, padding[0]),
    plain!("padding-right", false, lp, padding[1]),
    plain!("padding-bottom", false, lp, padding[2]),
    plain!("padding-left", false, lp, padding[3]),
    plain!("border-top-width", false, positive, border_width[0]),
    plain!("border-right-width", false, positive, border_width[1]),
    plain!("border-bottom-width", false, positive, border_width[2]),
    plain!("border-left-width", false, positive, border_width[3]),
    plain!("border-top-left-radius", false, lp, radius[0]),
    plain!("border-top-right-radius", false, lp, radius[1]),
    plain!("border-bottom-right-radius", false, lp, radius[2]),
    plain!("border-bottom-left-radius", false, lp, radius[3]),
    plain!("font-size", true, positive, font_size),
    plain!("letter-spacing", true, num, letter_spacing),
    plain!(
        "font-weight",
        true,
        |a: &u16, b: &u16, t: f32| Some((f32::from(*a) + (f32::from(*b) - f32::from(*a)) * t).clamp(1.0, 1000.0) as u16),
        font_weight
    ),
    plain!(
        "line-height",
        true,
        |a: &LineHeight, b: &LineHeight, t| match (a, b) {
            (LineHeight::Px(a), LineHeight::Px(b)) => positive(a, b, t).map(LineHeight::Px),
            (LineHeight::Factor(a), LineHeight::Factor(b)) => positive(a, b, t).map(LineHeight::Factor),
            _ => None,
        },
        line_height
    ),
    plain!("flex-grow", false, positive, flex_grow),
    plain!("flex-shrink", false, positive, flex_shrink),
    plain!("flex-basis", false, size, flex_basis),
    plain!("row-gap", false, lp, row_gap),
    plain!("column-gap", false, lp, column_gap),
    plain!(
        "z-index",
        false,
        |a: &Option<i32>, b: &Option<i32>, t| Some(Some(num(&((*a)? as f32), &((*b)? as f32), t)?.round() as i32)),
        z_index
    ),
    plain!(
        "object-position",
        false,
        |a: &(Lp, Lp), b: &(Lp, Lp), t| Some((lp(&a.0, &b.0, t)?, lp(&a.1, &b.1, t)?)),
        object_position
    ),
    Field {
        name: "background-position",
        inherits: false,
        same: |a, b| match (&a.layers, &b.layers) {
            (Some(a), Some(b)) => a.position(0) == b.position(0),
            _ => true,
        },
        mix: |s, a, b, t| {
            let (Some(x), Some(y), Some(l)) = (&a.layers, &b.layers, &s.layers) else { return false };
            let at = |i: usize| {
                let (x, y) = (x.position(i), y.position(i));
                Some((lp(&x.0, &y.0, t)?, lp(&x.1, &y.1, t)?))
            };
            let Some(all) = (0..l.images.len().max(1)).map(at).collect() else { return false };
            s.layers = Some(Arc::new(l.with_positions(all)));
            true
        },
    },
    svg!("stroke-dashoffset"),
    svg!("stroke-dasharray"),
    svg!("stroke-width"),
    svg!("stroke-opacity"),
    svg!("fill-opacity"),
    svg!("stroke"),
    svg!("fill"),
];

fn sum_of(a: Color, b: Color) -> Color {
    let ([r, g, b0, a0], [r1, g1, b1, a1]) = (a.channels(), b.channels());
    let alpha = (a0 + a1).min(1.0);
    let c = |x: f32, y: f32| ((x * a0 + y * a1) / alpha.max(1e-6)).min(1.0);
    Color::rgba(c(r, r1), c(g, g1), c(b0, b1), alpha)
}

/// A style where everything that can be added up is nothing.
fn nothing() -> &'static Style {
    static NOTHING: std::sync::OnceLock<Style> = std::sync::OnceLock::new();
    NOTHING.get_or_init(|| {
        const NO: Size = Size::Len(Lp::ZERO);
        let clear = Some(Color::TRANSPARENT);
        let mut s = Style::clone(Style::initial());
        (s.opacity, s.color, s.background, s.border_color) = (0.0, Color::TRANSPARENT, clear, [clear; 4]);
        s.transform = Some(Arc::new(Transform::nothing()));
        for v in [&mut s.width, &mut s.height, &mut s.min_width, &mut s.min_height] {
            *v = NO;
        }
        (s.max_width, s.max_height, s.flex_basis) = (NO, NO, NO);
        (s.inset, s.margin) = ([NO; 4], [NO; 4]);
        s.padding = [const { Lp::ZERO }; 4];
        s.radius = [const { Lp::ZERO }; 4];
        (s.border_width, s.font_size, s.letter_spacing, s.font_weight) = ([0.0; 4], 0.0, 0.0, 0);
        (s.flex_grow, s.flex_shrink, s.row_gap, s.column_gap) = (0.0, 0.0, Lp::ZERO, Lp::ZERO);
        s.object_position = (Lp::ZERO, Lp::ZERO);
        let numbers = ["stroke-dashoffset", "stroke-dasharray", "stroke-width", "stroke-opacity", "fill-opacity"];
        let colors = ["stroke", "fill"].map(|n| (n, "rgba(0, 0, 0, 0)".into()));
        s.svg = Some(Arc::new(numbers.map(|n| (n, "0".into())).into_iter().chain(colors).collect()));
        s
    })
}

/// Puts a value on top of the one below: `animation-composition`. `None` where
/// that means nothing, so that the value itself counts.
fn composed(f: &Field, below: &Style, value: &Style, how: Compose) -> Option<Style> {
    if how == Compose::Replace {
        return None;
    }
    let mut s = value.clone();
    let list = how == Compose::Add;
    match f.name {
        "transform" | "scale" if list || f.name == "scale" => {
            let own = value.transform.as_deref().cloned().unwrap_or_default();
            let part = if f.name == "scale" { 3 } else { 0 };
            s.transform = Some(Arc::new(own.after(part, below.transform.as_deref()?)));
        }
        "filter" if list => {
            let all = [&below.filter, &value.filter].into_iter().flat_map(|l| l.iter().flat_map(|l| l.iter()));
            s.filter = Some(all.cloned().collect());
        }
        "box-shadow" if list => {
            let all = [&below.shadows, &value.shadows].into_iter().flat_map(|l| l.iter().flat_map(|l| l.iter()));
            s.shadows = Some(all.cloned().collect());
        }
        "z-index" => s.z_index = Some(below.z_index?.saturating_add(value.z_index?)),
        "visibility" | "clip-path" | "background-position" => return None,
        "color" => s.color = sum_of(below.color, value.color),
        "background-color" => {
            s.background = Some(sum_of(below.background.unwrap_or(below.color), value.background?));
        }
        n if n.starts_with("border-") && n.ends_with("-color") => {
            let i = ["top", "right", "bottom", "left"].iter().position(|side| n[7..].starts_with(side))?;
            let of = |s: &Style| s.border_color[i].unwrap_or(s.color);
            s.border_color[i] = Some(sum_of(of(below), of(value)));
        }
        _ => {
            // Twice the middle between the two is their sum.
            let mut half = value.clone();
            if !(f.mix)(&mut half, below, value, 0.5) {
                return None;
            }
            let mut zero = std::borrow::Cow::Borrowed(nothing());
            if f.name == "line-height" && matches!(half.line_height, LineHeight::Px(_)) {
                zero.to_mut().line_height = LineHeight::Px(0.0);
            } else if f.name == "line-height" {
                zero.to_mut().line_height = LineHeight::Factor(0.0);
            }
            if !(f.mix)(&mut s, &zero, &half, 2.0) {
                return None;
            }
        }
    }
    Some(s)
}

pub type Key = (NodeId, Option<Pseudo>);

#[derive(Clone, Debug, PartialEq)]
enum Origin {
    Css(Box<str>),
    /// Index in [`FIELDS`].
    Transition(usize),
    Script,
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Phase {
    Before,
    Active,
    After,
}

/// A keyframe for one element.
struct Point {
    at: f32,
    easing: Option<Easing>,
    how: Option<Compose>,
    /// Names of what it sets.
    names: Vec<Box<str>>,
    style: Arc<Style>,
}

struct Running {
    id: u64,
    origin: Origin,
    frames: Arc<Keyframes>,
    timing: Timing,
    /// Between keyframes that do not say it themselves.
    easing: Easing,
    how: Compose,
    points: Vec<Point>,
    /// The properties that it changes little by little, with the points that
    /// say something about them, and whether there are others.
    fields: (Vec<(&'static Field, Vec<usize>)>, bool),
    /// The style the points were made for.
    made_for: Option<Arc<Style>>,
    /// When it started; not known before the next picture.
    start: Option<f64>,
    /// Stands still here.
    hold: Option<f64>,
    rate: f64,
    seen: (Phase, f64),
    /// Nothing will happen any more.
    done: bool,
    /// Something else than time moves it.
    by: Option<Driver>,
    /// Its timeline does not go anywhere at the moment.
    idle: bool,
    /// What the style said last about standing still. A script may have changed
    /// it since.
    stopped: bool,
}

/// What moves an animation instead of time.
#[derive(Clone, Debug, PartialEq)]
pub enum Driver {
    /// As a style says it, seen from the element.
    Css(By),
    /// The box that is scrolled, or the element that comes into view.
    Script { node: NodeId, view: Option<Inset>, axis: Axis, from: Edge, to: Edge },
}

/// Something scripts may want to hear about.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub key: Key,
    pub kind: &'static str,
    /// The property, or the name of the animation.
    pub name: Box<str>,
    /// Seconds.
    pub elapsed: f32,
    /// The animation, for those of scripts.
    pub id: u64,
}

#[derive(Default)]
pub struct Animator {
    now: f64,
    last_id: u64,
    all: HashMap<Key, Vec<Running>>,
    /// Styles of the elements in `all` without animations, and their parents'.
    base: HashMap<Key, (Arc<Style>, Arc<Style>, UnitContext)>,
    notices: Vec<Notice>,
}

/// The length of an animation that takes what its timeline gives.
const USUAL: f64 = 1000.0;

impl Running {
    fn length(&self) -> f64 {
        if self.timing.duration <= 0.0 && self.by.is_some() && self.timing.count > 0.0 {
            // Without a word about it, all of the timeline.
            USUAL * f64::from(self.timing.count)
        } else if self.timing.duration <= 0.0 || self.timing.count <= 0.0 {
            0.0
        } else {
            f64::from(self.timing.duration) * f64::from(self.timing.count)
        }
    }

    fn end(&self) -> f64 {
        (f64::from(self.timing.delay) + self.length() + f64::from(self.timing.end_delay)).max(0.0)
    }

    fn local(&self, now: f64) -> f64 {
        match (self.hold, self.start) {
            (Some(h), _) => h,
            (None, Some(s)) => (now - s) * self.rate,
            (None, None) if self.rate < 0.0 => self.end(),
            (None, None) => 0.0,
        }
    }

    /// The phase, the number of the repetition, and how far that is before
    /// easing. `None` when there is no effect.
    fn progress(&self, now: f64) -> (Phase, f64, Option<f32>) {
        if self.idle {
            return (Phase::Before, 0.0, None);
        }
        let local = self.local(now) - f64::from(self.timing.delay);
        let own = f64::from(self.timing.duration.max(0.0));
        let (length, duration) = (self.length(), if own == 0.0 && self.by.is_some() { USUAL } else { own });
        let start = f64::from(self.timing.start.max(0.0));
        let count = f64::from(self.timing.count.max(0.0));
        let backwards = self.rate < 0.0;
        let phase = if local < 0.0 || backwards && local == 0.0 {
            Phase::Before
        } else if local > length || !backwards && local >= length {
            Phase::After
        } else {
            Phase::Active
        };
        let visible = match phase {
            Phase::Before => self.timing.fill.before,
            Phase::Active => true,
            Phase::After => self.timing.fill.after,
        };
        let overall = match phase {
            Phase::Before => start,
            Phase::Active => start + local / duration.max(1e-9),
            Phase::After => start + count,
        };
        let mut turn = if overall.is_finite() { overall.floor() } else { 0.0 };
        let mut part = if overall.is_finite() { overall - turn } else { 0.0 };
        if part == 0.0 && phase == Phase::After && count > 0.0 {
            (turn, part) = (turn - 1.0, 1.0);
        }
        let odd = turn.rem_euclid(2.0) >= 1.0;
        let flip = match self.timing.direction {
            Direction::Normal => false,
            Direction::Reverse => true,
            Direction::Alternate => odd,
            Direction::AlternateReverse => !odd,
        };
        let part = if flip { 1.0 - part } else { part } as f32;
        (phase, turn, visible.then(|| self.timing.easing.at(part)))
    }

    /// Whether time changes anything about it.
    fn is_moving(&self) -> bool {
        self.hold.is_none() && !self.done && self.by.is_none()
    }

    /// Computes the keyframes for an element.
    fn prepare(&mut self, base: &Arc<Style>, parent: &Style, u: &UnitContext) {
        if self.made_for.as_ref().is_some_and(|m| Arc::ptr_eq(m, base)) || matches!(self.origin, Origin::Transition(_))
        {
            return;
        }
        self.made_for = Some(base.clone());
        let make = |k: &crate::css::motion::Keyframe| {
            let mut s = Style::clone(base);
            for (name, value) in &k.values {
                let resolved = if value.contains("var(") { base.resolve_vars(value) } else { None };
                let text = resolved.as_deref().unwrap_or(value);
                parse_declaration(name, text).iter().for_each(|p| p.apply(&mut s, parent, u));
            }
            let names = k.values.iter().map(|(n, _)| n.clone()).collect();
            Point { at: k.at, easing: k.easing.clone(), how: k.how, names, style: Arc::new(s) }
        };
        self.points = self.frames.iter().map(make).collect();
        let sets = |f: &Field, p: &Point| p.names.iter().any(|n| covers(n, f.name));
        let points = |f: &'static Field| {
            let all: Vec<usize> = (0..self.points.len()).filter(|i| sets(f, &self.points[*i])).collect();
            (!all.is_empty()).then_some((f, all))
        };
        let done = |n: &str| FIELDS.iter().any(|f| covers(n, f.name));
        let others = self.points.iter().any(|p| p.names.iter().any(|n| !done(n)));
        self.fields = (FIELDS.iter().filter_map(points).collect(), others);
    }

    /// Bits of `ComputedStyle::contexts`: as long as something of these is
    /// animated the element lies in a layer of its own, whatever its value is.
    fn layer(&self) -> u16 {
        const CONTAINS: [&str; 5] = ["transform", "translate", "rotate", "scale", "filter"];
        let own = |names: &[&str]| match self.origin {
            Origin::Transition(f) => names.contains(&FIELDS[f].name),
            _ => self.points.iter().any(|p| p.names.iter().any(|n| names.contains(&&**n))),
        };
        if own(&CONTAINS) { 3 << 10 } else { u16::from(own(&["opacity"])) << 10 }
    }

    /// Puts what it does on top of a style. Returns whether children may see
    /// a difference.
    fn apply(&self, out: &mut Style, now: f64) -> bool {
        let (_, _, Some(t)) = self.progress(now) else { return false };
        let mut inherits = false;
        let below = out.clone();
        if let Origin::Transition(f) = self.origin {
            if let [a, b] = &self.points[..] {
                (FIELDS[f].mix)(out, &a.style, &b.style, t);
            }
            return FIELDS[f].inherits;
        }
        for (f, all) in &self.fields.0 {
            let all: Vec<&Point> = all.iter().map(|i| &self.points[*i]).collect();
            let (Some(first), Some(last)) = (all.first(), all.last()) else { continue };
            inherits |= f.inherits;
            let own = (&below, &self.easing, Compose::Replace);
            // Without a keyframe at the start or the end, the element itself
            // counts.
            let mut list: Vec<(f32, (&Style, &Easing, Compose))> = Vec::with_capacity(all.len() + 2);
            if first.at > 0.0 {
                list.push((0.0, own));
            }
            list.extend(
                all.iter()
                    .map(|p| (p.at, (&*p.style, p.easing.as_ref().unwrap_or(&self.easing), p.how.unwrap_or(self.how)))),
            );
            if last.at < 1.0 {
                list.push((1.0, own));
            }
            let i = list.iter().rposition(|(at, _)| *at <= t).unwrap_or(0).min(list.len().saturating_sub(2));
            let ((from, a), (to, b)) = (list[i], list[(i + 1).min(list.len() - 1)]);
            let part = if to > from { (t - from) / (to - from) } else { 1.0 };
            let part = a.1.at(part.clamp(0.0, 1.0)) + (part - part.clamp(0.0, 1.0));
            if a.2 == b.2 {
                (f.mix)(out, a.0, b.0, part);
                if let Some(sum) = composed(f, &below, out, a.2) {
                    *out = sum;
                }
            } else {
                // Only one of them is added to what is there.
                let [x, y] = [a, b].map(|p| composed(f, &below, p.0, p.2));
                (f.mix)(out, x.as_ref().unwrap_or(a.0), y.as_ref().unwrap_or(b.0), part);
            }
        }
        // Everything else changes at once.
        let done = |n: &str| FIELDS.iter().any(|f| covers(n, f.name));
        if self.fields.1 {
            let near = self.points.iter().min_by(|a, b| (a.at - t).abs().total_cmp(&(b.at - t).abs()));
            let frame = near.and_then(|n| self.frames.iter().find(|f| f.at == n.at));
            for (name, value) in frame.iter().flat_map(|f| &f.values).filter(|(n, _)| !done(n)) {
                let u = UnitContext::new(out.font_size, 16.0, 0.0, 0.0);
                parse_declaration(name, value).iter().for_each(|p| p.apply(out, &below, &u));
                inherits = true;
            }
        }
        inherits
    }

    fn name(&self) -> Box<str> {
        match &self.origin {
            Origin::Css(n) => n.clone(),
            Origin::Transition(f) => FIELDS[*f].name.into(),
            Origin::Script => "".into(),
        }
    }
}

/// How a style of an animated element came about.
pub struct Styled {
    pub style: Arc<Style>,
    /// Children look the same as before.
    pub quiet: bool,
}

impl Animator {
    /// The style for an element whose own one was just computed.
    pub fn style(
        &mut self,
        key: Key,
        base: Arc<Style>,
        parent: &Arc<Style>,
        previous: Option<&Arc<Style>>,
        find: &dyn Fn(&str) -> Option<Arc<Keyframes>>,
        u: UnitContext,
    ) -> Arc<Style> {
        if base.motion.is_none() && !self.all.contains_key(&key) {
            return base;
        }
        self.sync_animations(key, &base, find);
        if let Some(p) = previous {
            self.sync_transitions(key, &base, p);
        }
        if self.all.get(&key).is_none_or(Vec::is_empty) {
            self.all.remove(&key);
            self.base.remove(&key);
            return base;
        }
        self.base.insert(key, (base.clone(), parent.clone(), u));
        self.again(key).map_or(base, |s| s.style)
    }

    /// The style of an element for which only time has passed.
    pub fn again(&mut self, key: Key) -> Option<Styled> {
        let (base, parent, u) = self.base.get(&key)?;
        let mut out = None;
        let mut inherits = false;
        for r in self.all.get_mut(&key)? {
            r.prepare(base, parent, u);
            if r.progress(self.now).2.is_some() {
                let out = out.get_or_insert_with(|| Style::clone(base));
                inherits |= r.apply(out, self.now);
                out.contexts |= r.layer();
            } else {
                inherits |= !matches!(r.origin, Origin::Transition(f) if !FIELDS[f].inherits) && r.done;
            }
        }
        let style = match out {
            Some(mut s) => {
                if s.underline {
                    s.underline_color = Some(s.line_color.unwrap_or(s.color));
                }
                Arc::new(s)
            }
            None => base.clone(),
        };
        Some(Styled { style, quiet: !inherits })
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn sync_animations(&mut self, key: Key, base: &Style, find: &dyn Fn(&str) -> Option<Arc<Keyframes>>) {
        let motion = base.motion.as_deref();
        let wanted: Vec<_> = motion.into_iter().flat_map(|m| m.animations()).take(32).collect();
        let mut old = self.all.remove(&key).unwrap_or_default();
        let mut new = Vec::new();
        for (name, timing, paused) in &wanted {
            let Some(frames) = find(name) else { continue };
            let easing = motion.map_or(Easing::EASE, |m| m.easing(name));
            let mut r = match old.iter().position(|r| matches!(&r.origin, Origin::Css(n) if **n == **name)) {
                Some(i) => old.remove(i),
                None => Running {
                    id: self.next_id(),
                    origin: Origin::Css((*name).into()),
                    frames: frames.clone(),
                    timing: timing.clone(),
                    easing: easing.clone(),
                    how: Compose::Replace,
                    points: Vec::new(),
                    fields: Default::default(),
                    made_for: None,
                    start: None,
                    hold: None,
                    rate: 1.0,
                    seen: (Phase::Before, 0.0),
                    done: false,
                    by: None,
                    idle: false,
                    stopped: false,
                },
            };
            let by = motion.and_then(|m| m.by(name)).map(Driver::Css);
            if r.by != by {
                (r.idle, r.hold, r.start, r.by) = (by.is_some(), None, None, by);
            }
            if r.timing != *timing {
                (r.timing, r.done) = (timing.clone(), false);
            }
            if !Arc::ptr_eq(&r.frames, &frames) && r.frames != frames {
                (r.frames, r.made_for) = (frames, None);
            }
            r.easing = easing;
            r.how = motion.map_or(Compose::Replace, |m| m.compose(name));
            let is_new = std::mem::replace(&mut r.stopped, *paused) != *paused;
            match (paused, r.hold) {
                _ if r.by.is_some() || !is_new => {}
                (true, None) => r.hold = Some(r.local(self.now)),
                (false, Some(at)) => {
                    r.hold = None;
                    r.start = Some(self.now - at / r.rate);
                }
                _ => {}
            }
            new.push(r);
        }
        for r in old.extract_if(.., |r| matches!(r.origin, Origin::Css(_))) {
            if !r.done {
                self.notice(key, "animationcancel", &r);
            }
        }
        // Script animations are above those, and transitions above all.
        new.extend(old);
        if !new.is_empty() {
            self.all.insert(key, new);
        }
    }

    fn notice(&mut self, key: Key, kind: &'static str, r: &Running) {
        let elapsed = (r.local(self.now) - f64::from(r.timing.delay)).clamp(0.0, r.length()) as f32 / 1000.0;
        let n = Notice { key, kind, name: r.name(), elapsed, id: r.id };
        // Nobody listens in a hidden tab, for example.
        if self.notices.len() < 10_000 {
            self.notices.push(n);
        }
    }

    fn sync_transitions(&mut self, key: Key, base: &Arc<Style>, previous: &Arc<Style>) {
        let motion = base.motion.as_deref().filter(|m| m.has_transitions());
        let has_old =
            self.all.get(&key).is_some_and(|l| l.iter().any(|r| matches!(r.origin, Origin::Transition(_)) && !r.done));
        if Arc::ptr_eq(base, previous) || motion.is_none() && !has_old {
            return;
        }
        let mut list = self.all.remove(&key).unwrap_or_default();
        // What scripts or keyframes move does not start anything.
        let moved = |list: &[Running], name: &str| {
            let sets = |r: &Running| r.points.iter().any(|p| p.names.iter().any(|n| covers(n, name)));
            list.iter().any(|r| !matches!(r.origin, Origin::Transition(_)) && sets(r))
        };
        for (i, f) in FIELDS.iter().enumerate() {
            let old = list.iter().position(|r| r.origin == Origin::Transition(i) && !r.done);
            if let Some(o) = old
                && motion.is_some_and(|m| m.transition(f.name).is_some())
                && list[o].points.get(1).is_some_and(|p| (f.same)(&p.style, base))
            {
                continue;
            }
            let timing = motion.and_then(|m| m.transition(f.name));
            if old.is_none() && ((f.same)(previous, base) || timing.is_none() || moved(&list, f.name)) {
                continue;
            }
            let old = old.map(|o| list.remove(o));
            if let Some(o) = &old {
                self.notice(key, "transitioncancel", o);
            }
            let Some(mut timing) = timing.filter(|_| !(f.same)(previous, base)) else { continue };
            if !(f.mix)(&mut Style::clone(base), previous, base, 0.5) {
                continue;
            }
            // Going back takes as long as it took to get here.
            if let Some(o) = &old
                && o.points.first().is_some_and(|p| (f.same)(&p.style, base))
                && let Some(way) = o.progress(self.now).2
            {
                timing.duration *= way.clamp(0.0, 1.0);
                timing.delay = timing.delay.min(0.0);
            }
            let point = |at: f32, style: &Arc<Style>| Point {
                at,
                easing: None,
                how: None,
                names: Vec::new(),
                style: style.clone(),
            };
            let r = Running {
                id: self.next_id(),
                origin: Origin::Transition(i),
                frames: Arc::default(),
                timing,
                easing: Easing::Linear,
                how: Compose::Replace,
                points: vec![point(0.0, previous), point(1.0, base)],
                fields: Default::default(),
                made_for: None,
                start: None,
                hold: None,
                rate: 1.0,
                seen: (Phase::Before, 0.0),
                done: false,
                by: None,
                idle: false,
                stopped: false,
            };
            self.notice(key, "transitionrun", &r);
            list.push(r);
        }
        if !list.is_empty() {
            self.all.insert(key, list);
        }
    }

    /// Goes on to another moment. Returns what looks different now.
    pub fn tick(&mut self, now: f64) -> Vec<Key> {
        self.now = now;
        let mut changed = Vec::new();
        let mut notices = Vec::new();
        let mut all: Vec<_> = self.all.iter_mut().collect();
        all.sort_unstable_by_key(|(k, _)| k.0);
        for (key, list) in all {
            let mut moved = false;
            for r in list.iter_mut().filter(|r| r.is_moving()) {
                if r.start.is_none() {
                    let from = if r.rate < 0.0 { r.end() } else { 0.0 };
                    r.start = Some(now - from / r.rate);
                }
                let (phase, turn, effect) = r.progress(now);
                let before = std::mem::replace(&mut r.seen, (phase, turn));
                let kinds: &[&'static str] = match (&r.origin, before.0, phase) {
                    (Origin::Css(_), Phase::Before, Phase::Active) => &["animationstart"],
                    (Origin::Css(_), Phase::Before, Phase::After) => &["animationstart", "animationend"],
                    (Origin::Css(_), Phase::Active, Phase::After) => &["animationend"],
                    (Origin::Css(_), Phase::Active, Phase::Active) if turn != before.1 => &["animationiteration"],
                    (Origin::Transition(_), Phase::Before, Phase::Active) => &["transitionstart"],
                    (Origin::Transition(_), Phase::Before, Phase::After) => &["transitionstart", "transitionend"],
                    (Origin::Transition(_), Phase::Active, Phase::After) => &["transitionend"],
                    _ => &[],
                };
                let local = r.local(now);
                r.done = if r.rate < 0.0 { local <= 0.0 } else { local >= r.end() };
                let kinds = kinds.iter().copied().chain(r.done.then_some("finish"));
                let elapsed = match phase {
                    _ if r.origin == Origin::Script => 0.0,
                    Phase::Before => 0.0,
                    Phase::Active if turn != before.1 => turn as f32 * r.timing.duration / 1000.0,
                    Phase::Active => (-r.timing.delay).max(0.0) / 1000.0,
                    Phase::After => r.length() as f32 / 1000.0,
                };
                notices.extend(kinds.map(|kind| {
                    let elapsed = if kind.ends_with("start") { 0.0 } else { elapsed };
                    Notice { key: *key, kind, name: r.name(), elapsed, id: r.id }
                }));
                moved |= effect.is_some() || before.0 != phase || r.done;
            }
            if moved {
                changed.push(*key);
            }
        }
        self.notices.extend(notices);
        changed
    }

    /// After the picture with their last state, transitions can go.
    pub fn sweep(&mut self, is_shown: impl Fn(Key) -> bool) {
        let mut gone = Vec::new();
        for (key, list) in &mut self.all {
            if !is_shown(*key) {
                gone.extend(list.drain(..).filter(|r| !r.done).map(|r| (*key, r)));
            }
            // Without an effect at the end, nobody misses them.
            list.retain(|r| !r.done || r.timing.fill.after && r.rate > 0.0 || matches!(r.origin, Origin::Css(_)));
        }
        for (key, r) in &gone {
            match r.origin {
                Origin::Css(_) => self.notice(*key, "animationcancel", r),
                Origin::Transition(_) => self.notice(*key, "transitioncancel", r),
                Origin::Script => self.notice(*key, "finish", r),
            }
        }
        self.all.retain(|_, l| !l.is_empty());
        self.base.retain(|k, _| self.all.contains_key(k));
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Whether something else than the passing of time has an effect here.
    pub fn has(&self, key: Key) -> bool {
        self.all.contains_key(&key)
    }

    /// When there is something new to see: now, later, or never.
    pub fn next(&self) -> Option<f64> {
        let one = |r: &Running| {
            let Some(start) = r.start else { return self.now };
            let wait = f64::from(r.timing.delay) - r.local(self.now);
            if r.rate > 0.0 && wait > 0.0 { start + f64::from(r.timing.delay) / r.rate } else { self.now }
        };
        self.all.values().flatten().filter(|r| r.is_moving()).map(one).min_by(f64::total_cmp)
    }

    /// Elements that move without end, or `None` if something else is moving.
    pub fn endless(&self) -> Option<Vec<NodeId>> {
        let is_endless = |l: &[Running]| l.iter().all(|r| !r.is_moving() || r.timing.count.is_infinite());
        self.all.iter().map(|(k, l)| is_endless(l).then_some(k.0)).collect()
    }

    pub fn has_notices(&self) -> bool {
        !self.notices.is_empty()
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    // ---- Moved by something else than time ----

    /// Those that wait for [`drive`](Self::drive).
    pub fn driven(&self) -> Vec<(u64, Key, Driver)> {
        let own = |(k, l): (&Key, &Vec<Running>)| {
            l.iter().filter_map(|r| Some((r.id, *k, r.by.clone()?))).collect::<Vec<_>>()
        };
        self.all.iter().flat_map(own).collect()
    }

    /// How far it is on its timeline: 0 at the beginning, 1 at the end; nothing
    /// if that leads nowhere. Returns the element if it looks different now.
    pub fn drive(&mut self, id: u64, at: Option<f64>) -> Option<Key> {
        let (key, r) = self.find(id)?;
        let end = r.end();
        // The very end still belongs to it.
        let place = at.filter(|_| end.is_finite()).map(|p| if p == 1.0 { end * (1.0 - 1e-9) } else { p * end });
        if r.hold == place && r.idle == place.is_none() {
            return None;
        }
        (r.hold, r.idle) = (place, place.is_none());
        Some(key)
    }

    pub fn set_driver(&mut self, id: u64, by: Option<Driver>) {
        if let Some((_, r)) = self.find(id) {
            (r.idle, r.hold, r.start, r.by) = (by.is_some(), None, None, by);
        }
    }

    pub fn driver(&mut self, id: u64) -> Option<Driver> {
        self.find(id)?.1.by.clone()
    }

    // ---- For scripts ----

    pub fn start(&mut self, key: Key, frames: Keyframes, timing: Timing, how: Compose) -> u64 {
        let id = self.next_id();
        let r = Running {
            id,
            origin: Origin::Script,
            frames: Arc::new(frames),
            timing,
            easing: Easing::Linear,
            how,
            points: Vec::new(),
            fields: Default::default(),
            made_for: None,
            start: None,
            hold: None,
            rate: 1.0,
            seen: (Phase::Before, 0.0),
            done: false,
            by: None,
            idle: false,
            stopped: false,
        };
        let list = self.all.entry(key).or_default();
        let at = list.iter().position(|r| matches!(r.origin, Origin::Transition(_))).unwrap_or(list.len());
        list.insert(at, r);
        id
    }

    fn find(&mut self, id: u64) -> Option<(Key, &mut Running)> {
        self.all.iter_mut().find_map(|(k, l)| l.iter_mut().find(|r| r.id == id).map(|r| (*k, r)))
    }

    /// The time an animation has reached, and what it is doing.
    pub fn state(&mut self, id: u64) -> Option<(f64, &'static str)> {
        let now = self.now;
        let (_, r) = self.find(id)?;
        if r.by.is_some() {
            // In percent, or nothing.
            let place = r.hold.filter(|_| !r.idle).map_or(f64::NAN, |h| h / r.end() * 100.0);
            return Some((place, "running"));
        }
        let state = match (r.hold, r.done) {
            (_, true) => "finished",
            (Some(_), _) => "paused",
            _ => "running",
        };
        let local = r.local(now);
        Some((if r.done { local.clamp(0.0, r.end()) } else { local }, state))
    }

    /// Returns the element, which looks different now.
    pub fn control(&mut self, id: u64, what: &str, value: f64) -> Option<Key> {
        let now = self.now;
        let (key, r) = self.find(id)?;
        let end = r.end();
        match what {
            "pause" => r.hold = Some(r.local(now)),
            "play" => {
                let mut at = r.local(now);
                if r.done || at < 0.0 || at > end {
                    at = if r.rate < 0.0 { end } else { 0.0 };
                    r.seen = (Phase::Before, 0.0);
                }
                (r.hold, r.start, r.done) = (None, Some(now - at / r.rate), false);
            }
            "time" => {
                r.done = false;
                match r.hold {
                    Some(_) => r.hold = Some(value),
                    None => r.start = Some(now - value / r.rate),
                }
            }
            "rate" if value != 0.0 && value.is_finite() => {
                let at = r.local(now);
                r.rate = value;
                if r.hold.is_none() {
                    r.start = Some(now - at / value);
                }
            }
            "finish" if end.is_finite() => {
                let at = if r.rate < 0.0 { 0.0 } else { end };
                (r.hold, r.start, r.done) = (None, Some(now - at / r.rate), true);
                // It has come to its end, whoever brought it there.
                let kinds: &[&'static str] = match (&r.origin, r.seen.0) {
                    (Origin::Css(_), Phase::Before) => &["animationstart", "animationend"],
                    (Origin::Css(_), Phase::Active) => &["animationend"],
                    (Origin::Transition(_), Phase::Before) => &["transitionstart", "transitionend"],
                    (Origin::Transition(_), Phase::Active) => &["transitionend"],
                    _ => &[],
                };
                r.seen.0 = Phase::After;
                let (name, length) = (r.name(), r.length() as f32 / 1000.0);
                self.notices.extend(kinds.iter().map(|kind| {
                    let elapsed = if kind.ends_with("start") { 0.0 } else { length };
                    Notice { key, kind, name: name.clone(), elapsed, id }
                }));
            }
            "cancel" => {
                if let Some(l) = self.all.get_mut(&key) {
                    l.retain(|r| r.id != id);
                }
            }
            _ => {}
        }
        Some(key)
    }

    /// All elements with animations, in document order as far as numbers tell.
    pub fn elements(&self) -> Vec<NodeId> {
        let mut all: Vec<_> = self.all.keys().map(|k| k.0).collect();
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Animations of an element with their kind and name.
    pub fn list(&self, id: NodeId) -> Vec<(u64, &'static str, Box<str>)> {
        let mut all: Vec<_> = self
            .all
            .iter()
            .filter(|(k, _)| k.0 == id)
            .flat_map(|(_, l)| l)
            .filter(|r| !r.done || r.timing.fill.after)
            .map(|r| {
                let kind = match r.origin {
                    Origin::Css(_) => "animation",
                    Origin::Transition(_) => "transition",
                    Origin::Script => "script",
                };
                (r.id, kind, r.name())
            })
            .collect();
        all.sort_by_key(|r| r.0);
        all
    }
}

/// For pages where nothing moves: what an element looks like once its
/// animations are over.
pub fn at_rest(
    base: Arc<Style>,
    parent: &Arc<Style>,
    find: &dyn Fn(&str) -> Option<Arc<Keyframes>>,
    u: UnitContext,
) -> Arc<Style> {
    let ends = |m: &crate::css::motion::Motion| m.animations().any(|(_, t, _)| t.fill.after && t.count.is_finite());
    if !base.motion.as_deref().is_some_and(ends) {
        return base;
    }
    let mut a = Animator::default();
    let key = (NodeId(0), None);
    a.style(key, base.clone(), parent, None, find, u);
    a.tick(0.0);
    for r in a.all.values_mut().flatten() {
        r.hold = Some(if r.end().is_finite() { r.end() } else { 0.0 });
    }
    a.again(key).map_or(base, |s| s.style)
}
