//! Grid properties: track lists, named areas and line placement.

use super::syntax::{Cv, words};
use super::values::{Calc, Lp, UnitContext, length, number};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Breadth<T = Lp> {
    Len(T),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
    FitContent(T),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track<T = Lp> {
    pub min: Breadth<T>,
    pub max: Breadth<T>,
}

impl<T> Track<T> {
    pub const AUTO: Track<T> = Track { min: Breadth::Auto, max: Breadth::Auto };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Count {
    Times(usize),
    /// `auto-fill`; `true` for `auto-fit`, which drops empty tracks.
    Fill(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item<T = Lp> {
    Track(Track<T>),
    Names(Vec<Arc<str>>),
    Repeat(Count, Vec<Item<T>>),
    /// The tracks of the grid around.
    Sub,
}

pub type Tracks<T = Lp> = Vec<Item<T>>;

/// One side of `grid-column`/`grid-row`.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Line {
    #[default]
    Auto,
    Number(i32),
    Span(usize),
    Name(Arc<str>),
}

pub type Areas = Vec<Vec<Option<Arc<str>>>>;

fn breadth(v: &Cv) -> Option<Breadth<Calc>> {
    Some(match v {
        Cv::Dim(n, u) if u == "fr" => Breadth::Fr(n.max(0.0)),
        Cv::Ident(k) => match k.as_str() {
            "auto" => Breadth::Auto,
            "min-content" => Breadth::MinContent,
            "max-content" => Breadth::MaxContent,
            _ => return None,
        },
        _ => Breadth::Len(length(v)?),
    })
}

fn track(v: &Cv) -> Option<Track<Calc>> {
    if let Cv::Func(n, args) = v {
        let mut parts = args.split(|c| *c == Cv::Comma).map(words);
        match n.as_str() {
            "minmax" => {
                let (a, b) = (parts.next()?, parts.next()?);
                let min = match breadth(a.first()?)? {
                    Breadth::Fr(_) => Breadth::Auto,
                    b => b,
                };
                return Some(Track { min, max: breadth(b.first()?)? });
            }
            "fit-content" => {
                let limit = length(parts.next()?.first()?)?;
                return Some(Track { min: Breadth::Auto, max: Breadth::FitContent(limit) });
            }
            _ => {}
        }
    }
    let b = breadth(v)?;
    // `1fr` is `minmax(auto, 1fr)`.
    let min = if matches!(b, Breadth::Fr(_)) { Breadth::Auto } else { b.clone() };
    Some(Track { min, max: b })
}

pub fn tracks(w: &[&Cv]) -> Option<Tracks<Calc>> {
    let mut out = Vec::new();
    for c in w {
        match c {
            Cv::Ident(k) if k == "none" => {}
            Cv::Ident(k) if k == "subgrid" => out.push(Item::Sub),
            Cv::Bracket(names) => {
                out.push(Item::Names(words(names).iter().filter_map(|c| c.ident()).map(Into::into).collect()));
            }
            Cv::Func(n, args) if n == "repeat" => {
                let comma = args.iter().position(|c| *c == Cv::Comma)?;
                let count = match words(&args[..comma]).first()? {
                    c if c.is("auto-fill") => Count::Fill(false),
                    c if c.is("auto-fit") => Count::Fill(true),
                    c => Count::Times(number(c)?.clamp(1.0, 1000.0) as usize),
                };
                out.push(Item::Repeat(count, tracks(&words(&args[comma + 1..]))?));
            }
            _ => out.push(Item::Track(track(c)?)),
        }
    }
    Some(out)
}

pub fn areas(w: &[&Cv]) -> Areas {
    let row = |s: &String| {
        s.split_ascii_whitespace().map(|n| if n.starts_with('.') { None } else { Some(n.into()) }).collect()
    };
    w.iter().filter_map(|c| if let Cv::Str(s) = c { Some(row(s)) } else { None }).collect()
}

/// `2`, `span 3`, `-1`, `sidebar`…
pub fn line(w: &[&Cv]) -> Option<Line> {
    let span = w.iter().any(|c| c.is("span"));
    let n = w.iter().find_map(|c| number(c));
    let name = w.iter().find_map(|c| c.ident().filter(|k| *k != "span"));
    Some(match (span, n, name) {
        (true, n, _) => Line::Span(n.unwrap_or(1.0).clamp(1.0, 1000.0) as usize),
        (_, Some(n), _) if n != 0.0 => Line::Number(n.clamp(-1000.0, 1000.0) as i32),
        (_, None, Some("auto")) => Line::Auto,
        (_, None, Some(n)) => Line::Name(n.into()),
        _ => return None,
    })
}

/// `grid-column: a / b`. A single name covers the whole area of that name.
pub fn lines(w: &[&Cv]) -> Option<Vec<Line>> {
    w.split(|c| **c == Cv::Slash).map(line).collect()
}

pub fn opposite(l: &Line) -> Line {
    if let Line::Name(_) = l { l.clone() } else { Line::Auto }
}

fn compute_breadth(b: &Breadth<Calc>, u: &UnitContext) -> Breadth {
    match b {
        Breadth::Len(c) => Breadth::Len(c.compute(u)),
        Breadth::FitContent(c) => Breadth::FitContent(c.compute(u)),
        Breadth::Fr(f) => Breadth::Fr(*f),
        Breadth::Auto => Breadth::Auto,
        Breadth::MinContent => Breadth::MinContent,
        Breadth::MaxContent => Breadth::MaxContent,
    }
}

pub fn compute(t: &[Item<Calc>], u: &UnitContext) -> Tracks {
    t.iter()
        .map(|i| match i {
            Item::Track(t) => Item::Track(Track { min: compute_breadth(&t.min, u), max: compute_breadth(&t.max, u) }),
            Item::Names(n) => Item::Names(n.clone()),
            Item::Repeat(c, t) => Item::Repeat(*c, compute(t, u)),
            Item::Sub => Item::Sub,
        })
        .collect()
}
