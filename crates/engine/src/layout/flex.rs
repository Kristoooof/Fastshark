//! Flexible box layout.

use super::boxes::{BoxKind, BoxNode};
use super::{Child, Ctx, Edges, Inner, Out, Pending, Space, relative_offset};
use crate::css::property::{Align, FlexDirection, FlexWrap, Size};
use crate::css::values::Lp;
use crate::style::ComputedStyle;
use std::sync::Arc;

struct Item<'a> {
    b: &'a BoxNode,
    e: Edges,
    /// Border box sizes along the main axis.
    base: f32,
    size: f32,
    min: f32,
    max: f32,
    frozen: bool,
    out: Option<Out<'a>>,
    cross: f32,
}

fn is_row(d: FlexDirection) -> bool {
    matches!(d, FlexDirection::Row | FlexDirection::RowReverse)
}

/// Offset before the first item and extra space between items.
pub(super) fn distribute(align: Align, free: f32, count: usize) -> (f32, f32) {
    let n = count as f32;
    match align {
        Align::End => (free, 0.0),
        Align::Center => (free / 2.0, 0.0),
        Align::SpaceBetween if count > 1 && free > 0.0 => (0.0, free / (n - 1.0)),
        Align::SpaceAround if free > 0.0 => (free / n / 2.0, free / n),
        Align::SpaceEvenly if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
        _ => (0.0, 0.0),
    }
}

/// Whether only its contents say how high it is.
fn is_loose(s: &ComputedStyle) -> bool {
    !matches!(s.height, Size::Len(_)) && s.aspect_ratio.is_none()
}

impl<'a> Ctx<'a> {
    pub(super) fn flex_intrinsic(&self, b: &'a BoxNode, items: &'a [Arc<BoxNode>]) -> (f32, f32) {
        let s = &b.style;
        let sizes: Vec<_> = items.iter().filter(|i| !i.style.is_out_of_flow()).map(|i| self.intrinsic(i)).collect();
        let widest = |f: fn(&(f32, f32)) -> f32| sizes.iter().map(f).fold(0.0, f32::max);
        if !is_row(s.flex_direction) {
            return (widest(|s| s.0), widest(|s| s.1));
        }
        let gaps = s.column_gap.resolve(0.0) * sizes.len().saturating_sub(1) as f32;
        let max = sizes.iter().map(|s| s.1).sum::<f32>() + gaps;
        let min = if s.flex_wrap == FlexWrap::NoWrap {
            sizes.iter().map(|s| s.0).sum::<f32>() + gaps
        } else {
            widest(|s| s.0)
        };
        (min, max)
    }

    pub(super) fn flex(
        &self,
        b: &'a BoxNode,
        boxes: &'a [Arc<BoxNode>],
        width: f32,
        height: Option<f32>,
        min_height: f32,
    ) -> Inner<'a> {
        let s = &b.style;
        let row = is_row(s.flex_direction);
        let mirrored = s.rtl;
        let reverse = matches!(s.flex_direction, FlexDirection::RowReverse | FlexDirection::ColumnReverse);
        // Rows start where text starts.
        let reverse = reverse != (row && mirrored);
        // Columns stack their lines from there.
        let (c_start, c_end) = match (row, mirrored) {
            (true, _) => (0, 2),
            (false, false) => (3, 1),
            (false, true) => (1, 3),
        };
        let row_gap = s.row_gap.resolve(height.unwrap_or(0.0));
        let column_gap = s.column_gap.resolve(width);
        let (main_gap, cross_gap) = if row { (column_gap, row_gap) } else { (row_gap, column_gap) };
        let main_size = if row { Some(width) } else { height };
        let mut r = Inner::default();

        let mut items: Vec<Item<'a>> = Vec::new();
        for i in boxes {
            if i.style.is_out_of_flow() {
                continue;
            }
            items.push(self.flex_item(b, i, row, width, height));
        }

        // Lines.
        let outer = |i: &Item, v: f32| v + if row { i.e.margin_h() } else { i.e.margin_v() };
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let limit = main_size.filter(|_| s.flex_wrap != FlexWrap::NoWrap).unwrap_or(f32::INFINITY);
        let (mut start, mut used) = (0, 0.0);
        for (n, i) in items.iter().enumerate() {
            let w = outer(i, i.base.min(i.max).max(i.min));
            if n > start && used + main_gap + w > limit + 0.02 {
                lines.push(start..n);
                (start, used) = (n, 0.0);
            }
            used += w + if n > start { main_gap } else { 0.0 };
        }
        if start < items.len() {
            lines.push(start..items.len());
        }

