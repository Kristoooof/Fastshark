//! Basic shapes: what is left of a box (`clip-path`), what text flows around
//! (`shape-outside`) and lines to move along (`offset-path`).

use super::background;
use super::syntax::{Cv, split_commas, words};
use super::values::{Calc, Lp, UnitContext, length};
use resvg::tiny_skia::{Path, PathBuilder, PathSegment, Point, Rect, Transform};
use std::sync::Arc;

/// The size of a circle.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach<T = Lp> {
    Closest,
    Farthest,
    Length(T),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape<T = Lp> {
    /// Distances from the top, right, bottom and left edge, and the corners.
    Inset([T; 4], [T; 4]),
    Circle(Reach<T>, (T, T)),
    Ellipse([Reach<T>; 2], (T, T)),
    /// `true`: what is surrounded twice lies outside.
    Polygon(bool, Vec<(T, T)>),
    /// An SVG path, and the distance between two of its units.
    Path(bool, Arc<str>, f32),
    /// The box as it is.
    Whole,
}

/// The box that a shape refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Around {
    Margin,
    Border,
    Padding,
    Content,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip<T = Lp> {
    pub shape: Shape<T>,
    /// `None` if the page has not said it.
    pub around: Option<Around>,
}

impl Clip<Calc> {
    /// Nothing at all.
    pub fn nothing() -> Clip<Calc> {
        let (half, zero) = (|| Calc::Pct(50.0), || Calc::Px(0.0));
        let shape = Shape::Inset([half(), half(), half(), half()], [zero(), zero(), zero(), zero()]);
        Clip { shape, around: None }
    }

    pub fn compute(&self, u: &UnitContext) -> Clip {
        let pair = |p: &(Calc, Calc)| (p.0.compute(u), p.1.compute(u));
        let four = |p: &[Calc; 4]| p.each_ref().map(|c| c.compute(u));
        let reach = |r: &Reach<Calc>| match r {
            Reach::Closest => Reach::Closest,
            Reach::Farthest => Reach::Farthest,
            Reach::Length(l) => Reach::Length(l.compute(u)),
        };
        let shape = match &self.shape {
            Shape::Inset(s, r) => Shape::Inset(four(s), four(r)),
            Shape::Circle(r, c) => Shape::Circle(reach(r), pair(c)),
            Shape::Ellipse([a, b], c) => Shape::Ellipse([reach(a), reach(b)], pair(c)),
            Shape::Polygon(odd, p) => Shape::Polygon(*odd, p.iter().map(pair).collect()),
            Shape::Path(odd, p, k) => Shape::Path(*odd, p.clone(), k * u.zoom),
            Shape::Whole => Shape::Whole,
        };
        Clip { shape, around: self.around }
    }
}

fn around(v: &Cv) -> Option<Around> {
    Some(match v.ident()?.to_ascii_lowercase().as_str() {
        "margin-box" => Around::Margin,
        "border-box" | "stroke-box" | "view-box" => Around::Border,
        "padding-box" => Around::Padding,
        "content-box" | "fill-box" => Around::Content,
        _ => return None,
    })
}

/// `Some(None)` is `none`.
pub fn parse(w: &[&Cv]) -> Option<Option<Clip<Calc>>> {
    if matches!(w, [c] if c.is("none")) {
        return Some(None);
    }
    let (mut found, mut area) = (None, None);
    for c in w {
        match c {
            Cv::Func(name, args) if found.is_none() => found = Some(shape(name, args)?),
            c if area.is_none() => area = Some(around(c)?),
            _ => return None,
        }
    }
    Some(Some(Clip { shape: found.unwrap_or(Shape::Whole), around: area }))
}

