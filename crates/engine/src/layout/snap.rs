//! Where scrolling comes to rest: `scroll-snap`.

use super::*;
use crate::css::property::Snap;

/// A place to rest at, and what lies there: sideways, and up and down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rest {
    pub at: (f32, f32),
    pub on: [Option<NodeId>; 2],
}

/// One of the boxes that want to be seen as a whole.
struct Stop {
    node: NodeId,
    /// Start and end with the margins, on both axes.
    from: [f32; 2],
    to: [f32; 2],
    align: [Option<f32>; 2],
    /// Nothing goes past it in one go.
    holds: bool,
}

/// A box that is scrolled, as far as this is about it.
struct Way {
    how: Snap,
    room: [f32; 2],
    /// Start and end of what can be seen, without `scroll-padding`.
    port: [[f32; 2]; 2],
    stops: Vec<Stop>,
}

fn collect(f: &Fragment, at: (f32, f32), out: &mut Vec<Stop>) {
    for c in &f.children {
        let (x, y) = (at.0 + c.x, at.1 + c.y);
        let g = &c.frag;
        let r = g.style.rare.as_ref().filter(|_| g.is_box());
        if let Some(r) = r.filter(|r| r.snap_align != [None; 2]) {
            let m = r.snap_margin;
            let (from, to) = ([x - m[3], y - m[0]], [x + g.w + m[1], y + g.h + m[2]]);
            out.push(Stop { node: g.node, from, to, align: r.snap_align, holds: r.snap_stop });
        }
        // What is in a box that scrolls itself belongs to that.
        if !(g.style.moves && g.is_box()) {
            collect(g, (x, y), out);
        }
    }
}

impl Way {
    /// Where the scroll bar is with a stop in its place.
    fn place(&self, s: &Stop, axis: usize) -> Option<f32> {
        let (a, [p, q]) = (s.align[axis]?, self.port[axis]);
        let at = s.from[axis] - p + (s.to[axis] - s.from[axis] - (q - p)) * a;
        Some(at.min(self.room[axis]).max(0.0))
    }

    /// How far it gets on the way from one place to another.
    fn held(&self, axis: usize, from: f32, to: f32, across: f32) -> f32 {
        let other = self.port[1 - axis];
        let seen = |s: &&Stop| s.from[1 - axis] < across + other[1] && s.to[1 - axis] > across + other[0];
        let places = self.stops.iter().filter(|s| s.holds).filter(seen).filter_map(|s| self.place(s, axis));
        if to > from {
            places.filter(|v| *v > from + 0.5).fold(to, f32::min)
        } else {
            places.filter(|v| *v < from - 0.5).fold(to, f32::max)
        }
    }

    fn settle(&self, axis: usize, at: f32, across: f32, from: Option<f32>) -> (f32, Option<NodeId>) {
        let [p, q] = self.port[axis];
        let other = self.port[1 - axis];
        let seen = |s: &Stop| s.from[1 - axis] < across + other[1] && s.to[1 - axis] > across + other[0];
        let ahead = from.map(|f| (f, at - f)).filter(|(_, d)| *d != 0.0);
        let is_ahead = |v: f32| ahead.is_none_or(|(f, d)| if d > 0.0 { v > f + 0.5 } else { v < f - 0.5 });
        let mut best: Option<(f32, NodeId)> = None;
        for s in self.stops.iter().filter(|s| s.align[axis].is_some() && seen(s)) {
            let mut try_one = |v: f32| {
                let v = v.min(self.room[axis]).max(0.0);
                if is_ahead(v) && best.is_none_or(|b| (v - at).abs() < (b.0 - at).abs()) {
                    best = Some((v, s.node));
                }
            };
            let (first, last) = (s.from[axis] - p, s.to[axis] - q);
            if last > first {
                // It is larger than what can be seen: anywhere in it will do.
                if at >= first && at <= last {
                    return (at, None);
                }
                try_one(first);
                try_one(last);
            }
            self.place(s, axis).into_iter().for_each(&mut try_one);
        }
        match best {
            Some((v, n)) if self.how.always || (v - at).abs() <= (q - p) / 3.0 => (v, Some(n)),
            None if ahead.is_some() && self.how.always => self.settle(axis, at, across, None),
            _ => (at, None),
        }
    }
}

