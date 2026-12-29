//! Table layout with automatic column widths, `colspan` and `rowspan`.

use super::boxes::{BoxNode, Table};
use super::{Child, Ctx, Edges, Fragment, FragmentKind, Inner, Out, Pending, Space};
use crate::css::property::{Size, VerticalAlign};
use crate::css::words::Word;
use crate::style::ComputedStyle;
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
    /// At the left and right end, and at the top and bottom.
    outer: [f32; 2],
    x: f32,
    y: f32,
}

impl Spacing {
    /// Of all gaps: 0 sideways, 1 up and down.
    fn total(&self, way: usize, count: usize) -> f32 {
        let inner = if way == 0 { self.x } else { self.y };
        if count == 0 { 0.0 } else { 2.0 * self.outer[way] + inner * (count - 1) as f32 }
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

/// `table-layout: fixed`: the cells of the first row say how wide the columns
/// are, and those without a word share what is left.
fn fixed_widths(slots: &[Slot], count: usize, room: f32, gap: f32) -> Vec<f32> {
    let mut known = vec![None; count];
    for s in slots.iter().filter(|s| s.row == 0) {
        let style = &s.b.style;
        let Some(w) = style.width.resolve(Some(room)) else { continue };
        let is_whole = style.border_box || matches!(&style.width, Size::Len(l) if l.has_percent());
        let w = if is_whole { w } else { w + Edges::new(style, 0.0).horizontal() };
        let each = ((w - gap * (s.colspan - 1) as f32) / s.colspan as f32).max(0.0);
        known[s.column..s.column + s.colspan].fill(Some(each));
    }
    let used: f32 = known.iter().flatten().sum();
    let open = known.iter().filter(|k| k.is_none()).count();
    if open > 0 {
        let share = ((room - used) / open as f32).max(0.0);
        return known.into_iter().map(|k| k.unwrap_or(share)).collect();
    }
    // Nobody is left who could take the rest.
    let k = if used > 0.0 && used < room { room / used } else { 1.0 };
    known.into_iter().map(|w| w.unwrap_or(0.0) * k).collect()
}

impl<'a> Ctx<'a> {
    /// Collapsed borders are cells that overlap by one border width.
    fn spacing(&self, b: &BoxNode, slots: &[Slot<'a>]) -> Spacing {
        if !b.style.border_collapse {
            let s = b.style.border_spacing;
            return Spacing { outer: s, x: s[0], y: s[1] };
        }
        let widest = |i: usize| slots.iter().map(|s| s.b.style.borders()[i]).fold(0.0, f32::max);
        Spacing { outer: [0.0; 2], x: -widest(3).min(widest(1)), y: -widest(0).min(widest(2)) }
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
        let gaps = space.total(0, n);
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

    /// The captions stand above and below the table, outside of its frame.
    pub(super) fn with_captions(&self, t: &'a Table, out: Out<'a>) -> Out<'a> {
        let table = &out.frag;
        let is_below = |c: &&Arc<BoxNode>| c.style.words.get(Word::CaptionSide) == "bottom";
        let mut pending = Vec::new();
        let mut y = 0.0;
        let mut place = |c: &'a BoxNode, y: &mut f32| {
            let o = self.layout(c, Space::new(table.w, None));
            let top = *y + o.top.value();
            pending.extend(o.pending.iter().map(|p| Pending { y: p.y + top, ..*p }));
            *y = top + o.frag.h + o.bottom.value();
            Child { x: 0.0, y: top, frag: o.frag }
        };
        let mut children: Vec<Child> = t.captions.iter().filter(|c| !is_below(c)).map(|c| place(c, &mut y)).collect();
        let above = y;
        y += table.h;
        let below: Vec<Child> = t.captions.iter().filter(is_below).map(|c| place(c, &mut y)).collect();
        // What the table looks like stays with it, and its place in the page
        // belongs to all of them together.
        let s = &table.style;
        let mut own = s.child();
        (own.display, own.border_box, own.background) = (s.display, s.border_box, s.background);
        (own.layers, own.shadows) = (s.layers.clone(), s.shadows.clone());
        (own.border_width, own.border_style, own.border_color) = (s.border_width, s.border_style, s.border_color);
        (own.frame, own.outline) = (s.frame.clone(), s.outline.clone());
        (own.radius, own.padding) = (s.radius.clone(), s.padding.clone());
        let mut around = ComputedStyle::clone(s);
        let nothing = ComputedStyle::initial();
        (around.background, around.layers, around.shadows) = (nothing.background, None, None);
        (around.frame, around.outline) = (None, None);
        (around.border_style, around.padding) = (nothing.border_style, nothing.padding.clone());
        around.radius = nothing.radius.clone();
        let grid = Fragment { style: Arc::new(own), ..Fragment::clone(table) };
        let w = table.w;
        children.push(Child { x: 0.0, y: above, frag: Arc::new(grid) });
        children.extend(below);
        pending.extend(out.pending.iter().map(|p| Pending { y: p.y + above, ..*p }));
        let frag = Fragment::new(table.node, &Arc::new(around), w, y, FragmentKind::Box, children);
        Out {
            frag: Arc::new(Fragment { leaks: table.leaks, flow: table.flow + above, ..frag }),
            first_baseline: out.first_baseline.map(|v| v + above),
            last_baseline: out.last_baseline.map(|v| v + above),
            pending,
            ..out
        }
    }

    pub(super) fn table(&self, b: &'a BoxNode, t: &'a Table, width: f32, height: Option<f32>) -> Inner<'a> {
        let mut r = Inner::default();
        let y = 0.0;
        let (slots, n) = grid(t);
        let gap = self.spacing(b, &slots);
        // The first row alone decides, if the table has a width of its own.
        let is_fixed = b.style.words.get(Word::TableLayout) == "fixed" && !b.style.width.is_auto();
        let room = width - gap.total(0, n);
        let widths = if is_fixed {
            fixed_widths(&slots, n, room, gap.x)
        } else {
            self.column_widths(&self.columns(gap.x, &slots, n), room)
        };
        let mut xs = Vec::with_capacity(n + 1);
        let mut x = gap.outer[0];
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
        let gaps = gap.total(1, t.rows.len());
        let natural: f32 = heights.iter().sum::<f32>() + gaps;
        if let Some(h) = height
            && h - y > natural
            && !heights.is_empty()
        {
            let extra = (h - y - natural) / heights.len() as f32;
            heights.iter_mut().for_each(|r| *r += extra);
        }

        let mut ys = Vec::with_capacity(heights.len());
        let mut cy = y + gap.outer[1];
        for (h, row) in heights.iter().zip(&t.rows) {
            ys.push(cy);
            // The row itself only contributes its background.
            if row.style.background_color().alpha() > 0 {
                let w = width - 2.0 * gap.outer[0];
                let f = Fragment::new(row.node, &row.style, w, *h, FragmentKind::Box, Vec::new());
                r.children.push(Child { x: gap.outer[0], y: cy, frag: Arc::new(f) });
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
            // Cells without anything in them can go without a frame.
            if !b.style.border_collapse
                && s.b.style.words.get(Word::EmptyCells) == "hide"
                && out.frag.children.is_empty()
            {
                continue;
            }
            let (x, y) = (xs[s.column], ys[s.row]);
            let x = if b.style.rtl { width - x - out.frag.w } else { x };
            r.first_baseline = r.first_baseline.or(out.first_baseline.map(|v| v + y));
            r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x, y: p.y + y, ..*p }));
            r.children.push(Child { x, y, frag: out.frag });
        }
        r.last_baseline = r.first_baseline;
        r.height = if t.rows.is_empty() { y } else { cy - gap.y + gap.outer[1] };
        r
    }
}
