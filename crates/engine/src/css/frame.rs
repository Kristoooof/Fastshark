//! `border-image`: a picture cut into nine parts that takes the place of the
//! border.

use super::background::{Image, image};
use super::syntax::{Cv, words};
use super::values::{Calc, Lp, UnitContext, length};

/// A number, or a length.
#[derive(Clone, Debug, PartialEq)]
pub enum Extent<T = Lp> {
    /// Of the width of the border.
    Times(f32),
    Length(T),
    /// As large as the part of the picture.
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Stretch,
    Repeat,
    Round,
    Space,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FramePart {
    Source(Image),
    /// Distances from the edges, in pixels or (if true) percent, and whether
    /// the middle is painted as well.
    Slice([(f32, bool); 4], bool),
    Width([Extent<Calc>; 4]),
    Outset([Extent<Calc>; 4]),
    Fills([Fill; 2]),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BorderImage {
    pub source: Image,
    pub slice: [(f32, bool); 4],
    pub middle: bool,
    pub width: [Extent; 4],
    pub outset: [Extent; 4],
    pub fills: [Fill; 2],
}

impl Default for BorderImage {
    fn default() -> BorderImage {
        BorderImage {
            source: Image::None,
            slice: [(100.0, true); 4],
            middle: false,
            width: [const { Extent::Times(1.0) }; 4],
            outset: [const { Extent::Times(0.0) }; 4],
            fills: [Fill::Stretch; 2],
        }
    }
}

impl BorderImage {
    pub fn apply(&mut self, part: &FramePart, u: &UnitContext) {
        let compute = |e: &[Extent<Calc>; 4]| {
            e.each_ref().map(|e| match e {
                Extent::Times(n) => Extent::Times(*n),
                Extent::Length(c) => Extent::Length(c.compute(u)),
                Extent::Auto => Extent::Auto,
            })
        };
        match part {
            FramePart::Source(i) => self.source = i.clone(),
            FramePart::Slice(s, middle) => (self.slice, self.middle) = (*s, *middle),
            FramePart::Width(w) => self.width = compute(w),
            FramePart::Outset(o) => self.outset = compute(o),
            FramePart::Fills(f) => self.fills = *f,
        }
    }
}

/// Values for all sides from one to four of them.
fn four<T: Clone>(v: Vec<T>) -> Option<[T; 4]> {
    let at = |i: usize| v.get(i).cloned();
    let top = at(0).filter(|_| v.len() <= 4)?;
    let right = at(1).unwrap_or_else(|| top.clone());
    let bottom = at(2).unwrap_or_else(|| top.clone());
    let left = at(3).unwrap_or_else(|| right.clone());
    Some([top, right, bottom, left])
}

fn slice(w: &[&Cv]) -> Option<FramePart> {
    let numbers = w.iter().filter(|c| !c.is("fill")).map(|c| match c {
        Cv::Number(n) if *n >= 0.0 => Some((*n, false)),
        Cv::Percent(p) if *p >= 0.0 => Some((*p, true)),
        _ => None,
    });
    Some(FramePart::Slice(four(numbers.collect::<Option<_>>()?)?, w.iter().any(|c| c.is("fill"))))
}

fn extents(w: &[&Cv], auto: bool) -> Option<[Extent<Calc>; 4]> {
    let one = |c: &&Cv| match c {
        Cv::Number(n) if *n >= 0.0 => Some(Extent::Times(*n)),
        c if c.is("auto") => auto.then_some(Extent::Auto),
        c => length(c).map(Extent::Length),
    };
    four(w.iter().map(one).collect::<Option<_>>()?)
}

fn fill(c: &Cv) -> Option<Fill> {
    Some(match c.ident()? {
        "stretch" => Fill::Stretch,
        "repeat" => Fill::Repeat,
        "round" => Fill::Round,
        "space" => Fill::Space,
        _ => return None,
    })
}

/// `border-image-source` and its siblings, without `border-image-`.
pub fn longhand(name: &str, v: &[Cv]) -> Option<FramePart> {
    let w = words(v);
    Some(match name {
        "source" => FramePart::Source(image(w.first()?)?),
        "slice" => slice(&w)?,
        "width" => FramePart::Width(extents(&w, true)?),
        "outset" => FramePart::Outset(extents(&w, false)?),
        "repeat" => {
            let x = fill(w.first()?)?;
            FramePart::Fills([x, w.get(1).map_or(Some(x), |c| fill(c))?])
        }
        _ => return None,
    })
}

pub fn shorthand(v: &[Cv]) -> Option<Vec<FramePart>> {
    let new = BorderImage::default();
    let mut source = Image::None;
    let (mut fills, mut parts) = (Vec::new(), vec![Vec::new()]);
    let mut last_fills = false;
    for c in words(v) {
        let is_fill = fill(c);
        if let Some(i) = image(c) {
            source = i;
        } else if let Some(f) = is_fill {
            fills.push(f);
        } else if *c == Cv::Slash {
            // The numbers belong together.
            if last_fills {
                return None;
            }
            parts.push(Vec::new());
        } else {
            parts.last_mut()?.push(c);
        }
        last_fills = is_fill.is_some();
    }
    if parts.len() > 3 {
        return None;
    }
    let part = |i: usize| parts.get(i).filter(|p| !p.is_empty());
    let usual = |n: f32| std::array::from_fn(|_| Extent::Times(n));
    Some(vec![
        FramePart::Source(source),
        part(0).map_or(Some(FramePart::Slice(new.slice, false)), |p| slice(p))?,
        FramePart::Width(part(1).map_or(Some(usual(1.0)), |p| extents(p, true))?),
        FramePart::Outset(part(2).map_or(Some(usual(0.0)), |p| extents(p, false))?),
        FramePart::Fills(match fills[..] {
            [] => new.fills,
            [x] => [x, x],
            [x, y] => [x, y],
            _ => return None,
        }),
    ])
}