        let mut line_cross = Vec::with_capacity(lines.len());
        let mut leasts = Vec::new();
        for l in &lines {
            let line = &mut items[l.clone()];
            let gaps = main_gap * (line.len() - 1) as f32;
            // A column without a height is as tall as its items, but at least
            // `min-height`.
            let hypothetical: f32 = line.iter().map(|i| outer(i, i.base.min(i.max).max(i.min))).sum::<f32>() + gaps;
            let available = main_size.unwrap_or(hypothetical.max(if row { 0.0 } else { min_height }));
            resolve_flexible(line, available - gaps, hypothetical < available, &outer);

            let (mut tallest, mut least) = (0.0f32, 0.0f32);
            // Baseline alignment: room above and below the shared baseline.
            let (mut up, mut down) = (0.0f32, 0.0f32);
            for i in line.iter_mut() {
                let align = self.align(i.b, b);
                let mut space = Space { shrink: true, alone: true, ..Space::new(width, height) };
                if row {
                    space.forced_w = Some(i.size);
                } else {
                    space.forced_h = Some(i.size);
                    space.loose = height.is_none() && is_loose(&i.b.style);
                    if self.stretches(i, align, row) {
                        space.shrink = false;
                    }
                }
                let out = self.layout(i.b, space);
                i.cross = if row { out.frag.h } else { out.frag.w };
                let margins = if row { i.e.margin_v() } else { i.e.margin_h() };
                if align == Align::Baseline && row {
                    let base = out.first_baseline.unwrap_or(out.frag.h) + i.e.margin[0];
                    up = up.max(base);
                    down = down.max(i.cross + margins - base);
                }
                tallest = tallest.max(i.cross + margins);
                // Who fills the line asks for nothing.
                let fills = row && s.flex_wrap == FlexWrap::NoWrap && self.stretches(i, align, row);
                least = least.max(match height.filter(|_| fills) {
                    Some(h) => self.clamp_height(&i.b.style, h - margins, height, &i.e) + margins,
                    None => i.cross + margins,
                });
                i.out = Some(out);
            }
            leasts.push(least.max(up + down));
            line_cross.push((tallest.max(up + down), up));
        }
        r.least = if row {
            leasts.iter().sum::<f32>() + cross_gap * lines.len().saturating_sub(1) as f32
        } else {
            let of = |l: &std::ops::Range<usize>| {
                let gaps = main_gap * (l.len() - 1) as f32;
                items[l.clone()].iter().map(|i| outer(i, i.base.min(i.max).max(i.min))).sum::<f32>() + gaps
            };
            lines.iter().map(of).fold(0.0, f32::max)
        };
        let cross_size = if row { height } else { Some(width) };
        if let (1, Some(c), FlexWrap::NoWrap) = (lines.len(), cross_size, s.flex_wrap) {
            line_cross[0].0 = c;
        } else if lines.len() == 1 && row {
            line_cross[0].0 = line_cross[0].0.max(min_height);
        }

        // Lines along the cross axis.
        let total: f32 = line_cross.iter().map(|c| c.0).sum::<f32>() + cross_gap * lines.len().saturating_sub(1) as f32;
        let mut cross = 0.0;
        let mut between = 0.0;
        if let Some(c) = cross_size {
            let free = c - total;
            if matches!(s.align_content, Align::Normal | Align::Stretch) {
                if free > 0.0 && !lines.is_empty() {
                    let each = free / lines.len() as f32;
                    line_cross.iter_mut().for_each(|l| l.0 += each);
                }
            } else {
                (cross, between) = distribute(s.align_content, free, lines.len());
            }
        }
        if s.flex_wrap == FlexWrap::WrapReverse {
            lines.reverse();
            line_cross.reverse();
        }