fn shape(name: &str, args: &[Cv]) -> Option<Shape<Calc>> {
    let a = words(args);
    let at = a.iter().position(|c| c.is("at"));
    let center = || match at {
        Some(i) => background::position(&a[i + 1..]),
        None => Some((Calc::Pct(50.0), Calc::Pct(50.0))),
    };
    let reach = |c: &&Cv| match c {
        c if c.is("closest-side") => Some(Reach::Closest),
        c if c.is("farthest-side") => Some(Reach::Farthest),
        c => length(c).map(Reach::Length),
    };
    let four = |v: &[&Cv]| -> Option<[Calc; 4]> {
        let v: Vec<Calc> = v.iter().map(|c| length(c)).collect::<Option<_>>()?;
        let get = |i: usize| v.get(i).cloned();
        let t = get(0).filter(|_| v.len() <= 4)?;
        let r = get(1).unwrap_or(t.clone());
        Some([t.clone(), r.clone(), get(2).unwrap_or(t), get(3).unwrap_or(r)])
    };
    let round = a.iter().position(|c| c.is("round"));
    let (edges, corners) = (&a[..round.unwrap_or(a.len())], round.map_or(&[][..], |i| &a[i + 1..]));
    let corners = || {
        // The second radius of a corner is not known here.
        let first = corners.split(|c| **c == Cv::Slash).next().unwrap_or_default();
        if first.is_empty() { Some([const { Calc::Px(0.0) }; 4]) } else { four(first) }
    };
    let is_odd = |c: Option<&&Cv>| c.is_some_and(|c| c.is("evenodd"));
    Some(match name {
        "inset" => Shape::Inset(four(edges)?, corners()?),
        // Left, top, width and height; or all four edges from the top left.
        "xywh" | "rect" => {
            let is_rect = name == "rect";
            // `auto`: the edge of the box.
            let one = |(i, c): (usize, &&Cv)| match c.is("auto") && is_rect {
                true => Some(if i == 1 || i == 2 { Calc::Pct(100.0) } else { Calc::Px(0.0) }),
                false => length(c),
            };
            let v: Vec<Calc> = edges.iter().enumerate().map(one).collect::<Option<_>>()?;
            let [a, b, c, d] = <[Calc; 4]>::try_from(v).ok()?;
            let from_end = |l: Vec<Calc>| {
                let less = l.into_iter().map(|c| Calc::Mul(Box::new(c), -1.0));
                Calc::Sum(Box::new(std::iter::once(Calc::Pct(100.0)).chain(less).collect()))
            };
            let sides = if name == "xywh" {
                [b.clone(), from_end(vec![a.clone(), c]), from_end(vec![b, d]), a]
            } else {
                [a, from_end(vec![b]), from_end(vec![c]), d]
            };
            Shape::Inset(sides, corners()?)
        }
        "circle" => match &a[..at.unwrap_or(a.len())] {
            [] => Shape::Circle(Reach::Closest, center()?),
            [r] => Shape::Circle(reach(r)?, center()?),
            _ => return None,
        },
        "ellipse" => match &a[..at.unwrap_or(a.len())] {
            [] => Shape::Ellipse([Reach::Closest, Reach::Closest], center()?),
            [x, y] => Shape::Ellipse([reach(x)?, reach(y)?], center()?),
            _ => return None,
        },
        "polygon" => {
            let mut parts: Vec<Vec<&Cv>> = split_commas(args).map(words).collect();
            let odd = parts.first().is_some_and(|p| is_odd(p.first()));
            if odd || parts.first().is_some_and(|p| p.first().is_some_and(|c| c.is("nonzero"))) {
                parts.remove(0);
            }
            let point = |p: Vec<&Cv>| match p[..] {
                [x, y] => Some((length(x)?, length(y)?)),
                _ => None,
            };
            Shape::Polygon(odd, parts.into_iter().map(point).collect::<Option<_>>()?)
        }
        "path" => {
            let text = a.iter().find_map(|c| if let Cv::Str(s) = c { Some(s.as_str()) } else { None })?;
            svg_path(text, 1.0)?;
            Shape::Path(is_odd(a.first()), text.into(), 1.0)
        }
        _ => return None,
    })
}

fn svg_path(text: &str, k: f32) -> Option<Path> {
    let mut shape = crate::canvas::Shape::default();
    let all = crate::canvas::svg_path(text);
    let mut rest = &all[..];
    while let [op, args @ ..] = rest {
        let n = crate::canvas::arguments(*op as u32).min(args.len());
        shape.add(*op as u32, &args[..n], Transform::from_scale(k, k));
        rest = &args[n..];
    }
    shape.finish()
}

