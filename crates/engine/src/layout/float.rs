//! Floats: boxes pushed to one side with the rest flowing around them.

use super::boxes::BoxNode;
use super::{Ctx, Edges, Margin};
use crate::css::property::{Clear, Float};

/// A placed float, in the coordinates of its block formatting context.
#[derive(Clone, Copy)]
pub(super) struct Placed {
    left: bool,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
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
    pub fn place(&mut self, left: bool, y: f32, w: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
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
        self.0.push(Placed { left, x0: x, x1: x + w, y0: y, y1: y + h });
        (x, y)
    }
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
