//! Text in several columns. Everything is laid out in one long column first,
//! which is then cut between its lines.

use super::boxes::{BoxKind, BoxNode};
use super::{Child, Ctx, Fragment, FragmentKind, Inner, Pending};
use crate::css::property::{Display, LineHeight};
use crate::style::ComputedStyle;
use std::sync::Arc;

/// Something that belongs into one column: its top, its bottom, and whether a
/// new column has to begin with it.
type Piece = (f32, f32, bool);

/// Two places closer than this are the same.
const NEAR: f32 = 0.05;

/// What lies side by side stays together. Lines may overlap a bit.
fn merged(mut all: Vec<Piece>) -> Vec<Piece> {
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Piece> = Vec::with_capacity(all.len());
    for p in all {
        match out.last_mut().filter(|l| p.0 < l.1 - 0.35 * (p.1 - p.0).min(l.1 - l.0) - NEAR) {
            Some(l) => l.1 = l.1.max(p.1),
            None => out.push(p),
        }
    }
    out
}

/// No column begins or ends with a single line of a paragraph.
fn paragraph(lines: Vec<Piece>) -> Vec<Piece> {
    let n = lines.len();
    if n < 4 {
        let end = lines.iter().map(|l| l.1).fold(f32::MIN, f32::max);
        return lines.first().map(|l| (l.0, end, l.2)).into_iter().collect();
    }
    let pair = |i: usize| (lines[i].0, lines[i + 1].1, lines[i].2);
    [pair(0)].into_iter().chain(lines[2..n - 2].iter().copied()).chain([pair(n - 2)]).collect()
}

/// The lines, pictures and so on in a box, and where boxes begin.
fn pieces(f: &Fragment, y: f32, out: &mut Vec<Piece>, tops: &mut Vec<f32>) {
    if f.children.iter().any(|c| matches!(c.frag.kind, FragmentKind::Text { .. })) {
        let mut lines = Vec::new();
        parts_of(f, y, &mut lines, tops);
        out.extend(paragraph(merged(lines)));
    } else {
        parts_of(f, y, out, tops);
    }
}

fn parts_of(f: &Fragment, y: f32, out: &mut Vec<Piece>, tops: &mut Vec<f32>) {
    for c in &f.children {
        let (top, g) = (y + c.y, &c.frag);
        if g.h <= 0.0 && g.children.is_empty() {
            continue;
        }
        let new = g.is_box() && g.style.starts_column;
        let s = &g.style;
        let whole = match g.kind {
            FragmentKind::Text { .. } => {
                let high = match s.line_height {
                    LineHeight::Normal => g.h,
                    LineHeight::Factor(f) => f * s.font_size,
                    LineHeight::Px(p) => p,
                };
                let top = top + (g.h - high) / 2.0;
                out.push((top, top + high, false));
                tops.push(top);
                continue;
            }
            FragmentKind::Image(..) => true,
            _ => g.children.is_empty() || g.is_box() && (s.unbroken || s.is_scroll_box() || s.transform.is_some()),
        };
        tops.push(top);
        if whole || matches!(s.display, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid) && g.is_box()
        {
            out.push((top, top + g.h, new));
            continue;
        }
        let before = out.len();
        pieces(g, top, out, tops);
        if let Some(p) = out.get_mut(before) {
            p.2 |= new;
        }
        if let Some(p) = out.last_mut().filter(|_| g.is_box()) {
            // The padding at its end as well.
            p.1 = p.1.max(top + g.h);
        }
    }
}

/// Where the columns begin and end, if none is higher than `high`.
fn cuts(all: &[Piece], tops: &[f32], high: f32, total: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let (mut start, mut end) = (0.0, 0.0);
    for (i, p) in all.iter().enumerate() {
        if i > 0 && (p.2 || p.1 - start > high + NEAR) {
            // The margin at the top of a column goes away.
            let first = tops.partition_point(|t| *t < end - NEAR);
            let next = tops.get(first).copied().unwrap_or(p.0).min(p.0);
            out.push((start, next));
            start = next;
        }
        end = p.1;
    }
    out.push((start, total.max(end)));
    out
}

