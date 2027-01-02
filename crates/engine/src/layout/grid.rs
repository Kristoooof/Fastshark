//! Grid layout.

use super::boxes::{BoxKind, BoxNode};
use super::{Child, Ctx, Edges, Inner, Pending, Space, relative_offset};
use crate::css::grid::{Areas, Breadth, Count, Item, Line, Track, Tracks};
use crate::css::property::{Align, Size};
use crate::fast::HashMap;
use crate::style::ComputedStyle;
use std::sync::Arc;

/// Hostile styles must not allocate grids of any size.
const MAX_TRACKS: usize = 1000;

struct Placed<'a> {
    b: &'a BoxNode,
    column: usize,
    row: usize,
    columns: usize,
    rows: usize,
}

/// One axis: explicit tracks and line names.
#[derive(Default)]
struct Axis {
    tracks: Vec<Track>,
    names: HashMap<Arc<str>, Vec<usize>>,
    /// Tracks from `auto-fit`, which collapse when empty.
    fit: std::ops::Range<usize>,
}

impl Axis {
    fn new(list: &Tracks, available: Option<f32>, gap: f32) -> Axis {
        let mut a = Axis::default();
        // Everything but the automatic repetition has a known size.
        let size = |t: &Track| {
            let len = |b: &Breadth| match b {
                Breadth::Len(l) => l.resolve_opt(available),
                _ => None,
            };
            len(&t.max).or_else(|| len(&t.min)).unwrap_or(0.0).max(len(&t.min).unwrap_or(0.0))
        };
        let fixed: f32 = list.iter().map(|i| if let Item::Track(t) = i { size(t) + gap } else { 0.0 }).sum();
        for i in list {
            match i {
                Item::Track(t) => a.push(t),
                Item::Names(n) => a.name(n),
                // The grid around has not said anything yet.
                Item::Sub => {}
                Item::Repeat(count, inner) => {
                    let start = a.tracks.len();
                    let times = match count {
                        Count::Times(n) => *n,
                        Count::Fill(_) => {
                            let each: f32 =
                                inner.iter().map(|i| if let Item::Track(t) = i { size(t) + gap } else { 0.0 }).sum();
                            match available {
                                Some(w) if each > 0.0 => (((w - fixed + gap + 0.01) / each).floor() as usize).max(1),
                                _ => 1,
                            }
                        }
                    };
                    for _ in 0..times.min(MAX_TRACKS) {
                        for i in inner {
                            match i {
                                Item::Track(t) => a.push(t),
                                Item::Names(n) => a.name(n),
                                Item::Repeat(..) | Item::Sub => {}
                            }
                        }
                    }
                    if *count == Count::Fill(true) {
                        a.fit = start..a.tracks.len();
                    }
                }
            }
        }
        a
    }

    fn push(&mut self, t: &Track) {
        if self.tracks.len() < MAX_TRACKS {
            self.tracks.push(t.clone());
        }
    }

    fn name(&mut self, names: &[Arc<str>]) {
        for n in names {
            self.names.entry(n.clone()).or_default().push(self.tracks.len());
        }
    }

    /// `(start, end)` when known, and the number of tracks spanned.
    fn resolve(&self, start: &Line, end: &Line) -> (Option<usize>, usize) {
        let find = |l: &Line, suffix: &str| match l {
            Line::Number(n) if *n > 0 => Some(*n as usize - 1),
            Line::Number(n) => Some((self.tracks.len() as i32 + 1 + n).max(0) as usize),
            Line::Name(n) => {
                let area: Arc<str> = format!("{n}{suffix}").into();
                self.names.get(&area).or_else(|| self.names.get(n)).and_then(|v| v.first()).copied()
            }
            _ => None,
        };
        let span = |l: &Line| if let Line::Span(n) = l { Some(*n) } else { None };
        let (s, e) = (find(start, "-start"), find(end, "-end"));
        let (s, n) = match (s, e) {
            (Some(s), Some(e)) if e > s => (Some(s), e - s),
            (Some(s), Some(e)) if e < s => (Some(e), s - e),
            (Some(s), _) => (Some(s), span(end).unwrap_or(1)),
            (None, Some(e)) => {
                let n = span(start).unwrap_or(1);
                (Some(e.saturating_sub(n)), n)
            }
            (None, None) => (None, span(start).or(span(end)).unwrap_or(1)),
        };
        (s.map(|s| s.min(MAX_TRACKS - 1)), n.clamp(1, MAX_TRACKS))
    }
}

