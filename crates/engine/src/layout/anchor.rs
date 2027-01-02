//! Boxes out of the flow that lie next to another box, or are aligned in the
//! room they have.

use super::*;
use crate::css::anchor::{Anchor, Edge, Shown, Tether, Tracks, What};
use crate::css::property::Align;
use crate::css::values::{Calc, Lp};

/// Boxes that one may be tied to, seen from the padding box around that one.
pub(super) struct Near<'c> {
    pub boxes: &'c [Child],
    pub at: (f32, f32),
    /// Vertical range of the scroll area around.
    pub port: (f32, f32),
    /// Scrolling the page changes where they are.
    pub moves: bool,
}

/// A box that has been found.
#[derive(Clone, Copy)]
struct Seen {
    /// Left, top, right, bottom.
    rect: [f32; 4],
    visible: bool,
    moves: bool,
    is_box: bool,
}

enum Want<'w> {
    Name(&'w str),
    Node(NodeId),
}

/// The way down to a box.
#[derive(Clone, Copy)]
struct Way {
    at: (f32, f32),
    port: (f32, f32),
    /// What can be seen of it.
    clip: [f32; 4],
    moves: bool,
}

/// A box in one of the places it may have.
struct Placed<'a> {
    out: Out<'a>,
    at: (f32, f32),
    fits: bool,
    /// How much room there is.
    room: (f32, f32),
    visible: bool,
    moves: bool,
}

const EVERYWHERE: [f32; 4] = [f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY];