/// How high a column really is.
fn height(all: &[Piece], (from, to): (f32, f32), is_last: bool) -> f32 {
    if is_last {
        return to - from;
    }
    all.iter().filter(|p| p.0 >= from - NEAR && p.0 < to - NEAR).map(|p| p.1 - from).fold(0.0, f32::max)
}

/// The part of a box between two heights, which are seen from its own top. The
/// column ends at `bottom`; what goes on in the next one reaches down to that.
fn part(f: &Arc<Fragment>, from: f32, to: f32, bottom: f32) -> Option<Arc<Fragment>> {
    let begins = from <= NEAR;
    let ends = to >= f.h - NEAR;
    let is_text = matches!(f.kind, FragmentKind::Text { .. });
    if begins && ends {
        return Some(f.clone());
    }
    if is_text || f.children.is_empty() {
        let middle = if is_text { f.h / 2.0 } else { NEAR };
        return (middle >= from && middle < to).then(|| f.clone());
    }
    let mut s = ComputedStyle::clone(&f.style);
    let round = |s: &mut ComputedStyle, i: usize| s.radius[i] = crate::css::values::Lp::ZERO;
    if !begins {
        s.border_width[0] = 0.0;
        [0, 1].into_iter().for_each(|i| round(&mut s, i));
    }
    if !ends {
        s.border_width[2] = 0.0;
        [2, 3].into_iter().for_each(|i| round(&mut s, i));
    }
    let above = from.max(0.0);
    let mut kids = Vec::new();
    for c in &f.children {
        // What ends right here, or begins right there, does not belong to it.
        if c.y + c.frag.h.max(c.frag.content.1) <= from + NEAR && c.frag.h > 0.0 || c.y >= to - NEAR {
            continue;
        }
        if let Some(frag) = part(&c.frag, from - c.y, to - c.y, bottom - c.y) {
            let is_cut = !Arc::ptr_eq(&frag, &c.frag);
            kids.push(Child { x: c.x, y: if is_cut { (c.y - above).max(0.0) } else { c.y - above }, frag });
        }
    }
    let h = (if ends { f.h } else { bottom } - above).max(0.0);
    let mut out = Fragment::new(f.node, &Arc::new(s), f.w, h, f.kind.clone(), kids);
    (out.fade, out.over) = (f.fade, f.over);
    Some(Arc::new(out))
}

impl<'a> Ctx<'a> {
    /// Number, width and distance of the columns in a box.
    fn column_sizes(s: &ComputedStyle, width: f32) -> (usize, f32, f32) {
        let gap = if s.has_gap { s.column_gap.resolve(width).max(0.0) } else { s.font_size };
        let c = s.columns.as_deref().cloned().unwrap_or_default();
        let fit = c.width.map(|w| (((width + gap) / (w + gap).max(1.0)) as usize).max(1));
        let n = match (fit, c.count) {
            (Some(f), Some(n)) => f.min(n.into()),
            (Some(f), None) => f,
            (None, n) => n.map_or(1, usize::from),
        };
        let n = n.clamp(1, 200);
        (n, ((width - gap * (n - 1) as f32) / n as f32).max(0.0), gap)
    }