impl Layout {
    /// The box that is scrolled, if it wants to come to rest at certain places.
    fn way(&self, scroller: NodeId) -> Option<Way> {
        fn find(f: &Arc<Fragment>, id: NodeId) -> Option<&Arc<Fragment>> {
            if f.node == id && f.is_box() {
                return Some(f);
            }
            f.children.iter().filter(|c| c.frag.snaps).find_map(|c| find(&c.frag, id))
        }
        if !self.snaps {
            return None;
        }
        let snap = |f: &Fragment| f.style.rare.clone().filter(|r| r.snap.is_some());
        let mut stops = Vec::new();
        let (rare, room, size) = if scroller == Document::ROOT {
            collect(&self.root, (0.0, 0.0), &mut stops);
            let v = self.viewport;
            let rare = snap(&self.root.children.first()?.frag)?;
            (rare, (self.room, (self.height - v.height).max(0.0)), (v.width, v.height))
        } else {
            let fixed = self.fixed.iter().find_map(|c| find(&c.frag, scroller));
            let f = find(&self.root, scroller).or(fixed)?;
            let rare = snap(f)?;
            let b = f.style.borders();
            collect(f, (-b[3], -b[0]), &mut stops);
            (rare, f.scroll_range(), (f.w - b[1] - b[3], f.h - b[0] - b[2]))
        };
        let pad = |i: usize, base: f32| rare.snap_padding[i].resolve(base);
        let port = [[pad(3, size.0), size.0 - pad(1, size.0)], [pad(0, size.1), size.1 - pad(2, size.1)]];
        Some(Way { how: rare.snap?, room: [room.0, room.1], port, stops })
    }

    /// Where a box comes to rest that is scrolled to `at`. With `from`, it goes
    /// on in that direction if it can, but not past what holds it.
    pub fn rest(&self, scroller: NodeId, at: (f32, f32), from: Option<(f32, f32)>) -> Option<Rest> {
        let way = self.way(scroller)?;
        let at = (at.0.min(way.room[0]).max(0.0), at.1.min(way.room[1]).max(0.0));
        let held = |axis: usize, to: f32, from: f32, across: f32| {
            if way.how.always && way.how.axes[axis] { way.held(axis, from, to, across) } else { to }
        };
        let at = from.map_or(at, |f| (held(0, at.0, f.0, at.1), held(1, at.1, f.1, at.0)));
        let mut out = Rest { at, on: [None; 2] };
        if way.how.axes[0] {
            (out.at.0, out.on[0]) = way.settle(0, at.0, at.1, from.map(|f| f.0));
        }
        if way.how.axes[1] {
            (out.at.1, out.on[1]) = way.settle(1, at.1, out.at.0, from.map(|f| f.1));
        }
        Some(out)
    }

    /// Whether a box comes to rest somewhere that moves into this direction.
    pub fn snaps_along(&self, scroller: NodeId, by: (f32, f32)) -> bool {
        let is_along = |w: &Way, axis: usize, by: f32| by != 0.0 && w.how.axes[axis] && w.room[axis] > 0.0;
        self.way(scroller).is_some_and(|w| is_along(&w, 0, by.0) || is_along(&w, 1, by.1))
    }

    /// Whether a box is turned like pages: it always rests on something, and
    /// nothing may be skipped. Then the next one from `from` towards `to`.
    pub fn page(&self, scroller: NodeId, from: (f32, f32), to: (f32, f32)) -> Option<(f32, f32)> {
        let way = self.way(scroller).filter(|w| w.how.always)?;
        let r = self.rest(scroller, to, Some(from)).filter(|r| r.at != from)?;
        let holds = |axis: usize| way.stops.iter().any(|s| s.holds && Some(s.node) == r.on[axis]);
        (holds(0) || holds(1)).then_some(r.at)
    }

    /// Where the same things are now that a box rested on.
    pub fn rest_on(&self, scroller: NodeId, old: &Rest) -> Option<(f32, f32)> {
        let way = self.way(scroller)?;
        let find = |axis: usize| {
            let s = way.stops.iter().find(|s| Some(s.node) == old.on[axis])?;
            way.place(s, axis).filter(|_| way.how.axes[axis])
        };
        Some((find(0).unwrap_or(old.at.0), find(1).unwrap_or(old.at.1)))
    }
}
