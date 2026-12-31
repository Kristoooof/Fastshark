//! Shadows, filters, transforms and clipping shapes.

use super::background;
use super::color::{self, Color};
use super::shape::{Around, Clip, Line, Shape};
use super::syntax::{Cv, split_commas, words};
use super::values::{Calc, Lp, UnitContext, length, number};
use std::sync::Arc;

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
    Translate(T, T, T),
    Scale(f32, f32, f32),
    /// Around which axis, and by how many degrees.
    Rotate([f32; 3], f32),
    Skew(f32, f32),
    Matrix(Space),
    /// How far away the eye is. Nothing is infinitely far.
    Perspective(Option<T>),
}

/// Around the axis that points to the eye.
const FLAT: [f32; 3] = [0.0, 0.0, 1.0];

/// The part of [`Transform`] a declaration sets.
#[derive(Clone, Debug, PartialEq)]
pub enum TransformPart {
    List(Vec<Op<Calc>>),
    Translate(Option<Op<Calc>>),
    Rotate(Option<Op<Calc>>),
    Scale(Option<Op<Calc>>),
    Origin(Calc, Calc, Calc),
    Road(Option<Arc<Road>>),
    Course(Box<Course<Calc>>),
    Along(Calc),
    Looks(Looks),
    Hold(Option<(Calc, Calc)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transform {
    list: Vec<Op>,
    translate: Option<Op>,
    rotate: Option<Op>,
    scale: Option<Op>,
    origin: (Lp, Lp, Lp),
    has_origin: bool,
    road: Option<Arc<Road>>,
    /// How far along the road, and which way it looks.
    along: Lp,
    looks: Looks,
    /// The point that stays on the road, if it is not the origin.
    hold: Option<(Lp, Lp)>,
}

impl Transform {
    /// This matrix, seen from the corner.
    pub fn fixed(m: [f32; 6]) -> Transform {
        let origin = (Lp::ZERO, Lp::ZERO, Lp::ZERO);
        Transform { list: vec![Op::Matrix(affine(m))], origin, has_origin: true, ..Default::default() }
    }

    /// Whether anybody has said where it is.
    pub fn has_origin(&self) -> bool {
        self.has_origin
    }

    pub fn origin(&self) -> &(Lp, Lp, Lp) {
        &self.origin
    }

    /// `translate`, `rotate` or `scale` as text.
    pub fn single(&self, name: &str) -> Option<String> {
        let round = |v: f32| (f64::from(v) * 1e4).round() / 1e4;
        let length = |l: &Lp| match l {
            Lp::Linear { px, pct } if *pct == 0.0 => format!("{}px", round(*px)),
            Lp::Linear { px, pct } if *px == 0.0 => format!("{}%", round(*pct)),
            Lp::Linear { px, pct } => format!("calc({}% + {}px)", round(*pct), round(*px)),
            other => format!("{}px", round(other.resolve(0.0))),
        };
        Some(match (name, &self.translate, &self.rotate, &self.scale) {
            ("translate", Some(Op::Translate(x, y, z)), ..) => match (*y == Lp::ZERO, *z == Lp::ZERO) {
                (true, true) => length(x),
                (_, true) => format!("{} {}", length(x), length(y)),
                _ => format!("{} {} {}", length(x), length(y), length(z)),
            },
            ("rotate", _, Some(Op::Rotate(FLAT, a)), _) => format!("{}deg", round(*a)),
            ("rotate", _, Some(Op::Rotate([1.0, 0.0, 0.0], a)), _) => format!("x {}deg", round(*a)),
            ("rotate", _, Some(Op::Rotate([0.0, 1.0, 0.0], a)), _) => format!("y {}deg", round(*a)),
            ("rotate", _, Some(Op::Rotate([x, y, z], a)), _) => {
                format!("{} {} {} {}deg", round(*x), round(*y), round(*z), round(*a))
            }
            ("scale", _, _, Some(Op::Scale(x, y, 1.0))) if x == y => round(*x).to_string(),
            ("scale", _, _, Some(Op::Scale(x, y, 1.0))) => format!("{} {}", round(*x), round(*y)),
            ("scale", _, _, Some(Op::Scale(x, y, z))) => format!("{} {} {}", round(*x), round(*y), round(*z)),
            _ => return None,
        })
    }
}

/// A line that a box moves along.
#[derive(Debug, PartialEq)]
pub struct Road {
    pub line: Line,
    /// As the page has written it.
    pub text: Arc<str>,
    /// Set as long as the line is not known, because it depends on the box
    /// around.
    pub around: Option<Course<Lp>>,
}

/// A line in the box around the one that moves.
#[derive(Clone, Debug, PartialEq)]
pub enum Course<T> {
    Shape(Clip<T>),
    /// From a point in this direction, as far as an edge or a corner.
    Ray {
        angle: f32,
        to: Far,
        at: Option<(T, T)>,
        around: Option<Around>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Far {
    ClosestSide,
    ClosestCorner,
    FarthestSide,
    FarthestCorner,
    /// Wherever it meets the edge.
    Sides,
}

impl Far {
    const ALL: [(&'static str, Far); 5] = [
        ("closest-side", Far::ClosestSide),
        ("closest-corner", Far::ClosestCorner),
        ("farthest-side", Far::FarthestSide),
        ("farthest-corner", Far::FarthestCorner),
        ("sides", Far::Sides),
    ];
}

impl Course<Lp> {
    pub fn area(&self) -> Option<Around> {
        match self {
            Course::Shape(c) => c.around,
            Course::Ray { around, .. } => *around,
        }
    }

    /// The line in a box of this size, moved by so much.
    fn line(&self, (w, h): (f32, f32), (dx, dy): (f32, f32)) -> Option<Line> {
        let path = match self {
            Course::Shape(c) => c.shape.outline(w, h)?,
            Course::Ray { angle, to, at, .. } => {
                let (x, y) = at.as_ref().map_or((w / 2.0, h / 2.0), |(x, y)| (x.resolve(w), y.resolve(h)));
                let (s, c) = angle.to_radians().sin_cos();
                let sides = [x, w - x, y, h - y].map(f32::abs);
                let corners = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].map(|p| (p.0 - x).hypot(p.1 - y));
                let least = |l: [f32; 4]| l.into_iter().fold(f32::INFINITY, f32::min);
                let most = |l: [f32; 4]| l.into_iter().fold(0.0, f32::max);
                let far = match to {
                    Far::ClosestSide => least(sides),
                    Far::ClosestCorner => least(corners),
                    Far::FarthestSide => most(sides),
                    Far::FarthestCorner => most(corners),
                    Far::Sides => {
                        let one = |at: f32, size: f32, way: f32| match way {
                            v if v > 1e-6 => (size - at) / v,
                            v if v < -1e-6 => -at / v,
                            _ => f32::INFINITY,
                        };
                        let far = one(x, w, s).min(one(y, h, -c));
                        if far.is_finite() { far.max(0.0) } else { 0.0 }
                    }
                };
                let mut b = resvg::tiny_skia::PathBuilder::new();
                b.move_to(x, y);
                // The direction also counts if it goes nowhere.
                b.line_to(x + s * far.max(0.001), y - c * far.max(0.001));
                b.finish()?
            }
        };
        Some(Line::new(&path.transform(resvg::tiny_skia::Transform::from_translate(dx, dy))?))
    }
}

/// `ray(45deg closest-side at 10px 20px)`
fn ray(args: &[Cv], around: Option<Around>) -> Option<Course<Calc>> {
    let w: Vec<&Cv> = super::syntax::words(args);
    let split = w.iter().position(|c| c.is("at"));
    let (first, at) = (&w[..split.unwrap_or(w.len())], split.map(|i| &w[i + 1..]));
    let (mut way, mut to, mut inside) = (None, None, false);
    for c in first {
        let word = Far::ALL.iter().find(|(k, _)| c.is(k)).map(|k| k.1);
        match (angle(c), word) {
            (Some(a), _) if way.is_none() => way = Some(a),
            (_, Some(f)) if to.is_none() => to = Some(f),
            _ if c.is("contain") && !inside => inside = true,
            _ => return None,
        }
    }
    let at = match at {
        Some(w) => Some(background::position(w)?),
        None => None,
    };
    Some(Course::Ray { angle: way?, to: to.unwrap_or(Far::ClosestSide), at, around })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Looks {
    /// Along the road.
    pub ahead: bool,
    /// Turned by so many degrees.
    pub turn: f32,
}

impl Default for Transform {
    fn default() -> Self {
        let half = Lp::Linear { px: 0.0, pct: 50.0 };
        Transform {
            list: Vec::new(),
            translate: None,
            rotate: None,
            scale: None,
            origin: (half.clone(), half, Lp::ZERO),
            has_origin: false,
            road: None,
            along: Lp::ZERO,
            looks: Looks { ahead: true, turn: 0.0 },
            hold: None,
        }
    }
}

/// `a b c d e f` as in the CSS `matrix()` function, then how fast things get
/// smaller to the right and to the bottom, and how small they are at the corner.
pub type Matrix = [f32; 9];

/// Sixteen numbers in the order of `matrix3d()`.
pub type Space = [f32; 16];

pub const STILL: Space = affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

pub const fn shift(x: f32, y: f32) -> Matrix {
    [1.0, 0.0, 0.0, 1.0, x, y, 0.0, 0.0, 1.0]
}

pub const fn affine(m: [f32; 6]) -> Space {
    [m[0], m[1], 0.0, 0.0, m[2], m[3], 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, m[4], m[5], 0.0, 1.0]
}

pub fn shift3(x: f32, y: f32, z: f32) -> Space {
    [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 1.0]
}

/// What an eye sees that is `d` away from the page.
pub fn seen_from(d: f32) -> Space {
    let mut m = STILL;
    m[11] = -1.0 / d.max(1.0);
    m
}

pub fn multiply3(a: &Space, b: &Space) -> Space {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

/// What remains on the page.
pub fn flatten(m: &Space) -> Matrix {
    [m[0], m[1], m[4], m[5], m[12], m[13], m[3], m[7], m[15]]
}

/// Whether an area shows its back to the eye.
pub fn shows_back(m: &Space) -> bool {
    let of3 = |r: [usize; 3], c: [usize; 3]| {
        let at = |i: usize, j: usize| f64::from(m[c[j] * 4 + r[i]]);
        at(0, 0) * (at(1, 1) * at(2, 2) - at(1, 2) * at(2, 1)) - at(0, 1) * (at(1, 0) * at(2, 2) - at(1, 2) * at(2, 0))
            + at(0, 2) * (at(1, 0) * at(2, 1) - at(1, 1) * at(2, 0))
    };
    let other = |i: usize| match i {
        0 => [1, 2, 3],
        1 => [0, 2, 3],
        2 => [0, 1, 3],
        _ => [0, 1, 2],
    };
    let sign = |c: usize| if c.is_multiple_of(2) { 1.0 } else { -1.0 };
    let all: f64 = (0..4).map(|c| sign(c) * f64::from(m[c * 4]) * of3([1, 2, 3], other(c))).sum();
    of3([0, 1, 3], [0, 1, 3]) * all < 0.0
}

pub fn multiply(m: Matrix, n: Matrix) -> Matrix {
    let row = |i: usize| [m[i], m[i + 2], m[i + 4]];
    let rows = [row(0), row(1), [m[6], m[7], m[8]]];
    let columns = [[n[0], n[1], n[6]], [n[2], n[3], n[7]], [n[4], n[5], n[8]]];
    let at = |r: usize, c: usize| (0..3).map(|k| rows[r][k] * columns[c][k]).sum();
    [at(0, 0), at(1, 0), at(0, 1), at(1, 1), at(0, 2), at(1, 2), at(2, 0), at(2, 1), at(2, 2)]
}

/// Nothing gets smaller to one side, so everything can be as large as it is.
pub fn tidy(m: Matrix) -> Matrix {
    if m[6..8] == [0.0; 2] && m[8] != 1.0 && m[8] > 0.0 { m.map(|v| v / m[8]) } else { m }
}

pub fn invert(m: Matrix) -> Option<Matrix> {
    let [a, b, c, d, e, f, g, h, i] = m;
    let det = a * (d * i - f * h) - c * (b * i - f * g) + e * (b * h - d * g);
    if det.abs() < 1e-6 || !det.is_finite() {
        return None;
    }
    let all = [
        d * i - f * h,
        f * g - b * i,
        e * h - c * i,
        a * i - e * g,
        c * f - d * e,
        b * e - a * f,
        b * h - d * g,
        c * g - a * h,
        a * d - b * c,
    ];
    Some(all.map(|v| v / det))
}

pub fn map(m: Matrix, x: f32, y: f32) -> (f32, f32) {
    let (u, v) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let w = nearness(m, x, y);
    if w == 1.0 { (u, v) } else { (u / w.max(1e-3), v / w.max(1e-3)) }
}

/// What a place is divided by. Nothing behind the eye is seen.
pub fn nearness(m: Matrix, x: f32, y: f32) -> f32 {
    m[6] * x + m[7] * y + m[8]
}

fn compute_op(o: &Op<Calc>, u: &UnitContext) -> Op {
    match o {
        Op::Translate(x, y, z) => Op::Translate(x.compute(u), y.compute(u), z.compute(u)),
        Op::Scale(x, y, z) => Op::Scale(*x, *y, *z),
        Op::Rotate(axis, a) => Op::Rotate(*axis, *a),
        Op::Skew(x, y) => Op::Skew(*x, *y),
        Op::Matrix(m) => Op::Matrix(*m),
        Op::Perspective(d) => Op::Perspective(d.as_ref().map(|d| d.compute(u))),
    }
}

fn is_flat(m: &Space) -> bool {
    let of = |i: usize| m[i] == STILL[i];
    [2, 3, 6, 7, 8, 9, 10, 11, 14, 15].into_iter().all(of)
}

/// Turns, stretches and moves separately, which looks more natural than
/// mixing the numbers.
fn mix_matrices(a: &Space, b: &Space, t: f32) -> Space {
    if !is_flat(a) || !is_flat(b) {
        return std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
    }
    let split = |m: &Space| {
        let sx = m[0].hypot(m[1]);
        let turn = m[1].atan2(m[0]);
        let (s, c) = turn.sin_cos();
        let (skew, sy) = (m[4] * c + m[5] * s, m[5] * c - m[4] * s);
        [sx, sy, turn, if sy == 0.0 { 0.0 } else { skew / sy }, m[12], m[13]]
    };
    let (a, mut b) = (split(a), split(b));
    // The shorter way round.
    let full = std::f32::consts::TAU;
    b[2] -= ((b[2] - a[2]) / full).round() * full;
    let v: [f32; 6] = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
    let (s, c) = v[2].sin_cos();
    multiply3(&affine([c, s, -s, c, v[4], v[5]]), &affine([v[0], 0.0, v[3] * v[1], v[1], 0.0, 0.0]))
}

/// Turned by some degrees around an axis.
fn turned([x, y, z]: [f32; 3], degrees: f32) -> Space {
    let long = (x * x + y * y + z * z).sqrt();
    if long == 0.0 {
        return STILL;
    }
    let (x, y, z) = (x / long, y / long, z / long);
    let (s, c) = degrees.to_radians().sin_cos();
    let r = 1.0 - c;
    [
        x * x * r + c,
        y * x * r + z * s,
        x * z * r - y * s,
        0.0,
        x * y * r - z * s,
        y * y * r + c,
        y * z * r + x * s,
        0.0,
        x * z * r + y * s,
        y * z * r - x * s,
        z * z * r + c,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ]
}

impl Transform {
    pub fn apply(&mut self, part: &TransformPart, u: &UnitContext) {
        let one = |o: &Option<Op<Calc>>| o.as_ref().map(|o| compute_op(o, u));
        match part {
            TransformPart::List(l) => self.list = l.iter().map(|o| compute_op(o, u)).collect(),
            TransformPart::Translate(o) => self.translate = one(o),
            TransformPart::Rotate(o) => self.rotate = one(o),
            TransformPart::Scale(o) => self.scale = one(o),
            TransformPart::Road(v) => self.road.clone_from(v),
            TransformPart::Course(c) => {
                let c = match &**c {
                    Course::Shape(c) => Course::Shape(c.compute(u)),
                    Course::Ray { angle, to, at, around } => {
                        let at = at.as_ref().map(|(x, y)| (x.compute(u), y.compute(u)));
                        Course::Ray { angle: *angle, to: *to, at, around: *around }
                    }
                };
                let text = match &c {
                    Course::Shape(c) => crate::script::style::shape_text(c),
                    Course::Ray { angle, to, at, around } => {
                        let word = Far::ALL.iter().find(|(_, f)| f == to).map_or("", |f| f.0);
                        let word = if *to == Far::ClosestSide { String::new() } else { format!(" {word}") };
                        let lp = crate::script::style::lp;
                        let at = at.as_ref().map_or(String::new(), |(x, y)| format!(" at {} {}", lp(x), lp(y)));
                        let area = crate::script::style::shape_text(&Clip { shape: Shape::Whole, around: *around });
                        format!("ray({angle}deg{word}{at}) {area}").trim().to_string()
                    }
                };
                self.road = Some(Arc::new(Road { line: Line::default(), text: text.into(), around: Some(c) }));
            }
            TransformPart::Along(v) => self.along = v.compute(u),
            TransformPart::Looks(v) => self.looks = *v,
            TransformPart::Hold(v) => self.hold = v.as_ref().map(|(x, y)| (x.compute(u), y.compute(u))),
            TransformPart::Origin(x, y, z) => {
                self.origin = (x.compute(u), y.compute(u), z.compute(u));
                self.has_origin = true;
            }
        }
    }

    /// Without any effect, seen from the corner.
    pub fn nothing() -> Transform {
        Transform { origin: (Lp::ZERO, Lp::ZERO, Lp::ZERO), ..Default::default() }
    }

    /// One part after that of another one: the list, or `scale`.
    pub fn after(mut self, part: usize, below: &Transform) -> Transform {
        match (part, &below.scale, &self.scale) {
            (0, ..) => self.list = below.list.iter().chain(&self.list).cloned().collect(),
            (3, Some(Op::Scale(a, b, c)), Some(Op::Scale(x, y, z))) => {
                self.scale = Some(Op::Scale(a * x, b * y, c * z));
            }
            (3, Some(s), None) => self.scale = Some(s.clone()),
            _ => {}
        }
        self
    }

    /// Replaces one part by what lies between two others: the list, `translate`,
    /// `rotate`, `scale` or the origin. `None` if they do not fit together.
    pub fn with_part(mut self, part: usize, a: &Transform, b: &Transform, t: f32) -> Option<Transform> {
        let n = |a: f32, b: f32| a + (b - a) * t;
        let len = |a: &Lp, b: &Lp| match (a, b) {
            (Lp::Linear { px: p, pct: q }, Lp::Linear { px: r, pct: s }) => {
                Lp::Linear { px: n(*p, *r), pct: n(*q, *s) }
            }
            _ if t < 0.5 => a.clone(),
            _ => b.clone(),
        };
        let one = |a: &Op, b: &Op| {
            Some(match (a, b) {
                (Op::Translate(x, y, z), Op::Translate(u, v, w)) => Op::Translate(len(x, u), len(y, v), len(z, w)),
                (Op::Scale(x, y, z), Op::Scale(u, v, w)) => Op::Scale(n(*x, *u), n(*y, *v), n(*z, *w)),
                (Op::Rotate(p, x), Op::Rotate(q, y)) if p == q => Op::Rotate(*p, n(*x, *y)),
                // Who is not turned at all has no axis of its own.
                (Op::Rotate(_, 0.0), Op::Rotate(q, y)) => Op::Rotate(*q, n(0.0, *y)),
                (Op::Rotate(p, x), Op::Rotate(_, 0.0)) => Op::Rotate(*p, n(*x, 0.0)),
                (Op::Perspective(p), Op::Perspective(q)) => {
                    let part = |d: &Option<Lp>| d.as_ref().map_or(0.0, |d| 1.0 / d.resolve(0.0).max(1.0));
                    let d = n(part(p), part(q));
                    Op::Perspective((d > 0.0).then_some(Lp::Linear { px: 1.0 / d, pct: 0.0 }))
                }
                (Op::Matrix(p), Op::Matrix(q)) => Op::Matrix(mix_matrices(p, q, t)),
                (Op::Skew(x, y), Op::Skew(z, w)) => Op::Skew(n(*x, *z), n(*y, *w)),
                _ => return None,
            })
        };
        let none = |o: &Op| match o {
            Op::Translate(..) => Op::Translate(Lp::ZERO, Lp::ZERO, Lp::ZERO),
            Op::Scale(..) => Op::Scale(1.0, 1.0, 1.0),
            Op::Rotate(axis, _) => Op::Rotate(*axis, 0.0),
            Op::Perspective(_) => Op::Perspective(None),
            Op::Skew(..) => Op::Skew(0.0, 0.0),
            Op::Matrix(_) => Op::Matrix(STILL),
        };
        let maybe = |a: &Option<Op>, b: &Option<Op>| match (a, b) {
            (None, None) => Some(None),
            (Some(a), Some(b)) => one(a, b).map(Some),
            (Some(a), None) => one(a, &none(a)).map(Some),
            (None, Some(b)) => one(&none(b), b).map(Some),
        };
        match part {
            0 => {
                let pairs = |i: usize| match (a.list.get(i), b.list.get(i)) {
                    (Some(a), Some(b)) => one(a, b),
                    (Some(a), None) => one(a, &none(a)),
                    (None, Some(b)) => one(&none(b), b),
                    (None, None) => None,
                };
                let simple: Option<Vec<Op>> = (0..a.list.len().max(b.list.len())).map(pairs).collect();
                self.list = match simple {
                    Some(l) => l,
                    None => {
                        let whole = |t: &Transform| {
                            let bare = Transform { list: t.list.clone(), ..Default::default() };
                            bare.own_space(0.0, 0.0)
                        };
                        vec![Op::Matrix(mix_matrices(&whole(a), &whole(b), t))]
                    }
                };
            }
            1 => self.translate = maybe(&a.translate, &b.translate)?,
            2 => self.rotate = maybe(&a.rotate, &b.rotate)?,
            3 => self.scale = maybe(&a.scale, &b.scale)?,
            5 => self.along = len(&a.along, &b.along),
            _ => {
                let (p, q) = (&a.origin, &b.origin);
                self.origin = (len(&p.0, &q.0), len(&p.1, &q.1), len(&p.2, &q.2));
                self.has_origin = a.has_origin || b.has_origin;
            }
        }
        Some(self)
    }

    /// Whether the property `transform` itself does nothing.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn same_part(&self, part: usize, o: &Transform) -> bool {
        match part {
            0 => self.list == o.list,
            1 => self.translate == o.translate,
            2 => self.rotate == o.rotate,
            3 => self.scale == o.scale,
            5 => self.along == o.along,
            _ => self.origin == o.origin,
        }
    }

    /// Matrix for a box of `w` × `h`, relative to its top left corner. `None`
    /// when nothing moves.
    pub fn matrix(&self, w: f32, h: f32) -> Option<Matrix> {
        Some(tidy(flatten(&self.space(w, h)?)))
    }

    /// The same with the third dimension.
    pub fn space(&self, w: f32, h: f32) -> Option<Space> {
        let m = self.own_space(w, h);
        if m == STILL {
            return None;
        }
        let (ox, oy, oz) = (self.origin.0.resolve(w), self.origin.1.resolve(h), self.origin.2.resolve(0.0));
        Some(multiply3(&multiply3(&shift3(ox, oy, oz), &m), &shift3(-ox, -oy, -oz)))
    }

    /// The same relative to the origin of the transformation.
    pub fn own_space(&self, w: f32, h: f32) -> Space {
        let mut m = STILL;
        let single = [&self.translate, &self.rotate, &self.scale];
        let steps = single.into_iter().flatten().map(Some).chain([None]).chain(self.list.iter().map(Some));
        for o in steps {
            let Some(o) = o else {
                if let Some(n) = self.on_road(w, h) {
                    m = multiply3(&m, &n);
                }
                continue;
            };
            let n = match o {
                Op::Translate(x, y, z) => shift3(x.resolve(w), y.resolve(h), z.resolve(0.0)),
                Op::Scale(x, y, z) => {
                    let mut m = affine([*x, 0.0, 0.0, *y, 0.0, 0.0]);
                    m[10] = *z;
                    m
                }
                Op::Rotate(FLAT, a) => {
                    let (s, c) = a.to_radians().sin_cos();
                    affine([c, s, -s, c, 0.0, 0.0])
                }
                Op::Rotate(axis, a) => turned(*axis, *a),
                Op::Skew(x, y) => affine([1.0, y.to_radians().tan(), x.to_radians().tan(), 1.0, 0.0, 0.0]),
                Op::Matrix(m) => *m,
                Op::Perspective(None) => STILL,
                Op::Perspective(Some(d)) => seen_from(d.resolve(0.0)),
            };
            m = multiply3(&m, &n);
        }
        if m.iter().any(|v| !v.is_finite()) { STILL } else { m }
    }

    /// Which part of the box around decides where this one is, if any does.
    pub fn follows(&self) -> Option<Option<Around>> {
        Some(self.road.as_ref()?.around.as_ref()?.area())
    }

    /// The same with the line in a box of this size, which begins at `at` seen
    /// from the corner of this one.
    pub fn settled(&self, size: (f32, f32), at: (f32, f32)) -> Option<Transform> {
        let road = self.road.as_ref()?;
        let line = road.around.as_ref()?.line(size, at)?;
        Some(Transform { road: Some(Arc::new(Road { line, text: road.text.clone(), around: None })), ..self.clone() })
    }

    /// `offset-path`, relative to the origin of the transformation.
    fn on_road(&self, w: f32, h: f32) -> Option<Space> {
        let line = &self.road.as_ref().filter(|r| r.around.is_none())?.line;
        let (at, way) = line.along(self.along.resolve(line.length()))?;
        let turn = self.looks.turn + if self.looks.ahead { way } else { 0.0 };
        let (ox, oy) = (self.origin.0.resolve(w), self.origin.1.resolve(h));
        let (hx, hy) = self.hold.as_ref().map_or((ox, oy), |(x, y)| (x.resolve(w), y.resolve(h)));
        let (s, c) = turn.to_radians().sin_cos();
        let there = multiply3(&shift3(at.x - ox, at.y - oy, 0.0), &affine([c, s, -s, c, 0.0, 0.0]));
        Some(multiply3(&there, &shift3(ox - hx, oy - hy, 0.0)))
    }

    /// `offset-path` and the others as text.
    pub fn road_text(&self, name: &str) -> Option<String> {
        let lp = crate::script::style::lp;
        Some(match name {
            "offset-path" => self.road.as_ref().map_or("none".into(), |r| r.text.to_string()),
            "offset-distance" => lp(&self.along),
            "offset-rotate" => {
                let turn = format!("{}deg", self.looks.turn);
                if self.looks.ahead { format!("auto {turn}") } else { turn }
            }
            "offset-anchor" => self.hold.as_ref().map_or("auto".into(), |(x, y)| format!("{} {}", lp(x), lp(y))),
            "offset-position" => "normal".into(),
            _ => return None,
        })
    }

    /// The numbers of `matrix()` or `matrix3d()`.
    pub fn numbers(&self, w: f32, h: f32) -> Vec<f32> {
        // `translate` and the like are not a part of `transform`.
        let m = Transform { list: self.list.clone(), ..Default::default() }.own_space(w, h);
        if is_flat(&m) { vec![m[0], m[1], m[4], m[5], m[12], m[13]] } else { m.to_vec() }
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
            "translate" => Op::Translate(len(0)?, len(1)?, zero()),
            "translate3d" => Op::Translate(len(0)?, len(1)?, len(2)?),
            "translatex" => Op::Translate(len(0)?, zero(), zero()),
            "translatey" => Op::Translate(zero(), len(0)?, zero()),
            "translatez" => Op::Translate(zero(), zero(), len(0)?),
            "scale" => Op::Scale(num(0)?, num(1).or(num(0))?, 1.0),
            "scale3d" => Op::Scale(num(0)?, num(1)?, num(2)?),
            "scalex" => Op::Scale(num(0)?, 1.0, 1.0),
            "scaley" => Op::Scale(1.0, num(0)?, 1.0),
            "scalez" => Op::Scale(1.0, 1.0, num(0)?),
            "rotate" | "rotatez" => Op::Rotate(FLAT, ang(0)?),
            "rotatex" => Op::Rotate([1.0, 0.0, 0.0], ang(0)?),
            "rotatey" => Op::Rotate([0.0, 1.0, 0.0], ang(0)?),
            "rotate3d" => Op::Rotate([num(0)?, num(1)?, num(2)?], ang(3)?),
            "skew" => Op::Skew(ang(0)?, ang(1)?),
            "skewx" => Op::Skew(ang(0)?, 0.0),
            "skewy" => Op::Skew(0.0, ang(0)?),
            "matrix" => Op::Matrix(affine([num(0)?, num(1)?, num(2)?, num(3)?, num(4)?, num(5)?])),
            "matrix3d" => {
                let all: Vec<f32> = (0..16).map(num).collect::<Option<_>>()?;
                Op::Matrix(all.try_into().ok()?)
            }
            "perspective" if a.first().is_some_and(|c| c.is("none")) => Op::Perspective(None),
            "perspective" => Op::Perspective(Some(length(a.first()?)?)),
            _ => return None,
        });
    }
    Some(out)
}

/// The separate `translate`, `rotate` and `scale` properties.
pub fn single(name: &str, w: &[&Cv]) -> Option<TransformPart> {
    let first = w.first()?;
    let none = first.is("none");
    let zero = Calc::Px(0.0);
    let op = match name {
        _ if none => Op::Scale(1.0, 1.0, 1.0),
        "translate" => {
            let more = |i: usize| w.get(i).map_or(Some(zero.clone()), |c| length(c));
            Op::Translate(length(first)?, more(1)?, more(2)?)
        }
        "rotate" => {
            let by = w.iter().find_map(|c| angle(c))?;
            let n: Vec<f32> =
                w.iter().filter(|c| angle(c).is_none() || **c == &Cv::Number(0.0)).filter_map(|c| number(c)).collect();
            let axis = match (n[..].try_into(), w.iter().find_map(|c| c.ident())) {
                (Ok(axis), _) => axis,
                (_, Some("x")) => [1.0, 0.0, 0.0],
                (_, Some("y")) => [0.0, 1.0, 0.0],
                (_, Some("z") | None) => FLAT,
                _ => return None,
            };
            Op::Rotate(axis, by)
        }
        _ => {
            let x = factor(first)?;
            let y = w.get(1).map_or(Some(x), |c| factor(c))?;
            Op::Scale(x, y, w.get(2).map_or(Some(1.0), |c| factor(c))?)
        }
    };
    let op = (!none).then_some(op);
    Some(match name {
        "translate" => TransformPart::Translate(op),
        "rotate" => TransformPart::Rotate(op),
        _ => TransformPart::Scale(op),
    })
}

/// `offset-path` and what belongs to it.
pub fn road(name: &str, w: &[&Cv]) -> Option<Vec<TransformPart>> {
    let path = |c: &Cv| match super::shape::parse(&[c])?? {
        super::shape::Clip { shape: Shape::Path(_, text, _), .. } => {
            let line = Line::new(&Shape::Path(false, text.clone(), 1.0).outline(0.0, 0.0)?);
            let road = Road { line, text: format!("path(\"{text}\")").into(), around: None };
            Some(TransformPart::Road(Some(Arc::new(road))))
        }
        clip => Some(TransformPart::Course(Box::new(Course::Shape(clip)))),
    };
    // A shape, a box, or both.
    let any = |w: &[&Cv]| {
        if let Some(i) = w.iter().position(|c| matches!(c, Cv::Func(n, _) if n == "ray")) {
            let Cv::Func(_, args) = w[i] else { return None };
            let rest: Vec<&Cv> = w.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, c)| *c).collect();
            let around = match rest[..] {
                [] => None,
                [c] => super::shape::parse(&[c])??.around,
                _ => return None,
            };
            return Some(TransformPart::Course(Box::new(ray(args, around)?)));
        }
        if w.iter().any(|c| c.is("margin-box")) {
            return None;
        }
        match w {
            [c] => path(c),
            w => Some(TransformPart::Course(Box::new(Course::Shape(super::shape::parse(w)??)))),
        }
    };
    let looks = |w: &[&Cv]| {
        let turn = w.iter().find_map(|c| angle(c));
        let word = |k: &str| w.iter().any(|c| c.is(k));
        let (ahead, back) = (word("auto"), word("reverse"));
        let known = usize::from(turn.is_some()) + usize::from(ahead) + usize::from(back);
        let turn = turn.unwrap_or(0.0) + if back { 180.0 } else { 0.0 };
        (known == w.len() && known > 0 && !(ahead && back)).then_some(Looks { ahead: ahead || back, turn })
    };
    Some(match (name, w) {
        ("offset-path", [c]) if c.is("none") => vec![TransformPart::Road(None)],
        ("offset-path", w) => vec![any(w)?],
        ("offset-distance", [c]) => vec![TransformPart::Along(length(c)?)],
        ("offset-rotate", w) => vec![TransformPart::Looks(looks(w)?)],
        ("offset-anchor", [c]) if c.is("auto") => vec![TransformPart::Hold(None)],
        ("offset-anchor", w) => vec![TransformPart::Hold(Some(background::position(w)?))],
        // Only shapes without a place of their own ask for one.
        ("offset-position", [c]) if c.is("normal") || c.is("auto") => Vec::new(),
        ("offset", w) => {
            let slash = w.iter().position(|c| **c == Cv::Slash);
            let (first, hold) = (&w[..slash.unwrap_or(w.len())], slash.map(|i| &w[i + 1..]));
            let is_place = |c: &&Cv| length(c).is_some() || angle(c).is_some() || c.is("auto") || c.is("reverse");
            let split = first.iter().position(is_place).unwrap_or(first.len());
            let (head, rest) = first.split_at(split);
            let far = rest.first().and_then(|c| length(c).filter(|_| angle(c).is_none_or(|a| a == 0.0)));
            let turn = &rest[usize::from(far.is_some())..];
            vec![
                if matches!(head, [c] if c.is("none")) { TransformPart::Road(None) } else { any(head)? },
                TransformPart::Along(far.unwrap_or(Calc::Px(0.0))),
                TransformPart::Looks(if turn.is_empty() { Looks { ahead: true, turn: 0.0 } } else { looks(turn)? }),
                TransformPart::Hold(match hold {
                    Some(h) if !matches!(h, [c] if c.is("auto")) => Some(background::position(h)?),
                    _ => None,
                }),
            ]
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::syntax::parse_values;

    #[test]
    fn matrices() {
        let u = UnitContext::new(16.0, 16.0, 0.0, 0.0);
        let matrix = |css: &str| {
            let mut t = Transform::default();
            t.apply(&TransformPart::List(transform(&words(&parse_values(css))).expect("valid")), &u);
            t.matrix(100.0, 50.0)
        };
        assert_eq!(matrix("translate(-50%, 10px)"), Some(shift(-50.0, 10.0)));
        assert_eq!(matrix("scale(2)"), Some([2.0, 0.0, 0.0, 2.0, -50.0, -25.0, 0.0, 0.0, 1.0]));
        assert_eq!(matrix("rotate(0deg)"), None);
        let m = matrix("rotate(90deg) translateX(10px)").expect("moves");
        let (x, y) = map(m, 50.0, 25.0);
        assert!((x - 50.0).abs() < 0.01 && (y - 35.0).abs() < 0.01);
        let (x, y) = map(invert(m).expect("invertible"), x, y);
        assert!((x - 50.0).abs() < 0.01 && (y - 25.0).abs() < 0.01);
    }
}