impl Shape {
    /// The line around it in a box of this size, starting at its corner.
    pub fn outline(&self, w: f32, h: f32) -> Option<Path> {
        let reach = |r: &Reach, c: f32, whole: f32| match r {
            Reach::Closest => c.min(whole - c).max(0.0),
            Reach::Farthest => c.max(whole - c),
            Reach::Length(l) => l.resolve(whole).max(0.0),
        };
        let mut b = PathBuilder::new();
        match self {
            Shape::Whole => b.push_rect(Rect::from_xywh(0.0, 0.0, w, h)?),
            Shape::Inset(s, r) => {
                let s: [f32; 4] = std::array::from_fn(|i| s[i].resolve(if i % 2 == 0 { h } else { w }));
                let r = r.each_ref().map(|r| f64::from(r.resolve(w)));
                let mut shape = crate::canvas::Shape::default();
                let [x, y, rw, rh] =
                    [s[3], s[0], (w - s[1] - s[3]).max(0.0), (h - s[0] - s[2]).max(0.0)].map(f64::from);
                let all = [x, y, rw, rh, r[0], r[0], r[1], r[1], r[2], r[2], r[3], r[3]];
                shape.add(crate::canvas::op::ROUND_RECT, &all, Transform::identity());
                return shape.finish();
            }
            Shape::Circle(r, (x, y)) => {
                let (x, y) = (x.resolve(w), y.resolve(h));
                let r = match r {
                    Reach::Closest => reach(r, x, w).min(reach(r, y, h)),
                    Reach::Farthest => reach(r, x, w).max(reach(r, y, h)),
                    Reach::Length(l) => l.resolve(((w * w + h * h) / 2.0).sqrt()).max(0.0),
                };
                b.push_circle(x, y, r);
            }
            Shape::Ellipse([rx, ry], (x, y)) => {
                let (x, y) = (x.resolve(w), y.resolve(h));
                let (rx, ry) = (reach(rx, x, w), reach(ry, y, h));
                b.push_oval(Rect::from_ltrb(x - rx, y - ry, x + rx, y + ry)?);
            }
            Shape::Polygon(_, p) => {
                for (i, (x, y)) in p.iter().enumerate() {
                    let (x, y) = (x.resolve(w), y.resolve(h));
                    if i == 0 { b.move_to(x, y) } else { b.line_to(x, y) }
                }
                b.close();
            }
            Shape::Path(_, text, k) => return svg_path(text, *k),
        }
        b.finish()
    }

    pub fn is_odd(&self) -> bool {
        matches!(self, Shape::Polygon(true, _) | Shape::Path(true, ..))
    }

