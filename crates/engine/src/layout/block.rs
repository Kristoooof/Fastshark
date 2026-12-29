//! Block formatting: vertical stacking with collapsing margins.

use super::boxes::{BoxKind, BoxNode};
use super::{Child, Ctx, Edges, Inner, Margin, Pending, Space, relative_offset};
use crate::css::property::{Align, Float, TextAlign};
use std::sync::Arc;

impl<'a> Ctx<'a> {
    /// `collapse_top`/`collapse_bottom`: the outer margins of the first and
    /// last child merge with the parent's.
    pub(super) fn block_children(
        &self,
        parent: &'a BoxNode,
        children: &'a [Arc<BoxNode>],
        width: f32,
        height: Option<f32>,
        (collapse_top, collapse_bottom): (bool, bool),
        (ox, oy): (f32, f32),
    ) -> Inner<'a> {
        let mut r = Inner { through: true, ..Default::default() };
        let mut y = 0.0;
        let mut gap = Margin::default();
        let mut at_top = true;
        for c in children {
            if c.style.is_out_of_flow() {
                let y = if at_top && collapse_top { y } else { y + gap.value() };
                let x = if parent.style.rtl { self.static_right(c, width, height) } else { 0.0 };
                r.pending.push(Pending { b: c, x, y, fade: 1.0, over: None });
                continue;
            }
            let e = Edges::new(&c.style, width);
            if c.style.float != Float::None {
                let y = if at_top && collapse_top { y } else { y + gap.value() };
                let y = y.max(self.floats.borrow().bottom(c.style.clear) - oy);
                let out = self.layout(c, Space { shrink: true, ..Space::new(width, height) });
                let (fx, fy) = self.floats.borrow_mut().place(
                    c.style.float == Float::Left,
                    oy + y,
                    (out.frag.w + e.margin_h(), out.frag.h + e.margin_v()),
                    ox,
                    ox + width,
                    super::float::outside(self.images, c, out.frag.w, out.frag.h, &e),
                );
                let (dx, dy) = relative_offset(&c.style, width, height);
                let (x, y) = (fx - ox + e.margin[3] + dx, fy - oy + e.margin[0] + dy);
                r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x, y: p.y + y, ..*p }));
                r.children.push(Child { x, y, frag: out.frag });
                r.through = false;
                continue;
            }
            let mut space = Space::new(width, height);
            // Where the box will start, as far as that is known beforehand.
            let lead = gap.join(self.leading_margin(c, width));
            let mut start = if at_top && collapse_top { y } else { y + lead.value() };
            let cleared = self.floats.borrow().bottom(c.style.clear) - oy;
            let is_cleared = cleared > start;
            start = start.max(cleared);
            let (mut beside, mut pushed) = (None, false);
            if c.is_formatting_root() && !self.floats.borrow().is_empty() {
                // Such boxes do not flow around floats, they sit next to them.
                let need = self.specified_width(c, width, &e).unwrap_or_else(|| self.intrinsic(c).0 - e.margin_h());
                let floats = self.floats.borrow();
                let (l, w) = loop {
                    let (l, r) = floats.band(oy + start, 1.0, ox, ox + width);
                    // The margins may lie below the floats, but not the box.
                    let from = (l - ox).max(e.margin[3]);
                    let room = (r - ox).min(width - e.margin[1]) - from;
                    if room + 0.01 >= need || r - l + 0.01 >= width {
                        break (from - e.margin[3], room + e.margin_h());
                    }
                    match floats.next_edge(oy + start) {
                        Some(n) => (start, pushed) = (n - oy, true),
                        None => break (l - ox, r - l),
                    }
                };
                drop(floats);
                if w + 0.01 < width {
                    beside = Some((l, w));
                    let table = matches!(c.kind, BoxKind::Table(_));
                    if c.style.width.is_auto() && !table && !c.center_content {
                        space.forced_w = Some(self.clamp_width(c, w - e.margin_h(), width, &e));
                    }
                }
            }
            // Boxes that go to one of the sides are only as wide as they need.
            let side = match c.style.justify_self {
                Align::Auto if !c.anonymous => parent.style.justify_items,
                a => a,
            };
            let side = match side {
                Align::Auto | Align::Normal | Align::Stretch => None,
                a => Some(a),
            };
            space.shrink |= side.is_some();
            space.origin = (ox + e.margin[3], oy + start);
            let out = self.layout(c, space);
            gap = gap.join(out.top);
            let mut place = if at_top && collapse_top { y } else { y + gap.value() };
            if is_cleared || pushed || beside.is_some() {
                place = place.max(start);
            }
            // Notes above the first line keep away from the last one before.
            if let (Some(last), Some(first)) = (r.last_baseline, out.first_baseline)
                && out.notes.0 > 0.0
            {
                place = place.max(last + r.notes.1 + out.notes.0 - first);
            }
            let (shift, room) = beside.unwrap_or((0.0, width));
            let free = room - out.frag.w - e.margin_h();
            let auto = |i: usize| c.style.margin[i].is_auto();
            let mut x = shift + e.margin[3];
            // Where text starts on the right, so do boxes that are too narrow or wide.
            let rtl = parent.style.rtl;
            if free > 0.0 || rtl {
                x += match (auto(3), auto(1)) {
                    (true, true) if free < 0.0 => free,
                    (true, true) => free / 2.0,
                    (true, false) => free,
                    (false, false) if side == Some(Align::Center) => free / 2.0,
                    (false, false) if side.is_some() && (side == Some(Align::End)) != rtl => free,
                    (false, false) if side.is_some() => 0.0,
                    (false, false) if parent.style.text_align == TextAlign::BlockCenter && !c.anonymous => free / 2.0,
                    (false, false) if rtl => free,
                    (false, true) if rtl && free < 0.0 => free,
                    _ => 0.0,
                };
            }
            let (dx, dy) = relative_offset(&c.style, width, height);
            r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x + dx, y: p.y + place + dy, ..*p }));
            r.children.push(Child { x: x + dx, y: place + dy, frag: out.frag.clone() });
            if out.through {
                if is_cleared {
                    // An empty box below the floats: the clearfix idiom.
                    (y, gap, at_top, r.through) = (place, out.bottom, false, false);
                    continue;
                }
                gap = gap.join(out.bottom);
                continue;
            }
            if at_top && collapse_top {
                r.top = gap;
            }
            if r.first_baseline.is_none() {
                r.notes.0 = out.notes.0;
            }
            if out.last_baseline.is_some() {
                r.notes.1 = out.notes.1;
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

    /// Where an absolutely positioned box without `left` and `right` starts
    /// when its place is at the right edge.
    fn static_right(&self, b: &'a BoxNode, width: f32, height: Option<f32>) -> f32 {
        let s = &b.style;
        if s.inset[1].resolve(Some(width)).is_some() || s.inset[3].resolve(Some(width)).is_some() {
            return 0.0; // not needed
        }
        width - self.outer_width(b, width, height)
    }

    fn outer_width(&self, b: &'a BoxNode, width: f32, height: Option<f32>) -> f32 {
        let e = Edges::new(&b.style, width);
        let w = match b.kind {
            BoxKind::Image { .. } => self.layout(b, Space { shrink: true, ..Space::new(width, height) }).frag.w,
            _ => self.specified_width(b, width, &e).unwrap_or_else(|| self.fit_content(b, width, &e)),
        };
        w + e.margin_h()
    }
}
