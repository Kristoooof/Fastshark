//! Floats: boxes pushed to one side with the rest flowing around them.

use super::boxes::BoxNode;
use super::changes::Pictures;
use super::{Ctx, Edges, Margin};
use crate::css::property::{Clear, Float};
use crate::css::shape::{Line, Rows};
use crate::css::words::Word;
use std::rc::Rc;
use std::sync::Arc;

/// A placed float, in the coordinates of its block formatting context.
#[derive(Clone)]
pub(super) struct Placed {
    left: bool,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    /// What text flows around, with its place and the room to keep.
    shape: Option<Rc<Outside>>,
}

pub(super) enum Around {
    Line(Line),
    Picture(Arc<Rows>),
}

impl Around {
    fn extent(&self, y0: f32, y1: f32) -> Option<(f32, f32)> {
        match self {
            Around::Line(l) => l.extent(y0, y1),
            Around::Picture(r) => r.extent(y0, y1),
        }
    }
}

/// The line around a float, relative to its margin box.
pub(super) struct Outside {
    pub line: Around,
    pub at: (f32, f32),
    pub margin: f32,
}

/// The floats of the innermost formatting context.
#[derive(Default)]
pub(super) struct Floats(Vec<Placed>);

impl Floats {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Free horizontal range between `x0` and `x1` for a strip at `y`.
    pub fn band(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut l, mut r) = (x0, x1);
        for f in self.0.iter().filter(|f| f.y0 < y + h.max(0.01) && f.y1 > y + 0.001) {
            if f.left { l = l.max(f.x1) } else { r = r.min(f.x0) }
        }
        (l, r)
    }

    /// The same for text, which goes nearer to round things.
    pub fn text_band(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut l, mut r) = (x0, x1);
        for f in self.0.iter().filter(|f| f.y0 < y + h.max(0.01) && f.y1 > y + 0.001) {
            let (from, to) = match &f.shape {
                None => (f.x0, f.x1),
                Some(s) => {
                    let (x, top) = (f.x0 + s.at.0, y - f.y0 - s.at.1);
                    match s.line.extent(top - s.margin, top + h + s.margin) {
                        Some((a, b)) => ((x + a - s.margin).max(f.x0), (x + b + s.margin).min(f.x1)),
                        None => continue,
                    }
                }
            };
            if f.left { l = l.max(to) } else { r = r.min(from) }
        }
        (l, r)
    }

    /// Next height below `y` where a float ends.
    pub fn next_edge(&self, y: f32) -> Option<f32> {
        self.0.iter().map(|f| f.y1).filter(|b| *b > y + 0.001).min_by(f32::total_cmp)
    }

    pub fn bottom(&self, clear: Clear) -> f32 {
        let hit = |f: &&Placed| match clear {
            Clear::None => false,
            Clear::Left => f.left,
            Clear::Right => !f.left,
            Clear::Both => true,
        };
        self.0.iter().filter(hit).map(|f| f.y1).fold(f32::NEG_INFINITY, f32::max)
    }

    /// Finds room for a margin box of `w` × `h` at or below `y`.
    pub fn place(
        &mut self,
        left: bool,
        y: f32,
        (w, h): (f32, f32),
        x0: f32,
        x1: f32,
        shape: Option<Rc<Outside>>,
    ) -> (f32, f32) {
        // A float never rises above an earlier one.
        let mut y = self.0.iter().map(|f| f.y0).fold(y, f32::max);
        let (l, r) = loop {
            let (l, r) = self.band(y, h, x0, x1);
            if r - l + 0.01 >= w || l <= x0 && r >= x1 {
                break (l, r);
            }
            match self.next_edge(y) {
                Some(n) => y = n,
                None => break (l, r),
            }
        };
        let x = if left { l } else { r - w };
        self.0.push(Placed { left, x0: x, x1: x + w, y0: y, y1: y + h, shape });
        (x, y)
    }
}

/// The shape of a float of this size, without its margins.
pub(super) fn outside(images: &Pictures, b: &BoxNode, w: f32, h: f32, e: &Edges) -> Option<Rc<Outside>> {
    let s = &b.style;
    let clip = s.shape.as_ref()?;
    let (from, (w, h)) = match clip.around {
        // Without a word about it, the margins count.
        None | Some(crate::css::shape::Around::Margin) => {
            ((-e.margin[3], -e.margin[0]), (w + e.margin_h(), h + e.margin_v()))
        }
        a => super::area_of(a, s, w, h),
    };
    let line = match s.words.own_text(Word::ShapeImage) {
        Some(u) => {
            let threshold = s.words.get(Word::ShapeThreshold).parse().unwrap_or(0.0);
            Around::Picture(images.get(u)?.rows(w, h, threshold)?)
        }
        None => Around::Line(Line::new(&clip.shape.outline(w, h)?)),
    };
    let at = (from.0 + e.margin[3], from.1 + e.margin[0]);
    Some(Rc::new(Outside { line, at, margin: s.words.px(Word::ShapeMargin) }))
}

impl<'a> Ctx<'a> {
    /// The margin a box and its first children present to the outside, needed
    /// to know where the box starts before it is laid out.
    pub(super) fn leading_margin(&self, b: &'a BoxNode, width: f32) -> Margin {
        let e = Edges::new(&b.style, width);
        let own = Margin::new(e.margin[0]);
        if b.is_formatting_root() || e.top() != 0.0 {
            return own;
        }
        let super::BoxKind::Block(children) = &b.kind else { return own };
        let first = children.iter().find(|c| !c.style.is_out_of_flow() && c.style.float == Float::None);
        first.map_or(own, |c| own.join(self.leading_margin(c, width)))
    }
}