/// Occupied cells; rows are added as needed.
struct Cells {
    columns: usize,
    rows: Vec<Vec<bool>>,
}

impl Cells {
    fn free(&self, row: usize, column: usize, rows: usize, columns: usize) -> bool {
        self.rows.iter().skip(row).take(rows).all(|r| !r[column..(column + columns).min(self.columns)].contains(&true))
    }
    fn take(&mut self, row: usize, column: usize, rows: usize, columns: usize) {
        while self.rows.len() < (row + rows).min(MAX_TRACKS * 10) {
            self.rows.push(vec![false; self.columns]);
        }
        for r in self.rows.iter_mut().skip(row).take(rows) {
            r[column..(column + columns).min(self.columns)].fill(true);
        }
    }
}

fn name_areas(areas: &Areas, columns: &mut Axis, rows: &mut Axis) {
    let mut seen: Vec<Arc<str>> = Vec::new();
    for (y, row) in areas.iter().enumerate() {
        for (x, name) in row.iter().enumerate() {
            let Some(name) = name else { continue };
            if seen.contains(name) {
                continue;
            }
            seen.push(name.clone());
            let w = row[x..].iter().take_while(|n| n.as_ref() == Some(name)).count();
            let h = areas[y..].iter().take_while(|r| r.get(x).and_then(|n| n.as_ref()) == Some(name)).count();
            for (axis, start, size) in [(&mut *columns, x, w), (&mut *rows, y, h)] {
                axis.names.insert(format!("{name}-start").into(), vec![start]);
                axis.names.insert(format!("{name}-end").into(), vec![start + size]);
            }
        }
    }
    let widest = areas.iter().map(Vec::len).max().unwrap_or(0);
    while columns.tracks.len() < widest.min(MAX_TRACKS) {
        columns.tracks.push(Track::AUTO);
    }
    while rows.tracks.len() < areas.len().min(MAX_TRACKS) {
        rows.tracks.push(Track::AUTO);
    }
}

/// What an item wants from the tracks it covers.
/// The gap a grid inside of another one has, which is `around` if it says nothing.
fn gap_of(b: &BoxNode, sideways: bool, around: f32) -> f32 {
    let s = &b.style;
    let own = if sideways { &s.column_gap } else { &s.row_gap };
    let is_said = s.has_gap || s.row_gap != crate::css::values::Lp::ZERO;
    if is_said { own.resolve(0.0) } else { around }
}

/// What a grid inside gets of the tracks, without its own frame.
/// Its own gap may be another one; the difference belongs to the tracks.
fn lend(sizes: &[f32], start: usize, span: usize, gap: f32, b: &BoxNode, e: &Edges, sideways: bool) -> Lent {
    let start = start.min(sizes.len());
    let mut own: Vec<f32> = sizes[start..(start + span).min(sizes.len())].to_vec();
    let (before, after) = if sideways {
        (e.left() + e.margin[3], e.horizontal() + e.margin_h() - e.left() - e.margin[3])
    } else {
        (e.top() + e.margin[0], e.vertical() + e.margin_v() - e.top() - e.margin[0])
    };
    let own_gap = gap_of(b, sideways, gap);
    let (more, last) = ((gap - own_gap) / 2.0, own.len().saturating_sub(1));
    for (i, t) in own.iter_mut().enumerate() {
        *t = (*t + if i > 0 { more } else { 0.0 } + if i < last { more } else { 0.0 }).max(0.0);
    }
    if let Some(f) = own.first_mut() {
        *f = (*f - before).max(0.0);
    }
    if let Some(l) = own.last_mut() {
        *l = (*l - after).max(0.0);
    }
    Lent { sizes: own.into_iter().map(Some).collect(), gap: own_gap }
}

struct Want {
    start: usize,
    span: usize,
    min: f32,
    max: f32,
}