fn overlap(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn is_plain(a: Align) -> bool {
    matches!(a, Align::Auto | Align::Normal | Align::Stretch)
}

fn needs(v: &Size) -> bool {
    matches!(v, Size::Len(Lp::Calc(c)) if c.has_anchors())
}

/// Whether more than its insets decides where the box goes.
pub(super) fn is_tied(s: &ComputedStyle) -> bool {
    let set = |a: usize, b: usize| !s.inset[a].is_auto() && !s.inset[b].is_auto();
    s.tether().is_some_and(|t| t.area.is_some() || !t.options.is_empty())
        || s.align_self == Align::AnchorCenter
        || s.justify_self == Align::AnchorCenter
        || !is_plain(s.justify_self) && set(1, 3)
        || !is_plain(s.align_self) && set(0, 2)
        || s.inset.iter().chain(&s.margin).any(needs)
        || [&s.width, &s.height, &s.min_width, &s.min_height, &s.max_width, &s.max_height].into_iter().any(needs)
}

impl<'a> Ctx<'a> {
    fn look(&self, f: &Fragment, way: Way, want: &Want, node: NodeId, found: &mut Option<Seen>) {
        let is_box = f.is_box();
        let hit = match want {
            Want::Name(name) => {
                f.style.tether().is_some_and(|t| t.names.iter().any(|n| **n == **name))
                    && self.scope(f.node, name) == self.scope(node, name)
            }
            Want::Node(n) => f.node == *n && is_box,
        };
        // Pieces of text have the style of what they are in.
        if hit && !matches!(f.kind, FragmentKind::Anonymous) {
            let rect = [way.at.0, way.at.1, way.at.0 + f.w, way.at.1 + f.h];
            let o = overlap(rect, way.clip);
            let new = Seen { rect, visible: o[0] < o[2] && o[1] < o[3], moves: way.moves, is_box };
            *found = Some(match found {
                Some(old) if old.is_box && !is_box => *old,
                Some(old) if !old.is_box && !is_box => {
                    let (a, b) = (old.rect, rect);
                    let rect = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
                    Seen { rect, visible: old.visible || new.visible, ..new }
                }
                _ => new,
            });
        }
        let mut below = way;
        if f.style.moves && is_box {
            let b = f.style.borders();
            let (x, y) = way.at;
            let inner = [x + b[3], y + b[0], x + f.w - b[1], y + f.h - b[2]];
            (below.port, below.clip, below.moves) = ((inner[1], inner[3]), overlap(way.clip, inner), true);
        }
        for c in &f.children {
            let at = f.place(c, way.at, 1.0, below.port, &self.scrolls.1);
            let sticks = c.frag.style.position == Position::Sticky;
            self.look(&c.frag, Way { at, moves: below.moves || sticks, ..below }, want, node, found);
        }
    }

    /// The nearest element around that keeps the name to itself.
    fn scope(&self, node: NodeId, name: &str) -> Option<NodeId> {
        let flat = &self.styles.flat;
        let keeps = |n: &NodeId| {
            let t = self.styles.get(*n).and_then(|s| s.tether());
            t.is_some_and(|t| t.scope.iter().any(|s| s.is_empty() || **s == *name))
        };
        std::iter::successors(Some(node), |n| flat.parent(self.doc, *n)).find(keeps)
    }

    fn find(&self, near: &[Near], want: &Want, node: NodeId) -> Option<Seen> {
        let mut found = None;
        for n in near {
            for c in n.boxes {
                let at = (n.at.0 + c.x, n.at.1 + c.y);
                let way = Way { at, port: n.port, clip: EVERYWHERE, moves: n.moves };
                self.look(&c.frag, way, want, node, &mut found);
            }
        }
        found
    }

    fn may_try(&self, n: usize) -> bool {
        let left = self.tries.get().checked_sub(n as u32);
        self.tries.set(left.unwrap_or(0));
        left.is_some()
    }

    /// Places such a box in a padding box of `w` × `h`.
    pub(super) fn place_tied(&self, p: Pending<'a>, w: f32, h: f32, near: &[Near]) -> (Child, Vec<Pending<'a>>) {
        let s = &p.b.style;
        let t = s.tether();
        let options = t.map_or(&[][..], |t| &t.options);
        let options = if self.may_try(options.len()) { options } else { &[] };
        let mut all: Vec<Placed> = std::iter::once(s).chain(options).map(|s| self.attempt(p, s, w, h, near)).collect();
        let mut order: Vec<usize> = (0..all.len()).collect();
        if let Some(tall) = t.and_then(|t| t.order) {
            let room = |i: usize| if tall { all[i].room.1 } else { all[i].room.0 };
            order.sort_by(|a, b| room(*b).total_cmp(&room(*a)));
        }
        // What was good stays as long as it is.
        let before = self.before.and_then(|(k, _)| k.tried.get(&p.b.node)).filter(|(old, _)| Arc::ptr_eq(old, s));
        let before = before.map(|b| b.1).filter(|i| all.get(*i).is_some_and(|a| a.fits));
        let good = before.or_else(|| order.into_iter().find(|i| all[*i].fits));
        if all.len() > 1 {
            let trying = &mut self.kept.borrow_mut().trying;
            match good {
                Some(i) => drop(trying.insert(p.b.node, (s.clone(), i))),
                None => drop(trying.remove(&p.b.node)),
            }
        }
        let moves = all.iter().any(|a| a.moves);
        let new = all.swap_remove(good.unwrap_or(0));
        if moves {
            self.follows.borrow_mut().push(p.b.node);
        }
        let shown = match t.map_or(Shown::Always, |t| t.shown) {
            Shown::Always => true,
            Shown::WithAnchor => new.visible,
            Shown::WithRoom => good.is_some(),
        };
        let p = if shown { p } else { Pending { fade: 0.0, ..p } };
        settle(p, new.out, new.at)
    }

    fn attempt(&self, p: Pending<'a>, style: &ComputedStyle, w: f32, h: f32, near: &[Near]) -> Placed<'a> {
        let b = p.b;
        let none = Tether::default();
        let t = style.tether().unwrap_or(&none);
        let opener = || {
            let id = self.doc.attr(b.node, "data-fastshark-popover")?.parse().ok()?;
            Some(NodeId(id)).filter(|n| (n.0 as usize) < self.doc.len())
        };
        let usual = match &t.to {
            Some(n) if !n.is_empty() => self.find(near, &Want::Name(n), b.node),
            None if t.area.is_none() => None,
            _ => opener().and_then(|n| self.find(near, &Want::Node(n), b.node)),
        };
        let moves = std::cell::Cell::new(usual.is_some_and(|u| u.moves));
        let seen = |name: &Option<Box<str>>| match name {
            Some(n) if t.to != *name => {
                let s = self.find(near, &Want::Name(n), b.node);
                moves.set(moves.get() || s.is_some_and(|s| s.moves));
                s
            }
            _ => usual,
        };
        // Left, top, right and bottom of the room.
        let mut room = [0.0, 0.0, w, h];
        let area = t.area.zip(usual);
        if let Some((tracks, a)) = area {
            for (i, (from, to)) in tracks.into_iter().enumerate() {
                let (low, high) = (a.rect[i], a.rect[i + 2]);
                let lines = [low.min(0.0), low, high, high.max(room[i + 2])];
                (room[i], room[i + 2]) = (lines[usize::from(from)], lines[usize::from(to) + 1]);
            }
        }
        let (rw, rh) = ((room[2] - room[0]).max(0.0), (room[3] - room[1]).max(0.0));

        // From here on nothing speaks of anchors.
        let known = |v: &Size, side: Option<usize>, tall: bool| -> Size {
            let Size::Len(Lp::Calc(c)) = v else { return v.clone() };
            if !c.has_anchors() {
                return v.clone();
            }
            match self.told(c, &|a| value(a, seen(&a.name)?, side, tall, &room)) {
                Some(c) => Size::Len(Lp::Calc(Arc::new(c))),
                None => Size::Auto,
            }
        };
        let mut s = ComputedStyle::clone(style);
        for i in 0..4 {
            s.inset[i] = known(&s.inset[i], Some(i), i % 2 == 0);
            s.margin[i] = known(&s.margin[i], None, i % 2 == 0);
        }
        for v in [&mut s.width, &mut s.min_width, &mut s.max_width] {
            *v = known(v, None, false);
        }
        for v in [&mut s.height, &mut s.min_height, &mut s.max_height] {
            *v = known(v, None, true);
        }
        let e = Edges::new(&s, rw);
        let mut align = [s.justify_self, s.align_self];
        let mut inset = [rh, rw, rh, rw];
        let mut set = [false; 4];
        for i in 0..4 {
            let v = s.inset[i].resolve(Some(inset[i]));
            // What is set next to it does not matter for these.
            let filled = area.is_some() || align[usize::from(i % 2 == 0)] == Align::AnchorCenter;
            (inset[i], set[i]) = (v.unwrap_or(0.0), v.is_some() || filled);
        }
        if let Some((tracks, _)) = area {
            for (a, t) in align.iter_mut().zip(tracks) {
                if matches!(a, Align::Auto | Align::Normal) {
                    *a = towards(t);
                }
            }
        }
        let is_fixed = |i: usize| (set[[3, 0][i]], set[[1, 2][i]]);
        let replaced = matches!(b.kind, BoxKind::Image { .. });
        let mut space = Space { shrink: true, ..Space::new(rw, Some(rh)) };
        let outer = Edges::new(&b.style, 0.0).margin_h();
        let (min, max) = self.intrinsic(b);
        let (min, max) = (min - outer, max - outer);
        let fit = |avail: f32| max.min(avail - e.margin_h()).max(min);
        let own = |v: &Size, avail: f32| match v {
            Size::Len(l) => Some((l.resolve(rw) + if s.border_box { 0.0 } else { e.horizontal() }).max(e.horizontal())),
            Size::Auto | Size::Mix(..) => None,
            Size::MinContent => Some(min),
            Size::MaxContent => Some(max),
            Size::FitContent => Some(fit(avail)),
        };
        let avail = match is_fixed(0) {
            (false, false) => rw - (p.x - room[0]).clamp(0.0, rw),
            _ => rw - inset[1] - inset[3],
        };
        let tall = rh - inset[0] - inset[2];
        let clamp = |v: f32| self.clamp_height(&s, v, Some(rh), &e);
        let fills = [0, 1].map(|i| is_fixed(i) == (true, true) && is_plain(align[i]));
        // With a shape the width comes from the height, if that is known.
        let shaped = self.shape(b, &e).is_some();
        let specified = self.specified_height(&s, Some(rh), &e);
        let filled =
            (fills[1] && !replaced && (!shaped || !fills[0] && s.width.is_auto())).then(|| tall - e.margin_v());
        space.forced_h = specified.or(filled).map(clamp);
        if !(replaced && s.width.is_auto()) {
            let free = if fills[0] { avail - e.margin_h() } else { fit(avail) };
            let mut width = own(&s.width, avail).unwrap_or(free);
            if !matches!(s.width, Size::Len(_)) {
                width = self.width_by_shape(b, &s, width, space.forced_h, Some(rh), &e);
            }
            let max = own(&s.max_width, avail).unwrap_or(f32::INFINITY);
            space.forced_w = Some(width.min(max).max(own(&s.min_width, avail).unwrap_or(0.0)).max(e.horizontal()));
        }
        let mut out = self.layout(b, space);
        // The limits of the box itself know nothing of the anchor.
        let vague = [&b.style.min_height, &b.style.max_height].into_iter().any(needs);
        let natural = if vague { out.frag.flow + e.border[2] } else { out.frag.h };
        if space.forced_h.is_none() && !replaced && (clamp(natural) - out.frag.h).abs() > 0.01 && self.may_try(1) {
            space.forced_h = Some(clamp(natural));
            out = self.layout(b, space);
        }

        let size = [out.frag.w, out.frag.h];
        let whole = [w, h];
        let still = [p.x, p.y];
        let mut at = [0.0; 2];
        for i in 0..2 {
            let (a, z) = ([3, 0][i], [1, 2][i]);
            let (low, high) = (room[i] + inset[a], room[i + 2] - inset[z]);
            let full = size[i] + e.margin[a] + e.margin[z];
            let free = high - low - full;
            let auto = |i: usize| s.margin[i].is_auto() && area.is_none();
            let start = match (is_fixed(i), align[i]) {
                ((false, false), _) => still[i],
                ((true, false), _) => low,
                ((false, true), _) => high - full,
                (_, k) if auto(a) || auto(z) => match (auto(a), auto(z), k) {
                    (true, true, _) => low + (free / 2.0).max(0.0),
                    (true, false, _) => low + free,
                    _ => low,
                },
                (_, k) if is_plain(k) => low,
                (_, k) => {
                    let wish = match (k, usual) {
                        (Align::End, _) => high - full,
                        (Align::Center, _) | (Align::AnchorCenter, None) => low + free / 2.0,
                        (Align::AnchorCenter, Some(u)) => {
                            let v = (u.rect[i] + u.rect[i + 2] - full) / 2.0;
                            if free >= 0.0 { v.min(low + free).max(low) } else { v }
                        }
                        _ => low,
                    };
                    // What is too large may stand over, but stays in the box
                    // around if it can.
                    if free < 0.0 { wish.min(high.max(whole[i]) - full).max(low.min(0.0)) } else { wish }
                }
            };
            at[i] = start + e.margin[a];
        }
        let fits = size[0] + e.margin_h() <= avail + 0.01 && size[1] + e.margin_v() <= tall + 0.01;
        let visible = usual.is_none_or(|u| u.visible);
        Placed { out, at: (at[0], at[1]), fits, room: (avail, tall), visible, moves: moves.get() }
    }

    /// Puts numbers for the anchors in; what stands behind the comma may speak
    /// of others.
    fn told(&self, c: &Calc, f: &dyn Fn(&Anchor) -> Option<f32>) -> Option<Calc> {
        c.with_anchors(&|a| match f(a) {
            Some(v) => Some(Calc::Px(v)),
            None => self.told(a.or.as_ref()?, f),
        })
    }
}

/// Without a word about it a box lies as close to the anchor as possible.
fn towards(t: Tracks) -> Align {
    match t {
        (0, 2) | (1, 1) => Align::AnchorCenter,
        (0, _) => Align::End,
        _ => Align::Start,
    }
}

fn value(a: &Anchor, seen: Seen, side: Option<usize>, tall: bool, room: &[f32; 4]) -> Option<f32> {
    let size = |tall: bool| seen.rect[2 + usize::from(tall)] - seen.rect[usize::from(tall)];
    let edge = match a.what {
        What::Size(which) => return Some(size(which.unwrap_or(tall))),
        What::Edge(e) => e,
    };
    let side = side?;
    let (low, axis) = (seen.rect[usize::from(tall)], usize::from(tall));
    let is_end = matches!(side, 1 | 2);
    let part = match edge {
        Edge::Top if tall => 0.0,
        Edge::Bottom if tall => 1.0,
        Edge::Left if !tall => 0.0,
        Edge::Right if !tall => 1.0,
        Edge::Part(p) => p,
        Edge::Inside => f32::from(u8::from(is_end)),
        Edge::Outside => f32::from(u8::from(!is_end)),
        _ => return None,
    };
    let at = low + size(tall) * part;
    Some(if is_end { room[axis + 2] - at } else { at - room[axis] })
}