        let mut main_extent = 0.0f32;
        for (l, (size, base_up)) in lines.iter().zip(&line_cross) {
            let line = &mut items[l.clone()];
            let gaps = main_gap * (line.len() - 1) as f32;
            let used: f32 = line.iter().map(|i| outer(i, i.size)).sum::<f32>() + gaps;
            let available = main_size.unwrap_or(used.max(if row { 0.0 } else { min_height }));
            let mut free = available - used;
            let (m_start, m_end) = match (row, reverse) {
                (true, false) => (3, 1),
                (true, true) => (1, 3),
                (false, false) => (0, 2),
                (false, true) => (2, 0),
            };
            let autos = line
                .iter()
                .map(|i| {
                    usize::from(i.b.style.margin[m_start].is_auto()) + usize::from(i.b.style.margin[m_end].is_auto())
                })
                .sum::<usize>();
            let auto_margin = if autos > 0 && free > 0.0 { free / autos as f32 } else { 0.0 };
            if auto_margin > 0.0 {
                free = 0.0;
            }
            let (mut pos, extra) = distribute(s.justify_content, free, line.len());
            for i in line.iter_mut() {
                let auto = |n: usize| i.b.style.margin[n].is_auto();
                let align = self.align(i.b, b);
                let margins = if row { i.e.margin_v() } else { i.e.margin_h() };
                if self.stretches(i, align, row) {
                    let target = (size - margins).max(0.0);
                    let target = if row {
                        self.clamp_height(&i.b.style, target, height, &i.e)
                    } else {
                        self.clamp_width(i.b, target, width, &i.e)
                    };
                    // Now parts of its height are known as well.
                    let settles = row && height.is_none() && i.b.follows_height;
                    if settles || (target - i.cross).abs() > 0.01 {
                        let mut space = Space::new(width, height);
                        space.loose = !row && height.is_none() && is_loose(&i.b.style);
                        (space.forced_w, space.forced_h) =
                            if row { (Some(i.size), Some(target)) } else { (Some(target), Some(i.size)) };
                        i.out = Some(self.layout(i.b, space));
                        i.cross = target;
                    }
                }
                let Some(out) = i.out.take() else { continue };
                let free_cross = size - i.cross - margins;
                let lead = i.e.margin[c_start];
                let c = cross
                    + match (auto(c_start), auto(c_end)) {
                        (true, true) => (free_cross / 2.0).max(0.0),
                        (true, false) => free_cross.max(0.0),
                        (false, true) => lead,
                        _ => {
                            lead + match align {
                                Align::End => free_cross,
                                Align::Center => free_cross / 2.0,
                                Align::Baseline if row => {
                                    base_up - out.first_baseline.unwrap_or(out.frag.h) - i.e.margin[0]
                                }
                                _ => 0.0,
                            }
                        }
                    };
                pos += i.e.margin[m_start] + if auto(m_start) { auto_margin } else { 0.0 };
                let m = if reverse { available - pos - i.size } else { pos };
                pos += i.size + i.e.margin[m_end] + if auto(m_end) { auto_margin } else { 0.0 } + main_gap + extra;
                let c = if !row && mirrored { width - c - i.cross } else { c };
                let (x, y) = if row { (m, c) } else { (c, m) };
                let (dx, dy) = relative_offset(&i.b.style, width, height);
                r.first_baseline = r.first_baseline.or(out.first_baseline.map(|v| v + y));
                r.last_baseline = r.first_baseline;
                r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x + dx, y: p.y + y + dy, ..*p }));
                r.children.push(Child { x: x + dx, y: y + dy, frag: out.frag });
            }
            main_extent = main_extent.max(used);
            cross += size + cross_gap + between;
        }
        let cross_extent =
            line_cross.iter().map(|c| c.0).sum::<f32>() + cross_gap * lines.len().saturating_sub(1) as f32;
        r.height = if row { cross_extent } else { main_extent };

        // The static position of out-of-flow children follows the alignment.
        for i in boxes.iter().filter(|i| i.style.is_out_of_flow()) {
            let at = |a: Align, room: f32, size: f32| match a {
                Align::Center => (room - size) / 2.0,
                Align::End => room - size,
                _ => 0.0,
            };
            let e = Edges::new(&i.style, width);
            let w = self.specified_width(i, width, &e).unwrap_or_else(|| self.fit_content(i, width, &e));
            let h = height.unwrap_or(r.height.max(min_height));
            let ih = self.layout(i, Space { forced_w: Some(w), ..Space::new(width, Some(h)) }).frag.h;
            let align = self.align(i, b);
            let (x, y) = if row {
                (at(s.justify_content, width, w + e.margin_h()), at(align, h, ih + e.margin_v()))
            } else {
                (at(align, width, w + e.margin_h()), at(s.justify_content, h, ih + e.margin_v()))
            };
            let x = if mirrored { width - x - w - e.margin_h() } else { x };
            r.pending.push(Pending { b: i, x, y, fade: 1.0, over: None });
        }
        r
    }

    fn align(&self, item: &BoxNode, container: &BoxNode) -> Align {
        match item.style.align_self {
            Align::Auto => container.style.align_items,
            a => a,
        }
    }

    fn stretches_box(&self, b: &BoxNode, align: Align, row: bool) -> bool {
        let s = &b.style;
        let auto_size = if row { s.height.is_auto() } else { s.width.is_auto() };
        let (a, z) = if row { (0, 2) } else { (3, 1) };
        matches!(align, Align::Normal | Align::Stretch) && auto_size && !s.margin[a].is_auto() && !s.margin[z].is_auto()
    }

    fn stretches(&self, i: &Item, align: Align, row: bool) -> bool {
        self.stretches_box(i.b, align, row)
    }

    /// How large an item is across, if that is known before its contents.
    fn cross_of(
        &self,
        around: &BoxNode,
        b: &'a BoxNode,
        row: bool,
        width: f32,
        height: Option<f32>,
        e: &Edges,
    ) -> Option<f32> {
        let s = &b.style;
        let fills = around.style.flex_wrap == FlexWrap::NoWrap && self.stretches_box(b, self.align(b, around), row);
        if row {
            let h = self.specified_height(s, height, e).or_else(|| height.filter(|_| fills).map(|h| h - e.margin_v()));
            h.map(|h| self.clamp_height(s, h, height, e))
        } else {
            let w = self.specified_width(b, width, e).or_else(|| fills.then(|| width - e.margin_h()));
            w.map(|w| self.clamp_width(b, w, width, e))
        }
    }

    fn flex_item(&self, around: &BoxNode, b: &'a BoxNode, row: bool, width: f32, height: Option<f32>) -> Item<'a> {
        let s = &b.style;
        let e = Edges::new(s, width);
        let edges = if row { e.horizontal() } else { e.vertical() };
        let main = if row { Some(width) } else { height };
        let extra = if s.border_box { 0.0 } else { edges };
        let shape = self.shape(b, &e);
        let cross = shape.and_then(|_| self.cross_of(around, b, row, width, height, &e));
        // Along the line, by its size across and its proportions.
        let carried = shape.zip(cross).map(|(r, c)| if row { r.width(c) } else { r.height(c) });
        let content = || {
            if let Some(v) = carried {
                v
            } else if row {
                self.width_by_shape(b, s, self.intrinsic(b).1 - e.margin_h(), None, height, &e)
            } else {
                self.layout(b, Space { alone: true, ..Space::new(width, height) }).frag.h
            }
        };
        let specified = |v: &Size| match v {
            Size::Len(l) => l.resolve_opt(main).map(|v| (v + extra).max(edges)),
            _ => None,
        };
        let own = if row { &s.width } else { &s.height };
        let base = match &s.flex_basis {
            Size::Auto => match own {
                Size::Len(_) => specified(own),
                Size::MinContent if row => Some(self.intrinsic(b).0 - e.margin_h()),
                _ => None,
            },
            // `flex: 1` means `0%`, which is `auto` without a height to refer to.
            Size::Len(Lp::Linear { px: 0.0, .. }) if main.is_none() => None,
            v => specified(v),
        };
        let base = base.unwrap_or_else(content);
        let (min_prop, max_prop) = if row { (&s.min_width, &s.max_width) } else { (&s.min_height, &s.max_height) };
        let max = specified(max_prop).unwrap_or(f32::INFINITY);
        // `min-width: auto` keeps items from shrinking below their content.
        let min = match min_prop {
            Size::Auto if s.is_scroll_box() => edges,
            Size::Auto => {
                let floor = if row {
                    self.content_width(b).0 + edges
                } else {
                    self.layout(b, Space { alone: true, ..Space::new(width, None) }).frag.h
                };
                let replaced = matches!(b.kind, BoxKind::Image { .. });
                specified(own).or(carried.filter(|_| replaced)).map_or(floor, |v| v.min(floor)).min(max)
            }
            v => specified(v).unwrap_or(edges),
        };
        Item { b, e, base, size: base, min: min.max(edges), max, frozen: false, out: None, cross: 0.0 }
    }
}

