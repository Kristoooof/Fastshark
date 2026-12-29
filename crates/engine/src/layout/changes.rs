//! What looks different between two layouts of a page. Parts that stayed the
//! same are shared by both, so this is quick to find out.

use super::{Child, Fragment, FragmentKind, Layout, Scrolls, left_of};
use crate::dom::NodeId;
use crate::fast::HashMap;
use crate::image::ImageData;
use crate::paint::{Parts, Rect, has_effects, is_decorated};
use crate::style::ComputedStyle;
use std::sync::Arc;

struct Walk<'a> {
    scale: f32,
    scrolls: &'a Scrolls,
    /// Where the differences are.
    parts: Parts,
    /// What can be seen at all.
    screen: Rect,
    /// The element that gave its background away has a new style each time,
    /// made from one that was compared already.
    canvas: Option<NodeId>,
    /// A film is among them, whose place others keep in mind.
    film: bool,
    /// The pictures of both layouts, if more of them are there now.
    arrived: Option<(&'a Pictures, &'a Pictures)>,
}

pub(super) type Pictures = HashMap<Arc<str>, Arc<ImageData>>;

/// Whether a background or mask is there now which was not before.
fn gets(s: &ComputedStyle, (old, new): (&Pictures, &Pictures)) -> bool {
    crate::page::images_of(s).any(|u| new.contains_key(u) && !old.contains_key(u))
}

type Place = (f32, f32);

/// The parts of the visible area that have to be drawn again, in device pixels.
/// `None` means everything.
pub fn difference(old: &Layout, new: &Layout, scroll: f32, scale: f32, scrolls: &Scrolls) -> Option<Parts> {
    let same_canvas = match (&old.canvas, &new.canvas) {
        (Some(a), Some(b)) => a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1),
        (None, None) => true,
        _ => false,
    };
    let same_fonts = match (&old.fonts, &new.fonts) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if old.lit != new.lit {
        return None;
    }
    // The background of the page may cover all of its height.
    let same_size = old.canvas.is_none() || (old.width, old.height) == (new.width, new.height);
    if old.viewport != new.viewport || old.background != new.background || !(same_canvas && same_fonts && same_size) {
        return None;
    }
    let more = !Arc::ptr_eq(&old.images, &new.images) && new.images.keys().any(|u| !old.images.contains_key(u));
    let arrived = more.then_some((&*old.images, &*new.images));
    if arrived.is_some_and(|a| new.canvas.as_ref().is_some_and(|c| gets(&c.1, a))) {
        return None;
    }
    let canvas = new.canvas.as_ref().map(|c| c.0);
    let px = |v: f32| (v * scale).ceil().clamp(0.0, 1e6) as i32 + 1;
    let screen = Rect::new(0, 0, px(new.viewport.width), px(new.viewport.height));
    let mut w = Walk { scale, scrolls, parts: Parts::default(), screen, canvas, film: false, arrived };
    let port = (0.0, new.viewport.height * scale);
    let top = -(scroll * scale).round();
    let left = (left_of(scrolls) * scale).round();
    w.pair(&old.root, &new.root, (left, top), (left, top), port);
    // Windows and menus come and go, but the others keep their order.
    let at = |c: &Child| (c.x * scale, c.y * scale);
    let mut left = old.fixed.iter().peekable();
    for b in &new.fixed {
        let known = left.clone().any(|a| a.frag.node == b.frag.node);
        while known && let Some(a) = left.next_if(|a| a.frag.node != b.frag.node) {
            w.add(&a.frag, at(a));
        }
        match left.next_if(|_| known) {
            Some(a) => w.pair(&a.frag, &b.frag, at(a), at(b), port),
            None => w.add(&b.frag, at(b)),
        }
    }
    left.for_each(|a| w.add(&a.frag, at(a)));
    if w.film {
        return None;
    }
    Some(w.parts)
}

/// Whether there is anything to see of it. Many pages have empty boxes as
/// large as the window over everything.
fn paints(f: &Fragment) -> bool {
    let s = &f.style;
    if f.is_box() && s.opacity <= 0.0 {
        return false;
    }
    let own = match f.kind {
        FragmentKind::Anonymous => false,
        FragmentKind::Box => is_decorated(s) || s.backdrop.is_some() || s.moves || has_effects(f),
        FragmentKind::Text { .. } | FragmentKind::Image(..) => true,
    };
    own || f.children.iter().any(|c| paints(&c.frag))
}

