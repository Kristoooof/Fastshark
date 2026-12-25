//! What looks different between two layouts of a page. Parts that stayed the
//! same are shared by both, so this is quick to find out.

use super::{Child, Fragment, FragmentKind, Layout, Scrolls};
use crate::dom::NodeId;
use crate::paint::{Parts, Rect, has_effects};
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
    // The background of the page may cover all of its height.
    let same_size = old.canvas.is_none() || (old.width, old.height) == (new.width, new.height);
    if old.viewport != new.viewport || old.background != new.background || !(same_canvas && same_fonts && same_size) {
        return None;
    }
    let canvas = new.canvas.as_ref().map(|c| c.0);
    let px = |v: f32| (v * scale).ceil().clamp(0.0, 1e6) as i32 + 1;
    let screen = Rect::new(0, 0, px(new.viewport.width), px(new.viewport.height));
    let mut w = Walk { scale, scrolls, parts: Parts::default(), screen, canvas, film: false };
    let port = (0.0, new.viewport.height * scale);
    let top = -(scroll * scale).round();
    w.pair(&old.root, &new.root, (0.0, top), (0.0, top), port);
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
    let same = (a.node, a.w, a.h) == (b.node, b.w, b.h);
    same && match (&a.kind, &b.kind) {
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

impl Walk<'_> {
    fn add(&mut self, f: &Fragment, at: Place) {
        self.film |= has_film(f);
        let (i, k) = (f.outer_ink(), self.scale);
        // Glyphs reach a bit out of their boxes.
        let slack = 8.0 * k + 2.0;
        let px = |v: f32| v.clamp(-1e6, 1e6) as i32;
        let (x0, y0) = (px(at.0 + i[0] * k - slack), px(at.1 + i[1] * k - slack));
        let (x1, y1) = (px(at.0 + i[2] * k + slack), px(at.1 + i[3] * k + slack));
        self.parts.add(Rect { x0, y0, x1, y1 }.intersect(self.screen));
    }

    fn pair(&mut self, a: &Arc<Fragment>, b: &Arc<Fragment>, at: Place, to: Place, port: Place) {
        if at == to && Arc::ptr_eq(a, b) {
            return;
        }
        if at != to || !alike(a, b, self.canvas) {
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
        let port = if b.style.scroll && b.is_box() { (at.1, at.1 + b.h * self.scale) } else { port };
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