/// Grows or shrinks the items of one line into the available main size.
fn resolve_flexible(line: &mut [Item], available: f32, growing: bool, outer: &dyn Fn(&Item, f32) -> f32) {
    let factor = |i: &Item| {
        if growing { i.b.style.flex_grow } else { i.b.style.flex_shrink * i.base }
    };
    for i in line.iter_mut() {
        let clamped = i.base.min(i.max).max(i.min);
        i.size = clamped;
        i.frozen = factor(i) <= 0.0 || if growing { i.base > clamped } else { i.base < clamped };
    }
    // Every pass freezes at least one item.
    for _ in 0..=line.len() {
        let used: f32 = line.iter().map(|i| outer(i, if i.frozen { i.size } else { i.base })).sum();
        let mut free = available - used;
        let sum: f32 = line.iter().filter(|i| !i.frozen).map(factor).sum();
        if sum <= 0.0 {
            return;
        }
        if growing && sum < 1.0 {
            free *= sum;
        }
        let mut violation = 0.0;
        let mut targets = Vec::with_capacity(line.len());
        for i in line.iter() {
            let t = if i.frozen { i.size } else { i.base + free * factor(i) / sum };
            let clamped = t.min(i.max).max(i.min);
            violation += clamped - t;
            targets.push((t, clamped));
        }
        let mut done = true;
        for (i, (t, clamped)) in line.iter_mut().zip(targets) {
            if i.frozen {
                continue;
            }
            i.size = clamped;
            let hit = clamped != t;
            if violation == 0.0 || violation > 0.0 && clamped > t || violation < 0.0 && clamped < t {
                i.frozen = true;
            }
            done &= !hit || i.frozen && violation == 0.0;
        }
        if done {
            return;
        }
    }
}