    pub(super) fn in_columns(&self, b: &'a BoxNode, width: f32, height: Option<f32>) -> Inner<'a> {
        let (n, w, gap) = Ctx::column_sizes(&b.style, width);
        let mut out = Inner::default();
        let BoxKind::Block(children) = &b.kind else {
            let BoxKind::Inline(items) = &b.kind else { return out };
            let inner = self.inline(b, items, w, None, (0.0, 0.0));
            self.put_in_columns(b, inner, (n, w, gap), height, &mut out);
            return out;
        };
        // What goes over all columns separates them.
        for run in children.chunk_by(|a, b| !a.style.spans_columns && !b.style.spans_columns) {
            let spans = run[0].style.spans_columns;
            let outer = self.floats.take();
            let inner = self.block_children(b, run, if spans { width } else { w }, None, (false, false), (0.0, 0.0));
            let floats = self.floats.replace(outer).bottom(crate::css::property::Clear::Both);
            let inner = Inner { height: inner.height.max(floats), ..inner };
            let sizes = if spans { (1, width, gap) } else { (n, w, gap) };
            let left = height.map(|h| (h - out.height).max(1.0)).filter(|_| !spans);
            self.put_in_columns(b, inner, sizes, left, &mut out);
        }
        out
    }

    fn put_in_columns(
        &self,
        b: &'a BoxNode,
        inner: Inner<'a>,
        (n, w, gap): (usize, f32, f32),
        limit: Option<f32>,
        out: &mut Inner<'a>,
    ) {
        let below = out.height;
        let whole =
            Fragment::new(b.node, ComputedStyle::initial(), w, inner.height, FragmentKind::Anonymous, inner.children);
        let (mut all, mut tops) = (Vec::new(), Vec::new());
        if n > 1 {
            pieces(&whole, 0.0, &mut all, &mut tops);
        }
        tops.sort_unstable_by(f32::total_cmp);
        let merged = merged(all);
        let total = inner.height;
        let highest = merged.iter().map(|p| p.1 - p.0).fold(0.0, f32::max);
        let fills = b.style.columns.as_ref().is_some_and(|c| c.fills);
        let parts = match limit {
            Some(h) if fills => cuts(&merged, &tops, h, total),
            _ => {
                // The lowest height at which everything has room.
                let (mut low, mut high) = ((total / n as f32).max(highest) - 1.0, total.max(highest));
                while high - low > 0.5 {
                    let middle = (low + high) / 2.0;
                    if cuts(&merged, &tops, middle, total).len() <= n { high = middle } else { low = middle }
                }
                let high = limit.map_or(high, |l| high.min(l.max(highest)));
                cuts(&merged, &tops, high, total)
            }
        };
        let last = parts.len() - 1;
        let heights = parts.iter().enumerate().map(|(i, p)| height(&merged, *p, i == last));
        let high = heights.fold(0.0, f32::max);
        let high = limit.filter(|_| fills).unwrap_or(high);
        let left = |i: usize| i as f32 * (w + gap);
        let whole = Arc::new(whole);
        for (i, (from, to)) in parts.iter().enumerate() {
            let one = if last == 0 { Some(whole.clone()) } else { part(&whole, *from, *to, from + high) };
            let Some(one) = one else { continue };
            out.children.extend(one.children.iter().map(|c| Child {
                x: c.x + left(i),
                y: c.y + below,
                frag: c.frag.clone(),
            }));
        }
        for p in inner.pending {
            let i = parts.iter().rposition(|c| p.y >= c.0 - NEAR).unwrap_or(0);
            out.pending.push(Pending { x: p.x + left(i), y: p.y - parts[i].0 + below, ..p });
        }
        if let Some(c) = b.style.columns.as_deref().filter(|c| c.rule.0 > 0.0) {
            let mut s = ComputedStyle::initial().child();
            (s.border_width[3], s.border_style[3]) = (c.rule.0, c.rule.1);
            s.border_color[3] = Some(c.rule.2.unwrap_or(b.style.color));
            let s = Arc::new(s);
            for i in 1..parts.len() {
                let bar = Fragment::new(b.node, &s, c.rule.0, high, FragmentKind::Box, Vec::new());
                let x = left(i) - (gap + c.rule.0) / 2.0;
                out.children.push(Child { x, y: below, frag: Arc::new(bar) });
            }
        }
        out.first_baseline = out.first_baseline.or(inner.first_baseline.map(|v| v + below));
        out.last_baseline = inner.last_baseline.map(|v| v + below);
        out.height += high;
    }

    /// The least and the greatest width that several columns make sense with.
    pub(super) fn columns_intrinsic(s: &ComputedStyle, (min, max): (f32, f32)) -> (f32, f32) {
        let Some(c) = s.columns.as_deref() else { return (min, max) };
        let gap = if s.has_gap { s.column_gap.resolve(0.0) } else { s.font_size };
        let n = f32::from(c.count.unwrap_or(1));
        let one = c.width.unwrap_or(max);
        (c.width.map_or(min * n + gap * (n - 1.0), |w| w.min(min)), one * n + gap * (n - 1.0))
    }
}
