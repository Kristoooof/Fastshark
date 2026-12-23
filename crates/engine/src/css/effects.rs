//! Shadows, filters, transforms and clipping shapes.

use super::background;
use super::color::{self, Color};
use super::syntax::{Cv, split_commas, words};
use super::values::{Calc, Lp, UnitContext, length, number};

#[derive(Clone, Debug, PartialEq)]
pub struct Shadow<T = f32> {
    pub x: T,
    pub y: T,
    pub blur: T,
    pub spread: T,
    /// `None` is `currentcolor`.
    pub color: Option<Color>,
    pub inset: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Filter<T = f32> {
    Blur(T),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    Invert(f32),
    Saturate(f32),
    Sepia(f32),
    /// Degrees.
    HueRotate(f32),
    Opacity(f32),
    DropShadow(Shadow<T>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op<T = Lp> {
    Translate(T, T),
    Scale(f32, f32),
    /// Degrees.
    Rotate(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
}

/// The part of [`Transform`] a declaration sets.
#[derive(Clone, Debug, PartialEq)]
pub enum TransformPart {
    List(Vec<Op<Calc>>),
    Translate(Option<Op<Calc>>),
    Rotate(Option<Op<Calc>>),
    Scale(Option<Op<Calc>>),
    Origin(Calc, Calc),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transform {
    list: Vec<Op>,
    translate: Option<Op>,
    rotate: Option<Op>,
    scale: Option<Op>,
    origin: (Lp, Lp),
}

impl Default for Transform {
    fn default() -> Self {
        let half = Lp::Linear { px: 0.0, pct: 50.0 };
        Transform { list: Vec::new(), translate: None, rotate: None, scale: None, origin: (half.clone(), half) }
    }
}

/// `a c e / b d f`, in the order of the CSS `matrix()` function.
pub type Matrix = [f32; 6];

pub fn multiply(m: Matrix, n: Matrix) -> Matrix {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

pub fn invert(m: Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-6 || !det.is_finite() {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

pub fn map(m: Matrix, x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn compute_op(o: &Op<Calc>, u: &UnitContext) -> Op {
    match o {
        Op::Translate(x, y) => Op::Translate(x.compute(u), y.compute(u)),
        Op::Scale(x, y) => Op::Scale(*x, *y),
        Op::Rotate(a) => Op::Rotate(*a),
        Op::Skew(x, y) => Op::Skew(*x, *y),
        Op::Matrix(m) => Op::Matrix(*m),
    }
}

impl Transform {
    pub fn apply(&mut self, part: &TransformPart, u: &UnitContext) {
        let one = |o: &Option<Op<Calc>>| o.as_ref().map(|o| compute_op(o, u));
        match part {
            TransformPart::List(l) => self.list = l.iter().map(|o| compute_op(o, u)).collect(),
            TransformPart::Translate(o) => self.translate = one(o),
            TransformPart::Rotate(o) => self.rotate = one(o),
            TransformPart::Scale(o) => self.scale = one(o),
            TransformPart::Origin(x, y) => self.origin = (x.compute(u), y.compute(u)),
        }
    }

    /// Matrix for a box of `w` × `h`, relative to its top left corner. `None`
    /// when nothing moves.
    pub fn matrix(&self, w: f32, h: f32) -> Option<Matrix> {
        let m = self.own_matrix(w, h)?;
        let (ox, oy) = (self.origin.0.resolve(w), self.origin.1.resolve(h));
        Some(multiply(multiply([1.0, 0.0, 0.0, 1.0, ox, oy], m), [1.0, 0.0, 0.0, 1.0, -ox, -oy]))
    }

    /// The same relative to the origin of the transformation.
    pub fn own_matrix(&self, w: f32, h: f32) -> Option<Matrix> {
        const ID: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut m = ID;
        for o in [&self.translate, &self.rotate, &self.scale].into_iter().flatten().chain(&self.list) {
            let n = match o {
                Op::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, x.resolve(w), y.resolve(h)],
                Op::Scale(x, y) => [*x, 0.0, 0.0, *y, 0.0, 0.0],
                Op::Rotate(a) => {
                    let (s, c) = a.to_radians().sin_cos();
                    [c, s, -s, c, 0.0, 0.0]
                }
                Op::Skew(x, y) => [1.0, y.to_radians().tan(), x.to_radians().tan(), 1.0, 0.0, 0.0],
                Op::Matrix(m) => *m,
            };
            m = multiply(m, n);
        }
        if m == ID || m.iter().any(|v| !v.is_finite()) {
            return None;
        }
        Some(m)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Clip<T = Lp> {
    /// Distances from the top, right, bottom and left edge, and a corner radius.
    Inset([T; 4], T),
    Circle {
        radius: Option<T>,
        center: (T, T),
    },
    Polygon(Vec<(T, T)>),
}

impl Clip<Calc> {
    pub fn compute(&self, u: &UnitContext) -> Clip {
        match self {
            Clip::Inset(s, r) => Clip::Inset(std::array::from_fn(|i| s[i].compute(u)), r.compute(u)),
            Clip::Circle { radius, center } => Clip::Circle {
                radius: radius.as_ref().map(|r| r.compute(u)),
                center: (center.0.compute(u), center.1.compute(u)),
            },
            Clip::Polygon(p) => Clip::Polygon(p.iter().map(|(x, y)| (x.compute(u), y.compute(u))).collect()),
        }
    }
}

fn angle(v: &Cv) -> Option<f32> {
    match v {
        Cv::Number(0.0) => Some(0.0),
        Cv::Dim(n, u) => match u.as_str() {
            "deg" => Some(*n),
            "turn" => Some(n * 360.0),
            "rad" => Some(n.to_degrees()),
            "grad" => Some(n * 0.9),
            _ => None,
        },
        _ => None,
    }
}

fn factor(v: &Cv) -> Option<f32> {
    if let Cv::Percent(p) = v { Some(p / 100.0) } else { number(v) }
}

pub fn shadow(w: &[&Cv]) -> Option<Shadow<Calc>> {
    let mut lengths = w.iter().filter_map(|c| length(c));
    let (x, y) = (lengths.next()?, lengths.next()?);
    let mut next = || lengths.next().unwrap_or(Calc::Px(0.0));
    let (blur, spread) = (next(), next());
    let color = w.iter().filter(|c| length(c).is_none()).find_map(|c| color::parse(c)).flatten();
    Some(Shadow { x, y, blur, spread, color, inset: w.iter().any(|c| c.is("inset")) })
}

pub fn shadows(v: &[Cv]) -> Option<Vec<Shadow<Calc>>> {
    if matches!(v, [c] if c.is("none")) {
        return Some(Vec::new());
    }
    split_commas(v).map(|s| shadow(&words(s))).collect()
}

pub fn compute_shadow(s: &Shadow<Calc>, u: &UnitContext) -> Shadow {
    let px = |c: &Calc| c.compute(u).resolve(0.0);
    let (blur, spread) = (px(&s.blur).clamp(0.0, 500.0), px(&s.spread));
    Shadow { x: px(&s.x), y: px(&s.y), blur, spread, color: s.color, inset: s.inset }
}

pub fn compute_filter(f: &Filter<Calc>, u: &UnitContext) -> Filter {
    match f {
        Filter::Blur(c) => Filter::Blur(c.compute(u).resolve(0.0).clamp(0.0, 500.0)),
        Filter::DropShadow(s) => Filter::DropShadow(compute_shadow(s, u)),
        Filter::Brightness(v) => Filter::Brightness(*v),
        Filter::Contrast(v) => Filter::Contrast(*v),
        Filter::Grayscale(v) => Filter::Grayscale(*v),
        Filter::Invert(v) => Filter::Invert(*v),
        Filter::Saturate(v) => Filter::Saturate(*v),
        Filter::Sepia(v) => Filter::Sepia(*v),
        Filter::HueRotate(v) => Filter::HueRotate(*v),
        Filter::Opacity(v) => Filter::Opacity(*v),
    }
}

pub fn filters(w: &[&Cv]) -> Option<Vec<Filter<Calc>>> {
    let mut out = Vec::new();
    for c in w {
        let Cv::Func(name, args) = c else { return c.is("none").then(Vec::new) };
        let args = words(args);
        let amount = args.first().map_or(Some(1.0), |c| factor(c));
        out.push(match name.as_str() {
            "blur" => Filter::Blur(args.first().map_or(Some(Calc::Px(0.0)), |c| length(c))?),
            "brightness" => Filter::Brightness(amount?),
            "contrast" => Filter::Contrast(amount?),
            "grayscale" => Filter::Grayscale(amount?.min(1.0)),
            "invert" => Filter::Invert(amount?.min(1.0)),
            "saturate" => Filter::Saturate(amount?),
            "sepia" => Filter::Sepia(amount?.min(1.0)),
            "opacity" => Filter::Opacity(amount?.min(1.0)),
            "hue-rotate" => Filter::HueRotate(args.first().map_or(Some(0.0), |c| angle(c))?),
            "drop-shadow" => Filter::DropShadow(shadow(&args)?),
            _ => return None,
        });
    }
    Some(out)
}

pub fn transform(w: &[&Cv]) -> Option<Vec<Op<Calc>>> {
    let zero = || Calc::Px(0.0);
    let mut out = Vec::new();
    for c in w {
        let Cv::Func(name, args) = c else { return c.is("none").then(Vec::new) };
        let a: Vec<&Cv> = words(args).into_iter().filter(|c| **c != Cv::Comma).collect();
        let len = |i: usize| a.get(i).map_or(Some(zero()), |c| length(c));
        let num = |i: usize| a.get(i).and_then(|c| factor(c));
        let ang = |i: usize| a.get(i).map_or(Some(0.0), |c| angle(c));
        out.push(match name.as_str() {
            "translate" | "translate3d" => Op::Translate(len(0)?, len(1)?),
            "translatex" => Op::Translate(len(0)?, zero()),
            "translatey" => Op::Translate(zero(), len(0)?),
            "scale" | "scale3d" => Op::Scale(num(0)?, num(1).or(num(0))?),
            "scalex" => Op::Scale(num(0)?, 1.0),
            "scaley" => Op::Scale(1.0, num(0)?),
            "rotate" | "rotatez" => Op::Rotate(ang(0)?),
            "skew" => Op::Skew(ang(0)?, ang(1)?),
            "skewx" => Op::Skew(ang(0)?, 0.0),
            "skewy" => Op::Skew(0.0, ang(0)?),
            "matrix" => Op::Matrix([num(0)?, num(1)?, num(2)?, num(3)?, num(4)?, num(5)?]),
            // The third dimension is flattened away.
            "translatez" | "scalez" | "rotatex" | "rotatey" | "rotate3d" | "perspective" | "matrix3d" => continue,
            _ => return None,
        });
    }
    Some(out)
}

/// The separate `translate`, `rotate` and `scale` properties.
pub fn single(name: &str, w: &[&Cv]) -> Option<TransformPart> {
    let first = w.first()?;
    let none = first.is("none");
    let op = match name {
        "translate" => Op::Translate(
            length(first).or(none.then_some(Calc::Px(0.0)))?,
            w.get(1).map_or(Some(Calc::Px(0.0)), |c| length(c))?,
        ),
        "rotate" if none => Op::Rotate(0.0),
        "rotate" => Op::Rotate(w.iter().find_map(|c| angle(c))?),
        _ if none => Op::Scale(1.0, 1.0),
        _ => {
            let x = factor(first)?;
            Op::Scale(x, w.get(1).map_or(Some(x), |c| factor(c))?)
        }
    };
    let op = (!none).then_some(op);
    Some(match name {
        "translate" => TransformPart::Translate(op),
        "rotate" => TransformPart::Rotate(op),
        _ => TransformPart::Scale(op),
    })
}

/// `Some(None)` is `none`.
pub fn clip_path(w: &[&Cv]) -> Option<Option<Clip<Calc>>> {
    let Cv::Func(name, args) = w.first()? else { return w[0].is("none").then_some(None) };
    let a = words(args);
    let at = a.iter().position(|c| c.is("at"));
    Some(Some(match name.as_str() {
        "inset" => {
            let round = a.iter().position(|c| c.is("round"));
            let v: Vec<Calc> = a[..round.unwrap_or(a.len())].iter().map(|c| length(c)).collect::<Option<_>>()?;
            let get = |i: usize| v.get(i).cloned();
            let t = get(0)?;
            let r = get(1).unwrap_or(t.clone());
            let sides = [t.clone(), r.clone(), get(2).unwrap_or(t), get(3).unwrap_or(r)];
            let radius = round.and_then(|i| length(a.get(i + 1)?)).unwrap_or(Calc::Px(0.0));
            Clip::Inset(sides, radius)
        }
        "circle" | "ellipse" => Clip::Circle {
            radius: a[..at.unwrap_or(a.len())].first().and_then(|c| length(c)),
            center: match at {
                Some(i) => background::position(&a[i + 1..])?,
                None => (Calc::Pct(50.0), Calc::Pct(50.0)),
            },
        },
        "polygon" => {
            let points = split_commas(args).map(words).filter(|p| p.len() == 2);
            Clip::Polygon(points.map(|p| Some((length(p[0])?, length(p[1])?))).collect::<Option<_>>()?)
        }
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::syntax::parse_values;

    #[test]
    fn matrices() {
        let u = UnitContext { em: 16.0, rem: 16.0, vw: 0.0, vh: 0.0 };
        let matrix = |css: &str| {
            let mut t = Transform::default();
            t.apply(&TransformPart::List(transform(&words(&parse_values(css))).expect("valid")), &u);
            t.matrix(100.0, 50.0)
        };
        assert_eq!(matrix("translate(-50%, 10px)"), Some([1.0, 0.0, 0.0, 1.0, -50.0, 10.0]));
        assert_eq!(matrix("scale(2)"), Some([2.0, 0.0, 0.0, 2.0, -50.0, -25.0]));
        assert_eq!(matrix("rotate(0deg)"), None);
        let m = matrix("rotate(90deg) translateX(10px)").expect("moves");
        let (x, y) = map(m, 50.0, 25.0);
        assert!((x - 50.0).abs() < 0.01 && (y - 35.0).abs() < 0.01);
        let (x, y) = map(invert(m).expect("invertible"), x, y);
        assert!((x - 50.0).abs() < 0.01 && (y - 25.0).abs() < 0.01);
    }
}