    /// What lies between two shapes of the same kind.
    pub fn mix(&self, o: &Shape, len: &dyn Fn(&Lp, &Lp) -> Option<Lp>) -> Option<Shape> {
        let pair = |a: &(Lp, Lp), b: &(Lp, Lp)| Some((len(&a.0, &b.0)?, len(&a.1, &b.1)?));
        let four = |a: &[Lp; 4], b: &[Lp; 4]| {
            let all: Option<Vec<Lp>> = a.iter().zip(b).map(|(a, b)| len(a, b)).collect();
            <[Lp; 4]>::try_from(all?).ok()
        };
        let reach = |a: &Reach, b: &Reach| match (a, b) {
            (Reach::Length(a), Reach::Length(b)) => len(a, b).map(Reach::Length),
            (a, b) if a == b => Some(a.clone()),
            _ => None,
        };
        Some(match (self, o) {
            (Shape::Inset(a, r), Shape::Inset(b, s)) => Shape::Inset(four(a, b)?, four(r, s)?),
            (Shape::Circle(a, c), Shape::Circle(b, d)) => Shape::Circle(reach(a, b)?, pair(c, d)?),
            (Shape::Ellipse(a, c), Shape::Ellipse(b, d)) => {
                Shape::Ellipse([reach(&a[0], &b[0])?, reach(&a[1], &b[1])?], pair(c, d)?)
            }
            (Shape::Polygon(a, p), Shape::Polygon(b, q)) if a == b && p.len() == q.len() => {
                Shape::Polygon(*a, p.iter().zip(q).map(|(a, b)| pair(a, b)).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }
}

/// A line as many short straight ones.
#[derive(Debug, Default, PartialEq)]
pub struct Line {
    /// Places, and how far they are from the start. Where the line is
    /// interrupted, two have the same distance.
    points: Vec<(f32, Point)>,
    closed: bool,
}

/// For each row of a picture, where the part that is not see-through begins
/// and ends.
#[derive(Debug, PartialEq)]
pub struct Rows(pub Vec<Option<(f32, f32)>>);

impl Rows {
    /// The left and right end between two heights.
    pub fn extent(&self, y0: f32, y1: f32) -> Option<(f32, f32)> {
        let from = (y0.max(0.0) as usize).min(self.0.len());
        let to = (y1.max(0.0).ceil() as usize).clamp(from, self.0.len());
        self.0[from..to].iter().flatten().copied().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }
}

impl Line {
    pub fn new(path: &Path) -> Line {
        let mut points: Vec<(f32, Point)> = Vec::new();
        let mut first = Point::zero();
        let mut add = |p: Point, jumps: bool| {
            let far = points.last().map_or(0.0, |(d, q)| if jumps { *d } else { d + q.distance(p) });
            points.push((far, p));
        };
        let mut from = Point::zero();
        let mut closed = false;
        for s in path.segments() {
            let curve = |add: &mut dyn FnMut(Point, bool), at: &dyn Fn(f32) -> Point| {
                (1..=96).for_each(|i| add(at(i as f32 / 96.0), false));
            };
            let mix = |a: Point, b: Point, t: f32| Point::from_xy(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
            closed = matches!(s, PathSegment::Close);
            from = match s {
                PathSegment::MoveTo(p) => {
                    first = p;
                    add(p, true);
                    p
                }
                PathSegment::LineTo(p) => {
                    add(p, false);
                    p
                }
                PathSegment::QuadTo(a, p) => {
                    curve(&mut add, &|t| mix(mix(from, a, t), mix(a, p, t), t));
                    p
                }
                PathSegment::CubicTo(a, b, p) => {
                    let half = |a: Point, b: Point, c: Point, t: f32| mix(mix(a, b, t), mix(b, c, t), t);
                    curve(&mut add, &|t| mix(half(from, a, b, t), half(a, b, p, t), t));
                    p
                }
                PathSegment::Close => {
                    add(first, false);
                    first
                }
            };
        }
        Line { points, closed }
    }

    pub fn length(&self) -> f32 {
        self.points.last().map_or(0.0, |p| p.0)
    }

    /// The place so far from the start, and the direction there in degrees.
    /// Nothing before the start and after the end.
    pub fn at(&self, far: f32) -> Option<(Point, f32)> {
        let i = self.points.partition_point(|p| p.0 < far).max(1);
        let (a, b) = (self.points.get(i - 1)?, self.points.get(i)?);
        if far < 0.0 || b.0 <= a.0 {
            return None;
        }
        let t = (far - a.0) / (b.0 - a.0);
        let (dx, dy) = (b.1.x - a.1.x, b.1.y - a.1.y);
        Some((Point::from_xy(a.1.x + dx * t, a.1.y + dy * t), dy.atan2(dx).to_degrees()))
    }

    /// The same, but going round and round, or staying at the ends.
    pub fn along(&self, far: f32) -> Option<(Point, f32)> {
        let all = self.length();
        if all <= 0.0 {
            return self.points.first().map(|p| (p.1, 0.0));
        }
        let far = if self.closed && !(0.0..=all).contains(&far) { far.rem_euclid(all) } else { far.clamp(0.0, all) };
        // The very start has the direction of what comes next.
        self.at(far.max(all * 1e-6))
    }

    /// The places of each part that hangs together.
    pub fn parts(&self) -> impl Iterator<Item = impl Iterator<Item = Point>> {
        self.points.chunk_by(|a, b| b.0 > a.0).map(|l| l.iter().map(|p| p.1))
    }

    /// The left and right end of the part between two heights.
    pub fn extent(&self, y0: f32, y1: f32) -> Option<(f32, f32)> {
        let mut out: Option<(f32, f32)> = None;
        for p in self.points.windows(2).filter(|p| p[1].0 > p[0].0) {
            let (a, b) = if p[0].1.y <= p[1].1.y { (p[0].1, p[1].1) } else { (p[1].1, p[0].1) };
            if b.y < y0 || a.y > y1 {
                continue;
            }
            let at = |y: f32| if b.y - a.y < 1e-6 { a.x } else { a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y) };
            let ends = if b.y - a.y < 1e-6 { [a.x, b.x] } else { [at(y0.max(a.y)), at(y1.min(b.y))] };
            for x in ends {
                let (l, r) = out.unwrap_or((x, x));
                out = Some((l.min(x), r.max(x)));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::syntax::parse_values;

    fn read(css: &str) -> Option<Clip> {
        let v = parse_values(css);
        parse(&words(&v)).flatten().map(|c| c.compute(&UnitContext::new(10.0, 10.0, 0.0, 0.0)))
    }

    fn bounds(css: &str) -> [f32; 4] {
        let b = read(css).expect(css).shape.outline(200.0, 100.0).expect("a line").bounds();
        [b.left(), b.top(), b.right(), b.bottom()].map(f32::round)
    }

    #[test]
    fn shapes() {
        assert_eq!(bounds("inset(10px 20% round 5px)"), [40.0, 10.0, 160.0, 90.0]);
        assert_eq!(bounds("xywh(10px 1em 50% 30px)"), [10.0, 10.0, 110.0, 40.0]);
        assert_eq!(bounds("rect(10px 90px 50% 20px)"), [20.0, 10.0, 90.0, 50.0]);
        assert_eq!(bounds("circle()"), [50.0, 0.0, 150.0, 100.0]);
        assert_eq!(bounds("circle(farthest-side at 0 0)"), [-200.0, -200.0, 200.0, 200.0]);
        assert_eq!(bounds("ellipse(50% 20px at 50% 50%)"), [0.0, 30.0, 200.0, 70.0]);
        assert_eq!(bounds("polygon(evenodd, 0 0, 100% 0, 50% 100%) content-box"), [0.0, 0.0, 200.0, 100.0]);
        assert_eq!(bounds("path('M10 10 L20 10 L20 40Z')"), [10.0, 10.0, 20.0, 40.0]);
        assert_eq!(read("padding-box").expect("a box").around, Some(Around::Padding));
        for bad in ["circle(1px 2px)", "polygon(1px)", "ellipse(1px)", "inset()", "path('')", "path()", "foo()", "1px"]
        {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn lines() {
        let line = |css: &str| Line::new(&read(css).expect(css).shape.outline(200.0, 100.0).expect("a line"));
        let l = line("path('M0 0 L30 0 L30 40')");
        assert_eq!(l.length(), 70.0);
        let at = |far| l.along(far).map(|(p, d)| (p.x.round(), p.y.round(), d.round()));
        assert_eq!((at(-5.0), at(10.0)), (Some((0.0, 0.0, 0.0)), Some((10.0, 0.0, 0.0))));
        assert_eq!((at(50.0), at(99.0)), (Some((30.0, 20.0, 90.0)), Some((30.0, 40.0, 90.0))));
        let c = line("circle(50px at 50px 50px)");
        let round = |v: Option<(f32, f32)>| v.map(|(a, b)| (a.round(), b.round()));
        assert_eq!(round(c.extent(40.0, 60.0)), Some((0.0, 100.0)));
        assert_eq!(round(c.extent(0.0, 10.0)), Some((20.0, 80.0)));
        assert_eq!(c.extent(101.0, 120.0), None);
    }
}