impl Want {
    /// The same for the grid around, in which these tracks start at `from`.
    /// `sides`: the frame before the first and after the last one.
    /// `wider`: by how much the gap there is wider.
    fn inside(mut self, from: usize, count: usize, sides: (f32, f32), wider: f32) -> Want {
        let first = if self.start == 0 { sides.0 } else { -wider / 2.0 };
        let last = if self.start + self.span >= count { sides.1 } else { -wider / 2.0 };
        let more = first + last;
        (self.min, self.max) = (self.min + more, self.max + more);
        self.start += from;
        self
    }
}

/// The track sizing algorithm. `available` is `None` while measuring, then
/// `measure_max` picks between the smallest and the preferred size.
fn size_tracks(
    tracks: &[Track],
    wants: &[Want],
    available: Option<f32>,
    gap: f32,
    stretch: bool,
    measure_max: bool,
) -> Vec<f32> {
    let n = tracks.len();
    let len = |b: &Breadth| match b {
        Breadth::Len(l) => l.resolve_opt(available),
        _ => None,
    };
    let mut base: Vec<f32> = tracks.iter().map(|t| len(&t.min).unwrap_or(0.0).max(0.0)).collect();
    let mut limit: Vec<f32> = tracks.iter().zip(&base).map(|(t, b)| len(&t.max).map_or(*b, |l| l.max(*b))).collect();
    let intrinsic_min = |t: &Track| len(&t.min).is_none();
    let intrinsic_max = |t: &Track| len(&t.max).is_none();
    let is_fr = |t: &Track| matches!(t.max, Breadth::Fr(_));

    let mut order: Vec<&Want> = wants.iter().collect();
    order.sort_by_key(|w| w.span);
    for w in order {
        let range = w.start..(w.start + w.span).min(n);
        if range.is_empty() {
            continue;
        }
        let gaps = gap * (range.len() - 1) as f32;
        // Flexible tracks take over once they share out the free space.
        let flexible = range.clone().any(|i| is_fr(&tracks[i]));
        let share = |sizes: &mut [f32], want: f32, pick: &dyn Fn(&Track) -> bool| {
            let have: f32 = sizes[range.clone()].iter().sum::<f32>() + gaps;
            let targets: Vec<usize> = range.clone().filter(|i| pick(&tracks[*i])).collect();
            if want > have && !targets.is_empty() {
                let each = (want - have) / targets.len() as f32;
                targets.iter().for_each(|i| sizes[*i] += each);
            }
        };
        if flexible && w.span > 1 {
            share(&mut base, w.min, &|t| is_fr(t) && intrinsic_min(t));
        } else {
            share(&mut base, w.min, &|t| intrinsic_min(t) && !matches!(t.min, Breadth::MaxContent));
            share(&mut base, w.max, &|t| matches!(t.min, Breadth::MaxContent));
            share(&mut limit, w.min, &|t| matches!(t.max, Breadth::MinContent));
            share(&mut limit, w.max, &|t| intrinsic_max(t) && !matches!(t.max, Breadth::MinContent));
        }
        for i in range {
            if let Breadth::FitContent(l) = &tracks[i].max {
                limit[i] = limit[i].min(l.resolve_opt(available).unwrap_or(f32::INFINITY));
            }
            limit[i] = limit[i].max(base[i]);
        }
    }
    let gaps = gap * n.saturating_sub(1) as f32;
    let Some(available) = available else {
        if !measure_max {
            return base;
        }
        // A fraction is as big as the most demanding track needs it to be.
        let mut fr = 0.0f32;
        for w in wants.iter().filter(|w| w.span == 1) {
            if let Some(Breadth::Fr(f)) = tracks.get(w.start).map(|t| &t.max) {
                fr = fr.max(w.max / f.max(1.0));
            }
        }
        return (0..n)
            .map(|i| if let Breadth::Fr(f) = tracks[i].max { (fr * f).max(base[i]) } else { limit[i] })
            .collect();
    };

    let mut free = available - gaps - base.iter().sum::<f32>();
    // Grow towards the limits, equally.
    for _ in 0..n {
        let open: Vec<usize> = (0..n).filter(|i| !is_fr(&tracks[*i]) && limit[*i] - base[*i] > 0.01).collect();
        if free <= 0.01 || open.is_empty() {
            break;
        }
        let each = free / open.len() as f32;
        for i in open {
            let add = each.min(limit[i] - base[i]);
            base[i] += add;
            free -= add;
        }
    }
    // Flexible tracks: those whose content is bigger than their share drop out.
    let mut flexible: Vec<usize> = (0..n).filter(|i| is_fr(&tracks[*i])).collect();
    if !flexible.is_empty() {
        let factor = |i: usize| if let Breadth::Fr(f) = tracks[i].max { f } else { 0.0 };
        loop {
            let used: f32 = (0..n).filter(|i| !flexible.contains(i)).map(|i| base[i]).sum();
            let sum: f32 = flexible.iter().map(|i| factor(*i)).sum::<f32>().max(1.0);
            let fr = ((available - gaps - used) / sum).max(0.0);
            let before = flexible.len();
            flexible.retain(|i| fr * factor(*i) >= base[*i]);
            if flexible.len() == before {
                flexible.iter().for_each(|i| base[*i] = fr * factor(*i));
                break;
            }
        }
        return base;
    }
    if stretch && free > 0.01 {
        let auto: Vec<usize> = (0..n).filter(|i| matches!(tracks[*i].max, Breadth::Auto)).collect();
        auto.iter().for_each(|i| base[*i] += free / auto.len() as f32);
    }
    base
}

