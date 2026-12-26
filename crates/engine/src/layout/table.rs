//! Table layout with automatic column widths, `colspan` and `rowspan`.

use super::boxes::{BoxNode, Table};
use super::{Child, Ctx, Edges, Fragment, FragmentKind, Inner, Pending, Space};
use crate::css::property::{Size, VerticalAlign};
use std::sync::Arc;

#[derive(Clone, Copy, Default)]
struct Column {
    min: f32,
    max: f32,
    percent: f32,
    fixed: bool,
}

struct Slot<'a> {
    b: &'a BoxNode,
    row: usize,
    column: usize,
    colspan: usize,
    rowspan: usize,
}

/// Room around and between cells.
struct Spacing {
    outer: f32,
    x: f32,
    y: f32,
}

impl Spacing {
    fn total(&self, inner: f32, count: usize) -> f32 {
        if count == 0 { 0.0 } else { 2.0 * self.outer + inner * (count - 1) as f32 }
    }
}

/// Assigns every cell its grid position. Wide `colspan`s are cut to the
/// columns that exist, so hostile values cannot allocate huge grids.
fn grid(t: &Table) -> (Vec<Slot<'_>>, usize) {
    let mut slots = Vec::new();
    let mut busy: Vec<usize> = Vec::new(); // rows still covered, per column
    let mut columns = 0;
    let widest = t.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
    for (r, row) in t.rows.iter().enumerate() {
        let mut c = 0;
        for cell in &row.cells {
            while busy.get(c).is_some_and(|b| *b > 0) {
                c += 1;
            }
            let colspan = cell.colspan.min(widest.max(columns).max(1) * 2);
            let rowspan = cell.rowspan.min(t.rows.len() - r);
            if busy.len() < c + colspan {
                busy.resize(c + colspan, 0);
            }
            busy[c..c + colspan].iter_mut().for_each(|b| *b = rowspan);
            slots.push(Slot { b: &cell.b, row: r, column: c, colspan, rowspan });
            c += colspan;
            columns = columns.max(c);
        }
        busy.iter_mut().for_each(|b| *b = b.saturating_sub(1));
    }
    (slots, columns)
}

