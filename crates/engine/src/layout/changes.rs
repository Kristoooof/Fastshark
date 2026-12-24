//! What looks different between two layouts of a page. Parts that stayed the
//! same are shared by both, so this is quick to find out.

use super::{Child, Fragment, FragmentKind, Layout, Scrolls};
use crate::dom::NodeId;
use crate::paint::{Rect, has_effects};
use std::sync::Arc;

struct Walk<'a> {
    scale: f32,
    scrolls: &'a Scrolls,
    /// Left, top, right and bottom of all differences.
    area: Option<[f32; 4]>,
    /// The element that gave its background away has a new style each time,
    /// made from one that was compared already.
    canvas: Option<NodeId>,
    /// A film is among them, whose place others keep in mind.
    film: bool,
}

type Place = (f32, f32);

/// The part of the visible area that has to be drawn again, in device pixels.
/// `None` means everything.
pub fn difference(old: &Layout, new: &Layout, scroll: f32, scale: f32, scrolls: &Scrolls) -> Option<Rect> {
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
    if old.viewport != new.viewport
        || old.background != new.background
        || old.fixed.len() != new.fixed.len()
        || !(same_canvas && same_fonts && same_size)
    {
        return None;
    }
    let canvas = new.canvas.as_ref().map(|c| c.0);
    let mut w = Walk { scale, scrolls, area: None, canvas, film: false };
    let port = (0.0, new.viewport.height * scale);
    let top = -(scroll * scale).round();
    w.pair(&old.root, &new.root, (0.0, top), (0.0, top), port);
    for (a, b) in old.fixed.iter().zip(&new.fixed) {
        let at = |c: &Child| (c.x * scale, c.y * scale);
        w.pair(&a.frag, &b.frag, at(a), at(b), port);
    }
    if w.film {
        return None;
    }
    let Some(a) = w.area else { return Some(Rect::new(0, 0, 0, 0)) };
    // Glyphs reach a bit out of their boxes.
    let slack = 8.0 * scale + 2.0;
    let px = |v: f32| v.clamp(-1e6, 1e6) as i32;
    Some(Rect { x0: px(a[0] - slack), y0: px(a[1] - slack), x1: px(a[2] + slack), y1: px(a[3] + slack) })
}

fn has_film(f: &Fragment) -> bool {
    matches!(&f.kind, FragmentKind::Image(d, _) if d.surface().is_some())
        || f.children.iter().any(|c| has_film(&c.frag))
}

/// Whether both paint the same themselves, without their children.
fn alike(a: &Fragment, b: &Fragment, canvas: Option<NodeId>) -> bool {
    let same = (a.node, a.w, a.h) == (b.node, b.w, b.h);
    same && match (&a.kind, &b.kind) {
        (FragmentKind::Anonymous, FragmentKind::Anonymous) => true,
        (FragmentKind::Box, FragmentKind::Box) => Arc::ptr_eq(&a.style, &b.style) || canvas == Some(a.node),
        (FragmentKind::Image(c, p), FragmentKind::Image(d, q)) => {
            Arc::ptr_eq(&a.style, &b.style) && Arc::ptr_eq(c, d) && p == q
        }
        (FragmentKind::Text { words: c, baseline: p }, FragmentKind::Text { words: d, baseline: q }) => {
            let equal =
                |(c, d): (&(f32, Arc<_>), &(f32, Arc<_>))| c.0 == d.0 && (Arc::ptr_eq(&c.1, &d.1) || c.1 == d.1);
            Arc::ptr_eq(&a.style, &b.style) && p == q && c.len() == d.len() && c.iter().zip(d).all(equal)
        }
        _ => false,
    }
}

impl Walk<'_> {
    fn add(&mut self, f: &Fragment, at: Place) {
        self.film |= has_film(f);
        let (i, k) = (f.outer_ink(), self.scale);
        let n = [at.0 + i[0] * k, at.1 + i[1] * k, at.0 + i[2] * k, at.1 + i[3] * k];
        self.area = Some(self.area.map_or(n, |o| [o[0].min(n[0]), o[1].min(n[1]), o[2].max(n[2]), o[3].max(n[3])]));
    }

    fn pair(&mut self, a: &Arc<Fragment>, b: &Arc<Fragment>, at: Place, to: Place, port: Place) {
        if at == to && Arc::ptr_eq(a, b) {
            return;
        }
        if at != to || !alike(a, b, self.canvas) || a.children.len() != b.children.len() {
            self.add(a, at);
            self.add(b, to);
            return;
        }
        // Inside of these, places on the screen are hard to tell.
        let effects = b.is_box() && has_effects(b);
        let before = self.area;
        if effects {
            self.area = None;
        }
        let port = if b.style.scroll && b.is_box() { (at.1, at.1 + b.h * self.scale) } else { port };
        for (c, d) in a.children.iter().zip(&b.children) {
            let from = a.place(c, at, self.scale, port, self.scrolls);
            let to = b.place(d, to, self.scale, port, self.scrolls);
            self.pair(&c.frag, &d.frag, from, to, port);
        }
        if effects {
            let inside = std::mem::replace(&mut self.area, before);
            if inside.is_some() {
                self.add(a, at);
                self.add(b, to);
            }
        }
    }
}
