//! Block formatting: vertical stacking with collapsing margins.

use super::boxes::BoxNode;
use super::{Child, Ctx, Edges, Inner, Margin, Pending, Space, relative_offset};
use crate::css::property::TextAlign;

impl<'a> Ctx<'a> {
    /// `collapse_top`/`collapse_bottom`: the outer margins of the first and
    /// last child merge with the parent's.
    pub(super) fn block_children(
        &self,
        parent: &'a BoxNode,
        children: &'a [BoxNode],
        width: f32,
        height: Option<f32>,
        collapse_top: bool,
        collapse_bottom: bool,
    ) -> Inner<'a> {
        let mut r = Inner { through: true, ..Default::default() };
        let mut y = 0.0;
        let mut gap = Margin::default();
        let mut at_top = true;
        for c in children {
            if c.style.is_out_of_flow() {
                let y = if at_top && collapse_top { y } else { y + gap.value() };
                r.pending.push(Pending { b: c, x: 0.0, y });
                continue;
            }
            let out = self.layout(c, Space::new(width, height));
            gap = gap.join(out.top);
            let place = if at_top && collapse_top { y } else { y + gap.value() };
            let e = Edges::new(&c.style, width);
            let free = width - out.frag.w - e.margin_h();
            let auto = |i: usize| c.style.margin[i].is_auto();
            let mut x = e.margin[3];
            if free > 0.0 {
                x += match (auto(3), auto(1)) {
                    (true, true) => free / 2.0,
                    (true, false) => free,
                    (false, false) if parent.style.text_align == TextAlign::BlockCenter && !c.anonymous => free / 2.0,
                    _ => 0.0,
                };
            }
            let (dx, dy) = relative_offset(&c.style, width, height);
            r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x + dx, y: p.y + place + dy, ..*p }));
            r.children.push(Child { x: x + dx, y: place + dy, frag: out.frag.clone() });
            if out.through {
                gap = gap.join(out.bottom);
                continue;
            }
            if at_top && collapse_top {
                r.top = gap;
            }
            r.first_baseline = r.first_baseline.or(out.first_baseline.map(|b| b + place));
            r.last_baseline = out.last_baseline.map(|b| b + place).or(r.last_baseline);
            r.through = false;
            at_top = false;
            y = place + out.frag.h;
            gap = out.bottom;
        }
        if at_top && collapse_top {
            // Nothing solid inside: all margins act as one.
            r.top = gap;
        } else if collapse_bottom {
            r.bottom = gap;
        } else {
            y += gap.value();
        }
        r.height = y.max(0.0);
        r
    }
}