impl<'a> Ctx<'a> {
    /// Collapsed borders are cells that overlap by one border width.
    fn spacing(&self, b: &BoxNode, slots: &[Slot<'a>]) -> Spacing {
        if !b.style.border_collapse {
            let s = b.style.border_spacing;
            return Spacing { outer: s, x: s, y: s };
        }
        let widest = |i: usize| slots.iter().map(|s| s.b.style.borders()[i]).fold(0.0, f32::max);
        Spacing { outer: 0.0, x: -widest(3).min(widest(1)), y: -widest(0).min(widest(2)) }
    }

    fn columns(&self, gap: f32, slots: &[Slot<'a>], count: usize) -> Vec<Column> {
        let mut cols = vec![Column::default(); count];
        let mut order: Vec<&Slot> = slots.iter().collect();
        order.sort_by_key(|s| s.colspan);
        for s in order {
            let (mut min, mut max) = self.intrinsic(s.b);
            let mut percent = 0.0;
            let mut fixed = false;
            match &s.b.style.width {
                Size::Len(l) if l.has_percent() => percent = l.resolve(100.0).max(0.0),
                Size::Len(_) => {
                    // A cell's width is a wish; its content decides the minimum.
                    let e = Edges::new(&s.b.style, 0.0);
                    let content = self.content_width(s.b).0 + e.horizontal();
                    min = min.max(content);
                    max = max.max(min);
                    fixed = true;
                }
                _ => {}
            }
            let span = &mut cols[s.column..s.column + s.colspan];
            if let [c] = span {
                c.min = c.min.max(min);
                c.max = c.max.max(max);
                c.percent = c.percent.max(percent);
                c.fixed |= fixed;
                continue;
            }
            // Spread what the spanned columns do not provide yet.
            let gaps = gap * (s.colspan - 1) as f32;
            let (have_min, have_max) = span.iter().fold((gaps, gaps), |a, c| (a.0 + c.min, a.1 + c.max));
            let weight: f32 = span.iter().map(|c| c.max).sum();
            let n = span.len() as f32;
            for c in span {
                let share = if weight > 0.0 { c.max / weight } else { 1.0 / n };
                c.min += (min - have_min).max(0.0) * share;
                c.max += (max - have_max).max(0.0) * share;
                c.max = c.max.max(c.min);
            }
        }
        cols
    }

    pub(super) fn table_intrinsic(&self, b: &'a BoxNode, t: &'a Table) -> (f32, f32) {
        let (slots, n) = grid(t);
        let space = self.spacing(b, &slots);
        let gaps = space.total(space.x, n);
        let cols = self.columns(space.x, &slots, n);
        let min = cols.iter().map(|c| c.min).sum::<f32>() + gaps;
        let mut max = cols.iter().map(|c| c.max).sum::<f32>() + gaps;
        // A 10% column that wants 50px asks for a 500px table.
        for c in cols.iter().filter(|c| c.percent > 0.0) {
            max = max.max((c.max * 100.0 / c.percent.min(100.0)).min(10_000.0));
        }
        // The other columns get what these leave, which can be nothing.
        let rest: f32 = cols.iter().filter(|c| c.percent == 0.0).map(|c| c.max).sum();
        let percent: f32 = cols.iter().map(|c| c.percent).sum();
        if rest > 0.0 && percent > 0.0 {
            max = max.max((rest * 100.0 / (100.0 - percent).max(0.01)).min(10_000.0) + gaps);
        }
        let caption = t.captions.iter().map(|c| self.intrinsic(c).0).fold(0.0, f32::max);
        (min.max(caption), max.max(caption))
    }

    fn column_widths(&self, cols: &[Column], room: f32) -> Vec<f32> {
        let mut w: Vec<f32> = cols.iter().map(|c| c.min).collect();
        let mut free = room - w.iter().sum::<f32>();
        // Percentages come first, then content, then the rest is shared out.
        for (w, c) in w.iter_mut().zip(cols).filter(|(_, c)| c.percent > 0.0) {
            let want = (c.percent / 100.0 * room - *w).clamp(0.0, free.max(0.0));
            *w += want;
            free -= want;
        }
        for fixed in [true, false] {
            let wants: Vec<f32> = w
                .iter()
                .zip(cols)
                .map(|(w, c)| if c.percent == 0.0 && c.fixed == fixed { (c.max - w).max(0.0) } else { 0.0 })
                .collect();
            let total: f32 = wants.iter().sum();
            if total > 0.0 && free > 0.0 {
                let k = (free / total).min(1.0);
                w.iter_mut().zip(&wants).for_each(|(w, n)| *w += n * k);
                free -= total * k;
            }
        }
        if free > 0.01 && !w.is_empty() {
            let flexible = |c: &Column| c.percent == 0.0 && !c.fixed;
            let any = cols.iter().any(flexible);
            let all_percent = cols.iter().all(|c| c.percent > 0.0);
            let weight = |c: &Column| {
                if all_percent {
                    c.percent
                } else if !any || flexible(c) {
                    c.max.max(0.01)
                } else {
                    0.0
                }
            };
            let total: f32 = cols.iter().map(weight).sum();
            w.iter_mut().zip(cols).for_each(|(w, c)| *w += free * weight(c) / total);
        }
        w
    }

    pub(super) fn table(&self, b: &'a BoxNode, t: &'a Table, width: f32, height: Option<f32>) -> Inner<'a> {
        let mut r = Inner::default();
        let mut y = 0.0;
        for c in &t.captions {
            let out = self.layout(c, Space::new(width, None));
            y += out.top.value();
            r.pending.extend(out.pending.iter().map(|p| Pending { y: p.y + y, ..*p }));
            r.children.push(Child { x: 0.0, y, frag: out.frag.clone() });
            y += out.frag.h + out.bottom.value();
        }
        let (slots, n) = grid(t);
        let gap = self.spacing(b, &slots);
        let cols = self.columns(gap.x, &slots, n);
        let widths = self.column_widths(&cols, width - gap.total(gap.x, n));
        let mut xs = Vec::with_capacity(n + 1);
        let mut x = gap.outer;
        for w in &widths {
            xs.push(x);
            x += w + gap.x;
        }

        // Natural heights first; cells spanning rows stretch the last one.
        let mut heights = vec![0.0f32; t.rows.len()];
        for (h, row) in heights.iter_mut().zip(&t.rows) {
            *h = row.style.height.resolve(None).unwrap_or(0.0);
        }
        let cell_width =
            |s: &Slot| widths[s.column..s.column + s.colspan].iter().sum::<f32>() + gap.x * (s.colspan - 1) as f32;
        let mut outs = Vec::with_capacity(slots.len());
        for s in &slots {
            let space = Space { forced_w: Some(cell_width(s)), ..Space::new(width, None) };
            outs.push(self.layout(s.b, space));
        }
        for pass in [true, false] {
            for (s, o) in slots.iter().zip(&outs).filter(|(s, _)| (s.rowspan == 1) == pass) {
                let rows = s.row..s.row + s.rowspan;
                let have: f32 = heights[rows.clone()].iter().sum::<f32>() + gap.y * (s.rowspan - 1) as f32;
                heights[rows.end - 1] += (o.frag.h - have).max(0.0);
            }
        }
        let gaps = gap.total(gap.y, t.rows.len());
        let natural: f32 = heights.iter().sum::<f32>() + gaps;
        if let Some(h) = height
            && h - y > natural
            && !heights.is_empty()
        {
            let extra = (h - y - natural) / heights.len() as f32;
            heights.iter_mut().for_each(|r| *r += extra);
        }

        let mut ys = Vec::with_capacity(heights.len());
        let mut cy = y + gap.outer;
        for (h, row) in heights.iter().zip(&t.rows) {
            ys.push(cy);
            // The row itself only contributes its background.
            if row.style.background_color().alpha() > 0 {
                let w = width - 2.0 * gap.outer;
                let f = Fragment::new(row.node, &row.style, w, *h, FragmentKind::Box, Vec::new());
                r.children.push(Child { x: gap.outer, y: cy, frag: Arc::new(f) });
            }
            cy += h + gap.y;
        }
        for (s, natural) in slots.iter().zip(outs) {
            let h: f32 = heights[s.row..s.row + s.rowspan].iter().sum::<f32>() + gap.y * (s.rowspan - 1) as f32;
            let space = Space { forced_w: Some(cell_width(s)), forced_h: Some(h), ..Space::new(width, Some(h)) };
            let mut out = self.layout(s.b, space);
            // Vertical alignment moves the finished content inside the cell.
            let room = h - natural.frag.h;
            let dy = match s.b.style.vertical_align {
                VerticalAlign::Middle => (room / 2.0).floor(),
                VerticalAlign::Bottom => room,
                _ => 0.0,
            };
            if dy > 0.0 {
                let f = &out.frag;
                // What has a place of its own in the cell stays there.
                let stays = |s: &crate::style::ComputedStyle| {
                    let is_set = |i: usize| s.inset[i].resolve(Some(0.0)).is_some();
                    s.is_out_of_flow() && (is_set(0) || is_set(2))
                };
                let moved = |c: &Child| Child {
                    x: c.x,
                    y: if stays(&c.frag.style) { c.y } else { c.y + dy },
                    frag: c.frag.clone(),
                };
                let children = f.children.iter().map(moved).collect();
                let new = Fragment::new(f.node, &f.style, f.w, f.h, FragmentKind::Box, children);
                out.frag = Arc::new(Fragment { leaks: f.leaks, ..new });
                out.pending.iter_mut().for_each(|p| p.y += dy);
            }
            let (x, y) = (xs[s.column], ys[s.row]);
            let x = if b.style.rtl { width - x - out.frag.w } else { x };
            r.first_baseline = r.first_baseline.or(out.first_baseline.map(|v| v + y));
            r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x, y: p.y + y, ..*p }));
            r.children.push(Child { x, y, frag: out.frag });
        }
        r.last_baseline = r.first_baseline;
        r.height = if t.rows.is_empty() { y } else { cy - gap.y + gap.outer };
        r
    }
}