/// Start of every track, and the size of all of them together.
fn offsets(sizes: &[f32], gap: f32, align: Align, available: Option<f32>, collapsed: &[bool]) -> (Vec<f32>, f32) {
    let shown = collapsed.iter().filter(|c| !**c).count();
    let total: f32 = sizes.iter().sum::<f32>() + gap * shown.saturating_sub(1) as f32;
    let (mut pos, extra) = super::flex::distribute(align, available.map_or(0.0, |a| a - total), shown);
    let mut out = Vec::with_capacity(sizes.len());
    for (s, c) in sizes.iter().zip(collapsed) {
        out.push(pos);
        pos += s + if *c { 0.0 } else { gap + extra };
    }
    (out, total)
}

/// Tracks that a grid gets from the one around it, and the gap between them.
#[derive(Clone, Default)]
pub(super) struct Lent {
    sizes: Vec<Option<f32>>,
    gap: f32,
}

/// By column and by row, for those that take them over.
pub(super) type BothLent = [Option<Lent>; 2];

/// Whether a box uses the columns and rows of the grid around it.
fn takes_over(b: &BoxNode) -> [bool; 2] {
    let of = |l: &Tracks| l.contains(&Item::Sub);
    match (&b.kind, b.style.grid.as_deref()) {
        (BoxKind::Grid(_), Some(g)) => [of(&g.columns), of(&g.rows)],
        _ => [false; 2],
    }
}

/// The columns of a grid are known, and what its rows need.
struct Halfway<'a> {
    rows: Axis,
    placed: Vec<Placed<'a>>,
    xs: Vec<f32>,
    widths: Vec<f32>,
    row_wants: Vec<Want>,
    gaps: (f32, f32),
}

/// `(start, size)` of some tracks in a row.
fn area(starts: &[f32], sizes: &[f32], start: usize, span: usize) -> (f32, f32) {
    let last = (start + span).min(sizes.len()).max(1) - 1;
    let start = start.min(last);
    (starts[start], starts[last] + sizes[last] - starts[start])
}

/// Whether some of the rows take what is left.
pub(super) fn shares_height(s: &ComputedStyle) -> bool {
    fn any(l: &Tracks) -> bool {
        l.iter().any(|i| match i {
            Item::Track(t) => matches!(t.max, Breadth::Fr(_)),
            Item::Repeat(_, l) => any(l),
            _ => false,
        })
    }
    s.grid.as_ref().is_some_and(|g| any(&g.rows) || any(&g.auto_rows))
}

/// Whether this size depends on what is inside or around.
fn follows(v: &Size) -> bool {
    match v {
        Size::Len(l) => l.has_percent(),
        v => v.is_auto(),
    }
}

fn stretches(a: Align) -> bool {
    matches!(a, Align::Normal | Align::Stretch)
}

