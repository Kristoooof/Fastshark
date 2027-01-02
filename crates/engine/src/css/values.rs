//! Lengths and `calc()` expressions.

use super::syntax::{Cv, split_commas, words};
use std::sync::Arc;

/// A length expression as written. After [`Calc::compute`] only `Px`, `Pct`
/// and operators remain.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Num(f32),
    Px(f32),
    Pct(f32),
    Unit(f32, Unit),
    /// Lists lie elsewhere: style sheets have a hundred thousand lengths, and
    /// hardly any is one.
    Sum(Box<Vec<Calc>>),
    Mul(Box<Calc>, f32),
    Min(Box<Vec<Calc>>),
    Max(Box<Vec<Calc>>),
    /// To a multiple of the second.
    Round(Rounding, Box<[Calc; 2]>),
    /// Only the layout knows.
    Anchor(Arc<super::anchor::Anchor>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Up,
    Down,
    ToZero,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unit {
    Em,
    Rem,
    Ex,
    Ch,
    Lh,
    Vw,
    Vh,
    Vmin,
    Vmax,
    /// Hundredths of the size of the container around.
    Cqw,
    Cqh,
    Cqmin,
    Cqmax,
}

/// What relative units refer to.
#[derive(Clone, Copy, Debug)]
pub struct UnitContext {
    pub em: f32,
    pub rem: f32,
    pub vw: f32,
    pub vh: f32,
    /// Size of the container around.
    pub cw: f32,
    pub ch: f32,
    /// Width of a zero, as a part of the size of the letters.
    pub zero: f32,
    /// How large everything is painted.
    pub zoom: f32,
}

impl UnitContext {
    /// Where there is nothing around but the window, which has this size.
    pub fn new(em: f32, rem: f32, vw: f32, vh: f32) -> UnitContext {
        UnitContext { em, rem, vw, vh, cw: vw, ch: vh, zero: 0.5, zoom: 1.0 }
    }
}

impl Calc {
    fn is_number(&self) -> bool {
        match self {
            Calc::Num(_) => true,
            Calc::Sum(v) | Calc::Min(v) | Calc::Max(v) => v.iter().all(Calc::is_number),
            Calc::Mul(a, _) => a.is_number(),
            Calc::Round(_, v) => v.iter().all(Calc::is_number),
            _ => false,
        }
    }

    /// Only `em` and percentages: scales with the parent's font size.
    pub fn is_relative_to_font(&self) -> bool {
        matches!(self, Calc::Pct(_) | Calc::Unit(_, Unit::Em))
    }

    /// Value with percentages taken from `base`.
    pub fn eval(&self, base: f32) -> f32 {
        match self {
            Calc::Num(v) | Calc::Px(v) => *v,
            Calc::Pct(p) => p / 100.0 * base,
            Calc::Unit(..) => 0.0,
            Calc::Anchor(a) => a.or.as_ref().map_or(0.0, |c| c.eval(base)),
            Calc::Sum(v) => v.iter().map(|c| c.eval(base)).sum(),
            Calc::Mul(a, k) => a.eval(base) * k,
            Calc::Min(v) => v.iter().map(|c| c.eval(base)).fold(f32::INFINITY, f32::min),
            Calc::Max(v) => v.iter().map(|c| c.eval(base)).fold(f32::NEG_INFINITY, f32::max),
            Calc::Round(how, v) => {
                let (a, step) = (v[0].eval(base), v[1].eval(base).abs());
                if step == 0.0 {
                    return a;
                }
                let n = a / step;
                step * match how {
                    Rounding::Nearest => (n + 0.5).floor(),
                    Rounding::Up => n.ceil(),
                    Rounding::Down => n.floor(),
                    Rounding::ToZero => n.trunc(),
                }
            }
        }
    }

    pub fn absolute(&self, u: &UnitContext) -> Calc {
        let all = |v: &[Calc]| v.iter().map(|c| c.absolute(u)).collect();
        match self {
            Calc::Px(v) if u.zoom != 1.0 => Calc::Px(v * u.zoom),
            Calc::Unit(v, unit) => Calc::Px(
                v * match unit {
                    Unit::Em => u.em,
                    Unit::Rem => u.rem,
                    Unit::Ex => u.em * 0.5,
                    Unit::Ch => u.em * u.zero,
                    Unit::Lh => u.em * 1.2,
                    Unit::Vw => u.vw / 100.0 * u.zoom,
                    Unit::Vh => u.vh / 100.0 * u.zoom,
                    Unit::Vmin => u.vw.min(u.vh) / 100.0 * u.zoom,
                    Unit::Vmax => u.vw.max(u.vh) / 100.0 * u.zoom,
                    Unit::Cqw => u.cw / 100.0,
                    Unit::Cqh => u.ch / 100.0,
                    Unit::Cqmin => u.cw.min(u.ch) / 100.0,
                    Unit::Cqmax => u.cw.max(u.ch) / 100.0,
                },
            ),
            Calc::Sum(v) => Calc::Sum(Box::new(all(v))),
            Calc::Mul(a, k) => Calc::Mul(Box::new(a.absolute(u)), *k),
            Calc::Min(v) => Calc::Min(Box::new(all(v))),
            Calc::Max(v) => Calc::Max(Box::new(all(v))),
            Calc::Round(how, v) => Calc::Round(*how, Box::new(v.each_ref().map(|c| c.absolute(u)))),
            Calc::Anchor(a) => Calc::Anchor(Arc::new(super::anchor::Anchor {
                or: a.or.as_ref().map(|c| c.absolute(u)),
                ..super::anchor::Anchor::clone(a)
            })),
            other => other.clone(),
        }
    }

    pub fn has_anchors(&self) -> bool {
        match self {
            Calc::Anchor(_) => true,
            Calc::Sum(v) | Calc::Min(v) | Calc::Max(v) => v.iter().any(Calc::has_anchors),
            Calc::Mul(a, _) => a.has_anchors(),
            Calc::Round(_, v) => v.iter().any(Calc::has_anchors),
            _ => false,
        }
    }

    /// With something else instead of the anchors; nothing if one is unknown.
    pub fn with_anchors(&self, f: &dyn Fn(&super::anchor::Anchor) -> Option<Calc>) -> Option<Calc> {
        let all = |v: &[Calc]| v.iter().map(|c| c.with_anchors(f)).collect::<Option<Vec<_>>>();
        Some(match self {
            Calc::Anchor(a) => f(a)?,
            Calc::Sum(v) => Calc::Sum(Box::new(all(v)?)),
            Calc::Min(v) => Calc::Min(Box::new(all(v)?)),
            Calc::Max(v) => Calc::Max(Box::new(all(v)?)),
            Calc::Mul(a, k) => Calc::Mul(Box::new(a.with_anchors(f)?), *k),
            Calc::Round(how, v) => Calc::Round(*how, Box::new([v[0].with_anchors(f)?, v[1].with_anchors(f)?])),
            other => other.clone(),
        })
    }

    /// `(px, pct)` when the expression is linear in the percentage base.
    fn linear(&self) -> Option<(f32, f32)> {
        Some(match self {
            Calc::Num(v) | Calc::Px(v) => (*v, 0.0),
            Calc::Pct(p) => (0.0, *p),
            Calc::Unit(..) | Calc::Anchor(_) => return None,
            Calc::Sum(v) => {
                let mut acc = (0.0, 0.0);
                for c in &**v {
                    let (a, b) = c.linear()?;
                    acc = (acc.0 + a, acc.1 + b);
                }
                acc
            }
            Calc::Mul(a, k) => {
                let (p, q) = a.linear()?;
                (p * k, q * k)
            }
            Calc::Min(v) | Calc::Max(v) => {
                if v.iter().any(|c| c.linear().is_none_or(|l| l.1 != 0.0)) {
                    return None;
                }
                (self.eval(0.0), 0.0)
            }
            Calc::Round(_, v) => {
                if v.iter().any(|c| c.linear().is_none_or(|l| l.1 != 0.0)) {
                    return None;
                }
                (self.eval(0.0), 0.0)
            }
        })
    }

    pub fn compute(&self, u: &UnitContext) -> Lp {
        let c = self.absolute(u);
        match c.linear() {
            Some((px, pct)) if px.is_finite() && pct.is_finite() => Lp::Linear { px, pct },
            Some(_) => Lp::ZERO,
            None => Lp::Calc(Arc::new(c)),
        }
    }
}

/// Computed `<length-percentage>`.
#[derive(Clone, Debug, PartialEq)]
pub enum Lp {
    Linear { px: f32, pct: f32 },
    Calc(Arc<Calc>),
}

impl Lp {
    pub const ZERO: Lp = Lp::Linear { px: 0.0, pct: 0.0 };

    pub fn px(px: f32) -> Lp {
        Lp::Linear { px, pct: 0.0 }
    }
    pub fn resolve(&self, base: f32) -> f32 {
        match self {
            Lp::Linear { px, pct } => px + pct / 100.0 * base,
            Lp::Calc(c) => c.eval(base),
        }
    }
    pub fn has_percent(&self) -> bool {
        !matches!(self, Lp::Linear { pct: 0.0, .. })
    }
    /// `None` when a percentage has no definite base.
    pub fn resolve_opt(&self, base: Option<f32>) -> Option<f32> {
        match base {
            Some(b) => Some(self.resolve(b)),
            None if self.has_percent() => None,
            None => Some(self.resolve(0.0)),
        }
    }
}

fn unit(v: f32, u: &str) -> Option<Calc> {
    Some(match u {
        "px" => Calc::Px(v),
        "em" => Calc::Unit(v, Unit::Em),
        "rem" => Calc::Unit(v, Unit::Rem),
        "ex" => Calc::Unit(v, Unit::Ex),
        "ch" => Calc::Unit(v, Unit::Ch),
        "lh" | "rlh" => Calc::Unit(v, Unit::Lh),
        "vw" | "dvw" | "svw" | "lvw" | "vi" => Calc::Unit(v, Unit::Vw),
        "vh" | "dvh" | "svh" | "lvh" | "vb" => Calc::Unit(v, Unit::Vh),
        "vmin" => Calc::Unit(v, Unit::Vmin),
        "vmax" => Calc::Unit(v, Unit::Vmax),
        "cqw" | "cqi" => Calc::Unit(v, Unit::Cqw),
        "cqh" | "cqb" => Calc::Unit(v, Unit::Cqh),
        "cqmin" => Calc::Unit(v, Unit::Cqmin),
        "cqmax" => Calc::Unit(v, Unit::Cqmax),
        "pt" => Calc::Px(v * 4.0 / 3.0),
        "pc" => Calc::Px(v * 16.0),
        "in" => Calc::Px(v * 96.0),
        "cm" => Calc::Px(v * 96.0 / 2.54),
        "mm" => Calc::Px(v * 96.0 / 25.4),
        "q" => Calc::Px(v * 96.0 / 101.6),
        _ => return None,
    })
}

/// Length or percentage; a bare `0` counts as a length.
pub fn length(v: &Cv) -> Option<Calc> {
    match v {
        Cv::Number(0.0) => Some(Calc::Px(0.0)),
        Cv::Number(_) => None,
        _ => term(v).filter(|c| !c.is_number()),
    }
}

/// A plain number, possibly from `calc()`.
pub fn number(v: &Cv) -> Option<f32> {
    match v {
        Cv::Number(n) => Some(*n),
        Cv::Func(..) => term(v).filter(Calc::is_number).map(|c| c.eval(0.0)),
        _ => None,
    }
}

fn term(v: &Cv) -> Option<Calc> {
    match v {
        Cv::Number(n) => Some(Calc::Num(*n)),
        Cv::Percent(p) => Some(Calc::Pct(*p)),
        Cv::Dim(n, u) => unit(*n, u),
        Cv::Paren(inner) => sum(inner),
        Cv::Func(name, args) => {
            let list = || split_commas(args).map(sum).collect::<Option<Vec<_>>>().filter(|l| !l.is_empty());
            match name.as_str() {
                "calc" | "-webkit-calc" => sum(args),
                "min" => Some(Calc::Min(Box::new(list()?))),
                "max" => Some(Calc::Max(Box::new(list()?))),
                "clamp" => {
                    let l = list()?;
                    let [lo, val, hi] = <[Calc; 3]>::try_from(l).ok()?;
                    Some(Calc::Max(Box::new(vec![lo, Calc::Min(Box::new(vec![val, hi]))])))
                }
                "round" => {
                    let parts: Vec<&[Cv]> = split_commas(args).collect();
                    let how = match words(parts.first()?)[..] {
                        [Cv::Ident(k)] => Some(match k.as_str() {
                            "nearest" => Rounding::Nearest,
                            "up" => Rounding::Up,
                            "down" => Rounding::Down,
                            "to-zero" => Rounding::ToZero,
                            _ => return None,
                        }),
                        _ => None,
                    };
                    let rest = &parts[usize::from(how.is_some())..];
                    let step = rest.get(1).map_or(Some(Calc::Num(1.0)), |p| sum(p))?;
                    Some(Calc::Round(how.unwrap_or(Rounding::Nearest), Box::new([sum(rest.first()?)?, step])))
                }
                "anchor" | "anchor-size" => super::anchor::function(name, args, &sum),
                // Nothing covers a part of the window here.
                "env" => {
                    let first = args.first()?.ident()?;
                    let known = first.starts_with("safe-area-inset-") || first.starts_with("keyboard-inset-");
                    if known { Some(Calc::Px(0.0)) } else { sum(split_commas(args).nth(1)?) }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn sum(v: &[Cv]) -> Option<Calc> {
    let w = words(v);
    let mut terms = Vec::new();
    let mut i = 0;
    let mut sign = 1.0;
    loop {
        // One product.
        let mut acc = term(w.get(i)?)?;
        i += 1;
        while let Some(op) = w.get(i) {
            match op {
                Cv::Delim('*') => {
                    let r = term(w.get(i + 1)?)?;
                    acc = if r.is_number() {
                        Calc::Mul(Box::new(acc), r.eval(0.0))
                    } else if acc.is_number() {
                        Calc::Mul(Box::new(r), acc.eval(0.0))
                    } else {
                        return None;
                    };
                }
                Cv::Slash => {
                    let r = term(w.get(i + 1)?)?;
                    let d = r.eval(0.0);
                    if !r.is_number() || d == 0.0 {
                        return None;
                    }
                    acc = Calc::Mul(Box::new(acc), 1.0 / d);
                }
                _ => break,
            }
            i += 2;
        }
        terms.push(if sign < 0.0 { Calc::Mul(Box::new(acc), -1.0) } else { acc });
        match w.get(i) {
            None => break,
            Some(Cv::Delim('+')) => sign = 1.0,
            Some(Cv::Delim('-')) => sign = -1.0,
            _ => return None,
        }
        i += 1;
    }
    Some(if terms.len() == 1 { terms.remove(0) } else { Calc::Sum(Box::new(terms)) })
}