fn has_film(f: &Fragment) -> bool {
    matches!(&f.kind, FragmentKind::Image(d, _) if d.surface().is_some())
        || f.children.iter().any(|c| has_film(&c.frag))
}

/// Styles are made anew for all that may have changed; most often they are
/// the same then.
fn like(a: &Arc<ComputedStyle>, b: &Arc<ComputedStyle>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

/// Whether both paint the same themselves, without their children.
fn alike(a: &Fragment, b: &Fragment, canvas: Option<NodeId>) -> bool {
    let same = (a.node, a.w, a.h, a.fade, a.over) == (b.node, b.w, b.h, b.fade, b.over);
    same && a.depth == b.depth
        && a.gap == b.gap
        && match (&a.kind, &b.kind) {
            (FragmentKind::Anonymous, FragmentKind::Anonymous) => true,
            (FragmentKind::Box, FragmentKind::Box) => like(&a.style, &b.style) || canvas == Some(a.node),
            (FragmentKind::Image(c, p), FragmentKind::Image(d, q)) => {
                like(&a.style, &b.style) && Arc::ptr_eq(c, d) && p == q
            }
            (FragmentKind::Text { words: c, baseline: p }, FragmentKind::Text { words: d, baseline: q }) => {
                let equal =
                    |(c, d): (&(f32, Arc<_>), &(f32, Arc<_>))| c.0 == d.0 && (Arc::ptr_eq(&c.1, &d.1) || c.1 == d.1);
                like(&a.style, &b.style) && p == q && c.len() == d.len() && c.iter().zip(d).all(equal)
            }
            _ => false,
        }
}

/// Whether both look the same with all that is in them, wherever they are.
pub fn is_same_picture(a: &Arc<Fragment>, b: &Arc<Fragment>) -> bool {
    Arc::ptr_eq(a, b)
        || alike(a, b, None)
            && a.children.len() == b.children.len()
            && a.children
                .iter()
                .zip(&b.children)
                .all(|(c, d)| (c.x, c.y, c.frag.over) == (d.x, d.y, d.frag.over) && is_same_picture(&c.frag, &d.frag))
}

/// How far the page moves on the screen when it is scrolled, in device pixels,
/// and what has to be drawn again after that.
pub fn scrolled(layout: &Layout, (from, to): (f32, f32), scale: f32, scrolls: &Scrolls) -> (i32, Parts) {
    let [before, after] = [from, to].map(|v| -(v * scale).round());
    let by = after - before;
    let px = |v: f32| (v * scale).ceil().clamp(0.0, 1e6) as i32 + 1;
    let screen = Rect::new(0, 0, px(layout.viewport.width), px(layout.viewport.height));
    let mut w = Walk { scale, scrolls, parts: Parts::default(), screen, canvas: None, film: false, arrived: None };
    let shift = by.clamp(-1e6, 1e6) as i32;
    w.parts.add(Rect { y1: shift, ..screen }.intersect(screen));
    w.parts.add(Rect { y0: screen.y1 + shift - 1, ..screen }.intersect(screen));
    let port = (0.0, layout.viewport.height * scale);
    w.slide(&layout.root, (0.0, before), (0.0, after), by, port);
    for c in &layout.fixed {
        let at = (c.x * scale, c.y * scale);
        w.add(&c.frag, (at.0, at.1 + by));
        w.add(&c.frag, at);
    }
    (shift, w.parts)
}

/// Where the box of a node is on the screen, if that is easy to tell.
pub fn place_of(layout: &Layout, node: NodeId, scroll: f32, scale: f32, scrolls: &Scrolls) -> Option<Rect> {
    fn find(f: &Fragment, at: Place, port: Place, node: NodeId, w: &Walk) -> Option<Rect> {
        if f.node == node && f.is_box() {
            let px = |v: f32| v.clamp(-1e6, 1e6);
            let (x, y) = (px(at.0).floor() as i32, px(at.1).floor() as i32);
            let (x1, y1) = (px(at.0 + f.w * w.scale).ceil() as i32, px(at.1 + f.h * w.scale).ceil() as i32);
            return (!has_effects(f)).then_some(Rect { x0: x - 1, y0: y - 1, x1: x1 + 1, y1: y1 + 1 });
        }
        if f.is_box() && has_effects(f) {
            return None;
        }
        let port = if f.style.moves && f.is_box() { (at.1, at.1 + f.h * w.scale) } else { port };
        f.children.iter().find_map(|c| find(&c.frag, f.place(c, at, w.scale, port, w.scrolls), port, node, w))
    }
    let screen = Rect::new(0, 0, 0, 0);
    let w = Walk { scale, scrolls, parts: Parts::default(), screen, canvas: None, film: false, arrived: None };
    let port = (0.0, layout.viewport.height * scale);
    let top = -(scroll * scale).round();
    find(&layout.root, ((left_of(scrolls) * scale).round(), top), port, node, &w)
        .or_else(|| layout.fixed.iter().find_map(|c| find(&c.frag, (c.x * scale, c.y * scale), port, node, &w)))
}

impl Walk<'_> {
    fn add(&mut self, f: &Fragment, at: Place) {
        if !paints(f) {
            return;
        }
        self.film |= has_film(f);
        let (i, k) = (f.outer_ink(), self.scale);
        // Glyphs reach a bit out of their boxes.
        let slack = 8.0 * k + 2.0;
        let px = |v: f32| v.clamp(-1e6, 1e6) as i32;
        let (x0, y0) = (px(at.0 + i[0] * k - slack), px(at.1 + i[1] * k - slack));
        let (x1, y1) = (px(at.0 + i[2] * k + slack), px(at.1 + i[3] * k + slack));
        self.parts.add(Rect { x0, y0, x1, y1 }.intersect(self.screen));
    }

    /// Finds what does not move along with the page.
    fn slide(&mut self, f: &Fragment, at: Place, to: Place, by: f32, port: Place) {
        // What sticks inside of a scrolling box moves along with that.
        if !f.sticks || f.is_box() && f.style.moves {
            return;
        }
        for c in &f.children {
            let from = f.place(c, at, self.scale, port, self.scrolls);
            let new = f.place(c, to, self.scale, port, self.scrolls);
            if (from.1 + by - new.1).abs() < 0.01 {
                self.slide(&c.frag, from, new, by, port);
            } else {
                let whole = f.is_box() && has_effects(f);
                self.add(
                    if whole { f } else { &c.frag },
                    if whole { (at.0, at.1 + by) } else { (from.0, from.1 + by) },
                );
                self.add(if whole { f } else { &c.frag }, if whole { to } else { new });
            }
        }
    }

    fn pair(&mut self, a: &Arc<Fragment>, b: &Arc<Fragment>, at: Place, to: Place, port: Place) {
        if at == to && Arc::ptr_eq(a, b) && self.arrived.is_none() {
            return;
        }
        if at != to || !alike(a, b, self.canvas) || self.arrived.is_some_and(|i| gets(&b.style, i)) {
            self.add(a, at);
            self.add(b, to);
            return;
        }
        // Inside of these, places on the screen are hard to tell.
        let effects = b.is_box() && has_effects(b);
        let (before, screen) = (self.parts.clone(), self.screen);
        if effects {
            // Also what seems to be elsewhere may get to the screen by them.
            (self.parts, self.screen) = (Parts::default(), Rect::new(-1_000_000, -1_000_000, 2_000_000, 2_000_000));
        }
        let port = if b.style.moves && b.is_box() { (at.1, at.1 + b.h * self.scale) } else { port };
        // What has come or gone is most often in one place.
        let same = |(c, d): &(&Child, &Child)| c.frag.node == d.frag.node;
        let (old, new) = (&a.children, &b.children);
        let ahead = old.iter().zip(new).take_while(same).count();
        let (rest, other) = (&old[ahead..], &new[ahead..]);
        let behind = rest.iter().rev().zip(other.iter().rev()).take_while(same).count();
        let (gone, come) = (&rest[..rest.len() - behind], &other[..other.len() - behind]);
        for c in gone {
            let from = a.place(c, at, self.scale, port, self.scrolls);
            self.add(&c.frag, from);
        }
        for d in come {
            let to = b.place(d, to, self.scale, port, self.scrolls);
            self.add(&d.frag, to);
        }
        let last = rest[gone.len()..].iter().zip(&other[come.len()..]);
        for (c, d) in old[..ahead].iter().zip(&new[..ahead]).chain(last) {
            let from = a.place(c, at, self.scale, port, self.scrolls);
            let to = b.place(d, to, self.scale, port, self.scrolls);
            self.pair(&c.frag, &d.frag, from, to, port);
        }
        if effects {
            self.screen = screen;
            let inside = std::mem::replace(&mut self.parts, before);
            if !inside.is_empty() {
                self.add(a, at);
                self.add(b, to);
            }
        }
    }
}