impl<'a> Ctx<'a> {
    fn place(
        &self,
        b: &'a BoxNode,
        items: &'a [Arc<BoxNode>],
        width: Option<f32>,
        height: Option<f32>,
        lent: &BothLent,
    ) -> (Axis, Axis, Vec<Placed<'a>>) {
        let s = &b.style;
        let grid = s.grid.as_deref();
        let none = Vec::new();
        let gaps = (s.column_gap.resolve(width.unwrap_or(0.0)), s.row_gap.resolve(height.unwrap_or(0.0)));
        let mut columns = Axis::new(grid.map_or(&none, |g| &g.columns), width, gaps.0);
        let mut rows = Axis::new(grid.map_or(&none, |g| &g.rows), height, gaps.1);
        for (axis, lent) in [&mut columns, &mut rows].into_iter().zip(lent) {
            let Some(l) = lent else { continue };
            let fixed = |v: f32| Breadth::Len(crate::css::values::Lp::Linear { px: v, pct: 0.0 });
            let one = |v: &Option<f32>| v.map_or(Track::AUTO, |v| Track { min: fixed(v), max: fixed(v) });
            axis.tracks = l.sizes.iter().map(one).collect();
        }
        if let Some(g) = grid {
            name_areas(&g.areas, &mut columns, &mut rows);
        }
        let by_column = grid.is_some_and(|g| g.flow_column);
        let dense = grid.is_some_and(|g| g.dense);

        struct Request<'a> {
            b: &'a BoxNode,
            /// Along the lines being filled, and across them.
            minor: (Option<usize>, usize),
            major: (Option<usize>, usize),
            done: Option<(usize, usize)>,
        }
        let mut requests: Vec<Request> = items
            .iter()
            .filter(|i| !i.style.is_out_of_flow())
            .map(|i| {
                let auto = Default::default();
                let p = i.style.grid_place.as_deref().unwrap_or(&auto);
                let c = columns.resolve(&p[0], &p[1]);
                let r = rows.resolve(&p[2], &p[3]);
                let (minor, major) = if by_column { (r, c) } else { (c, r) };
                Request { b: i, minor, major, done: None }
            })
            .collect();
        let explicit = if by_column { rows.tracks.len() } else { columns.tracks.len() };
        let width_needed =
            requests.iter().map(|r| r.minor.0.unwrap_or(0) + r.minor.1).max().unwrap_or(1).max(explicit).max(1);
        let mut cells = Cells { columns: width_needed.min(MAX_TRACKS), rows: Vec::new() };
        let max_minor = cells.columns;
        for r in &mut requests {
            r.minor.1 = r.minor.1.min(max_minor);
        }
        // First the fully fixed ones, then those fixed to a row, then the rest.
        for r in &mut requests {
            if let (Some(c), Some(l)) = (r.minor.0, r.major.0) {
                r.done = Some((c, l));
                cells.take(l, c, r.major.1, r.minor.1);
            }
        }
        for r in &mut requests {
            if let (None, Some(l), None) = (r.minor.0, r.major.0, r.done) {
                let last = cells.columns - r.minor.1;
                let c = (0..=last).find(|c| cells.free(l, *c, r.major.1, r.minor.1)).unwrap_or(0);
                r.done = Some((c, l));
                cells.take(l, c, r.major.1, r.minor.1);
            }
        }
        let (mut cursor_l, mut cursor_c) = (0, 0);
        for r in requests.iter_mut().filter(|r| r.done.is_none()) {
            if dense {
                (cursor_l, cursor_c) = (0, 0);
            }
            let (span, lines) = (r.minor.1, r.major.1);
            let (c, l) = match r.minor.0 {
                Some(c) => {
                    if c < cursor_c {
                        cursor_l += 1;
                    }
                    let mut l = cursor_l;
                    while !cells.free(l, c, lines, span) {
                        l += 1;
                    }
                    (c, l)
                }
                None => {
                    let (mut l, mut c) = (cursor_l, cursor_c);
                    loop {
                        if c + span > cells.columns {
                            (l, c) = (l + 1, 0);
                        }
                        if cells.free(l, c, lines, span) {
                            break (c, l);
                        }
                        c += 1;
                    }
                }
            };
            (cursor_l, cursor_c) = (l, c);
            r.done = Some((c, l));
            cells.take(l, c, lines, span);
        }
        let placed: Vec<Placed> = requests
            .into_iter()
            .map(|r| {
                let (minor, major) = r.done.unwrap_or((0, 0));
                if by_column {
                    Placed { b: r.b, column: major, row: minor, columns: r.major.1, rows: r.minor.1 }
                } else {
                    Placed { b: r.b, column: minor, row: major, columns: r.minor.1, rows: r.major.1 }
                }
            })
            .collect();
        // Implicit tracks.
        let auto = Track::AUTO;
        let (auto_c, auto_r) = grid.map_or((&none, &none), |g| (&g.auto_columns, &g.auto_rows));
        for (axis, list, end) in [
            (&mut columns, auto_c, placed.iter().map(|p| p.column + p.columns).max().unwrap_or(0)),
            (&mut rows, auto_r, placed.iter().map(|p| p.row + p.rows).max().unwrap_or(0)),
        ] {
            let sizes: Vec<&Track> =
                list.iter().filter_map(|i| if let Item::Track(t) = i { Some(t) } else { None }).collect();
            let mut i = 0;
            while axis.tracks.len() < end.min(MAX_TRACKS * 10) {
                axis.tracks.push(sizes.get(i % sizes.len().max(1)).map_or(&auto, |t| *t).clone());
                i += 1;
            }
        }
        (columns, rows, placed)
    }

    fn column_wants(&self, placed: &[Placed<'a>], gap: f32) -> Vec<Want> {
        placed
            .iter()
            .flat_map(|p| {
                if let (true, BoxKind::Grid(items)) = (takes_over(p.b)[0], &p.b.kind) {
                    // What is inside has its own wishes for each of the columns.
                    let own = gap_of(p.b, true, gap);
                    let lent = [Some(Lent { sizes: vec![None; p.columns], gap: own }), None];
                    let inner = self.place(p.b, items, None, None, &lent).2;
                    let e = Edges::new(&p.b.style, 0.0);
                    let sides = (e.left() + e.margin[3], e.horizontal() + e.margin_h() - e.left() - e.margin[3]);
                    let all = self.column_wants(&inner, own);
                    return all.into_iter().map(|w| w.inside(p.column, p.columns, sides, gap - own)).collect();
                }
                let (min, max) = self.intrinsic(p.b);
                let s = &p.b.style;
                // Scrollable items may be squeezed to nothing, others as far as they say.
                let min = if !follows(&s.width) {
                    min
                } else if let Size::Len(_) = &s.min_width {
                    let e = Edges::new(s, 0.0);
                    self.clamp_width(p.b, 0.0, 0.0, &e) + e.margin_h()
                } else if s.is_scroll_box() {
                    0.0
                } else {
                    min
                };
                vec![Want { start: p.column, span: p.columns, min, max }]
            })
            .collect()
    }

    pub(super) fn grid_intrinsic(&self, b: &'a BoxNode, items: &'a [Arc<BoxNode>]) -> (f32, f32) {
        let (columns, _, placed) = self.place(b, items, None, None, &Default::default());
        let gap = b.style.column_gap.resolve(0.0);
        let wants = self.column_wants(&placed, gap);
        let gaps = gap * columns.tracks.len().saturating_sub(1) as f32;
        let total = |max| size_tracks(&columns.tracks, &wants, None, gap, false, max).iter().sum::<f32>() + gaps;
        (total(false), total(true))
    }

    /// The first half of the work, after which the widths are known.
    fn halfway(
        &self,
        b: &'a BoxNode,
        items: &'a [Arc<BoxNode>],
        width: f32,
        height: Option<f32>,
        lent: &BothLent,
    ) -> Halfway<'a> {
        let s = &b.style;
        let (columns, rows, placed) = self.place(b, items, Some(width), height, lent);
        let gap_x = lent[0].as_ref().map_or_else(|| s.column_gap.resolve(width), |l| l.gap);
        let gap_y = lent[1].as_ref().map_or_else(|| s.row_gap.resolve(height.unwrap_or(0.0)), |l| l.gap);
        // Empty `auto-fit` tracks disappear together with their gap.
        let collapsed: Vec<bool> = (0..columns.tracks.len())
            .map(|i| columns.fit.contains(&i) && !placed.iter().any(|p| (p.column..p.column + p.columns).contains(&i)))
            .collect();
        let shown = collapsed.iter().filter(|c| !**c).count();
        let zero =
            Track { min: Breadth::Len(crate::css::values::Lp::ZERO), max: Breadth::Len(crate::css::values::Lp::ZERO) };
        let tracks: Vec<Track> =
            columns.tracks.iter().zip(&collapsed).map(|(t, c)| if *c { zero.clone() } else { t.clone() }).collect();
        let hidden_gaps = gap_x * (collapsed.len() - shown) as f32;
        let wants = self.column_wants(&placed, gap_x);
        let grows = lent[0].is_none() && stretches(s.justify_content);
        let widths = size_tracks(&tracks, &wants, Some(width + hidden_gaps), gap_x, grows, false);
        let spread = if lent[0].is_some() { Align::Start } else { s.justify_content };
        let (xs, _) = offsets(&widths, gap_x, spread, Some(width), &collapsed);

        // Heights follow from laying the items out in their columns.
        let mut row_wants = Vec::with_capacity(placed.len());
        for p in &placed {
            let (_, w) = area(&xs, &widths, p.column, p.columns);
            if let (true, BoxKind::Grid(items)) = (takes_over(p.b)[1], &p.b.kind) {
                let e = Edges::new(&p.b.style, w);
                let inner_w = (w - e.margin_h() - e.horizontal()).max(0.0);
                let columns = takes_over(p.b)[0].then(|| lend(&widths, p.column, p.columns, gap_x, p.b, &e, true));
                let own = gap_of(p.b, false, gap_y);
                let lent = [columns, Some(Lent { sizes: vec![None; p.rows], gap: own })];
                let inner = self.halfway(p.b, items, inner_w, None, &lent);
                let sides = (e.top() + e.margin[0], e.vertical() + e.margin_v() - e.top() - e.margin[0]);
                row_wants.extend(inner.row_wants.into_iter().map(|w| w.inside(p.row, p.rows, sides, gap_y - own)));
                continue;
            }
            let columns = takes_over(p.b)[0].then(|| {
                let e = Edges::new(&p.b.style, w);
                lend(&widths, p.column, p.columns, gap_x, p.b, &e, true)
            });
            let out = self.lending(p.b, self.space_in(b, p.b, w, None), [columns, None]);
            let h = out.frag.h + Edges::new(&p.b.style, w).margin_v();
            let s = &p.b.style;
            let e = Edges::new(s, w);
            let min = if !follows(&s.height) {
                h
            } else if let Size::Len(_) = &s.min_height {
                self.clamp_height(s, 0.0, None, &e) + e.margin_v()
            } else if s.is_scroll_box() {
                0.0
            } else {
                h
            };
            row_wants.push(Want { start: p.row, span: p.rows, min, max: h });
        }
        Halfway { rows, placed, xs, widths, row_wants, gaps: (gap_x, gap_y) }
    }

    /// Lays out an item that may take over some of the tracks.
    fn lending(&self, b: &'a BoxNode, space: Space, lent: BothLent) -> super::Out<'a> {
        if lent.iter().all(Option::is_none) {
            return self.layout(b, space);
        }
        let key = b as *const BoxNode as usize;
        self.lent.borrow_mut().insert(key, lent);
        let outer = self.floats.take();
        let out = self.layout_uncached(b, space);
        self.floats.replace(outer);
        self.lent.borrow_mut().remove(&key);
        out
    }

    fn justify(b: &BoxNode, i: &BoxNode) -> Align {
        if i.style.justify_self == Align::Auto { b.style.justify_items } else { i.style.justify_self }
    }

    fn space_in(&self, b: &BoxNode, i: &'a BoxNode, w: f32, h: Option<f32>) -> Space {
        let e = Edges::new(&i.style, w);
        let auto_margin = i.style.margin[1].is_auto() || i.style.margin[3].is_auto();
        let mut space = Space { shrink: true, alone: true, ..Space::new(w, h) };
        let grows = stretches(Self::justify(b, i)) || takes_over(i)[0];
        // With a shape and a height there is nothing to stretch.
        let is_shaped = i.style.aspect_ratio.is_some() && self.specified_height(&i.style, h, &e).is_some();
        if grows && !is_shaped && i.style.width.is_auto() && !auto_margin && !matches!(i.kind, BoxKind::Image { .. }) {
            space.forced_w = Some(self.clamp_width(i, w - e.margin_h(), w, &e));
        }
        space
    }

    pub(super) fn grid(
        &self,
        b: &'a BoxNode,
        items: &'a [Arc<BoxNode>],
        width: f32,
        height: Option<f32>,
        min_height: f32,
    ) -> Inner<'a> {
        let s = &b.style;
        let lent = self.lent.borrow().get(&(b as *const BoxNode as usize)).cloned().unwrap_or_default();
        let half = self.halfway(b, items, width, height, &lent);
        let Halfway { rows, placed, xs, widths, row_wants, gaps: (gap_x, gap_y) } = half;
        let (height, min_height) = if lent[1].is_some() { (None, 0.0) } else { (height, min_height) };
        let mut r = Inner::default();
        let align = |i: &BoxNode| if i.style.align_self == Align::Auto { s.align_items } else { i.style.align_self };
        let replaced = |i: &BoxNode| matches!(i.kind, BoxKind::Image { .. });
        // A minimum height leaves room to share out as well.
        let mut heights = match height {
            Some(h) => size_tracks(&rows.tracks, &row_wants, Some(h), gap_y, stretches(s.align_content), false),
            None => size_tracks(&rows.tracks, &row_wants, None, gap_y, false, true),
        };
        let mut available = height;
        let total = |h: &[f32]| h.iter().sum::<f32>() + gap_y * h.len().saturating_sub(1) as f32;
        if height.is_none() && total(&heights) < min_height {
            heights = size_tracks(&rows.tracks, &row_wants, Some(min_height), gap_y, stretches(s.align_content), false);
            available = Some(min_height);
        }
        let (ys, content_h) = offsets(&heights, gap_y, s.align_content, available, &vec![false; heights.len()]);

        for p in &placed {
            let i = p.b;
            let (x, w) = area(&xs, &widths, p.column, p.columns);
            let (y, h) = area(&ys, &heights, p.row, p.rows);
            let e = Edges::new(&i.style, w);
            let auto = |n: usize| i.style.margin[n].is_auto();
            // Columns are counted from where text starts.
            let x = if s.rtl { width - x - w } else { x };
            let mut space = self.space_in(b, i, w, Some(h));
            let takes = takes_over(i);
            if (stretches(align(i)) || takes[1])
                && i.style.height.is_auto()
                && !auto(0)
                && !auto(2)
                && !replaced(i)
                && i.style.aspect_ratio.is_none()
            {
                space.forced_h = Some(self.clamp_height(&i.style, h - e.margin_v(), Some(h), &e));
            }
            let inner = [
                takes[0].then(|| lend(&widths, p.column, p.columns, gap_x, p.b, &e, true)),
                takes[1].then(|| lend(&heights, p.row, p.rows, gap_y, p.b, &e, false)),
            ];
            let out = self.lending(i, space, inner);
            let at = |free: f32, a: Align, start: bool, end: bool| match (start, end) {
                (true, true) => (free / 2.0).max(0.0),
                (true, false) => free.max(0.0),
                (false, true) => 0.0,
                _ => match a {
                    Align::Center => free / 2.0,
                    Align::End => free,
                    _ => 0.0,
                },
            };
            let (dx, dy) = relative_offset(&i.style, w, Some(h));
            let across = match Self::justify(b, i) {
                Align::Center => Align::Center,
                a if s.rtl != (a == Align::End) => Align::End,
                _ => Align::Start,
            };
            let cx = x + e.margin[3] + at(w - out.frag.w - e.margin_h(), across, auto(3), auto(1)) + dx;
            let cy = y + e.margin[0] + at(h - out.frag.h - e.margin_v(), align(i), auto(0), auto(2)) + dy;
            r.first_baseline = r.first_baseline.or(out.first_baseline.map(|v| v + cy));
            r.pending.extend(out.pending.iter().map(|q| Pending { x: q.x + cx, y: q.y + cy, ..*q }));
            r.children.push(Child { x: cx, y: cy, frag: out.frag });
        }
        r.pending.extend(items.iter().filter(|i| i.style.is_out_of_flow()).map(|b| Pending {
            b,
            x: 0.0,
            y: 0.0,
            fade: 1.0,
            over: None,
        }));
        r.last_baseline = r.first_baseline;
        r.height = content_h;
        r
    }
}
